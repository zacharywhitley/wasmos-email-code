//! Package a Component Model binary into a single self-contained core
//! wasm module.
//!
//! # What packaging means
//!
//! Take the WasmCM runtime-guest cdylib (`wasmcm_runtime_guest.wasm`)
//! and a Component Model binary, and emit one new core-wasm module
//! that:
//!
//! 1. Re-exports every symbol the runtime-guest exports
//!    (`wasmcm_alloc`, `wasmcm_parse_v2`, `wasmcm_instantiate_v2`,
//!    `wasmcm_call_export_v2`, …).
//! 2. Ships the component bytes embedded in its data section.
//! 3. Adds two i32-const global exports, `__wasmcm_component_ptr` and
//!    `__wasmcm_component_len`, that a host loader reads to find those
//!    embedded bytes.
//! 4. Imports only the `env.host_*` primitives the runtime-guest
//!    already imports — the `wasmcm:host/core-engine` boundary. Nothing
//!    new appears on the import side.
//!
//! The result is one self-contained wasm. A JS or wasmtime host feeds
//! it the ~30 host-primitives; the transpiled wasm itself has
//! everything needed to parse and execute the packaged component. No
//! JS-side canonical ABI, no JS-side component-model interpreter.
//!
//! # What this crate is NOT
//!
//! It is not the wasm-cm runtime. It is not a canonical-ABI
//! implementation. It is not a component-model parser (it delegates
//! validation to `wasmcm-parser` and delegates execution to the
//! embedded runtime-guest). It only stitches together bytes.
//!
//! # Runtime-execution smoke test — deferred
//!
//! Proving the packaged wasm executes a component end-to-end in a
//! host requires an `env.host_*` shim that bridges the runtime-guest's
//! ~45 extern imports to `wasmcm_host_api::HostEngine`. That shim is
//! separately-scoped "engine onboarding" work; the smoke test in this
//! crate proves *packaging* — structural correctness plus round-trip
//! integrity of the embedded component bytes.

use std::error::Error as StdError;
use std::fmt;

use wasmparser::{Parser, Payload};

/// Errors surfaced by [`transpile`].
#[derive(Debug)]
pub enum TranspileError {
    /// The input component failed [`wasmcm_parser::parse`] validation.
    InvalidComponent(String),
    /// The runtime-guest wasm was malformed at the wasmparser layer.
    InvalidRuntimeGuest(String),
    /// The runtime-guest wasm is missing a section we require (memory
    /// or export section).
    RuntimeGuestMissingSection(&'static str),
    /// The runtime-guest declares memory in a shape we cannot extend
    /// (multi-memory or 64-bit memory).
    RuntimeGuestMemoryUnsupported(String),
}

impl fmt::Display for TranspileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TranspileError::InvalidComponent(m) => write!(f, "invalid component: {m}"),
            TranspileError::InvalidRuntimeGuest(m) => write!(f, "invalid runtime-guest: {m}"),
            TranspileError::RuntimeGuestMissingSection(s) => {
                write!(f, "runtime-guest missing {s} section")
            }
            TranspileError::RuntimeGuestMemoryUnsupported(m) => {
                write!(f, "unsupported runtime-guest memory: {m}")
            }
        }
    }
}

impl StdError for TranspileError {}

/// Result type for the transpile pipeline.
pub type TranspileResult<T> = core::result::Result<T, TranspileError>;

/// Names of the two new i32-const global exports the transpile step
/// adds. Host loaders read these to locate the embedded component
/// bytes.
pub const EXPORT_COMPONENT_PTR: &str = "__wasmcm_component_ptr";
/// See [`EXPORT_COMPONENT_PTR`].
pub const EXPORT_COMPONENT_LEN: &str = "__wasmcm_component_len";

/// Outcome of a successful transpile.
#[derive(Debug)]
pub struct TranspileOutput {
    /// The packaged self-contained core wasm.
    pub wasm: Vec<u8>,
    /// Offset in the transpiled memory where the component bytes were
    /// embedded. Same value as reading the `__wasmcm_component_ptr`
    /// global from an instance of `wasm`.
    pub component_ptr: u32,
    /// Length of the embedded component bytes.
    pub component_len: u32,
}

/// Package `component_bytes` on top of `runtime_guest_bytes`.
///
/// # Errors
///
/// See [`TranspileError`] arms — invalid component, malformed
/// runtime-guest, or a runtime-guest memory shape we cannot extend.
pub fn transpile(
    component_bytes: &[u8],
    runtime_guest_bytes: &[u8],
) -> TranspileResult<TranspileOutput> {
    validate_component(component_bytes)?;
    package(component_bytes, runtime_guest_bytes)
}

fn validate_component(component_bytes: &[u8]) -> TranspileResult<()> {
    wasmcm_parser::parse(component_bytes)
        .map(drop)
        .map_err(|e| TranspileError::InvalidComponent(format!("{e}")))
}

const PAGE_SIZE: u32 = 65_536;

fn package(component_bytes: &[u8], runtime_guest_bytes: &[u8]) -> TranspileResult<TranspileOutput> {
    let scan = scan_runtime_guest(runtime_guest_bytes)?;

    let component_len = u32::try_from(component_bytes.len())
        .map_err(|_| TranspileError::InvalidComponent("component larger than u32::MAX".into()))?;

    let component_ptr = align_up(scan.max_data_end, 16);
    let end_offset = component_ptr.checked_add(component_len).ok_or_else(|| {
        TranspileError::InvalidComponent("component ptr+len overflows u32".into())
    })?;
    let required_pages = end_offset.div_ceil(PAGE_SIZE);
    let new_initial_pages = scan.initial_pages.max(required_pages);

    let wasm = rewrite(
        runtime_guest_bytes,
        &scan,
        new_initial_pages,
        component_ptr,
        component_len,
        component_bytes,
    )?;

    Ok(TranspileOutput {
        wasm,
        component_ptr,
        component_len,
    })
}

fn align_up(value: u32, align: u32) -> u32 {
    let mask = align - 1;
    (value.saturating_add(mask)) & !mask
}

/// One entry per section we saw during the pre-scan.
#[derive(Debug, Clone)]
struct SectionRecord {
    id: u8,
    range: core::ops::Range<usize>,
}

#[derive(Debug)]
struct RuntimeScan {
    sections: Vec<SectionRecord>,
    initial_pages: u32,
    memory_max: Option<u64>,
    memory_shared: bool,
    max_data_end: u32,
    existing_globals: u32,
    existing_data_segments: u32,
    existing_exports: u32,
    has_global_section: bool,
}

fn scan_runtime_guest(bytes: &[u8]) -> TranspileResult<RuntimeScan> {
    let mut sections: Vec<SectionRecord> = Vec::new();
    let mut initial_pages: u32 = 0;
    let mut memory_max: Option<u64> = None;
    let mut memory_shared = false;
    let mut max_data_end: u32 = 0;
    let mut existing_globals: u32 = 0;
    let mut existing_data_segments: u32 = 0;
    let mut existing_exports: u32 = 0;
    let mut has_global_section = false;
    let mut has_export_section = false;
    let mut has_memory_section = false;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| TranspileError::InvalidRuntimeGuest(format!("{e}")))?;
        match payload {
            Payload::TypeSection(r) => sections.push(SectionRecord {
                id: 1,
                range: r.range(),
            }),
            Payload::ImportSection(r) => {
                sections.push(SectionRecord {
                    id: 2,
                    range: r.range(),
                });
            }
            Payload::FunctionSection(r) => {
                sections.push(SectionRecord {
                    id: 3,
                    range: r.range(),
                });
            }
            Payload::TableSection(r) => sections.push(SectionRecord {
                id: 4,
                range: r.range(),
            }),
            Payload::MemorySection(r) => {
                has_memory_section = true;
                sections.push(SectionRecord {
                    id: 5,
                    range: r.range(),
                });
                let mut iter = r.into_iter();
                let Some(first) = iter.next() else {
                    return Err(TranspileError::RuntimeGuestMemoryUnsupported(
                        "empty memory section".into(),
                    ));
                };
                if iter.next().is_some() {
                    return Err(TranspileError::RuntimeGuestMemoryUnsupported(
                        "multi-memory not supported".into(),
                    ));
                }
                let mem = first.map_err(|e| TranspileError::InvalidRuntimeGuest(format!("{e}")))?;
                if mem.memory64 {
                    return Err(TranspileError::RuntimeGuestMemoryUnsupported(
                        "memory64 not supported".into(),
                    ));
                }
                initial_pages = u32::try_from(mem.initial).map_err(|_| {
                    TranspileError::RuntimeGuestMemoryUnsupported(
                        "initial memory > u32::MAX pages".into(),
                    )
                })?;
                memory_max = mem.maximum;
                memory_shared = mem.shared;
            }
            Payload::GlobalSection(r) => {
                has_global_section = true;
                existing_globals = r.count();
                sections.push(SectionRecord {
                    id: 6,
                    range: r.range(),
                });
            }
            Payload::ExportSection(r) => {
                has_export_section = true;
                existing_exports = r.count();
                sections.push(SectionRecord {
                    id: 7,
                    range: r.range(),
                });
            }
            Payload::StartSection { range, .. } => {
                sections.push(SectionRecord { id: 8, range });
            }
            Payload::ElementSection(r) => sections.push(SectionRecord {
                id: 9,
                range: r.range(),
            }),
            Payload::DataCountSection { range, .. } => {
                sections.push(SectionRecord { id: 12, range });
            }
            Payload::CodeSectionStart { range, .. } => {
                sections.push(SectionRecord { id: 10, range });
            }
            Payload::CodeSectionEntry(_) => {}
            Payload::DataSection(r) => {
                existing_data_segments = r.count();
                sections.push(SectionRecord {
                    id: 11,
                    range: r.range(),
                });
                for seg in r {
                    let seg =
                        seg.map_err(|e| TranspileError::InvalidRuntimeGuest(format!("{e}")))?;
                    if let wasmparser::DataKind::Active { offset_expr, .. } = seg.kind {
                        if let Some(off) = const_i32_from_expr(&offset_expr) {
                            let end = u32::try_from(seg.data.len())
                                .ok()
                                .and_then(|n| off.checked_add(n))
                                .ok_or_else(|| {
                                    TranspileError::InvalidRuntimeGuest(
                                        "data segment size overflow".into(),
                                    )
                                })?;
                            if end > max_data_end {
                                max_data_end = end;
                            }
                        }
                    }
                }
            }
            Payload::TagSection(r) => sections.push(SectionRecord {
                id: 13,
                range: r.range(),
            }),
            Payload::CustomSection(cs) => {
                sections.push(SectionRecord {
                    id: 0,
                    range: cs.range(),
                });
            }
            _ => {}
        }
    }

    if !has_memory_section {
        return Err(TranspileError::RuntimeGuestMissingSection("memory"));
    }
    if !has_export_section {
        return Err(TranspileError::RuntimeGuestMissingSection("export"));
    }
    Ok(RuntimeScan {
        sections,
        initial_pages,
        memory_max,
        memory_shared,
        max_data_end,
        existing_globals,
        existing_data_segments,
        existing_exports,
        has_global_section,
    })
}

fn const_i32_from_expr(expr: &wasmparser::ConstExpr<'_>) -> Option<u32> {
    let mut reader = expr.get_operators_reader();
    let op = reader.read().ok()?;
    match op {
        wasmparser::Operator::I32Const { value } => {
            let v = value as u32;
            let end = reader.read().ok()?;
            if !matches!(end, wasmparser::Operator::End) {
                return None;
            }
            Some(v)
        }
        _ => None,
    }
}

// -----------------------------------------------------------------------------
// LEB128 helpers.
// -----------------------------------------------------------------------------

fn write_uleb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_sleb128(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign = byte & 0x40;
        let more = !((value == 0 && sign == 0) || (value == -1 && sign != 0));
        out.push(if more { byte | 0x80 } else { byte });
        if !more {
            break;
        }
    }
}

fn uleb128_len(value: u64) -> usize {
    let mut buf = Vec::new();
    write_uleb128(&mut buf, value);
    buf.len()
}

// -----------------------------------------------------------------------------
// Section rewriters.
// -----------------------------------------------------------------------------

/// Encode a memory section holding one entry with the given
/// `min` and optional `max`, `shared` flag, and NOT memory64.
fn encode_memory_section(min: u32, max: Option<u64>, shared: bool) -> Vec<u8> {
    let mut section_body: Vec<u8> = Vec::new();
    write_uleb128(&mut section_body, 1);
    let mut flags: u8 = 0;
    if max.is_some() {
        flags |= 0x01;
    }
    if shared {
        flags |= 0x02;
    }
    section_body.push(flags);
    write_uleb128(&mut section_body, u64::from(min));
    if let Some(m) = max {
        write_uleb128(&mut section_body, m);
    }
    with_section_header(0x05, section_body)
}

fn with_section_header(id: u8, body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 5 + body.len());
    out.push(id);
    write_uleb128(&mut out, body.len() as u64);
    out.extend_from_slice(&body);
    out
}

/// Encode `i32.const N; end` as a const-expr bytestream.
fn i32_const_expr(value: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(6);
    out.push(0x41);
    write_sleb128(&mut out, i64::from(value));
    out.push(0x0b);
    out
}

/// Extend a wasmparser-observed section (whose body starts with a
/// `count: uleb128`) by appending `entries` (raw entry byte slices).
/// The provided `range` is the full section range (as returned by
/// wasmparser — this includes the leading count leb but NOT the
/// section header). Returns the new full section bytes including
/// header.
fn extend_counted_section(
    section_id: u8,
    orig_full_range: core::ops::Range<usize>,
    orig_count: u32,
    orig_bytes: &[u8],
    new_entries: &[&[u8]],
) -> Vec<u8> {
    let orig_body = &orig_bytes[orig_full_range];
    // Skip the leading count leb to find where the entries begin.
    let mut reader = wasmparser::BinaryReader::new(orig_body, 0);
    let _count = reader.read_var_u32().expect("valid uleb128 count");
    let count_end = reader.current_position();
    let entries_bytes = &orig_body[count_end..];

    let new_count = orig_count + new_entries.len() as u32;
    let mut body = Vec::with_capacity(
        entries_bytes.len() + new_entries.iter().map(|e| e.len()).sum::<usize>() + 5,
    );
    write_uleb128(&mut body, u64::from(new_count));
    body.extend_from_slice(entries_bytes);
    for e in new_entries {
        body.extend_from_slice(e);
    }
    with_section_header(section_id, body)
}

/// Create a globals section from scratch containing exactly the two
/// appended globals (for the case where the runtime-guest had no
/// globals section).
fn build_globals_section_from_scratch(component_ptr: u32, component_len: u32) -> Vec<u8> {
    let mut body = Vec::new();
    write_uleb128(&mut body, 2);
    body.extend_from_slice(&encode_i32_const_global(component_ptr));
    body.extend_from_slice(&encode_i32_const_global(component_len));
    with_section_header(0x06, body)
}

fn encode_i32_const_global(value: u32) -> Vec<u8> {
    // Global entry = valtype (0x7f = i32) | mutable (0x00 = const) | init_expr
    let mut out = Vec::new();
    out.push(0x7f);
    out.push(0x00);
    out.extend_from_slice(&i32_const_expr(value as i32));
    out
}

fn build_exports_section_from_scratch(ptr_global_idx: u32, len_global_idx: u32) -> Vec<u8> {
    let mut body = Vec::new();
    write_uleb128(&mut body, 2);
    body.extend_from_slice(&encode_global_export(EXPORT_COMPONENT_PTR, ptr_global_idx));
    body.extend_from_slice(&encode_global_export(EXPORT_COMPONENT_LEN, len_global_idx));
    with_section_header(0x07, body)
}

fn encode_global_export(name: &str, global_idx: u32) -> Vec<u8> {
    let mut out = Vec::new();
    write_uleb128(&mut out, name.len() as u64);
    out.extend_from_slice(name.as_bytes());
    // Kind byte: 0x03 = global.
    out.push(0x03);
    write_uleb128(&mut out, u64::from(global_idx));
    out
}

fn build_data_section_from_scratch(component_ptr: u32, component_bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    write_uleb128(&mut body, 1);
    body.extend_from_slice(&encode_active_data_segment(
        0,
        component_ptr,
        component_bytes,
    ));
    with_section_header(0x0b, body)
}

fn encode_active_data_segment(memory_index: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if memory_index == 0 {
        // flag byte 0x00 = active, memory 0
        out.push(0x00);
    } else {
        // flag byte 0x02 = active with explicit memory index
        out.push(0x02);
        write_uleb128(&mut out, u64::from(memory_index));
    }
    out.extend_from_slice(&i32_const_expr(offset as i32));
    write_uleb128(&mut out, data.len() as u64);
    out.extend_from_slice(data);
    out
}

// -----------------------------------------------------------------------------
// Rewrite loop.
// -----------------------------------------------------------------------------

fn rewrite(
    bytes: &[u8],
    scan: &RuntimeScan,
    new_initial_pages: u32,
    component_ptr: u32,
    component_len: u32,
    component_bytes: &[u8],
) -> TranspileResult<Vec<u8>> {
    let ptr_global_idx = scan.existing_globals;
    let len_global_idx = scan.existing_globals + 1;

    // wasm preamble.
    let mut out: Vec<u8> = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

    let ptr_global_entry = encode_i32_const_global(component_ptr);
    let len_global_entry = encode_i32_const_global(component_len);
    let ptr_export_entry = encode_global_export(EXPORT_COMPONENT_PTR, ptr_global_idx);
    let len_export_entry = encode_global_export(EXPORT_COMPONENT_LEN, len_global_idx);
    let new_data_entry = encode_active_data_segment(0, component_ptr, component_bytes);

    let mut inserted_globals = false;
    let mut inserted_exports = false;
    let mut inserted_data = false;

    for rec in &scan.sections {
        match rec.id {
            0x05 => {
                // Memory section — replace outright.
                out.extend_from_slice(&encode_memory_section(
                    new_initial_pages,
                    scan.memory_max,
                    scan.memory_shared,
                ));
            }
            0x06 => {
                // Global section — extend with two new i32-const globals.
                let extended = extend_counted_section(
                    0x06,
                    rec.range.clone(),
                    scan.existing_globals,
                    bytes,
                    &[&ptr_global_entry, &len_global_entry],
                );
                out.extend_from_slice(&extended);
                inserted_globals = true;
            }
            0x07 => {
                // If globals section wasn't present, insert one now
                // (must come before exports).
                if !scan.has_global_section && !inserted_globals {
                    out.extend_from_slice(&build_globals_section_from_scratch(
                        component_ptr,
                        component_len,
                    ));
                    inserted_globals = true;
                }
                let extended = extend_counted_section(
                    0x07,
                    rec.range.clone(),
                    scan.existing_exports,
                    bytes,
                    &[&ptr_export_entry, &len_export_entry],
                );
                out.extend_from_slice(&extended);
                inserted_exports = true;
            }
            0x0b => {
                let extended = extend_counted_section(
                    0x0b,
                    rec.range.clone(),
                    scan.existing_data_segments,
                    bytes,
                    &[&new_data_entry],
                );
                out.extend_from_slice(&extended);
                inserted_data = true;
            }
            0x0c => {
                // DataCount section (id 12). Present iff the code section
                // references data segments by index (memory.init /
                // data.drop). wasm-opt post-processing emits both, so
                // the runtime-guest wasm carries a DataCount. Since we
                // are appending one active data segment to the Data
                // section, the DataCount must be incremented by one for
                // the module to validate. If we leave it verbatim,
                // validators (wasmparser + wasmtime) reject the
                // transpiled module with "data count and data section
                // have inconsistent lengths".
                let orig_body = &bytes[rec.range.clone()];
                let mut reader = wasmparser::BinaryReader::new(orig_body, 0);
                let orig_count = reader
                    .read_var_u32()
                    .map_err(|e| TranspileError::InvalidRuntimeGuest(format!("data count: {e}")))?;
                let new_count = orig_count.checked_add(1).ok_or_else(|| {
                    TranspileError::InvalidRuntimeGuest("data count overflow".into())
                })?;
                let mut body = Vec::with_capacity(5);
                write_uleb128(&mut body, u64::from(new_count));
                out.extend_from_slice(&with_section_header(0x0c, body));
            }
            0 => {
                // Custom section — verbatim.
                let raw = &bytes[rec.range.clone()];
                out.extend_from_slice(&with_section_header(0x00, raw.to_vec()));
            }
            id => {
                // Any other section — copy body verbatim, wrap with
                // header. (wasmparser hands us the body range without
                // the section-id byte or size leb.)
                let raw = &bytes[rec.range.clone()];
                out.extend_from_slice(&with_section_header(id, raw.to_vec()));
            }
        }
    }

    if !inserted_globals {
        out.extend_from_slice(&build_globals_section_from_scratch(
            component_ptr,
            component_len,
        ));
    }
    if !inserted_exports {
        out.extend_from_slice(&build_exports_section_from_scratch(
            ptr_global_idx,
            len_global_idx,
        ));
    }
    if !inserted_data {
        out.extend_from_slice(&build_data_section_from_scratch(
            component_ptr,
            component_bytes,
        ));
    }

    let _ = uleb128_len(0);
    let _ = (ptr_global_entry, len_global_entry);
    let _ = new_data_entry;
    let _ = scan.existing_data_segments;
    let _ = component_len;
    Ok(out)
}
