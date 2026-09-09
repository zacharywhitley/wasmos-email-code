//! ADR-016 proxy injector — rewrites a core wasm module to add
//! `__wasmcm_proxy__table_grow__<name>` and
//! `__wasmcm_proxy__table_set_funcref__<name>` funcs for every
//! exported funcref table.
//!
//! Consumers who cannot edit their guest source call
//! [`inject_wamr_proxies`] on their wasm bytes before passing them to
//! the WAMR-backed [`HostEngine::compile`][hostengine].  Guests that
//! already export the proxies (hand-authored, or emitted by a
//! wasmcm-aware guest crate) work with the compile call directly —
//! the injector is only for after-the-fact rewriting.
//!
//! This crate was split out of `hosts/wamr-cm` at commit `a77088c` so
//! it can be used from a consumer's `build.rs` without pulling
//! `wamr-sys` (which drags cmake + WAMR C sources).  Only
//! `wasm-encoder`, `wasmparser`, and `thiserror` are dragged.  See
//! [`build`] for the build-script helper the extraction enables.
//!
//! [hostengine]: https://docs.rs/wasmcm-host-api/*/wasmcm_host_api/trait.HostEngine.html
//!
//! ## Convention
//!
//! For a guest with `(table (export "t") 1 funcref)` the injector
//! appends two exported funcs to satisfy `HostEngine::table_grow` and
//! `HostEngine::table_set` on the WAMR backend:
//!
//! ```wat
//! (func $__wasmcm_proxy__table_grow__t (param i32 i32) (result i32)
//!   (local $ref funcref)
//!   local.get 1 i32.const -1 i32.eq
//!   (if (then ref.null func local.set $ref)
//!       (else local.get 1 table.get $t local.set $ref))
//!   local.get $ref local.get 0 table.grow $t)
//!
//! (func $__wasmcm_proxy__table_set_funcref__t (param i32 i32)
//!   (local $ref funcref)
//!   local.get 1 i32.const -1 i32.eq
//!   (if (then ref.null func local.set $ref)
//!       (else local.get 1 table.get $t local.set $ref))
//!   local.get 0 local.get $ref table.set $t)
//! ```
//!
//! `-1` (u32 `0xFFFFFFFF`) on either init/value arg encodes null.
//!
//! ## Implementation
//!
//! Manual section-by-section rewrite:
//!
//! 1. First pass: walk the module with `wasmparser::Parser`, gather
//!    (a) type-signature list, (b) count of imported funcs, (c) count
//!    of defined funcs, (d) exported table names + indices whose
//!    element type is `funcref`.
//! 2. Compute the type indices for the two proxy signatures
//!    (`(i32, i32) -> i32` for grow, `(i32, i32) -> ()` for set),
//!    reusing existing types if compatible.
//! 3. Second pass: rewrite each section — original content verbatim
//!    (via `wasm_encoder::RawSection`) for sections we don't touch;
//!    decode + re-encode + append proxies for the four we do
//!    (`Type`, `Function`, `Export`, `Code`).
//!
//! ## Non-goals
//!
//! - Externref tables (defer per ADR-016 §6).
//! - Non-null init funcrefs (defer per ADR-016 §6 — proxy accepts
//!   only null init today, encoded as `i32 == -1`).
//! - Multi-memory memory-grow proxies (WAMR's `wasm_runtime_enlarge_memory`
//!   satisfies `HostEngine::memory_grow` natively — no proxy needed).

use wasm_encoder::{
    BlockType, CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction,
    Module, RawSection, RefType, TypeSection, ValType,
};
use wasmparser::{ExternalKind, Parser, Payload, TypeRef};

pub mod build;

/// Errors from [`inject_wamr_proxies`].
#[derive(Debug, thiserror::Error)]
pub enum InjectError {
    /// The input bytes did not parse as a valid core-wasm module.
    #[error("wasmparser rejected the module: {0}")]
    Parse(String),
    /// Injected proxy would collide with an existing export of the
    /// same name — refuse rather than clobber.
    #[error("guest already exports `{0}`; proxy injection would clobber it")]
    ExportCollision(String),
    /// Ran into an unexpected component-model payload — this injector
    /// is core-wasm only.
    #[error("injector requires a core-wasm module, not a component")]
    NotACoreModule,
}

impl From<wasmparser::BinaryReaderError> for InjectError {
    fn from(e: wasmparser::BinaryReaderError) -> Self {
        InjectError::Parse(format!("{e}"))
    }
}

/// Sentinel value on the funcref-index wire (both `init` and `value`
/// args) meaning "null funcref" per the ADR-016 convention.  Signed
/// interpretation `-1`; unsigned `u32::MAX`.
pub const NULL_FUNCREF_SENTINEL: i32 = -1;

/// Prefix + suffix pair used to derive proxy export names from a
/// table's export name.
const GROW_PREFIX: &str = "__wasmcm_proxy__table_grow__";
const SET_PREFIX: &str = "__wasmcm_proxy__table_set_funcref__";
/// Prefix for the ADR-016 non-null-init grow proxy.  Signature
/// `(delta_slots: i32, src_slot: i32) -> i32` — grow the table
/// initializing every new slot from `src_slot` of the SAME table.
/// Callers with a `FuncHandle` sourced from `table_get(t, src_slot)`
/// on this table reproject through this proxy to satisfy
/// `HostEngine::table_grow(t, delta, Value::FuncRef(Some(fh)))`
/// per ADR-016 §6's non-null-init resolution.
const GROW_AT_PREFIX: &str = "__wasmcm_proxy__table_grow_at__";
/// Prefix for the ADR-016 non-null-init set proxy.  Signature
/// `(dst_slot: i32, src_slot: i32) -> ()` — write `src_slot`'s
/// funcref into `dst_slot`.  Same reprojection pattern as
/// `GROW_AT_PREFIX` for `HostEngine::table_set(t, dst, Some(fh))`.
const SET_AT_PREFIX: &str = "__wasmcm_proxy__table_set_at__";
/// Prefix for the ADR-016 externref-null grow proxy.  Signature
/// `(delta: i32) -> i32` — grows the externref table initializing
/// every new slot with `ref.null extern`.  Non-null externref
/// init isn't reachable via this proxy family; injecting a
/// specific externref requires host-side value marshaling that
/// WAMR's `HostEngine::call` argv path doesn't wire today.
const GROW_EXTERNREF_PREFIX: &str = "__wasmcm_proxy__table_grow_externref__";
/// Prefix for the ADR-016 externref-null set proxy.  Signature
/// `(dst_slot: i32) -> ()` — writes `ref.null extern` into
/// `dst_slot`.  Same non-null limitation as the grow variant.
const SET_EXTERNREF_PREFIX: &str = "__wasmcm_proxy__table_set_externref__";
/// Prefix for the ADR-016 externref-value grow proxy.  Signature
/// `(delta: i32, init: externref) -> i32` — grows initializing new
/// slots with the passed externref.  Host callers pass a
/// `Value::ExternRef(Some(u64))` and the WAMR-side
/// `HostEngine::call` marshaling converts the u64 host pointer to
/// a u32 externref index via `wasm_externref_obj2ref` before
/// pushing onto argv.
const GROW_EXTERNREF_VAL_PREFIX: &str = "__wasmcm_proxy__table_grow_externref_val__";
/// Prefix for the ADR-016 externref-value set proxy.  Signature
/// `(dst_slot: i32, val: externref) -> ()`.  Same marshaling
/// story as the grow variant.
const SET_EXTERNREF_VAL_PREFIX: &str = "__wasmcm_proxy__table_set_externref_val__";

/// Rewrite `bytes` to add ADR-016 proxy exports for every
/// funcref-typed exported table.  Returns the rewritten module.
///
/// If the module has no funcref-typed exported tables the returned
/// bytes are equivalent to the input (all-verbatim; may not be
/// byte-identical because sections are re-emitted through
/// `wasm-encoder`).
///
/// # Errors
///
/// - [`InjectError::Parse`] if `bytes` is not a valid core-wasm
///   module.
/// - [`InjectError::ExportCollision`] if the module already exports a
///   symbol with the same name the injector would emit — signals
///   that the guest already has proxies (skip the injector) or a
///   naming clash the caller must resolve.
/// - [`InjectError::NotACoreModule`] if `bytes` is a component.
pub fn inject_wamr_proxies(bytes: &[u8]) -> Result<Vec<u8>, InjectError> {
    let scan = scan_module(bytes)?;

    // If there are no exported tables of any interesting kind, still
    // round-trip through wasm-encoder for consistency but skip all the
    // append work.
    if scan.funcref_table_targets.is_empty() && scan.externref_table_targets.is_empty() {
        return rewrite(bytes, &scan, &[]);
    }

    // Collision check against existing export names.
    for target in &scan.funcref_table_targets {
        for prefix in [GROW_PREFIX, SET_PREFIX, GROW_AT_PREFIX, SET_AT_PREFIX] {
            let name = format!("{prefix}{}", target.export_name);
            if scan.existing_export_names.contains(&name) {
                return Err(InjectError::ExportCollision(name));
            }
        }
    }
    for target in &scan.externref_table_targets {
        for prefix in [
            GROW_EXTERNREF_PREFIX,
            SET_EXTERNREF_PREFIX,
            GROW_EXTERNREF_VAL_PREFIX,
            SET_EXTERNREF_VAL_PREFIX,
        ] {
            let name = format!("{prefix}{}", target.export_name);
            if scan.existing_export_names.contains(&name) {
                return Err(InjectError::ExportCollision(name));
            }
        }
    }

    // Build proxies.  Funcref tables get four (grow, set, grow_at,
    // set_at); externref tables get four
    // (grow_externref + set_externref for null-init/value paths,
    // grow_externref_val + set_externref_val for host-supplied
    // externref values).  Function indices are assigned linearly
    // starting at (imported_funcs + defined_funcs).
    let mut proxies = Vec::with_capacity(
        scan.funcref_table_targets.len() * 4 + scan.externref_table_targets.len() * 4,
    );
    let mut next_func_idx = scan.imported_funcs + scan.defined_funcs;
    let mut push = |kind: ProxyKind, prefix: &str, target: &TableTarget, next: &mut u32| {
        proxies.push(ProxyFunc {
            name: format!("{prefix}{}", target.export_name),
            type_idx: 0, // filled in during rewrite when the type-section idx is known
            func_idx: *next,
            kind,
            table_idx: target.table_idx,
        });
        *next += 1;
    };
    for target in &scan.funcref_table_targets {
        push(ProxyKind::Grow, GROW_PREFIX, target, &mut next_func_idx);
        push(
            ProxyKind::SetFuncref,
            SET_PREFIX,
            target,
            &mut next_func_idx,
        );
        push(
            ProxyKind::GrowAt,
            GROW_AT_PREFIX,
            target,
            &mut next_func_idx,
        );
        push(ProxyKind::SetAt, SET_AT_PREFIX, target, &mut next_func_idx);
    }
    for target in &scan.externref_table_targets {
        push(
            ProxyKind::GrowExternref,
            GROW_EXTERNREF_PREFIX,
            target,
            &mut next_func_idx,
        );
        push(
            ProxyKind::SetExternref,
            SET_EXTERNREF_PREFIX,
            target,
            &mut next_func_idx,
        );
        push(
            ProxyKind::GrowExternrefVal,
            GROW_EXTERNREF_VAL_PREFIX,
            target,
            &mut next_func_idx,
        );
        push(
            ProxyKind::SetExternrefVal,
            SET_EXTERNREF_VAL_PREFIX,
            target,
            &mut next_func_idx,
        );
    }

    rewrite(bytes, &scan, &proxies)
}

// ---------------------------------------------------------------------------
// Pass 1 — scan
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ScanResult {
    /// Number of imported functions (funcs are indexed with imports
    /// first, then defined funcs).
    imported_funcs: u32,
    /// Number of defined (non-imported) functions.
    defined_funcs: u32,
    /// Signatures of every type in the module's type section, in
    /// order — used to find or append the proxy signatures.
    types: Vec<FuncSig>,
    /// Every table export whose element type is `funcref` — gets the
    /// four-proxy funcref quartet.
    funcref_table_targets: Vec<TableTarget>,
    /// Every table export whose element type is `externref` — gets
    /// the two-proxy externref pair (null-init only; see the
    /// `GROW_EXTERNREF_PREFIX` doc for the non-null limitation).
    externref_table_targets: Vec<TableTarget>,
    /// Every existing export name — checked for collision before
    /// injecting new ones.
    existing_export_names: std::collections::HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FuncSig {
    params: Vec<ValType>,
    results: Vec<ValType>,
}

#[derive(Debug)]
struct TableTarget {
    export_name: String,
    /// Absolute table index in the module's table index space
    /// (imports first, then defined tables).
    table_idx: u32,
}

fn scan_module(bytes: &[u8]) -> Result<ScanResult, InjectError> {
    let mut imported_funcs = 0u32;
    let mut imported_tables = 0u32;
    let mut defined_funcs = 0u32;
    let mut types: Vec<FuncSig> = Vec::new();
    let mut funcref_table_indices: std::collections::HashSet<u32> =
        std::collections::HashSet::new();
    let mut externref_table_indices: std::collections::HashSet<u32> =
        std::collections::HashSet::new();
    let mut existing_export_names: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut table_exports: Vec<(String, u32)> = Vec::new();

    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { encoding, .. } => {
                if !matches!(encoding, wasmparser::Encoding::Module) {
                    return Err(InjectError::NotACoreModule);
                }
            }
            Payload::TypeSection(reader) => {
                for ty in reader.into_iter_err_on_gc_types() {
                    let ft = ty?;
                    types.push(FuncSig {
                        params: ft
                            .params()
                            .iter()
                            .map(convert_valtype)
                            .collect::<Result<_, _>>()?,
                        results: ft
                            .results()
                            .iter()
                            .map(convert_valtype)
                            .collect::<Result<_, _>>()?,
                    });
                }
            }
            Payload::ImportSection(reader) => {
                for imp in reader.into_imports() {
                    let imp = imp?;
                    match imp.ty {
                        TypeRef::Func(_) => imported_funcs += 1,
                        TypeRef::Table(t) => {
                            if matches!(t.element_type, wasmparser::RefType::FUNCREF) {
                                funcref_table_indices.insert(imported_tables);
                            } else if matches!(t.element_type, wasmparser::RefType::EXTERNREF) {
                                externref_table_indices.insert(imported_tables);
                            }
                            imported_tables += 1;
                        }
                        _ => {}
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                defined_funcs = reader.count();
            }
            Payload::TableSection(reader) => {
                let mut defined_table_idx = imported_tables;
                for t in reader {
                    let t = t?;
                    if matches!(t.ty.element_type, wasmparser::RefType::FUNCREF) {
                        funcref_table_indices.insert(defined_table_idx);
                    } else if matches!(t.ty.element_type, wasmparser::RefType::EXTERNREF) {
                        externref_table_indices.insert(defined_table_idx);
                    }
                    defined_table_idx += 1;
                }
            }
            Payload::ExportSection(reader) => {
                for exp in reader {
                    let exp = exp?;
                    existing_export_names.insert(exp.name.to_string());
                    if exp.kind == ExternalKind::Table {
                        table_exports.push((exp.name.to_string(), exp.index));
                    }
                }
            }
            Payload::ModuleSection { .. }
            | Payload::ComponentSection { .. }
            | Payload::ComponentInstanceSection(_)
            | Payload::ComponentExportSection(_)
            | Payload::ComponentImportSection(_)
            | Payload::ComponentAliasSection(_)
            | Payload::ComponentTypeSection(_)
            | Payload::ComponentStartSection { .. }
            | Payload::ComponentCanonicalSection(_)
            | Payload::CoreTypeSection(_)
            | Payload::InstanceSection(_) => {
                return Err(InjectError::NotACoreModule);
            }
            _ => {}
        }
    }

    // Partition table exports by element kind.
    let mut funcref_table_targets: Vec<TableTarget> = Vec::new();
    let mut externref_table_targets: Vec<TableTarget> = Vec::new();
    for (export_name, table_idx) in table_exports {
        if funcref_table_indices.contains(&table_idx) {
            funcref_table_targets.push(TableTarget {
                export_name,
                table_idx,
            });
        } else if externref_table_indices.contains(&table_idx) {
            externref_table_targets.push(TableTarget {
                export_name,
                table_idx,
            });
        }
    }

    Ok(ScanResult {
        imported_funcs,
        defined_funcs,
        types,
        funcref_table_targets,
        externref_table_targets,
        existing_export_names,
    })
}

fn convert_valtype(v: &wasmparser::ValType) -> Result<ValType, InjectError> {
    use wasmparser::ValType as PV;
    Ok(match v {
        PV::I32 => ValType::I32,
        PV::I64 => ValType::I64,
        PV::F32 => ValType::F32,
        PV::F64 => ValType::F64,
        PV::V128 => ValType::V128,
        PV::Ref(rt) => {
            if *rt == wasmparser::RefType::FUNCREF {
                ValType::Ref(RefType::FUNCREF)
            } else if *rt == wasmparser::RefType::EXTERNREF {
                ValType::Ref(RefType::EXTERNREF)
            } else {
                return Err(InjectError::Parse(format!(
                    "unsupported ref type in module type section: {rt:?}"
                )));
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Pass 2 — rewrite
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum ProxyKind {
    /// `_table_grow_` — null-init (i32 sentinel -1) or non-null via
    /// same-table reprojection wrapped in a runtime branch.
    Grow,
    /// `_table_set_funcref_` — same shape as Grow's null-init arm.
    SetFuncref,
    /// `_table_grow_at_` — new-init sourced from `table.get $t
    /// src_slot`; no null path.  Callers that already have a
    /// FuncHandle originating from `table_get(t, src_slot)` pass
    /// src_slot directly.
    GrowAt,
    /// `_table_set_at_` — write `src_slot`'s funcref into
    /// `dst_slot`, same-table reprojection.
    SetAt,
    /// `_table_grow_externref_` — grow the externref table
    /// initializing new slots with `ref.null extern`.  Null-init
    /// only; non-null externref-init would require host-side value
    /// marshaling of `Value::ExternRef(Some(u64))` into
    /// `wasm_runtime_call_wasm`'s argv, which is not wired today.
    /// Signature `(delta: i32) -> i32`.
    GrowExternref,
    /// `_table_set_externref_` — write `ref.null extern` into
    /// `dst_slot`.  Same null-only limitation.
    /// Signature `(dst_slot: i32) -> ()`.
    SetExternref,
    /// `_table_grow_externref_val_` — grow initializing new slots
    /// with the host-supplied externref value.
    /// Signature `(delta: i32, init: externref) -> i32`.
    GrowExternrefVal,
    /// `_table_set_externref_val_` — write the host-supplied
    /// externref into `dst_slot`.
    /// Signature `(dst_slot: i32, val: externref) -> ()`.
    SetExternrefVal,
}

#[derive(Debug)]
struct ProxyFunc {
    name: String,
    type_idx: u32,
    func_idx: u32,
    kind: ProxyKind,
    table_idx: u32,
}

fn grow_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    }
}

fn set_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![],
    }
}

/// Single-i32-param + i32-result — externref grow (delta -> prev).
fn grow_externref_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32],
        results: vec![ValType::I32],
    }
}

/// Single-i32-param — externref set (dst -> ()).
fn set_externref_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32],
        results: vec![],
    }
}

/// `(delta: i32, init: externref) -> i32` — non-null externref grow.
fn grow_externref_val_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::Ref(RefType::EXTERNREF)],
        results: vec![ValType::I32],
    }
}

/// `(dst: i32, val: externref) -> ()` — non-null externref set.
fn set_externref_val_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::Ref(RefType::EXTERNREF)],
        results: vec![],
    }
}

fn rewrite(bytes: &[u8], scan: &ScanResult, proxies: &[ProxyFunc]) -> Result<Vec<u8>, InjectError> {
    // Grow-family proxies (both `_grow` and `_grow_at_`) share the
    // `(i32, i32) -> i32` signature; set-family share `(i32, i32) -> ()`.
    // Externref proxies use the single-i32 signatures.  Reuse
    // existing type-section entries when compatible, else append.
    let mut extended_types = scan.types.clone();
    let grow_type_idx = find_or_append(&mut extended_types, grow_sig());
    let set_type_idx = find_or_append(&mut extended_types, set_sig());
    let grow_externref_type_idx = find_or_append(&mut extended_types, grow_externref_sig());
    let set_externref_type_idx = find_or_append(&mut extended_types, set_externref_sig());
    let grow_externref_val_type_idx = find_or_append(&mut extended_types, grow_externref_val_sig());
    let set_externref_val_type_idx = find_or_append(&mut extended_types, set_externref_val_sig());
    let type_for = |kind: ProxyKind| match kind {
        ProxyKind::Grow | ProxyKind::GrowAt => grow_type_idx,
        ProxyKind::SetFuncref | ProxyKind::SetAt => set_type_idx,
        ProxyKind::GrowExternref => grow_externref_type_idx,
        ProxyKind::SetExternref => set_externref_type_idx,
        ProxyKind::GrowExternrefVal => grow_externref_val_type_idx,
        ProxyKind::SetExternrefVal => set_externref_val_type_idx,
    };

    let proxies: Vec<ProxyFunc> = proxies
        .iter()
        .map(|p| ProxyFunc {
            name: p.name.clone(),
            type_idx: type_for(p.kind),
            func_idx: p.func_idx,
            kind: p.kind,
            table_idx: p.table_idx,
        })
        .collect();

    // Pass 2a: consume every payload into per-section state so we can
    // emit in canonical order regardless of whether the original had
    // every section.  Zero-function modules that grow proxies still
    // need Function + Code sections synthesized even though the
    // original never had those payloads.
    let mut import_range: Option<std::ops::Range<usize>> = None;
    let mut original_func_type_indices: Vec<u32> = Vec::new();
    let mut table_range: Option<std::ops::Range<usize>> = None;
    let mut memory_range: Option<std::ops::Range<usize>> = None;
    let mut global_range: Option<std::ops::Range<usize>> = None;
    let mut original_exports: Vec<(String, ExportKind, u32)> = Vec::new();
    let mut start_func: Option<u32> = None;
    let mut element_range: Option<std::ops::Range<usize>> = None;
    let mut data_count: Option<u32> = None;
    let mut original_code_ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut data_range: Option<std::ops::Range<usize>> = None;
    let mut custom_sections: Vec<(String, Vec<u8>)> = Vec::new();
    let mut unknown_sections: Vec<(u8, Vec<u8>)> = Vec::new();

    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { .. } | Payload::End(_) | Payload::TypeSection(_) => {}
            Payload::ImportSection(reader) => import_range = Some(reader.range()),
            Payload::FunctionSection(reader) => {
                for f in reader {
                    original_func_type_indices.push(f?);
                }
            }
            Payload::TableSection(reader) => table_range = Some(reader.range()),
            Payload::MemorySection(reader) => memory_range = Some(reader.range()),
            Payload::GlobalSection(reader) => global_range = Some(reader.range()),
            Payload::ExportSection(reader) => {
                for exp in reader {
                    let exp = exp?;
                    original_exports.push((exp.name.to_string(), export_kind(exp.kind), exp.index));
                }
            }
            Payload::StartSection { func, .. } => start_func = Some(func),
            Payload::ElementSection(reader) => element_range = Some(reader.range()),
            Payload::DataCountSection { count, .. } => data_count = Some(count),
            Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(entry) => original_code_ranges.push(entry.range()),
            Payload::DataSection(reader) => data_range = Some(reader.range()),
            Payload::CustomSection(reader) => {
                custom_sections.push((reader.name().to_string(), reader.data().to_vec()));
            }
            Payload::UnknownSection { id, contents, .. } => {
                unknown_sections.push((id, contents.to_vec()));
            }
            _ => {}
        }
    }

    // Pass 2b: emit in canonical WASM section order.  Sections
    // present in the original are re-emitted from their raw range
    // (verbatim); the four we extend are decoded + rewritten;
    // synthesized Function + Code sections are emitted when the
    // original had none but proxies need them.
    let mut module = Module::new();

    // Type section (always emit if we have any types, including
    // proxy-added ones).
    if !extended_types.is_empty() {
        let mut section = TypeSection::new();
        emit_types(&mut section, &extended_types);
        module.section(&section);
    }
    // Import section (verbatim).
    if let Some(range) = import_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Import as u8,
            data: &bytes[range.start..range.end],
        });
    }
    // Function section — original + proxy entries.  Emit even if the
    // original had none, as long as we have proxies.
    if !original_func_type_indices.is_empty() || !proxies.is_empty() {
        let mut section = FunctionSection::new();
        for &t in &original_func_type_indices {
            section.function(t);
        }
        for p in &proxies {
            section.function(p.type_idx);
        }
        module.section(&section);
    }
    // Table / Memory / Global (verbatim).
    if let Some(range) = table_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Table as u8,
            data: &bytes[range.start..range.end],
        });
    }
    if let Some(range) = memory_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Memory as u8,
            data: &bytes[range.start..range.end],
        });
    }
    if let Some(range) = global_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Global as u8,
            data: &bytes[range.start..range.end],
        });
    }
    // Export section — original + proxy entries.
    if !original_exports.is_empty() || !proxies.is_empty() {
        let mut section = ExportSection::new();
        for (name, kind, idx) in &original_exports {
            section.export(name, *kind, *idx);
        }
        for p in &proxies {
            section.export(&p.name, ExportKind::Func, p.func_idx);
        }
        module.section(&section);
    }
    // Start (verbatim).
    if let Some(func) = start_func {
        module.section(&wasm_encoder::StartSection {
            function_index: func,
        });
    }
    // Element (verbatim).
    if let Some(range) = element_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Element as u8,
            data: &bytes[range.start..range.end],
        });
    }
    // DataCount (verbatim, but transparent).
    if let Some(count) = data_count {
        module.section(&wasm_encoder::DataCountSection { count });
    }
    // Code section — original bodies + proxy bodies.  Emit if either
    // list is non-empty; the Function-section emit above dictates
    // when we need at least the proxy half.
    if !original_code_ranges.is_empty() || !proxies.is_empty() {
        let mut code = CodeSection::new();
        for range in &original_code_ranges {
            code.raw(&bytes[range.start..range.end]);
        }
        for p in &proxies {
            code.function(&build_proxy_body(p));
        }
        module.section(&code);
    }
    // Data (verbatim).
    if let Some(range) = data_range {
        module.section(&RawSection {
            id: wasm_encoder::SectionId::Data as u8,
            data: &bytes[range.start..range.end],
        });
    }
    // Custom sections (interspersed anywhere in the original; we
    // group them at the tail since order among customs doesn't
    // matter for correctness).
    for (name, data) in &custom_sections {
        module.section(&wasm_encoder::CustomSection {
            name: name.as_str().into(),
            data: data.as_slice().into(),
        });
    }
    for (id, data) in &unknown_sections {
        module.section(&RawSection {
            id: *id,
            data: data.as_slice(),
        });
    }

    Ok(module.finish())
}

fn find_or_append(types: &mut Vec<FuncSig>, sig: FuncSig) -> u32 {
    if let Some(idx) = types.iter().position(|s| s == &sig) {
        return idx as u32;
    }
    let idx = types.len() as u32;
    types.push(sig);
    idx
}

fn emit_types(section: &mut TypeSection, types: &[FuncSig]) {
    for sig in types {
        section
            .ty()
            .function(sig.params.iter().copied(), sig.results.iter().copied());
    }
}

fn export_kind(k: ExternalKind) -> ExportKind {
    match k {
        ExternalKind::Func | ExternalKind::FuncExact => ExportKind::Func,
        ExternalKind::Table => ExportKind::Table,
        ExternalKind::Memory => ExportKind::Memory,
        ExternalKind::Global => ExportKind::Global,
        ExternalKind::Tag => ExportKind::Tag,
    }
}

fn build_proxy_body(p: &ProxyFunc) -> Function {
    match p.kind {
        ProxyKind::Grow | ProxyKind::SetFuncref => build_null_or_table_get_body(p),
        ProxyKind::GrowAt | ProxyKind::SetAt => build_same_table_get_body(p),
        ProxyKind::GrowExternref | ProxyKind::SetExternref => build_externref_null_body(p),
        ProxyKind::GrowExternrefVal | ProxyKind::SetExternrefVal => build_externref_val_body(p),
    }
}

/// Body shared by `_grow` and `_set_funcref` proxies:
///
/// ```wat
/// local.get 1 i32.const -1 i32.eq
/// if     (then ref.null func local.set $ref)
///        (else local.get 1 table.get $t local.set $ref)
/// <op>
/// ```
fn build_null_or_table_get_body(p: &ProxyFunc) -> Function {
    let locals = vec![(1u32, ValType::Ref(RefType::FUNCREF))];
    let mut f = Function::new(locals);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(NULL_FUNCREF_SENTINEL));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::RefNull(wasm_encoder::HeapType::FUNC));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::TableGet(p.table_idx));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::End);

    match p.kind {
        ProxyKind::Grow => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::TableGrow(p.table_idx));
        }
        ProxyKind::SetFuncref => {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::TableSet(p.table_idx));
        }
        _ => unreachable!("build_null_or_table_get_body only handles Grow / SetFuncref"),
    }

    f.instruction(&Instruction::End);
    f
}

/// Body shared by `_grow_at_` and `_set_at_` proxies:
///
/// ```wat
/// ;; _grow_at_:
/// local.get 1 table.get $t   ;; ref sourced from src_slot
/// local.get 0                ;; delta
/// table.grow $t
///
/// ;; _set_at_:
/// local.get 0                ;; dst_slot
/// local.get 1 table.get $t   ;; ref sourced from src_slot
/// table.set $t
/// ```
///
/// No null path — the caller wouldn't have reached this proxy
/// without a valid same-table source slot.  If the caller wants
/// null, they use `_grow` / `_set_funcref` with the `-1` sentinel.
fn build_same_table_get_body(p: &ProxyFunc) -> Function {
    let mut f = Function::new(vec![]);

    match p.kind {
        ProxyKind::GrowAt => {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::TableGet(p.table_idx));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::TableGrow(p.table_idx));
        }
        ProxyKind::SetAt => {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::TableGet(p.table_idx));
            f.instruction(&Instruction::TableSet(p.table_idx));
        }
        _ => unreachable!("build_same_table_get_body only handles GrowAt / SetAt"),
    }

    f.instruction(&Instruction::End);
    f
}

/// Body shared by `_grow_externref_` and `_set_externref_`
/// proxies:
///
/// ```wat
/// ;; _grow_externref_:
/// ref.null extern
/// local.get 0        ;; delta
/// table.grow $t
///
/// ;; _set_externref_:
/// local.get 0        ;; dst_slot
/// ref.null extern
/// table.set $t
/// ```
///
/// No non-null path — passing a specific externref value would
/// need host-side value marshaling through `wasm_runtime_call_wasm`,
/// which isn't wired today.
fn build_externref_null_body(p: &ProxyFunc) -> Function {
    let mut f = Function::new(vec![]);

    match p.kind {
        ProxyKind::GrowExternref => {
            f.instruction(&Instruction::RefNull(wasm_encoder::HeapType::EXTERN));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::TableGrow(p.table_idx));
        }
        ProxyKind::SetExternref => {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::RefNull(wasm_encoder::HeapType::EXTERN));
            f.instruction(&Instruction::TableSet(p.table_idx));
        }
        _ => unreachable!("build_externref_null_body only handles GrowExternref / SetExternref"),
    }

    f.instruction(&Instruction::End);
    f
}

/// Body shared by `_grow_externref_val_` and `_set_externref_val_`
/// proxies:
///
/// ```wat
/// ;; _grow_externref_val_:
/// local.get 1        ;; externref init (passed by host)
/// local.get 0        ;; delta
/// table.grow $t
///
/// ;; _set_externref_val_:
/// local.get 0        ;; dst_slot
/// local.get 1        ;; externref value (passed by host)
/// table.set $t
/// ```
///
/// Host-side `HostEngine::call` marshals `Value::ExternRef(Some(u64))`
/// via `wasm_externref_obj2ref` before pushing onto argv, so the
/// externref arg reaching the proxy is a WAMR-managed index the
/// interpreter can dereference safely.
fn build_externref_val_body(p: &ProxyFunc) -> Function {
    let mut f = Function::new(vec![]);

    match p.kind {
        ProxyKind::GrowExternrefVal => {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::TableGrow(p.table_idx));
        }
        ProxyKind::SetExternrefVal => {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::TableSet(p.table_idx));
        }
        _ => {
            unreachable!("build_externref_val_body only handles GrowExternrefVal / SetExternrefVal")
        }
    }

    f.instruction(&Instruction::End);
    f
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn wat_to_wasm(wat: &[u8]) -> Vec<u8> {
        wat::parse_bytes(wat).unwrap().into_owned()
    }

    #[test]
    fn no_exported_tables_is_a_verbatim_roundtrip_shape() {
        let bytes = wat_to_wasm(
            br#"(module
              (func (export "answer") (result i32) i32.const 42))"#,
        );
        let out = inject_wamr_proxies(&bytes).expect("inject");
        wasmparser::Validator::new()
            .validate_all(&out)
            .expect("validate");
    }

    #[test]
    fn injects_proxies_for_a_funcref_table_export() {
        let bytes = wat_to_wasm(
            br#"(module
              (func $answer (result i32) i32.const 42)
              (table (export "t") 1 funcref)
              (elem (i32.const 0) $answer))"#,
        );
        let out = inject_wamr_proxies(&bytes).expect("inject");
        wasmparser::Validator::new()
            .validate_all(&out)
            .expect("validate");

        // All four ADR-016 proxies (grow, set, grow_at, set_at) should
        // land — grow_at + set_at added post-a77088c for non-null
        // FuncRef init reprojection.
        let expected = [
            "__wasmcm_proxy__table_grow__t",
            "__wasmcm_proxy__table_set_funcref__t",
            "__wasmcm_proxy__table_grow_at__t",
            "__wasmcm_proxy__table_set_at__t",
        ];
        let mut found: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for payload in Parser::new(0).parse_all(&out) {
            if let Payload::ExportSection(reader) = payload.unwrap() {
                for exp in reader {
                    let exp = exp.unwrap();
                    if let Some(name) = expected.iter().find(|n| **n == exp.name) {
                        assert_eq!(exp.kind, ExternalKind::Func);
                        found.insert(name);
                    }
                }
            }
        }
        for name in expected {
            assert!(
                found.contains(name),
                "proxy export {name} missing from rewritten module"
            );
        }
    }

    #[test]
    fn refuses_export_name_collision() {
        let bytes = wat_to_wasm(
            br#"(module
              (func $noop)
              (table (export "t") 1 funcref)
              (export "__wasmcm_proxy__table_grow__t" (func $noop)))"#,
        );
        match inject_wamr_proxies(&bytes) {
            Err(InjectError::ExportCollision(name)) => {
                assert!(name.contains("__wasmcm_proxy__table_grow__t"));
            }
            other => panic!("expected ExportCollision, got {other:?}"),
        }
    }

    #[test]
    fn injects_externref_proxies_for_an_externref_table_export() {
        let bytes = wat_to_wasm(
            br#"(module
              (table (export "t") 1 externref))"#,
        );
        let out = inject_wamr_proxies(&bytes).expect("inject");
        wasmparser::Validator::new()
            .validate_all(&out)
            .expect("validate");
        // Externref tables get four proxies: null-init pair
        // (grow_externref, set_externref) + val pair
        // (grow_externref_val, set_externref_val).  Funcref
        // proxies (grow / set / grow_at / set_at) must NOT appear.
        let expected = [
            "__wasmcm_proxy__table_grow_externref__t",
            "__wasmcm_proxy__table_set_externref__t",
            "__wasmcm_proxy__table_grow_externref_val__t",
            "__wasmcm_proxy__table_set_externref_val__t",
        ];
        let unexpected = [
            "__wasmcm_proxy__table_grow__t",
            "__wasmcm_proxy__table_set_funcref__t",
            "__wasmcm_proxy__table_grow_at__t",
            "__wasmcm_proxy__table_set_at__t",
        ];
        let mut found: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for payload in Parser::new(0).parse_all(&out) {
            if let Payload::ExportSection(reader) = payload.unwrap() {
                for exp in reader {
                    let exp = exp.unwrap();
                    if let Some(n) = expected.iter().find(|n| **n == exp.name) {
                        found.insert(n);
                    }
                    if unexpected.contains(&exp.name) {
                        panic!("funcref proxy leaked onto externref table: {}", exp.name);
                    }
                }
            }
        }
        for name in expected {
            assert!(
                found.contains(name),
                "externref proxy export {name} missing from rewritten module"
            );
        }
    }
}
