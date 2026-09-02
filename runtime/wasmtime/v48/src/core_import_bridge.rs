//! ADR-0029 Phase 6.9.d — bridge from a wasmos
//! [`wasmos_runtime_api::CoreImports`] composite into a consumer's
//! own `wasmtime::Linker<S>` for CORE-WASM modules.
//!
//! The core-wasm sibling of [`crate::async_bridge`] and
//! [`crate::sync_bridge`]. Those wire component-model host imports;
//! this wires core-wasm module imports (raw i32/i64/f32/f64 typed
//! functions with no component-model marshalling).
//!
//! Unlocks the consumer flow that Phase 6.9.d Session 1 opened up:
//! [`tvm_wasmtime::TvmBuilder::for_wasmos()`] returns a
//! [`CoreImports`] composite; this bridge lets consumers who still
//! own their own wasmtime Linker (girder, custom hosts) install
//! that composite into a `wasmtime::Linker<S>` without ever naming
//! the wasmos runtime.
//!
//! ## Why not just use `WasmtimeV48Runtime`?
//!
//! When a consumer already runs its own wasmtime Engine + Store +
//! Linker pipeline (girder, sqlink, ducklink) and only wants to
//! swap the HANDLER registration path from wit-bindgen / direct-
//! wasmtime to wasmos-native, they need a bridge that takes their
//! existing Linker and installs the wasmos handlers into it.
//! [`WasmtimeV48Runtime`] is the OTHER direction — the wasmos
//! runtime owns the wasmtime state. This bridge is for consumers
//! who want the wasmos handler model without giving up ownership.
//!
//! ## Scope + dispatch precedence
//!
//! Three dispatch paths are wired, checked in priority order per
//! `(module, name)` so a consumer that registered both a typed +
//! dynamic entry gets the fast one:
//!
//! 1. **Typed** ([`CoreImports::iter_typed`]) — installed via
//!    `linker.func_new` (sync), skipping the Vec<CoreValue> boxing
//!    and Pin<Box<Future>> construction the dynamic path carries.
//!    ~250-400ns saved per call on the Session 8 `wasmos_overhead`
//!    bench. Registered first so later paths' matching keys are
//!    shadowed by wasmtime's own last-writer-wins policy.
//! 2. **Static** ([`CoreImports::iter_static`]) — monomorphized
//!    dispatch, still async. Same wiring pattern as dynamic, only
//!    the inner handler invocation differs. Follow-up when a
//!    consumer needs it.
//! 3. **Dynamic** ([`CoreImportFn`], async trait-object) — the
//!    original path, unchanged. Handles the general case where a
//!    handler's arg or return shape isn't in the typed-args
//!    scalar+tuple vocabulary.

use std::sync::Arc;

use wasmos_runtime_api::{CoreImports, CoreValue, RuntimeError, RuntimeResult};
use wasmtime::Linker;

use crate::error::instantiation;

/// Install every dynamic-dispatch handler from `imports` into
/// `linker` for the given `module`. `module`'s import list is
/// walked so bridge registrations happen only for imports the
/// module actually names — spurious registrations aren't errors
/// on wasmtime today, but they're wasted work.
///
/// The store data type `S` is the consumer's choice; no wasmos
/// state is threaded through. The bridge closure spins a fresh
/// [`WasmtimeCoreImportCtx`] per call.
///
/// Same escape-hatch status as [`crate::async_bridge`]: the
/// `linker` argument is a `wasmtime::Linker<S>` by design.
pub fn install_core_imports<S: Send + 'static>(
    linker: &mut Linker<S>,
    module: &wasmtime::Module,
    imports: &CoreImports,
) -> RuntimeResult<()> {
    // Build a lookup of what the module actually imports so bridge
    // registrations only run against real import declarations.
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
            // Import composite carries this handler but the module
            // doesn't ask for it — safe to skip.
            continue;
        };
        install_dynamic_import(linker, mod_name, fn_name, ft.clone(), Arc::clone(handler))?;
    }
    Ok(())
}

/// Install a typed-dispatch handler. The `wasmtime::Linker::func_new`
/// (sync) path is deliberate: the underlying `TypedCoreImport::call`
/// is sync (see `wasmos-runtime-api::core_imports`), so there is
/// nothing to await and constructing a `Pin<Box<Future>>` for it
/// would defeat the point of the typed path.
///
/// Sync `func_new` composes with `Config::async_support(true)` as
/// long as the closure never blocks — typed dispatch is CPU-only
/// (arg lift + handler + return lower), so that holds.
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
                    .map(crate::instance::wasmtime_val_to_core)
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
                    wt_results[i] = crate::instance::core_value_to_wasmtime(v);
                }
                Ok(())
            },
        )
        .map_err(instantiation)?;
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
                    .map(crate::instance::wasmtime_val_to_core)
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
                        wt_results[i] = crate::instance::core_value_to_wasmtime(v);
                    }
                    Ok(())
                })
            },
        )
        .map_err(instantiation)?;
    Ok(())
}
