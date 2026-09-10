//! ADR-0029 Phase 6.2.n Arc 1 Session 2 — async bridge from
//! `HostCall` (async) handlers into a consumer's own
//! `wasmtime::component::Linker<S>` on an ASYNC wasmtime engine.
//!
//! ## Why a separate module (async sibling of [`crate::sync_bridge`])
//!
//! Sqlink and any consumer that runs wasmtime with
//! `async_support(true)` (which `component-model-async` requires)
//! must register imports via
//! [`wasmtime::component::LinkerInstance::func_new_async`], not
//! `func_new`. This module ports the sync bridge's shape onto that
//! async wasmtime API.
//!
//! Additionally the wasmos [`HostCall`] trait is async — its
//! [`HostCall::call`] method returns a future. This bridge awaits
//! that future inside the wasmtime-supplied async closure.
//!
//! ## Session 2 scope: no resources
//!
//! Only resource-free interfaces. Same rationale as
//! [`crate::sync_bridge`]. A resource-aware async sibling
//! (`async_bridge_resource`) lands in a follow-up session on the
//! same shape as [`crate::sync_bridge_resource`].
//!
//! ## Not a value-marshalling replacement
//!
//! The lift/lower is the SAME stripped-down subset the sync bridge
//! uses. Async is only about how the dispatch closure is called by
//! wasmtime — the marshalling itself is synchronous per call.

use std::sync::Arc;

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, HostImports, RuntimeError, RuntimeResult, Value,
};
use wasmtime::component::{Component, Linker, Val, types::ComponentItem};

use crate::error::instantiation;

/// Wire a wasmos [`HostCall`] (async) handler into a consumer's own
/// `wasmtime::component::Linker<S>` on an ASYNC wasmtime engine
/// (`Config::new().async_support(true)`), for an interface with NO
/// `Resource<T>` in any method signature.
///
/// ## Behaviour
///
/// - If `component` doesn't import `iface_name`, this is a **no-op**.
/// - If `iface_name` IS imported but declares a resource type, this
///   is an **error** — migrate to a resource-aware async bridge in a
///   follow-up session or hand-wire the interface.
/// - Each method import on `iface_name` gets a `func_new_async`
///   registration whose closure `.await`s
///   `handler.call(ctx, method, args)`.
///
/// ## Escape-hatch status
///
/// Same as [`crate::sync_bridge::install_stateless_host_call`] —
/// this fn takes a `wasmtime::component::Linker<S>` by design.
/// Documented alongside the v48 adapter's
/// `V48_ADAPTER_ESCAPE_HATCH_FILES` allowlist entry (extend the
/// v46 allowlist to include this module as well).
pub fn install_stateless_host_call<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn HostCall>,
) -> RuntimeResult<()> {
    // Locate the interface on the component's imports. Absent → no-op.
    let iface = match find_imported_interface(engine, component, iface_name) {
        Some(inst) => inst,
        None => return Ok(()),
    };

    let mut linker_iface = linker.instance(iface_name).map_err(instantiation)?;

    for (method, method_extern) in iface.exports(engine) {
        if matches!(method_extern.ty, ComponentItem::Resource(_)) {
            return Err(RuntimeError::msg(format!(
                "install_stateless_host_call (async): interface {iface_name:?} declares \
                 a resource type {method:?} — the stateless async bridge cannot marshal \
                 resources. Migrate this interface via the resource-aware async bridge \
                 (follow-up session) or keep it on the wit-bindgen `add_to_linker` path."
            )));
        }
        // Non-function items on an interface (nested instances, type
        // aliases) — the guest doesn't invoke them via a func_new
        // dispatch, so skip cleanly.
        if !matches!(method_extern.ty, ComponentItem::ComponentFunc(_)) {
            continue;
        }

        let handler = Arc::clone(&handler);
        let method_name = method.to_string();
        let iface_name_owned = iface_name.to_string();

        linker_iface
            .func_new_async(
                &method_name.clone(),
                move |mut store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                    let handler = Arc::clone(&handler);
                    let method_name = method_name.clone();
                    let iface_name_owned = iface_name_owned.clone();
                    // Lift args synchronously up front — no need to
                    // wait on wasmtime for that. If lift fails, fail
                    // the future eagerly rather than deferring to the
                    // async body.
                    let args_result: Result<Vec<Value>, RuntimeError> = wt_args
                        .iter()
                        .map(crate::sync_bridge::lift_val_no_resource)
                        .collect();

                    Box::new(async move {
                        let args = args_result.map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host arg marshalling failed for {}.{}: {e}",
                                iface_name_owned, method_name
                            ))
                        })?;

                        // ADR-0029 D2 Session 15b — populate
                        // consumer_state with `&mut S` so bridged
                        // wasmos-native handlers can pull
                        // `ctx.consumer_state::<S>().as_mut()` and
                        // operate on the store's actual data (the
                        // sqlink `install_tvm_memory_imports` +
                        // tvm-wasm `install_tvm_imports_per_actor`
                        // dispatch pattern). Sync-wrapped handlers
                        // (SyncHostCallAdapter) don't await inside
                        // call, so the borrow of store.data_mut()
                        // lives entirely within this async block and
                        // never crosses an actual yield point.
                        let mut stub = StatelessNoResourceCtx::new(Some(
                            store.data_mut() as &mut (dyn std::any::Any + Send)
                        ));
                        let mut ctx = HostCallContext::new(&mut stub);
                        let out =
                            handler
                                .call(&mut ctx, &method_name, args)
                                .await
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host handler for {}.{} failed: {e}",
                                        iface_name_owned, method_name
                                    ))
                                })?;

                        if out.len() != wt_results.len() {
                            return Err(wasmtime::Error::msg(format!(
                                "host handler for {}.{} returned {} values, component \
                                 expects {}",
                                iface_name_owned,
                                method_name,
                                out.len(),
                                wt_results.len()
                            )));
                        }
                        for (i, v) in out.into_iter().enumerate() {
                            wt_results[i] = crate::sync_bridge::lower_value_no_resource(&v)
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host return marshalling failed for {}.{}: {e}",
                                        iface_name_owned, method_name
                                    ))
                                })?;
                        }
                        Ok(())
                    })
                },
            )
            .map_err(instantiation)?;
    }

    Ok(())
}

/// Bulk convenience: install every handler in a [`HostImports`] set
/// against `linker` in one call. Iterates the set's
/// `(iface_name, handler)` pairs and calls
/// [`install_stateless_host_call`] on each.
///
/// This is the natural entry point for consumers whose registration
/// path already builds a [`HostImports`] value (e.g. sqlink's
/// `install_sqlink_imports` composite). Any interface not imported by
/// `component` is a no-op — same semantics as
/// [`install_stateless_host_call`].
///
/// Same escape-hatch status as [`install_stateless_host_call`]: the
/// `linker` argument is a `wasmtime::component::Linker<S>` by design.
pub fn install_host_imports<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    imports: &HostImports,
) -> RuntimeResult<()> {
    for (iface_name, handler) in imports.iter() {
        install_stateless_host_call(engine, linker, component, iface_name, Arc::clone(handler))?;
    }
    Ok(())
}

/// Find `iface_name` among `component`'s imports. Returns the imported
/// `ComponentInstance` type if the guest imports the interface as an
/// instance; `None` for anything else. Duplicate of the sync bridge's
/// helper — kept module-local so async_bridge doesn't take a dep on
/// sync_bridge's internal helper visibility.
fn find_imported_interface<'a>(
    engine: &wasmtime::Engine,
    component: &'a Component,
    iface_name: &str,
) -> Option<wasmtime::component::types::ComponentInstance> {
    for (name, extern_item) in component.component_type().imports(engine) {
        if name != iface_name {
            continue;
        }
        if let ComponentItem::ComponentInstance(inst) = extern_item.ty {
            return Some(inst);
        }
        return None;
    }
    None
}

/// Ctx implementation that treats every resource-related call as an
/// error. Same shape as the sync bridge's `StatelessNoResourceCtx`;
/// kept module-local since the sync one isn't exposed.
///
/// ADR-0029 D2 Session 15b — carries an optional `consumer_state`
/// slot populated per-call by the dispatch closure from
/// `store.data_mut()`. Handlers using
/// `ctx.consumer_state::<S>()` (the sqlink `install_tvm_memory_imports`
/// + tvm-wasm `install_tvm_imports_per_actor` pattern) get
/// `&mut S` back; handlers that don't touch it see the default
/// `None` on the underlying slot.
struct StatelessNoResourceCtx<'store> {
    consumer_state: Option<&'store mut (dyn std::any::Any + Send)>,
}

impl<'store> StatelessNoResourceCtx<'store> {
    fn new(consumer_state: Option<&'store mut (dyn std::any::Any + Send)>) -> Self {
        Self { consumer_state }
    }
}

impl<'store> HostCallCtxImpl for StatelessNoResourceCtx<'store> {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::msg(format!(
            "install_stateless_host_call (async): handler for {interface:?} attempted to \
             allocate a host resource ({resource_name:?}) — the stateless async bridge \
             doesn't support resources. Migrate this interface via the resource-aware \
             async bridge (follow-up session)."
        )))
    }

    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        Err(RuntimeError::msg(
            "install_stateless_host_call (async): handler received a resource-shaped \
             arg — the stateless async bridge doesn't support resources. Migrate this \
             interface via the resource-aware async bridge (follow-up session).",
        ))
    }

    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        // Same reborrow pattern as sync_bridge_resource::BridgeCtx —
        // returned lifetime is the call-site borrow, not the ctx's
        // owner lifetime.
        self.consumer_state.as_deref_mut()
    }
}
