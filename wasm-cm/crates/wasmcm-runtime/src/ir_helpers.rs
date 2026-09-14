//! wasmparser bridging + IR fingerprinting helpers.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains:
//!   - `parse_core_module_imports` — walk a core-wasm module's imports
//!     via wasmparser, mapping each to a runtime-guest `ExternImport`
//!   - `extern_from_wasmparser_import` — convert a single wasmparser
//!     import row to the runtime's `ExternType`
//!   - `detect_wasi_reactor_start_shim` — heuristic detector for
//!     wasm-component-ld's `wasi:cli/reactor.start` reactor shim
//!   - `core_valtype_from_wasmparser` — leaf ValType bridge
//!   - `extern_binding_from_source` — resolve a core-instance export
//!     name to a concrete `ExternBinding`
//!   - `fingerprint_func_type` / `fingerprint_val_type` /
//!     `fingerprint_def_val` — structural fingerprint constructors
//!     for the `Runtime::adapter_cache` key
//!   - `gen_error_reason` — fold a `wasmcm_adapter_gen::GenError`
//!     into a short static reason string for
//!     `GeneratedAdapter::Deferred`

use alloc::string::ToString;
use alloc::vec::Vec;

use wasmcm_adapter_gen::GenError;
use wasmcm_host_api::{ExternBinding, ImportKey};
use wasmcm_ir::{Component, DefValType, FuncType, PrimValType, TypeDef, ValType};

use crate::{
    resolve_type_def, DefValFingerprint, FuncTypeFingerprint, RuntimeCoreInstance, RuntimeError,
};

pub(crate) fn parse_core_module_imports(
    bytes: &[u8],
) -> Result<Vec<(ImportKey, wasmcm_host_api::ExternalType)>, RuntimeError> {
    use wasmparser::{CompositeInnerType, Parser, Payload};

    let mut func_types: Vec<wasmcm_host_api::FuncType> = Vec::new();
    let mut imports: Vec<(ImportKey, wasmcm_host_api::ExternalType)> = Vec::new();

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| {
            RuntimeError::Unsupported(alloc::format!(
                "core-module import walk: parser payload error: {e}"
            ))
        })?;
        match payload {
            Payload::TypeSection(reader) => {
                for rec_group in reader {
                    let rg = rec_group.map_err(|e| {
                        RuntimeError::Unsupported(alloc::format!(
                            "core-module import walk: type-section rec-group error: {e}"
                        ))
                    })?;
                    for sub in rg.types() {
                        // Only func subtypes contribute a signature we
                        // can round-trip; GC subtypes (array/struct)
                        // occupy a type index but never back a core-
                        // level import at this milestone. Push an empty
                        // placeholder so type-index -> func-type
                        // lookups stay positional.
                        if let CompositeInnerType::Func(ft) = &sub.composite_type.inner {
                            let params: Vec<wasmcm_host_api::ValType> = ft
                                .params()
                                .iter()
                                .copied()
                                .map(core_valtype_from_wasmparser)
                                .collect();
                            let results: Vec<wasmcm_host_api::ValType> = ft
                                .results()
                                .iter()
                                .copied()
                                .map(core_valtype_from_wasmparser)
                                .collect();
                            func_types.push(wasmcm_host_api::FuncType { params, results });
                        } else {
                            func_types.push(wasmcm_host_api::FuncType {
                                params: Vec::new(),
                                results: Vec::new(),
                            });
                        }
                    }
                }
            }
            Payload::ImportSection(reader) => {
                for group in reader {
                    let group = group.map_err(|e| {
                        RuntimeError::Unsupported(alloc::format!(
                            "core-module import walk: import-section group error: {e}"
                        ))
                    })?;
                    match group {
                        wasmparser::Imports::Single(_, imp) => {
                            if let Some((key, ext)) = extern_from_wasmparser_import(
                                imp.module,
                                imp.name,
                                imp.ty,
                                &func_types,
                            ) {
                                imports.push((key, ext));
                            }
                        }
                        wasmparser::Imports::Compact1 { module, items } => {
                            for item in items {
                                let item = item.map_err(|e| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-module import walk: compact1 item error: {e}"
                                    ))
                                })?;
                                if let Some((key, ext)) = extern_from_wasmparser_import(
                                    module,
                                    item.name,
                                    item.ty,
                                    &func_types,
                                ) {
                                    imports.push((key, ext));
                                }
                            }
                        }
                        wasmparser::Imports::Compact2 { module, ty, names } => {
                            for name in names {
                                let name = name.map_err(|e| {
                                    RuntimeError::Unsupported(alloc::format!(
                                        "core-module import walk: compact2 name error: {e}"
                                    ))
                                })?;
                                if let Some((key, ext)) =
                                    extern_from_wasmparser_import(module, name, ty, &func_types)
                                {
                                    imports.push((key, ext));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(imports)
}

/// Shared translation from a single wasmparser core-import (module,
/// name, type) triple to the host-api's [`ImportKey`] + [`ExternalType`]
/// pair the rest of `parse_core_module_imports` accumulates. Kept as
/// a free function so the three `Imports` shape arms (Single /
/// Compact1 / Compact2) reuse one path.
pub(crate) fn extern_from_wasmparser_import(
    module: &str,
    name: &str,
    ty: wasmparser::TypeRef,
    func_types: &[wasmcm_host_api::FuncType],
) -> Option<(ImportKey, wasmcm_host_api::ExternalType)> {
    let key = ImportKey {
        module: module.to_string(),
        name: name.to_string(),
    };
    let ext = match ty {
        wasmparser::TypeRef::Func(idx) | wasmparser::TypeRef::FuncExact(idx) => {
            let ft = func_types
                .get(idx as usize)
                .cloned()
                .unwrap_or(wasmcm_host_api::FuncType {
                    params: Vec::new(),
                    results: Vec::new(),
                });
            wasmcm_host_api::ExternalType::Func(ft)
        }
        wasmparser::TypeRef::Memory(mt) => {
            wasmcm_host_api::ExternalType::Memory(wasmcm_host_api::MemoryType {
                min_pages: mt.initial,
                max_pages: mt.maximum,
                shared: mt.shared,
                is64: mt.memory64,
            })
        }
        wasmparser::TypeRef::Table(tt) => {
            wasmcm_host_api::ExternalType::Table(wasmcm_host_api::TableType {
                element: core_valtype_from_wasmparser(wasmparser::ValType::Ref(tt.element_type)),
                #[allow(clippy::cast_possible_truncation)]
                min: tt.initial as u32,
                #[allow(clippy::cast_possible_truncation)]
                max: tt.maximum.map(|m| m as u32),
            })
        }
        wasmparser::TypeRef::Global(gt) => {
            wasmcm_host_api::ExternalType::Global(wasmcm_host_api::GlobalType {
                content: core_valtype_from_wasmparser(gt.content_type),
                mutable: gt.mutable,
            })
        }
        // Tag imports are not wired by the runtime today — silently
        // drop rather than surface a hard error (matches the guest-
        // side decoder's arm-skip posture).
        wasmparser::TypeRef::Tag(_) => return None,
    };
    Some((key, ext))
}

/// Recognise the `wasm-component-ld` reactor start-shim pattern in a
/// core-module's raw bytes.
///
/// wasm-component-ld emits a fourth core module inside every reactor
/// component whose sole purpose is to fire `_initialize` on the main
/// workload via the wasm `(start)` section:
///
/// ```wasm
/// (core module $start-shim-module
///   (type (func))
///   (import "" "" (func 0 (type 0)))
///   (start 0)
/// )
/// ```
///
/// Under `WebAssembly.instantiate` the start section runs eagerly
/// inside the instantiate call — but that call has no
/// `WebAssembly.promising` frame surrounding it under JSPI, so any
/// Suspending WASI import the start function transitively reaches
/// (e.g. a C++ ctor calling `getenv`) traps mid-way with "trying to
/// suspend without a promising frame". The `_initialize` guard flag
/// gets set (partial success) but `__wasm_call_ctors` never
/// completes, leaving `static const T FOO = f();` globals at BSS
/// zero. See `docs/reactor-init.md` for the full trace.
///
/// The workaround: skip this shim's instantiation entirely, resolve
/// its start-target import to a `FuncHandle`, and invoke that
/// handle via `HostEngine::call` after the whole instantiate
/// pipeline settles. `HostEngine::call` on the WIT-native lane
/// routes through the host's Promising-wrapped export invocation
/// path, so Suspending WASI imports have a boundary to yield to.
///
/// Returns `Some(start_func_import_idx)` if the module is exactly
/// the shim shape: one import (any name — we don't lock in the
/// convention that it's `("" "")`, since a future toolchain rev
/// might pick something else), zero exports, one start section
/// pointing at that import. Legitimate workloads with start
/// sections don't match this shape (they have real exports).
pub(crate) fn detect_wasi_reactor_start_shim(bytes: &[u8]) -> Option<u32> {
    use wasmparser::{Parser, Payload};

    let mut n_func_imports: u32 = 0;
    let mut n_non_func_imports: u32 = 0;
    let mut n_exports: u32 = 0;
    let mut start_func: Option<u32> = None;

    // wasmparser's ImportSectionReader yields `Imports` (an enum with
    // Single/Compact1/Compact2 shapes for the various wasm binary
    // encodings). Rather than duplicate that dispatch, walk each
    // sub-form and count what kind of import it is.
    let mut count_import_kind = |ty: wasmparser::TypeRef| match ty {
        wasmparser::TypeRef::Func(_) => n_func_imports += 1,
        _ => n_non_func_imports += 1,
    };

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.ok()?;
        match payload {
            Payload::ImportSection(reader) => {
                for group in reader {
                    let group = group.ok()?;
                    match group {
                        wasmparser::Imports::Single(_, imp) => {
                            count_import_kind(imp.ty);
                        }
                        wasmparser::Imports::Compact1 { items, .. } => {
                            for item in items {
                                let item = item.ok()?;
                                count_import_kind(item.ty);
                            }
                        }
                        wasmparser::Imports::Compact2 { ty, names, .. } => {
                            // All entries under Compact2 share the
                            // same TypeRef; multiply by the name count.
                            let mut n_names: u32 = 0;
                            for _ in names {
                                n_names += 1;
                            }
                            for _ in 0..n_names {
                                count_import_kind(ty);
                            }
                        }
                    }
                }
            }
            Payload::ExportSection(reader) => {
                for _ in reader {
                    n_exports += 1;
                }
            }
            Payload::StartSection { func, .. } => {
                start_func = Some(func);
            }
            _ => { /* skip other sections */ }
        }
    }

    // All conditions must hold:
    //   - the module has a start section
    //   - there is exactly one import and it's a func
    //   - the module has NO exports (legitimate workloads that use
    //     wasm-start for their own init still export things; the
    //     shim is a pure driver with nothing to offer)
    //   - the start function IS the imported one (index 0)
    if let Some(fn_idx) = start_func {
        if n_func_imports == 1 && n_non_func_imports == 0 && n_exports == 0 && fn_idx == 0 {
            return Some(fn_idx);
        }
    }
    None
}

/// Translate a `wasmparser::ValType` into the host-api's
/// [`wasmcm_host_api::ValType`] discriminator, mirroring
/// `wasmcm_parser::types::translate_core_valtype`. Non-scalar
/// reference types collapse to the coarse FuncRef/ExternRef
/// distinction — good enough because
/// [`extern_binding_from_source`] never inspects the inner type
/// beyond the outer variant tag.
pub(crate) fn core_valtype_from_wasmparser(v: wasmparser::ValType) -> wasmcm_host_api::ValType {
    use wasmparser::ValType as WpVal;
    match v {
        WpVal::I32 => wasmcm_host_api::ValType::I32,
        WpVal::I64 => wasmcm_host_api::ValType::I64,
        WpVal::F32 => wasmcm_host_api::ValType::F32,
        WpVal::F64 => wasmcm_host_api::ValType::F64,
        WpVal::V128 => wasmcm_host_api::ValType::V128,
        WpVal::Ref(r) => {
            if r.is_func_ref() {
                wasmcm_host_api::ValType::FuncRef
            } else {
                wasmcm_host_api::ValType::ExternRef
            }
        }
    }
}

/// Build an [`ExternBinding`] for one core-module import satisfied by
/// looking up `name` on the arg-supplied source core-instance. Used by
/// the `CoreInstance::Instantiate` arm to satisfy the target module's
/// imports (both engine- and inline-instance sources are supported).
///
/// The `expected_ty` is the extern-type the target module declared;
/// we only refuse when the source doesn't have the named item — the
/// engine's own `instantiate` re-typechecks the produced binding, so
/// the second cross-check would be redundant here.
pub(crate) fn extern_binding_from_source(
    src: &RuntimeCoreInstance,
    name: &str,
    expected_ty: &wasmcm_host_api::ExternalType,
    key: &ImportKey,
) -> Result<ExternBinding, RuntimeError> {
    match expected_ty {
        wasmcm_host_api::ExternalType::Func(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .funcs
                .get(name)
                .copied()
                .map(ExternBinding::CoreFunc)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no matching func export \
                         '{name}' on the source inline core-instance",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance — resolving the export on the fly needs a &mut engine which \
                 the arg-binding helper does not carry; wrap the source through an \
                 explicit alias if you hit this",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Memory(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .mems
                .get(name)
                .copied()
                .map(ExternBinding::Memory)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no matching memory export \
                         '{name}' on the source inline core-instance",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a memory import — same limitation as the Func arm",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Table(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .tables
                .get(name)
                .copied()
                .map(ExternBinding::Table)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no table export '{name}'",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a table import",
                m = key.module,
                n = key.name,
            ))),
        },
        wasmcm_host_api::ExternalType::Global(_) => match src {
            RuntimeCoreInstance::Inline(inline) => inline
                .globals
                .get(name)
                .copied()
                .map(ExternBinding::Global)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "instantiate arg for ({m} :: {n}) has no global export '{name}'",
                        m = key.module,
                        n = key.name,
                    ))
                }),
            RuntimeCoreInstance::Engine(_) => Err(RuntimeError::Unsupported(alloc::format!(
                "instantiate arg for ({m} :: {n}) targets an engine-backed core \
                 instance for a global import",
                m = key.module,
                n = key.name,
            ))),
        },
    }
}

/// Build a structural fingerprint of the func type for use as an
/// [`AdapterCacheKey`] component. Resolves every `ValType::Ref` through
/// the component's type space so components that share the same wire
/// shape but differ in type-idx layout hit the same cache row.
///
/// Returns `None` if any nested ref cannot be resolved to a defined
/// value type — caller should treat that as "not eligible for the
/// generated path" and fall back to the interpreter without caching.
pub(crate) fn fingerprint_func_type(
    component: &Component,
    ty: &FuncType,
) -> Option<FuncTypeFingerprint> {
    let mut params = alloc::vec::Vec::with_capacity(ty.params.len());
    for (_, vt) in &ty.params {
        params.push(fingerprint_val_type(component, vt)?);
    }
    let result = match &ty.result {
        None => None,
        Some(vt) => Some(fingerprint_val_type(component, vt)?),
    };
    Some(FuncTypeFingerprint {
        params,
        result,
        is_async: ty.is_async,
    })
}

pub(crate) fn fingerprint_val_type(
    component: &Component,
    vt: &ValType,
) -> Option<DefValFingerprint> {
    match vt {
        ValType::Prim(p) => Some(DefValFingerprint::Prim(prim_tag(*p))),
        ValType::Ref(idx) => match resolve_type_def(component, *idx)? {
            TypeDef::Defined(dvt) => fingerprint_def_val(component, dvt),
            _ => None,
        },
    }
}

pub(crate) fn fingerprint_def_val(
    component: &Component,
    dvt: &DefValType,
) -> Option<DefValFingerprint> {
    match dvt {
        DefValType::Prim(p) => Some(DefValFingerprint::Prim(prim_tag(*p))),
        DefValType::Record(fields) => {
            let mut out = alloc::vec::Vec::with_capacity(fields.len());
            for f in fields {
                out.push(fingerprint_val_type(component, &f.ty)?);
            }
            Some(DefValFingerprint::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut out = alloc::vec::Vec::with_capacity(elements.len());
            for e in elements {
                out.push(fingerprint_val_type(component, e)?);
            }
            Some(DefValFingerprint::Tuple(out))
        }
        DefValType::Flags(labels) => {
            Some(DefValFingerprint::Flags(u32::try_from(labels.len()).ok()?))
        }
        DefValType::Enum(cases) => Some(DefValFingerprint::Enum(u32::try_from(cases.len()).ok()?)),
        DefValType::Variant(cases) => {
            let mut out = alloc::vec::Vec::with_capacity(cases.len());
            for c in cases {
                let payload = match &c.ty {
                    None => None,
                    Some(vt) => Some(fingerprint_val_type(component, vt)?),
                };
                out.push(payload);
            }
            Some(DefValFingerprint::Variant(out))
        }
        DefValType::Option(inner) => Some(DefValFingerprint::Option(alloc::boxed::Box::new(
            fingerprint_val_type(component, inner)?,
        ))),
        DefValType::Result { ok, err } => {
            let ok_fp = match ok {
                None => None,
                Some(vt) => Some(alloc::boxed::Box::new(fingerprint_val_type(component, vt)?)),
            };
            let err_fp = match err {
                None => None,
                Some(vt) => Some(alloc::boxed::Box::new(fingerprint_val_type(component, vt)?)),
            };
            Some(DefValFingerprint::Result {
                ok: ok_fp,
                err: err_fp,
            })
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Some(DefValFingerprint::Handle),
        DefValType::List(_)
        | DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Some(DefValFingerprint::Unsupported),
    }
}

const fn prim_tag(p: PrimValType) -> u8 {
    match p {
        PrimValType::Bool => 0,
        PrimValType::S8 => 1,
        PrimValType::U8 => 2,
        PrimValType::S16 => 3,
        PrimValType::U16 => 4,
        PrimValType::S32 => 5,
        PrimValType::U32 => 6,
        PrimValType::S64 => 7,
        PrimValType::U64 => 8,
        PrimValType::F32 => 9,
        PrimValType::F64 => 10,
        PrimValType::Char => 11,
        PrimValType::String => 12,
        PrimValType::ErrorContext => 13,
    }
}

/// Fold a [`GenError`] into a short static reason string suitable for
/// storing on [`GeneratedAdapter::Deferred`]. Keeping this static
/// avoids threading owned strings through the bind-time hot path.
///
/// The `GenError` enum is `#[non_exhaustive]` so the `_` arm keeps
/// this total across future generator-side additions — the runtime
/// still folds unknown arms into a generic "deferred" reason and
/// falls back to the interpreter cleanly.
pub(crate) fn gen_error_reason(err: &GenError) -> &'static str {
    match err {
        GenError::UnsupportedAggregate { reason }
        | GenError::MemoryModeNotYetImplemented { reason }
        | GenError::UnsupportedFeature { reason } => reason,
        GenError::UnresolvedTypeRef { .. } => "unresolved type ref (component type-space gap)",
        _ => "adapter generator returned an unrecognised error variant",
    }
}
