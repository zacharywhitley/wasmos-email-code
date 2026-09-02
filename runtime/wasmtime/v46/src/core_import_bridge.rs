//! ADR-0029 Phase 6.9.d — bridge from a wasmos
//! [`wasmos_runtime_api::CoreImports`] composite into a consumer's
//! own `wasmtime::Linker<S>` for CORE-WASM modules — v46 port.
//!
//! Shape-identical to `wasmos-runtime-wasmtime-v48`'s
//! `core_import_bridge`. See that crate's module docstring for the
//! full "why this exists" narrative + dispatch precedence rules —
//! this port carries the same design verbatim, adapted only where
//! v46-specific concerns need it (there are none today; wasmtime's
//! Linker/Caller/Val/Memory surfaces are identical between 46 and
//! 48 for the API this module touches).
//!
//! Landed 2026-09-02 to unblock any future v46 consumer wanting to
//! register core-wasm imports through wasmos without giving up
//! ownership of its own wasmtime `Linker<S>`.
//!
//! ## Scope + dispatch precedence
//!
//! Two dispatch paths wired, checked in priority order per
//! `(module, name)` — matches the v48 shape:
//!
//! 1. **Typed** ([`CoreImports::iter_typed`]) — installed via
//!    `linker.func_new` (sync), skipping the `Vec<CoreValue>`
//!    boxing and `Pin<Box<Future>>` construction the dynamic path
//!    carries.
//! 2. **Dynamic** ([`CoreImportFn`], async trait-object) — the
//!    original path. Handles the general case where a handler's
//!    arg or return shape isn't in the typed-args scalar+tuple
//!    vocabulary.
//!
//! Static-dispatch ([`CoreImports::iter_static`]) is not wired
//! here yet — no v46 consumer is using it. Add a `_static` pass
//! when needed; the shape is a direct mirror of the dynamic pass
//! with the inner handler invocation swapped, exactly as v48's
//! deferred static pass is described.

use std::sync::Arc;

use wasmos_runtime_api::{CoreImports, CoreValue, RuntimeError, RuntimeResult};
use wasmtime::Linker;

use crate::error::instantiation;

/// Install every registered handler from `imports` into `linker`
/// for the given `module`. `module`'s import list is walked so
/// bridge registrations happen only for imports the module
/// actually names.
///
/// Same escape-hatch status as v46's sync bridges: the `linker`
/// argument is a `wasmtime::Linker<S>` by design — this bridge's
/// job is to wire wasmos handlers into a consumer's own linker
/// pipeline.
pub fn install_core_imports<S: Send + 'static>(
    linker: &mut Linker<S>,
    module: &wasmtime::Module,
    imports: &CoreImports,
) -> RuntimeResult<()> {
    let module_imports: std::collections::HashMap<(String, String), wasmtime::FuncType> = module
        .imports()
        .filter_map(|imp| {
            let ext = imp.ty();
            let ft = ext.func().cloned()?;
            Some(((imp.module().to_string(), imp.name().to_string()), ft))
        })
        .collect();

    // Typed path first — sync dispatch, no Vec<CoreValue> boxing,
    // no future construction. See module docstring's "dispatch
    // precedence" section for the rationale.
    for ((mod_name, fn_name), typed) in imports.iter_typed() {
        let Some(ft) = module_imports.get(&(mod_name.clone(), fn_name.clone())) else {
            continue;
        };
        install_typed_import(linker, mod_name, fn_name, ft.clone(), typed.clone())?;
    }

    for ((mod_name, fn_name), handler) in imports.iter() {
        let Some(ft) = module_imports.get(&(mod_name.clone(), fn_name.clone())) else {
            continue;
        };
        install_dynamic_import(linker, mod_name, fn_name, ft.clone(), Arc::clone(handler))?;
    }
    Ok(())
}

fn install_dynamic_import<S: Send + 'static>(
    linker: &mut Linker<S>,
    mod_name: &str,
    fn_name: &str,
    ft: wasmtime::FuncType,
    handler: Arc<dyn wasmos_runtime_api::CoreImportFn>,
) -> RuntimeResult<()> {
    let mod_name_owned = mod_name.to_string();
    let fn_name_owned = fn_name.to_string();
    linker
        .func_new_async(
            mod_name,
            fn_name,
            ft,
            move |mut caller: wasmtime::Caller<'_, S>,
                  wt_args: &[wasmtime::Val],
                  wt_results: &mut [wasmtime::Val]| {
                let handler = Arc::clone(&handler);
                let mod_name = mod_name_owned.clone();
                let fn_name = fn_name_owned.clone();
                let lifted: Result<Vec<CoreValue>, wasmtime::Error> = wt_args
                    .iter()
                    .map(wasmtime_val_to_core)
                    .collect::<Result<Vec<_>, RuntimeError>>()
                    .map_err(|e| {
                        wasmtime::Error::msg(format!(
                            "core import ({mod_name}, {fn_name}) arg lift: {e}"
                        ))
                    });
                Box::new(async move {
                    let args = lifted?;
                    let mut adapter_ctx =
                        crate::core_import_ctx::WasmtimeCoreImportCtx::new(&mut caller);
                    let mut ctx =
                        wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                    let out = handler.call(&mut ctx, args).await.map_err(|e| {
                        wasmtime::Error::msg(format!(
                            "core import ({mod_name}, {fn_name}) failed: {e}"
                        ))
                    })?;
                    if out.len() != wt_results.len() {
                        return Err(wasmtime::Error::msg(format!(
                            "core import ({mod_name}, {fn_name}) returned {} values, module \
                             expects {}",
                            out.len(),
                            wt_results.len(),
                        )));
                    }
                    for (i, v) in out.iter().enumerate() {
                        wt_results[i] = core_value_to_wasmtime(v);
                    }
                    Ok(())
                })
            },
        )
        .map_err(instantiation)?;
    Ok(())
}

/// Install a typed-dispatch handler. Mirror of v48's typed
/// installer — sync `linker.func_new` composed with async_support
/// on the engine works identically on wasmtime 46 (the fiber
/// boundary applies to both variants).
fn install_typed_import<S: Send + 'static>(
    linker: &mut Linker<S>,
    mod_name: &str,
    fn_name: &str,
    ft: wasmtime::FuncType,
    typed: wasmos_runtime_api::TypedCoreImport,
) -> RuntimeResult<()> {
    let mod_name_owned = mod_name.to_string();
    let fn_name_owned = fn_name.to_string();
    linker
        .func_new(
            mod_name,
            fn_name,
            ft,
            move |mut caller: wasmtime::Caller<'_, S>,
                  wt_args: &[wasmtime::Val],
                  wt_results: &mut [wasmtime::Val]|
                  -> Result<(), wasmtime::Error> {
                let args: Vec<CoreValue> = wt_args
                    .iter()
                    .map(wasmtime_val_to_core)
                    .collect::<Result<Vec<_>, RuntimeError>>()
                    .map_err(|e| {
                        wasmtime::Error::msg(format!(
                            "typed core import ({mod_name_owned}, {fn_name_owned}) arg lift: {e}"
                        ))
                    })?;
                let mut adapter_ctx =
                    crate::core_import_ctx::WasmtimeCoreImportCtx::new(&mut caller);
                let mut ctx =
                    wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                let out = typed.call(&mut ctx, args).map_err(|e| {
                    wasmtime::Error::msg(format!(
                        "typed core import ({mod_name_owned}, {fn_name_owned}) failed: {e}"
                    ))
                })?;
                if out.len() != wt_results.len() {
                    return Err(wasmtime::Error::msg(format!(
                        "typed core import ({mod_name_owned}, {fn_name_owned}) returned {} \
                         values, module expects {}",
                        out.len(),
                        wt_results.len(),
                    )));
                }
                for (i, v) in out.iter().enumerate() {
                    wt_results[i] = core_value_to_wasmtime(v);
                }
                Ok(())
            },
        )
        .map_err(instantiation)?;
    Ok(())
}

// v48 ships these on `instance.rs`; v46 has no `instance` module
// yet (Phase 4 port), so the two-way Val <-> CoreValue converters
// live inline here. Copy-paste of v48's shape; same restriction
// (I32/I64/F32/F64 only; ref types + V128 land with a workload).

fn core_value_to_wasmtime(v: &CoreValue) -> wasmtime::Val {
    match v {
        CoreValue::I32(x) => wasmtime::Val::I32(*x),
        CoreValue::I64(x) => wasmtime::Val::I64(*x),
        CoreValue::F32(x) => wasmtime::Val::F32(x.to_bits()),
        CoreValue::F64(x) => wasmtime::Val::F64(x.to_bits()),
    }
}

fn wasmtime_val_to_core(v: &wasmtime::Val) -> RuntimeResult<CoreValue> {
    match v {
        wasmtime::Val::I32(x) => Ok(CoreValue::I32(*x)),
        wasmtime::Val::I64(x) => Ok(CoreValue::I64(*x)),
        wasmtime::Val::F32(bits) => Ok(CoreValue::F32(f32::from_bits(*bits))),
        wasmtime::Val::F64(bits) => Ok(CoreValue::F64(f64::from_bits(*bits))),
        other => Err(RuntimeError::msg(format!(
            "core function returned unsupported wasmtime::Val variant: {other:?} \
             (I32/I64/F32/F64 only — reference types + V128 land with a workload asking)"
        ))),
    }
}
