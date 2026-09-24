//! W3a — resource-aware ASYNC bridge from `HostCall` handlers into a
//! consumer's own `wasmtime::component::Linker<S>` on an async wasmtime
//! engine.
//!
//! Async sibling of [`crate::sync_bridge_resource`]. Supports
//! interfaces that carry `Resource<T>` in method signatures — the
//! stateless [`crate::async_bridge::install_stateless_host_call`] rejects
//! resource-declaring interfaces; this bridge accepts them.
//!
//! ## Motivating consumer
//!
//! Sqlink's compose:dynlink usage. `compose:dynlink/linker@0.1.0` is
//! a three-method interface declaring `resource instance` — its
//! `[method]instance.invoke` guest→host call carries the resource as
//! its self argument, and `resolve-by-{id,digest}` mint fresh
//! resources. Neither the stateless async bridge nor the sync
//! resource-aware bridge can serve this: the interface is
//! resource-declaring AND runs on the async wasmtime engine that
//! sqlink already requires for `component-model-async`.
//!
//! ## Shape of the port from sync_bridge_resource
//!
//! Line-for-line copy of `sync_bridge_resource::install_host_call`
//! with three differences:
//! - `func_new` → `func_new_async`
//! - Dispatch body wrapped in `Box::new(async move { ... })`
//! - `handler.call(...)` (sync) → `handler.call(...).await` (async)
//!
//! The lift/lower helpers are shared with the sync bridge via
//! [`crate::sync_bridge_resource::lift_val_for_export`] /
//! [`crate::sync_bridge_resource::lower_value_for_export`] — those are
//! `pub(crate)` re-exports of the private `lift_val` / `lower_value`
//! and are already the sync bridge's own dispatch path. Marshalling
//! is synchronous per call regardless of whether wasmtime invokes it
//! from a sync or async closure.
//!
//! ## Public-API implications
//!
//! Same escape-hatch status as
//! [`crate::sync_bridge_resource`] — this file exposes wasmtime types
//! in its public API by design. Documented in the ADR-0029 §27 scan
//! test's `V48_ADAPTER_ESCAPE_HATCH_FILES` allowlist alongside the
//! sync sibling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, HostImports, RuntimeError, RuntimeResult, Value,
};
use wasmtime::AsContextMut;
use wasmtime::component::{
    Component, Linker, ResourceAny, ResourceDynamic, ResourceType, Val, types::ComponentItem,
};

use crate::error::instantiation;
use crate::sync_bridge_resource::{
    BRIDGE_STORE_ID, lift_val_for_export, lower_value_for_export,
};

/// Per-invocation counter for host-dynamic resource discriminants.
/// Distinct from the sync bridge's counter — a discriminant only needs
/// identity within one `Linker`'s registration set, so async + sync
/// bridges holding separate counters is safe. Never wraps in practice.
static NEXT_RESOURCE_DISCRIMINANT: AtomicU32 = AtomicU32::new(0);

/// Wire a wasmos [`HostCall`] (async) handler into a consumer's own
/// `wasmtime::component::Linker<S>` on an ASYNC wasmtime engine,
/// supporting `Resource<T>` args and returns. Resource-aware sibling
/// of [`crate::async_bridge::install_stateless_host_call`].
///
/// ## Behaviour
///
/// - Iface not imported by `component`: **no-op**.
/// - Each resource declared on the interface: registered via
///   `linker_iface.resource(name, ResourceType::host_dynamic(N),
///   destructor)`. The destructor is sync per wasmtime's resource-
///   drop API; it delegates to `handler.on_resource_drop(ctx, name,
///   rep)` in a blocking-friendly shape (the wasmos `HostCall` trait's
///   `on_resource_drop` is sync-signature by design).
/// - Each method: registered via `linker_iface.func_new_async(...)`
///   with a closure that lifts args, `.await`s `handler.call(...)`,
///   and lowers the return.
///
/// See [`crate::sync_bridge_resource::install_host_call`] for the
/// design rationale — this fn is a direct async mirror.
pub fn install_host_call<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn HostCall>,
) -> RuntimeResult<InstalledResources> {
    install_host_call_multi(engine, linker, component, &[iface_name], handler)
}

/// Async mirror of
/// [`crate::sync_bridge_resource::install_host_call_multi`]: install
/// one `handler` onto multiple interface aliases at once, with shared
/// resource-type identity. See that fn's docs for semantics; the only
/// difference here is that method + destructor closures are async and
/// dispatch through the [`HostCall`] async trait rather than the sync
/// [`SyncHostCall`].
pub fn install_host_call_multi<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_names: &[&str],
    handler: Arc<dyn HostCall>,
) -> RuntimeResult<InstalledResources> {
    let mut shared_discs: HashMap<String, u32> = HashMap::new();
    for iface_name in iface_names {
        install_host_call_impl(
            engine,
            linker,
            component,
            iface_name,
            Arc::clone(&handler),
            &mut shared_discs,
        )?;
    }
    Ok(InstalledResources {
        resource_discs: shared_discs,
    })
}

fn install_host_call_impl<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn HostCall>,
    shared_discs: &mut HashMap<String, u32>,
) -> RuntimeResult<()> {
    let iface = match find_imported_interface(engine, component, iface_name) {
        Some(inst) => inst,
        None => return Ok(()),
    };

    let mut linker_iface = linker.instance(iface_name).map_err(instantiation)?;

    // First pass — register resource types, capture discriminants.
    let mut resource_discs: HashMap<String, u32> = HashMap::new();
    for (item_name, item) in iface.exports(engine) {
        if !matches!(item.ty, ComponentItem::Resource(_)) {
            continue;
        }
        let disc = *shared_discs.entry(item_name.to_string()).or_insert_with(|| {
            NEXT_RESOURCE_DISCRIMINANT.fetch_add(1, Ordering::Relaxed)
        });
        let ty = ResourceType::host_dynamic(disc);

        let dtor_handler = Arc::clone(&handler);
        let dtor_resource_name = item_name.to_string();
        linker_iface
            .resource_async(item_name, ty, move |mut store, rep: u32| {
                let dtor_handler = Arc::clone(&dtor_handler);
                let dtor_resource_name = dtor_resource_name.clone();
                Box::new(async move {
                    let mut stub = BridgeCtx::new(Some(
                        store.data_mut() as &mut (dyn std::any::Any + Send)
                    ));
                    let mut ctx = HostCallContext::new(&mut stub);
                    dtor_handler
                        .on_resource_drop(&mut ctx, &dtor_resource_name, rep)
                        .await
                        .map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host drop handler for `{dtor_resource_name}` failed: {e}"
                            ))
                        })
                })
            })
            .map_err(instantiation)?;
        resource_discs.insert(item_name.to_string(), disc);
    }
    let resource_discs = Arc::new(resource_discs);

    // Second pass — register methods.
    for (method, method_extern) in iface.exports(engine) {
        if matches!(method_extern.ty, ComponentItem::Resource(_)) {
            continue;
        }
        if !matches!(method_extern.ty, ComponentItem::ComponentFunc(_)) {
            continue;
        }

        let handler = Arc::clone(&handler);
        let method_name = method.to_string();
        let iface_name_owned = iface_name.to_string();
        let discs = Arc::clone(&resource_discs);

        linker_iface
            .func_new_async(
                &method_name.clone(),
                move |mut store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                    let handler = Arc::clone(&handler);
                    let method_name = method_name.clone();
                    let iface_name_owned = iface_name_owned.clone();
                    let discs = Arc::clone(&discs);

                    // Lift args synchronously up front — mirrors the
                    // stateless async bridge's shape (avoids deferring
                    // predictable failures to the async body).
                    let args_result: Result<Vec<Value>, RuntimeError> = wt_args
                        .iter()
                        .map(|v| lift_val_for_export(v, store.as_context_mut()))
                        .collect();

                    Box::new(async move {
                        let args = args_result.map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host arg marshalling failed for {}.{}: {e}",
                                iface_name_owned, method_name
                            ))
                        })?;

                        // Populate consumer_state with `&mut S` for
                        // the duration of the handler call; drop the
                        // stub's borrow of `store.data_mut()` before
                        // the lower pass reclaims the store for
                        // `as_context_mut()`.
                        let mut stub = BridgeCtx::new(Some(
                            store.data_mut() as &mut (dyn std::any::Any + Send)
                        ));
                        let out = {
                            let mut ctx = HostCallContext::new(&mut stub);
                            handler
                                .call(&mut ctx, &method_name, args)
                                .await
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host handler for {}.{} failed: {e}",
                                        iface_name_owned, method_name
                                    ))
                                })?
                        };
                        // Take the name-map out of the ctx before the
                        // consumer_state borrow drops so the lower
                        // pass can consult it.
                        let name_map = std::mem::take(&mut stub.name_map);
                        drop(stub);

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
                            wt_results[i] = lower_value_for_export(
                                &v,
                                store.as_context_mut(),
                                &discs,
                                &name_map,
                            )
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
/// against `linker` in one call, routing each interface to the
/// resource-aware async path. Complement to
/// [`crate::async_bridge::install_host_imports`] for consumers whose
/// import bundles include resource-declaring interfaces.
///
/// Async-bridge routing (resource-aware vs. stateless-no-resource) is
/// per-interface, not per-bundle. Consumers whose bundles mix both
/// shapes call [`install_host_imports_auto`] below, which inspects
/// each interface and routes to the appropriate sibling.
pub fn install_host_imports<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    imports: &HostImports,
) -> RuntimeResult<()> {
    for (iface_name, handler) in imports.iter() {
        install_host_call(engine, linker, component, iface_name, Arc::clone(handler))?;
    }
    Ok(())
}

/// Composite: iterate `imports`, inspect each interface's imported
/// declaration for `resource` items, and route to either the
/// stateless async bridge or the resource-aware async bridge. The
/// preferred entry point for mixed bundles.
///
/// The routing decision is content-based on the component's imported
/// interface shape — not a caller flag — so a consumer whose bundle
/// gains a resource-declaring interface later doesn't need to
/// re-route registration by hand.
pub fn install_host_imports_auto<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    imports: &HostImports,
) -> RuntimeResult<()> {
    for (iface_name, handler) in imports.iter() {
        let declares_resource = iface_declares_resource(engine, component, iface_name);
        if declares_resource {
            install_host_call(engine, linker, component, iface_name, Arc::clone(handler))?;
        } else {
            crate::async_bridge::install_stateless_host_call(
                engine,
                linker,
                component,
                iface_name,
                Arc::clone(handler),
            )?;
        }
    }
    Ok(())
}

/// Async mirror of
/// [`crate::sync_bridge_resource::InstalledResources`]. See that
/// type's docs for the design rationale; the shape here is identical
/// (only the async bridge's methods are async). Callers use
/// [`mint_resource_any`](Self::mint_resource_any) to construct a
/// host-owned `ResourceAny` whose type identity matches the bridge's
/// registrations.
#[derive(Clone)]
pub struct InstalledResources {
    resource_discs: HashMap<String, u32>,
}

impl InstalledResources {
    /// Mint an owned `ResourceAny` whose type identity matches the
    /// bridge's registration for `resource_name`, wrapping the caller-
    /// provided `rep`. See
    /// [`crate::sync_bridge_resource::InstalledResources::mint_resource_any`]
    /// for the full contract; this method is synchronous — the async
    /// bridge only affects method / destructor dispatch, not host-side
    /// resource construction.
    pub fn mint_resource_any(
        &self,
        resource_name: &str,
        rep: u32,
        mut store: impl AsContextMut,
    ) -> Option<Result<ResourceAny, wasmtime::Error>> {
        let disc = self.resource_discs.get(resource_name).copied()?;
        let rd = ResourceDynamic::new_own(rep, disc);
        Some(rd.try_into_resource_any(store.as_context_mut()))
    }

    /// True if the interface declared no resources (or was not imported
    /// by the component). Useful for callers that need to distinguish
    /// "nothing to install" from "installed but empty".
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.resource_discs.is_empty()
    }
}

/// `true` if `component` imports `iface_name` and its declaration
/// carries a `resource` item.
fn iface_declares_resource(
    engine: &wasmtime::Engine,
    component: &Component,
    iface_name: &str,
) -> bool {
    let Some(iface) = find_imported_interface(engine, component, iface_name) else {
        return false;
    };
    iface
        .exports(engine)
        .any(|(_, item)| matches!(item.ty, ComponentItem::Resource(_)))
}

/// Find `iface_name` among `component`'s imports. Kept module-local
/// (mirrors the sync bridge's `find_imported_interface`) so async_
/// bridge_resource doesn't force a visibility change on the sync one.
fn find_imported_interface(
    engine: &wasmtime::Engine,
    component: &Component,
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

/// Async-bridge counterpart of `sync_bridge_resource::BridgeCtx`.
///
/// Same shape (consumer_state + name_map); the two exist as siblings
/// so neither module has to reach into the other's private types.
/// Both encode `(name_index << 32) | rep` into `Value::Resource::handle_id`
/// per the sync bridge's Phase 6.2.h.7 encoding.
struct BridgeCtx<'store> {
    consumer_state: Option<&'store mut (dyn std::any::Any + Send)>,
    name_map: Vec<String>,
}

impl<'store> BridgeCtx<'store> {
    fn new(consumer_state: Option<&'store mut (dyn std::any::Any + Send)>) -> Self {
        Self {
            consumer_state,
            name_map: Vec::new(),
        }
    }
}

impl<'store> HostCallCtxImpl for BridgeCtx<'store> {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let name_index = self.name_map.len() as u64;
        self.name_map.push(resource_name.to_string());
        let handle_id = (name_index << 32) | (rep as u64);
        Ok(Value::Resource {
            store_id: BRIDGE_STORE_ID,
            handle_id,
        })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        match value {
            Value::Resource {
                store_id,
                handle_id,
            } if *store_id == BRIDGE_STORE_ID => Ok(*handle_id as u32),
            Value::Resource { store_id, .. } => Err(RuntimeError::msg(format!(
                "resource_rep: value not minted by the async resource bridge \
                 (store_id {store_id:#x} != {BRIDGE_STORE_ID:#x})"
            ))),
            _ => Err(RuntimeError::msg(
                "resource_rep: value is not a Value::Resource",
            )),
        }
    }

    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        self.consumer_state.as_deref_mut()
    }
}
