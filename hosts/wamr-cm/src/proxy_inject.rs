//! ADR-016 proxy injector — rewrites a core wasm module to add
//! `__wasmcm_proxy__table_grow__<name>` and
//! `__wasmcm_proxy__table_set_funcref__<name>` funcs for every
//! exported funcref table.
//!
//! Consumers who cannot edit their guest source call
//! [`inject_wamr_proxies`] on their wasm bytes before
//! [`crate::WamrEngine::compile`].  Guests that already export the
//! proxies (hand-authored, or emitted by a wasmcm-aware guest crate)
//! work with `compile()` directly — the injector is only for
//! after-the-fact rewriting.
//!
//! ## Convention
//!
//! For a guest with `(table (export "t") 1 funcref)` the injector
//! appends two exported funcs to satisfy
//! [`crate::WamrEngine::table_grow`] and
//! [`crate::WamrEngine::table_set`] on the WAMR backend:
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

    // If there are no funcref-typed exported tables to proxy for, still
    // round-trip through wasm-encoder for consistency but skip all the
    // append work.
    if scan.table_targets.is_empty() {
        return rewrite(bytes, &scan, &[]);
    }

    // Collision check against existing export names.
    for target in &scan.table_targets {
        let grow_name = format!("{GROW_PREFIX}{}", target.export_name);
        let set_name = format!("{SET_PREFIX}{}", target.export_name);
        if scan.existing_export_names.contains(&grow_name) {
            return Err(InjectError::ExportCollision(grow_name));
        }
        if scan.existing_export_names.contains(&set_name) {
            return Err(InjectError::ExportCollision(set_name));
        }
    }

    // Build the two proxy function bodies + type/func indices per
    // target table.  Function indices are assigned linearly starting
    // at (imported_funcs + defined_funcs) — same offset every proxy
    // pair uses in append order.
    let mut proxies = Vec::with_capacity(scan.table_targets.len() * 2);
    let mut next_func_idx = scan.imported_funcs + scan.defined_funcs;
    for target in &scan.table_targets {
        proxies.push(ProxyFunc {
            name: format!("{GROW_PREFIX}{}", target.export_name),
            type_idx: 0, // filled in during rewrite when the type-section idx is known
            func_idx: next_func_idx,
            kind: ProxyKind::Grow,
            table_idx: target.table_idx,
        });
        next_func_idx += 1;
        proxies.push(ProxyFunc {
            name: format!("{SET_PREFIX}{}", target.export_name),
            type_idx: 0,
            func_idx: next_func_idx,
            kind: ProxyKind::SetFuncref,
            table_idx: target.table_idx,
        });
        next_func_idx += 1;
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
    /// Every table export whose element type is `funcref` — we skip
    /// externref tables per ADR-016 §6.
    table_targets: Vec<TableTarget>,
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
                        params: ft.params().iter().map(convert_valtype).collect::<Result<_, _>>()?,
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
                            if matches!(
                                t.element_type,
                                wasmparser::RefType::FUNCREF
                            ) {
                                funcref_table_indices.insert(imported_tables);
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

    // Filter table exports down to funcref-only.
    let table_targets: Vec<TableTarget> = table_exports
        .into_iter()
        .filter(|(_, idx)| funcref_table_indices.contains(idx))
        .map(|(export_name, table_idx)| TableTarget {
            export_name,
            table_idx,
        })
        .collect();

    Ok(ScanResult {
        imported_funcs,
        defined_funcs,
        types,
        table_targets,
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
                // GC-heap types would go here — none of our proxy
                // signatures use them, but a module could have them
                // in its existing type section.  Rebuilding a GC ref
                // properly requires more mapping than this injector
                // needs; refuse rather than misencode.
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
    Grow,
    SetFuncref,
}

#[derive(Debug)]
struct ProxyFunc {
    name: String,
    /// Type-section index for this proxy's signature.  Filled in by
    /// [`rewrite`] once the (possibly extended) type section is known.
    type_idx: u32,
    /// Absolute function index this proxy will occupy in the rewritten
    /// module.
    func_idx: u32,
    kind: ProxyKind,
    /// Absolute table index the proxy will operate on.
    table_idx: u32,
}

/// The `(param i32 i32) (result i32)` signature for `_table_grow_`
/// proxies.
fn grow_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    }
}

/// The `(param i32 i32)` signature for `_table_set_funcref_` proxies.
fn set_sig() -> FuncSig {
    FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![],
    }
}

fn rewrite(
    bytes: &[u8],
    scan: &ScanResult,
    proxies: &[ProxyFunc],
) -> Result<Vec<u8>, InjectError> {
    // Resolve type indices for the two proxy signatures (reuse if
    // present, else append).
    let mut extended_types = scan.types.clone();
    let grow_type_idx = find_or_append(&mut extended_types, grow_sig());
    let set_type_idx = find_or_append(&mut extended_types, set_sig());

    // Rewrite the proxies list to bake in the type indices.  Cloning
    // is fine — proxies is small.
    let mut proxies: Vec<ProxyFunc> = proxies
        .iter()
        .map(|p| ProxyFunc {
            type_idx: match p.kind {
                ProxyKind::Grow => grow_type_idx,
                ProxyKind::SetFuncref => set_type_idx,
            },
            ..ProxyFunc {
                name: p.name.clone(),
                type_idx: 0,
                func_idx: p.func_idx,
                kind: p.kind,
                table_idx: p.table_idx,
            }
        })
        .collect();
    // Discard any lingering type_idx = 0 that clone missed.
    for p in &mut proxies {
        p.type_idx = match p.kind {
            ProxyKind::Grow => grow_type_idx,
            ProxyKind::SetFuncref => set_type_idx,
        };
    }

    let mut module = Module::new();
    let mut saw_type_section = false;
    let mut saw_function_section = false;
    let mut saw_export_section = false;
    let mut saw_code_section = false;

    // Walk sections in order; verbatim-copy the ones we don't modify,
    // decode + re-encode + append for Type / Function / Export / Code.
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { .. } | Payload::End(_) => {}
            Payload::TypeSection(reader) => {
                saw_type_section = true;
                let mut section = TypeSection::new();
                emit_types(&mut section, &extended_types);
                let _ = reader; // types were consumed during scan; use `extended_types`
                module.section(&section);
            }
            Payload::ImportSection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Import as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::FunctionSection(reader) => {
                saw_function_section = true;
                let mut section = FunctionSection::new();
                for f in reader {
                    section.function(f?);
                }
                for p in &proxies {
                    section.function(p.type_idx);
                }
                module.section(&section);
            }
            Payload::TableSection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Table as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::MemorySection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Memory as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::GlobalSection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Global as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::ExportSection(reader) => {
                saw_export_section = true;
                let mut section = ExportSection::new();
                for exp in reader {
                    let exp = exp?;
                    section.export(exp.name, export_kind(exp.kind), exp.index);
                }
                for p in &proxies {
                    section.export(&p.name, ExportKind::Func, p.func_idx);
                }
                module.section(&section);
            }
            Payload::StartSection { func, range } => {
                let _ = (func, range);
                let start = wasm_encoder::StartSection { function_index: func };
                module.section(&start);
            }
            Payload::ElementSection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Element as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::DataCountSection { count, .. } => {
                module.section(&wasm_encoder::DataCountSection { count });
            }
            Payload::CodeSectionStart { count: _, range: _, .. } => {
                // Emit the (possibly-extended) code section as soon as
                // we hit its start — before any subsequent Data /
                // Custom section (wasm section ordering requires Code
                // before Data).  emit_code_section walks the original
                // module a second time to extract per-body ranges, then
                // appends the proxy bodies.
                emit_code_section(&mut module, bytes, &proxies, &scan)?;
                saw_code_section = true;
            }
            Payload::CodeSectionEntry(_) => {
                // Per-entry payloads are consumed by emit_code_section
                // via its own parser walk; ignore them here.
            }
            Payload::DataSection(reader) => {
                let range = reader.range();
                module.section(&RawSection {
                    id: wasm_encoder::SectionId::Data as u8,
                    data: &bytes[range.start..range.end],
                });
            }
            Payload::CustomSection(reader) => {
                let section = wasm_encoder::CustomSection {
                    name: reader.name().into(),
                    data: reader.data().into(),
                };
                module.section(&section);
            }
            Payload::UnknownSection { id, contents, .. } => {
                module.section(&RawSection {
                    id,
                    data: contents,
                });
            }
            _ => {}
        }
    }

    // Edge case: the module had no code section (no defined funcs)
    // but we ARE adding proxies.  Emit the code section here — after
    // all other sections were copied — since there was no
    // CodeSectionStart payload to trigger the mid-loop emit.  Order
    // still holds: our appended code section comes after everything
    // the original module emitted (which, by assumption, contained no
    // Data or later section either).
    if !saw_code_section && !proxies.is_empty() {
        emit_code_section(&mut module, bytes, &proxies, scan)?;
    }

    // These flags are read only for the code-section emit ordering;
    // discard them explicitly to silence dead-store lints.
    let _ = (saw_type_section, saw_function_section, saw_export_section);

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
        // `Func` and `FuncExact` are the same on the export side —
        // FuncExact is a wasmparser distinction for the compact-import
        // encoding of typed function refs; from the export perspective
        // they both project to a plain function.
        ExternalKind::Func | ExternalKind::FuncExact => ExportKind::Func,
        ExternalKind::Table => ExportKind::Table,
        ExternalKind::Memory => ExportKind::Memory,
        ExternalKind::Global => ExportKind::Global,
        ExternalKind::Tag => ExportKind::Tag,
    }
}

/// Emit a code section containing every original function body
/// (extracted verbatim from `bytes`) plus one body per injected
/// proxy.
fn emit_code_section(
    module: &mut Module,
    bytes: &[u8],
    proxies: &[ProxyFunc],
    _scan: &ScanResult,
) -> Result<(), InjectError> {
    let mut code = CodeSection::new();

    // Walk the code section again just to get the per-function body
    // ranges we can copy verbatim.
    for payload in Parser::new(0).parse_all(bytes) {
        if let Payload::CodeSectionEntry(entry) = payload? {
            let range = entry.range();
            code.raw(&bytes[range.start..range.end]);
        }
    }

    // Append the proxy bodies.
    for p in proxies {
        code.function(&build_proxy_body(p));
    }

    module.section(&code);
    Ok(())
}

/// Build the wasm-encoder `Function` for one proxy per the canonical
/// body shape in the module doc comment above.
fn build_proxy_body(p: &ProxyFunc) -> Function {
    // Single local: $ref: funcref (index 2 after the two i32 params).
    let locals = vec![(1u32, ValType::Ref(RefType::FUNCREF))];
    let mut f = Function::new(locals);

    // if (local.get 1 == -1) then ref.null func else table.get $t
    // ->  local.set $ref  (local index 2)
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
            // local.get $ref ; local.get 0 ; table.grow $t
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::TableGrow(p.table_idx));
        }
        ProxyKind::SetFuncref => {
            // local.get 0 ; local.get $ref ; table.set $t
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::TableSet(p.table_idx));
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
        // Parses cleanly as a module.
        wasmparser::Validator::new().validate_all(&out).expect("validate");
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
        wasmparser::Validator::new().validate_all(&out).expect("validate");

        // Walk exports to confirm both proxies landed.
        let mut grow_found = false;
        let mut set_found = false;
        for payload in Parser::new(0).parse_all(&out) {
            if let Payload::ExportSection(reader) = payload.unwrap() {
                for exp in reader {
                    let exp = exp.unwrap();
                    if exp.name == "__wasmcm_proxy__table_grow__t" {
                        assert_eq!(exp.kind, ExternalKind::Func);
                        grow_found = true;
                    }
                    if exp.name == "__wasmcm_proxy__table_set_funcref__t" {
                        assert_eq!(exp.kind, ExternalKind::Func);
                        set_found = true;
                    }
                }
            }
        }
        assert!(grow_found, "grow proxy export missing from rewritten module");
        assert!(set_found, "set proxy export missing from rewritten module");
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
    fn skips_externref_tables() {
        let bytes = wat_to_wasm(
            br#"(module
              (table (export "t") 1 externref))"#,
        );
        let out = inject_wamr_proxies(&bytes).expect("inject");
        wasmparser::Validator::new().validate_all(&out).expect("validate");
        // No proxy exports should be added for an externref table.
        for payload in Parser::new(0).parse_all(&out) {
            if let Payload::ExportSection(reader) = payload.unwrap() {
                for exp in reader {
                    let exp = exp.unwrap();
                    assert!(
                        !exp.name.starts_with("__wasmcm_proxy__"),
                        "unexpected proxy export for externref table: {}",
                        exp.name
                    );
                }
            }
        }
    }
}
