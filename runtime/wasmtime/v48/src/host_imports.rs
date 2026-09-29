//! Wire [`wasmos_runtime_api::HostImports`] into a wasmtime
//! `Linker<AdapterHostState>` (ADR-0029 §9).
//!
//! At instantiate time the adapter iterates the component's imports,
//! finds every interface the caller registered a
//! [`wasmos_runtime_api::HostCall`] for, and installs a
//! `func_new_async` closure for each method the guest imports from
//! that interface. The closure lifts wasmtime `Val` → `Value`,
//! calls the caller's `HostCall`, and lowers the returns back to
//! `Val`.
//!
//! The one place in the adapter where "wasmtime dynamic host imports"
//! is spelled out — every `linker.func_new_async` call in the whole
//! adapter lives here.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use futures::future::FutureExt;
use wasmos_runtime_api::error::MissingImportError;
use wasmos_runtime_api::host_imports::{
    HostCallContext, HostCallCtxImpl, HostImports, ReentryCapability, ReentryCapabilityImpl,
};
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Instance, Linker, ResourceDynamic, ResourceType, Val};

use crate::error::instantiation;
use crate::host_state::AdapterHostState;
use crate::value::{value_to_wasmtime, wasmtime_to_value};

/// Sync-dispatch helper: drive an already-synchronous host handler
/// future without entering any executor context. Used in the
/// sync-dispatch mirror wire so nested wasm callbacks (a handler
/// that calls back into `SyncInstance::call_export_reentrant` which
/// fires another host handler) don't trip
/// `futures::executor::block_on`'s "cannot execute LocalPool from
/// within another executor" guard.
///
/// Contract: `sync_dispatch` requires every handler registered via
/// `HostImports::register` / `register_sync` to be genuinely
/// synchronous. `register_sync` wraps its `Fn` bodies in
/// `SyncHostCallAdapter`, which returns `Poll::Ready` on first
/// poll — perfect for this helper. A handler that returns
/// `Poll::Pending` (i.e. contains a real `.await` on a wakeable
/// primitive) is a bug under sync_dispatch and panics loudly here
/// rather than silently deadlocking on a spin loop.
fn poll_sync_handler<F, R>(fut: F, site: &str) -> R
where
    F: std::future::Future<Output = R>,
{
    fut.now_or_never().unwrap_or_else(|| {
        panic!(
            "sync_dispatch bug in host handler for `{site}`: future returned \
             Poll::Pending — sync_dispatch requires synchronous handlers only \
             (register_sync-wrapped or otherwise Ready-on-first-poll). \
             A genuinely async handler cannot run under sync_dispatch: \
             the store's async_required flag is false, no reactor is running \
             on this thread, and nesting `futures::executor::block_on` from a \
             callback would trip the LocalPool nesting guard anyway."
        )
    })
}

/// Phase 6.2.b.2 — adapter implementation of
/// [`HostCallCtxImpl`]. Constructed per host-call invocation
/// wrapping the store's mutable context; enables the HostCall to
/// allocate fresh host-owned resource handles via
/// [`HostCallContext::new_host_resource`].
///
/// Lifetime: exists only for the duration of one
/// [`wasmos_runtime_api::HostCall::call`] dispatch. Not stored across
/// calls; the underlying store outlives it.
struct HostCallCtxAdapter<'a> {
    /// Store context — needed for
    /// `ResourceDynamic::try_into_resource_any(store)`.
    store: wasmtime::StoreContextMut<'a, AdapterHostState>,
}

impl<'a> HostCallCtxAdapter<'a> {
    fn new(store: wasmtime::StoreContextMut<'a, AdapterHostState>) -> Self {
        Self { store }
    }
}

impl<'a> HostCallCtxImpl for HostCallCtxAdapter<'a> {
    fn reentry_capability<'b>(&'b mut self) -> Option<ReentryCapability<'b>> {
        // ADR-0029 Phase 6.22 — hand the caller a fresh
        // WasmtimeReentryCapability that reborrows this store
        // context alongside the current instance handle. If the
        // store was created outside `Runtime::instantiate` (test
        // harness bypass), current_instance is None and reentry
        // isn't available.
        use wasmtime::AsContextMut;
        let instance = self.store.data().current_instance?;
        Some(ReentryCapability::new(Box::new(WasmtimeReentryCapability {
            store: self.store.as_context_mut(),
            instance,
        })))
    }

    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        // Look up the discriminant assigned to this (interface,
        // resource_name) pair at wire_host_imports time.
        let key = (interface.to_string(), resource_name.to_string());
        let discriminant = *self
            .store
            .data()
            .host_resource_types
            .get(&key)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "new_host_resource: no resource type registered for \
                     interface={interface:?} resource_name={resource_name:?} — \
                     the guest component either doesn't import this interface \
                     with a `resource {resource_name}` declaration, or the \
                     interface isn't in the current HostImports"
                ))
            })?;
        // Allocate a fresh ResourceDynamic (owned) and convert to
        // the untyped ResourceAny wasmtime's Val::Resource expects.
        let rd = ResourceDynamic::new_own(rep, discriminant);
        let ra = rd
            .try_into_resource_any(&mut self.store)
            .map_err(|e| RuntimeError::msg(format!("try_into_resource_any: {e}")))?;
        // Register in the store's handle table so the standard
        // Value::Resource marshal path on return picks it up. The
        // rep is carried inside the ResourceAny (via ResourceDynamic
        // — see resource_rep below for recovery); we don't need a
        // parallel map. Phase 6.2.b.3 originally added one but
        // discovered on round-trip that handle_ids change per-lift
        // and a handle_id-keyed map can't survive.
        let (store_id, handle_id) = self.store.data_mut().register_resource(ra);
        Ok(Value::Resource {
            store_id,
            handle_id,
        })
    }

    /// ADR-0029 Phase 6.5.e Session 5 (2026-09-02) — expose the
    /// consumer-supplied per-instance state (plumbed from
    /// [`wasmos_runtime_api::ExecutionContext::consumer_state`]
    /// through [`AdapterHostState::consumer_state`]) as
    /// `&mut dyn Any + Send`, so `#[host_iface]` handlers can
    /// `ctx.consumer_state::<T>()` downcast to the caller's
    /// concrete state type.
    ///
    /// Returns `None` when the caller did not attach any state via
    /// `ExecutionContext::with_consumer_state` — the trait default
    /// behaviour.
    ///
    /// Same API contract as the sqlink-pattern D2 Session 15b fix
    /// on the external-Linker install path: both flows expose the
    /// same handler API.
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        self.store.data_mut().consumer_state.as_deref_mut()
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        match value {
            Value::Resource {
                store_id,
                handle_id,
            } => {
                // Phase 6.2.b.3 revision — recover rep from the
                // ResourceAny directly rather than a parallel map.
                //
                // The original parallel-map design broke on round-trip:
                // register_resource assigns a FRESH handle_id per
                // lift, so the handle_id emitted at new_host_resource
                // time is not the handle_id received when the guest
                // passes the resource back through a method call. A
                // map keyed by handle_id can't survive that.
                //
                // Instead: look up the ResourceAny in state.resources,
                // convert to ResourceDynamic (which carries the rep
                // the host supplied via
                // ResourceDynamic::new_own(rep, discriminant)), and
                // read the rep off. ResourceAny is Copy, so we can
                // clone it out of the map without moving.
                let expected_store_id = self.store.data().store_id;
                if *store_id != expected_store_id {
                    return Err(RuntimeError::msg(format!(
                        "resource_rep: cross-store resource — value's store_id {store_id} \
                         doesn't match this store's {expected_store_id}"
                    )));
                }
                let ra = self
                    .store
                    .data()
                    .resources
                    .get(handle_id)
                    .copied()
                    .ok_or_else(|| {
                        RuntimeError::msg(format!(
                            "resource_rep: no ResourceAny registered for handle_id={handle_id} \
                         — either it was consumed (double-take) or never registered"
                        ))
                    })?;
                // Convert to ResourceDynamic to extract the rep.
                // Consumes the copy but leaves the original in
                // state.resources for continued round-tripping.
                let rd = ra.try_into_resource_dynamic(&mut self.store).map_err(|e| {
                    RuntimeError::msg(format!(
                        "resource_rep: ResourceAny is not a ResourceDynamic (likely a \
                         guest-created resource, not a host-minted one): {e}"
                    ))
                })?;
                Ok(rd.rep())
            }
            other => Err(RuntimeError::msg(format!(
                "resource_rep: expected Value::Resource, got {other:?}"
            ))),
        }
    }

    /// Tier-1 landing (deferred-plan Item 4 production wiring).
    /// Constructs a real `wasmtime::component::StreamAny` carrying
    /// `wasmos:data.batch` payloads. See
    /// [`crate::host_stream::build_stream`] for the mechanics.
    fn new_host_stream(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
    ) -> RuntimeResult<Value> {
        let (store_id, handle_id) =
            crate::host_stream::build_stream(&mut self.store, producer)?;
        Ok(Value::Stream {
            store_id,
            handle_id,
        })
    }
}

/// Per-adapter monotonic counter assigning a unique 32-bit discriminant
/// to every host-declared resource type registered through
/// [`wire_host_imports`]. Each `(interface, resource_name)` pair gets a
/// fresh discriminant so `ResourceType::host_dynamic(discriminant)`
/// gives wasmtime a nominally-distinct type identity per registration
/// — otherwise all host resources would collapse to the same
/// `TypeId::of::<()>` and the guest's type check would silently
/// accept cross-typed handles.
///
/// Wraparound is astronomical (2^32 host-resource registrations per
/// process lifetime — never in practice). Zero is a legal discriminant
/// (nothing special about the starting value).
///
/// Landed at Phase 6.2.b to unblock the datalink-dynlink migration
/// (compose:dynlink/linker imports one resource `instance`; without
/// resource-type registration the guest fails to instantiate with
/// `component imports instance ...but a matching implementation was
/// not found in the linker`).
static NEXT_RESOURCE_DISCRIMINANT: AtomicU32 = AtomicU32::new(0);

/// Iterate `component`'s imports, and for every interface the caller
/// registered a handler for, install a `func_new_async` closure that
/// dispatches each method to the caller's [`HostCall`].
///
/// When `sync_dispatch` is `true`, method handlers are wired via
/// wasmtime's sync [`wasmtime::component::LinkerInstance::func_new`]
/// instead of `func_new_async`, and resource destructors via
/// [`wasmtime::component::LinkerInstance::resource`] instead of
/// `resource_async`. The async `HostCall::call` /
/// `HostCall::on_resource_drop` bodies are driven to completion via
/// `futures::executor::block_on` — sync-adapted handlers registered
/// through [`wasmos_runtime_api::HostImports::register_sync`] return
/// `Ready` on first poll, so this is a single-poll no-op there.
/// Genuinely async handlers that await tokio primitives are NOT
/// supported in sync-dispatch mode; the primary consumer is
/// re-entry-safe sync dispatch via
/// [`crate::SyncInstance::call_export_reentrant`] which requires
/// the store's `async_required` flag to stay `false` post-
/// instantiate.
///
/// Slice 3j runtime follow-on (2026-09-29) — release borrow
/// handles the just-completed host call lifted from
/// `Val::Resource` args. Called from both the sync and async
/// linker closures after the host handler returns and its return
/// values have been lowered.
///
/// Protocol: each closure snapshots
/// `current_call_borrow_handles.len()` as `borrow_scope_start` on
/// entry. This helper drains `[borrow_scope_start..]`, removes
/// each entry from `state.resources`, and calls
/// `ResourceAny::resource_drop` — which decrements wasmtime's
/// per-scope `borrow_count`, satisfying `validate_scope_exit`.
///
/// A `resource_drop` failure indicates the host handler returned
/// a borrow-typed value to the guest (or the state was mutated in
/// some way that invalidated the tracked handle). Both are
/// consumer bugs, but we swallow the error here rather than
/// masking the host-call's own success/failure — the borrow
/// counter check will still catch it at scope exit.
fn release_scoped_borrows_sync(
    store: &mut wasmtime::StoreContextMut<'_, AdapterHostState>,
    borrow_scope_start: usize,
) -> wasmtime::Result<()> {
    let handles: Vec<u64> = store
        .data_mut()
        .current_call_borrow_handles
        .drain(borrow_scope_start..)
        .collect();
    for hid in handles {
        if let Some(ra) = store.data_mut().resources.remove(&hid) {
            let _ = ra.resource_drop(&mut *store);
        }
    }
    Ok(())
}

async fn release_scoped_borrows_async(
    store: &mut wasmtime::StoreContextMut<'_, AdapterHostState>,
    borrow_scope_start: usize,
) -> wasmtime::Result<()> {
    let handles: Vec<u64> = store
        .data_mut()
        .current_call_borrow_handles
        .drain(borrow_scope_start..)
        .collect();
    for hid in handles {
        if let Some(ra) = store.data_mut().resources.remove(&hid) {
            let _ = ra.resource_drop_async(&mut *store).await;
        }
    }
    Ok(())
}

/// The scan is one-shot at instantiate time — the linker is
/// per-instance, so registrations only affect that specific instance.
pub(crate) fn wire_host_imports(
    engine: &wasmtime::Engine,
    linker: &mut Linker<AdapterHostState>,
    component: &Component,
    imports: &HostImports,
    // Phase 6.2.b.2 — the (interface, resource_name) → discriminant
    // map on the AdapterHostState that will back the Store. Filled
    // here at wire time so the HostCallCtxAdapter can look up the
    // discriminant when allocating fresh host-owned resources.
    host_resource_types: &mut HashMap<(String, String), u32>,
    // Foundational-correctness follow-up (2026-09-22) — mirrors
    // `RuntimeConfig::sync_dispatch`. When `true`, wire method
    // handlers + resource dtors through wasmtime's sync
    // `func_new` / `resource` APIs (with the async trait body
    // block_on'd via `futures::executor`), so the produced
    // InstancePre carries `Asyncness::No`.
    sync_dispatch: bool,
) -> RuntimeResult<()> {
    if imports.is_empty() {
        return Ok(());
    }

    // Belt-and-suspenders diagnostic (2026-09-23): under
    // `sync_dispatch = true`, every registered handler MUST be
    // Ready-on-first-poll — the sync wire polls handlers via
    // `now_or_never` with no executor, and a genuinely async body
    // returning `Poll::Pending` panics at dispatch time (see
    // `poll_sync_handler` above). The contract is spelled out in
    // `HostImports::register`'s docstring, but `register` accepts
    // `Arc<dyn HostCall>` and can't enforce it at compile time.
    //
    // `HostCall::is_sync` is the runtime hook: `SyncHostCallAdapter`
    // (constructed by `register_sync`) overrides to return `true`;
    // the trait's default `false` covers any generic `HostCall` impl
    // registered via `register`. Iterate the registrations and warn
    // for each async handler under sync_dispatch — consumers who KNOW
    // their async body is Ready-on-first-poll (e.g. a hand-written
    // `impl HostCall` that just wraps a sync backend without an
    // `.await`) may still run; the diagnostic surfaces the mismatch
    // so the migration to `register_sync` is visible in the log.
    if sync_dispatch {
        for (iface_name, handler) in imports.iter() {
            if !handler.is_sync() {
                eprintln!(
                    "[wasmos:sync_dispatch] warning: interface `{iface_name}` was registered via\n\
                     `HostImports::register` with an async handler. Under sync_dispatch, handlers\n\
                     are polled via `now_or_never` — any real `.await` on a wakeable primitive\n\
                     will PANIC at dispatch time. Migrate this handler to `register_sync` (with\n\
                     a `SyncHostCall` impl) to make the contract visible at the type level.\n\
                     See `HostImports::register` docstring for the full contract."
                );
            }
        }
    }

    // Cross-interface resource-type deduplication. A WIT `use
    // runtime.{cast-callback};` in `catalog` means `catalog`'s
    // cast-callback IS the same type as `runtime`'s cast-callback,
    // not a fresh new type. Wasmtime's component-type inspector
    // reports both under the same underlying `ResourceType` value
    // (equal by `PartialEq`), but naively minting a fresh
    // `ResourceType::host_dynamic(...)` discriminant per interface
    // registration produces DIFFERENT host types for what is
    // semantically ONE guest type — wasmtime's instantiate-time
    // type check then rejects the interface with "matching
    // implementation was not found in the linker".
    //
    // Keyed by the guest-side `ResourceType` (Copy + Eq — no Hash,
    // so we use a Vec + linear scan; the count is small — a few
    // dozen at most across all interfaces).
    let mut resource_type_discriminants: Vec<(ResourceType, u32)> = Vec::new();

    // Component imports are a name → ComponentItem map. We're
    // interested in the ComponentInstance variants — those are the
    // "the guest imports the following methods from this interface"
    // shape.
    for (iface_name, extern_item) in component.component_type().imports(engine) {
        let Some(handler) = imports.get(iface_name) else {
            continue;
        };
        let ComponentItem::ComponentInstance(iface) = extern_item.ty else {
            // A registration named an interface but the guest
            // imported something else at that name (a bare function,
            // a resource type, a nested component). We deliberately
            // don't error — the guest doesn't need the callback so
            // the registration is inert.
            continue;
        };

        let mut linker_iface = linker.instance(iface_name).map_err(instantiation)?;

        for (method, method_extern) in iface.exports(engine) {
            // Phase 6.2.b — resource declarations get auto-registered
            // alongside the interface's methods. Without this, an
            // interface like compose:dynlink/linker (one `resource
            // instance` + free fns + resource-methods) fails to
            // instantiate with `matching implementation was not found
            // in the linker` because wasmtime's linker match on the
            // whole instance requires the resource type to be defined
            // AND every method wired.
            //
            // Type identity: each resource gets a unique 32-bit
            // discriminant from a per-adapter monotonic counter so
            // `ResourceType::host_dynamic(N)` produces a nominally
            // distinct type per registration. Wasmtime's cross-type
            // handle rejection then works — a `Resource<InstanceA>`
            // handle cannot be passed where `Resource<InstanceB>` is
            // expected across different host-registered interfaces.
            //
            // Destructor: routes to `HostCall::on_resource_drop`
            // (Phase 6.2.f). Fires when the guest gives up ownership
            // of a resource handle — an explicit drop of an `own<T>`,
            // or an implicit drop as the guest's resource table
            // releases the entry. Wasmtime hands us `(store, rep:
            // u32)` where `rep` is the raw representation the host
            // originally minted; we construct a HostCallContext just
            // like the call path (so drop handlers get the same
            // ctx-mediated resource surface) and forward. Handlers
            // that don't care about drops inherit the trait's default
            // no-op body — zero cost, zero consumer boilerplate.
            //
            // The consumer-facing ergonomic path is the
            // `#[method("[resource-drop]xxx")]` macro attribute:
            // `#[host_iface]` recognises the prefix and routes the
            // fn to on_resource_drop keyed on resource name, so
            // consumers write drop handlers with the same shape as
            // regular methods.
            if let ComponentItem::Resource(guest_rt) = method_extern.ty {
                // Reuse the discriminant across interfaces when the
                // same guest-side ResourceType shows up more than
                // once (`use runtime.{cast-callback};` pattern —
                // catalog's cast-callback and runtime's cast-callback
                // resolve to the same underlying ResourceType). A
                // fresh discriminant per registration would produce
                // two DIFFERENT host_dynamic types for what is one
                // guest type, and wasmtime's instantiate-time type
                // check would reject the second interface with
                // "matching implementation was not found in the
                // linker".
                let discriminant = if let Some((_, d)) =
                    resource_type_discriminants.iter().find(|(rt, _)| rt == &guest_rt)
                {
                    *d
                } else {
                    let d = NEXT_RESOURCE_DISCRIMINANT.fetch_add(1, Ordering::Relaxed);
                    resource_type_discriminants.push((guest_rt, d));
                    d
                };
                let ty = ResourceType::host_dynamic(discriminant);
                let drop_handler = Arc::clone(handler);
                let drop_resource_name = method.to_string();
                if sync_dispatch {
                    // Sync-dispatch mirror: use sync `resource` (not
                    // `resource_async`) so the InstancePre's
                    // asyncness stays `No`. The async body from the
                    // `HostCall::on_resource_drop` trait is polled
                    // via `poll_sync_handler` (a `now_or_never`
                    // wrapper) — a sync handler wrapped in
                    // `SyncHostCallAdapter` returns `Ready` on first
                    // poll. Using `now_or_never` instead of
                    // `futures::executor::block_on` matters because
                    // a resource-drop firing on the sync path may
                    // sit under an outer sync host-call's
                    // `block_on`; nesting `futures::executor` panics
                    // with "cannot execute LocalPool from within
                    // another executor".
                    linker_iface
                        .resource(method, ty, move |mut store, rep| {
                            use wasmtime::AsContextMut;
                            let mut adapter_ctx =
                                HostCallCtxAdapter::new(store.as_context_mut());
                            let mut ctx = HostCallContext::new(&mut adapter_ctx);
                            poll_sync_handler(
                                drop_handler
                                    .on_resource_drop(&mut ctx, &drop_resource_name, rep),
                                &drop_resource_name,
                            )
                            .map_err(|e| {
                                wasmtime::Error::msg(format!(
                                    "host drop handler for `{drop_resource_name}` \
                                     failed: {e}"
                                ))
                            })
                        })
                        .map_err(instantiation)?;
                } else {
                    linker_iface
                        .resource_async(method, ty, move |mut store, rep| {
                            let drop_handler = Arc::clone(&drop_handler);
                            let drop_resource_name = drop_resource_name.clone();
                            Box::new(async move {
                                use wasmtime::AsContextMut;
                                let mut adapter_ctx =
                                    HostCallCtxAdapter::new(store.as_context_mut());
                                let mut ctx = HostCallContext::new(&mut adapter_ctx);
                                drop_handler
                                    .on_resource_drop(&mut ctx, &drop_resource_name, rep)
                                    .await
                                    .map_err(|e| {
                                        wasmtime::Error::msg(format!(
                                            "host drop handler for `{drop_resource_name}` \
                                             failed: {e}"
                                        ))
                                    })
                            })
                        })
                        .map_err(instantiation)?;
                }
                // Phase 6.2.b.2 — remember the discriminant so
                // HostCallCtxAdapter::new_host_resource can look it up
                // when the HostCall allocates a fresh handle against
                // this (interface, resource_name) pair.
                //
                // Store BOTH the versioned iface_name and the version-
                // stripped form so consumers that spell out
                // `#[wit_resource(interface = "…")]` without a `@x.y.z`
                // suffix (e.g. HostOrtRuntime's OrtSessionResource:
                // `interface = "host:onnx-runtime/runtime"`) resolve
                // the same discriminant as consumers that DO include
                // the version.  Prior to this the lookup at
                // new_typed_resource time — keyed by the derive
                // macro's `T::INTERFACE` constant, which is verbatim
                // whatever the consumer wrote — could not find the
                // versioned key wire_host_imports inserted from
                // wasmtime's own component-type import iteration,
                // and every `[static]session.load` etc. tripped a
                // "no resource type registered" host trap.
                host_resource_types
                    .insert((iface_name.to_string(), method.to_string()), discriminant);
                if let Some(base) = strip_iface_version(iface_name) {
                    host_resource_types
                        .insert((base.to_string(), method.to_string()), discriminant);
                }
                continue;
            }

            let ComponentItem::ComponentFunc(_) = method_extern.ty else {
                // A method-shaped import that is neither a function
                // nor a resource type (a nested instance, a Type
                // alias). Skip — the guest doesn't invoke it via
                // HostCall.
                continue;
            };

            let handler = Arc::clone(handler);
            let method = method.to_string();

            if sync_dispatch {
                // Sync-dispatch mirror of the async wire. Uses
                // wasmtime's sync `func_new` so the InstancePre's
                // asyncness derived from imports stays `No`; then
                // when instantiate runs, the store's
                // `async_required` flag stays `false` and sibling
                // sync `Func::call` (via
                // `SyncInstance::call_export_reentrant`) succeeds on
                // the same instance. `poll_sync_handler` polls the
                // async `HostCall::call` body without engaging any
                // executor — sync handlers wrapped in
                // `SyncHostCallAdapter` return `Ready` on first
                // poll, so this is a single-poll no-op. Using
                // `now_or_never` rather than
                // `futures::executor::block_on` matters because a
                // host handler may fire under a callback that is
                // itself running inside another sync host handler
                // (nested wasm → host → wasm → host chains); nested
                // `futures::executor` panics with "cannot execute
                // LocalPool from within another executor".
                linker_iface
                    .func_new(
                        &method.clone(),
                        move |mut store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                            let method = method.clone();

                            // Slice 3j runtime follow-on: snapshot
                            // the borrow-handles stack length before
                            // arg lifting so we can drain the entries
                            // this call adds (and only those) on exit.
                            let borrow_scope_start =
                                store.data().current_call_borrow_handles.len();

                            let args: Vec<Value> = wt_args
                                .iter()
                                .map(|v| wasmtime_to_value(v, store.data_mut()))
                                .collect::<Result<_, _>>()
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host arg marshalling failed: {e}"
                                    ))
                                })?;

                            let out = {
                                use wasmtime::AsContextMut;
                                let mut adapter_ctx =
                                    HostCallCtxAdapter::new(store.as_context_mut());
                                let mut ctx = HostCallContext::new(&mut adapter_ctx);
                                poll_sync_handler(
                                    handler.call(&mut ctx, &method, args),
                                    &method,
                                )
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host handler for `{method}` failed: {e}"
                                    ))
                                })?
                            };

                            if out.len() != wt_results.len() {
                                return Err(wasmtime::Error::msg(format!(
                                    "host handler for `{method}` returned {} values, \
                                     component expects {}",
                                    out.len(),
                                    wt_results.len(),
                                )));
                            }
                            for (i, v) in out.into_iter().enumerate() {
                                let wt = value_to_wasmtime(&v, store.data_mut(), None)
                                    .map_err(|e| {
                                        wasmtime::Error::msg(format!(
                                            "host return marshalling failed: {e}"
                                        ))
                                    })?;
                                wt_results[i] = wt;
                            }
                            release_scoped_borrows_sync(&mut store, borrow_scope_start)?;
                            Ok(())
                        },
                    )
                    .map_err(instantiation)?;
            } else {
                linker_iface
                    .func_new_async(
                        &method.clone(),
                        move |mut store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                            let handler = Arc::clone(&handler);
                            let method = method.clone();

                            // Slice 3j runtime follow-on: snapshot
                            // the borrow-handles stack length before
                            // arg lifting (see the sync branch above).
                            let borrow_scope_start =
                                store.data().current_call_borrow_handles.len();

                            // Lift args synchronously so a marshalling
                            // failure surfaces without needing to await.
                            // Phase 5.2 — the marshal fns now need
                            // &mut AdapterHostState (for Value::Resource
                            // registration). store.data_mut() gives us
                            // that; non-resource args ignore it.
                            let lifted: Result<Vec<Value>, RuntimeError> = wt_args
                                .iter()
                                .map(|v| wasmtime_to_value(v, store.data_mut()))
                                .collect();

                            Box::new(async move {
                                let args = lifted.map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "host arg marshalling failed: {e}"
                                    ))
                                })?;
                                // Phase 6.2.b.2 — construct the HostCallContext
                                // wrapping this store, so the HostCall can allocate
                                // fresh host-owned resource handles inline via
                                // ctx.new_host_resource(...).
                                let out = {
                                    use wasmtime::AsContextMut;
                                    let mut adapter_ctx =
                                        HostCallCtxAdapter::new(store.as_context_mut());
                                    let mut ctx = HostCallContext::new(&mut adapter_ctx);
                                    handler.call(&mut ctx, &method, args).await.map_err(
                                        |e| {
                                            wasmtime::Error::msg(format!(
                                                "host handler for `{method}` failed: {e}"
                                            ))
                                        },
                                    )?
                                    // adapter_ctx + ctx drop here — store's mutable
                                    // borrow is released, so the return-value marshal
                                    // below can call store.data_mut() again.
                                };

                                if out.len() != wt_results.len() {
                                    return Err(wasmtime::Error::msg(format!(
                                        "host handler for `{method}` returned {} values, \
                                         component expects {}",
                                        out.len(),
                                        wt_results.len(),
                                    )));
                                }
                                // Host-import returns are lowered as own<T> from
                                // the guest's perspective (the host is giving up
                                // any handle it returns), so pass None to keep
                                // the pre-Phase-6 single-consume semantics.
                                for (i, v) in out.into_iter().enumerate() {
                                    let wt = value_to_wasmtime(&v, store.data_mut(), None)
                                        .map_err(|e| {
                                            wasmtime::Error::msg(format!(
                                                "host return marshalling failed: {e}"
                                            ))
                                        })?;
                                    wt_results[i] = wt;
                                }
                                release_scoped_borrows_async(&mut store, borrow_scope_start).await?;
                                Ok(())
                            })
                        },
                    )
                    .map_err(instantiation)?;
            }
        }
    }

    Ok(())
}

/// Sanity check: after wiring, if any interface the caller registered
/// was NOT found among the component's imports, that's a signal —
/// the caller registered a handler for something the guest doesn't
/// import. Adapters MAY surface this; today it's silent because a
/// consumer might register a set of handlers reusable across many
/// components (only some of which use each interface).
///
/// Promoted to an error in strict mode via
/// [`require_registrations_used`], which fires from the runtime's
/// instantiate path when
/// [`wasmos_runtime_api::ExecutionContext::strict_host_registration`]
/// is `true`. Default remains permissive so the "one HostImports
/// set reused across components" pattern keeps working.
pub(crate) fn unused_registrations<'a>(
    engine: &wasmtime::Engine,
    component: &Component,
    imports: &'a HostImports,
) -> Vec<&'a str> {
    let component_imports: std::collections::BTreeSet<String> = component
        .component_type()
        .imports(engine)
        .map(|(n, _)| n.to_string())
        .collect();

    imports
        .iter()
        .filter(|(iface, _)| !component_imports.contains(*iface))
        .map(|(iface, _)| iface)
        .collect()
}

/// Strip a `@x.y.z` version suffix from a fully-qualified interface
/// name (e.g. `host:onnx-runtime/runtime@0.1.0` → the
/// `host:onnx-runtime/runtime` prefix).  Returns `None` when the
/// input carries no `@` suffix.
///
/// Component-model interface names may or may not carry a version
/// suffix depending on how the WIT was authored; wasmtime's
/// component-type import iteration surfaces the full versioned form
/// while a `#[wit_resource(interface = "…")]` attribute typically
/// spells out the version-less prefix (mirroring how consumers
/// think of the interface).  This helper is how
/// [`wire_host_imports`] keys the [`host_resource_types`] map under
/// both forms so `HostResourceType::INTERFACE` lookups resolve
/// regardless of which convention the consumer picked.
fn strip_iface_version(iface: &str) -> Option<&str> {
    iface.rsplit_once('@').map(|(prefix, _)| prefix)
}

/// ADR-0029 Phase 6.22 — adapter implementation of
/// [`ReentryCapabilityImpl`]. Handed out from
/// [`HostCallCtxAdapter::reentry_capability`] inside a host handler
/// dispatched during a `call_export`. Reborrows the enclosing
/// store context and retains a wasmtime `Instance` handle so a
/// nested `call_export` can resolve exports on the same instance
/// that dispatched the host handler.
///
/// Lifetime: exists for exactly one host-handler frame.
/// `HostCallCtxAdapter::reentry_capability` returns a
/// `ReentryCapability<'b>` tying the reborrow's lifetime to the
/// `&mut self` borrow of the adapter, so the borrow-checker
/// guarantees the store reborrow doesn't outlive the outer call.
struct WasmtimeReentryCapability<'b> {
    store: wasmtime::StoreContextMut<'b, AdapterHostState>,
    instance: Instance,
}

impl<'b> ReentryCapabilityImpl<'b> for WasmtimeReentryCapability<'b> {
    fn call_export<'c>(
        &'c mut self,
        name: &'c str,
        args: &'c [Value],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'c>,
    >
    where
        'b: 'c,
    {
        Box::pin(async move {
            let func = crate::instance::resolve_export(&self.instance, &mut self.store, name)?;
            crate::instance::invoke_func(func, &mut self.store, args).await
        })
    }

    fn call_export_sync(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> RuntimeResult<Vec<Value>> {
        // Route through the sync export bridge to avoid a nested
        // `block_on` on the tokio executor thread — sync host
        // handlers may already sit on the same executor the outer
        // `call_export` is driving, so `.call_async().await`-shaped
        // reentry deadlocks.
        //
        // Name form matches [`Instance::call_export`]: either
        // `"iface#method"` for interface-scoped exports or a bare
        // export name for the root world.
        use wasmtime::AsContextMut;
        let (iface, method) = match name.split_once('#') {
            Some((i, m)) => (Some(i), m),
            None => (None, name),
        };
        // AdapterHostState carries the consumer's state; the sync
        // bridge is generic in `S: Send + 'static`, so we pass the
        // adapter's own state type here — same store data the
        // async path reborrows above.
        crate::sync_export_bridge::call_export(
            self.store.as_context_mut(),
            &self.instance,
            iface,
            method,
            args,
        )
    }
}

/// Strict-mode check: every interface the caller registered in
/// `imports` MUST appear as a `ComponentInstance` import on
/// `component`. Returns [`RuntimeError::MissingImport`] naming the
/// first unused interface otherwise.
///
/// Called from
/// [`crate::runtime::WasmtimeV48Runtime::instantiate`] when the
/// caller sets
/// [`wasmos_runtime_api::ExecutionContext::strict_host_registration`]
/// to `true`; the default instantiate path skips it and stays
/// permissive.
pub(crate) fn require_registrations_used(
    engine: &wasmtime::Engine,
    component: &Component,
    imports: &HostImports,
) -> RuntimeResult<()> {
    let unused = unused_registrations(engine, component, imports);
    if let Some(iface) = unused.first() {
        return Err(RuntimeError::MissingImport(MissingImportError::interface(
            (*iface).to_string(),
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_iface_version_removes_semver_suffix() {
        assert_eq!(
            strip_iface_version("host:onnx-runtime/runtime@0.1.0"),
            Some("host:onnx-runtime/runtime")
        );
        assert_eq!(
            strip_iface_version("host:artifact-service/service@0.2.1"),
            Some("host:artifact-service/service")
        );
    }

    #[test]
    fn strip_iface_version_returns_none_when_no_suffix() {
        assert_eq!(strip_iface_version("host:onnx-runtime/runtime"), None);
        assert_eq!(strip_iface_version("wasi:cli/stdin"), None);
    }

    #[test]
    fn strip_iface_version_uses_rightmost_at() {
        // Contrived: the caller should never produce an interface
        // name with an internal `@`, but the helper's split takes
        // the rightmost `@` so an `@`-in-name doesn't accidentally
        // eat a real version.
        assert_eq!(
            strip_iface_version("weird@thing/iface@0.1.0"),
            Some("weird@thing/iface")
        );
    }
}
