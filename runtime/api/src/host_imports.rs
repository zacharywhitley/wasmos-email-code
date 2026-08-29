//! Host-interface registration surface (ADR-0029 §9).
//!
//! > Instead of exposing a linker: `runtime.linker().define(...)`,
//! > WasmOS should potentially expose an import registration
//! > mechanism: `runtime.register_host_interface(...)`.
//!
//! This is that surface. Instead of the caller reaching into a
//! wasmtime `Linker`, the caller registers one [`HostCall`]
//! implementation per WIT interface; the adapter iterates the guest
//! component's imports on that interface and dispatches every method
//! through the single trait method — all at instantiate time, not
//! runtime-mutation.
//!
//! ## Per-instance, not per-runtime
//!
//! Host imports live on [`crate::ExecutionContext`], not on
//! [`crate::Runtime`], because different guests need different
//! host-interface implementations (a test instance gets a fake HTTP
//! client; a production instance gets the real one). Runtime stays
//! immutable-ish — `&self` on trait methods — and the shared linker
//! problem is deferred to Phase 3+ if we ever discover a workload
//! that benefits.
//!
//! ## Async by default
//!
//! [`HostCall::call`] is async. Sync host imports wrap in an `async
//! move` block — trivial in Rust. Async imports are load-bearing
//! (Phase 0 inventory: wasmos-runtime wires `add_to_linker_async`
//! in 11 sites; girder wires 4 async worlds). Making the API sync
//! and having consumers reach for `block_on` in async host contexts
//! deadlocks; we forbid that shape at the type level.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::RuntimeResult;
use crate::value::Value;

/// Adapter-facing trait exposing per-call services a
/// [`HostCall`] implementation may reach for during dispatch.
///
/// **Not for consumer use.** Consumers only see the opaque
/// [`HostCallContext`] wrapper. Each runtime adapter provides an
/// implementation that bridges to its native store/resource
/// machinery.
///
/// Landed at ADR-0029 Phase 6.2.b.2 to close the fresh-host-resource
/// gap in [`Value::Resource`] (see the design doc at
/// `docs/design/runtime-abstraction/phase-6-2-b-2-fresh-host-resource.md`).
/// Only method today is [`Self::new_host_resource`]; the trait is
/// deliberately extensible for future adapter → HostCall context
/// needs (WASI ctx access, cancellation tokens, tracing spans).
pub trait HostCallCtxImpl {
    /// Allocate a fresh host-owned resource handle bound to `rep`,
    /// returning a [`Value::Resource`] the HostCall can include in
    /// its return vec. The adapter allocates the underlying native
    /// resource (`wasmtime::component::ResourceAny` on the wasmtime
    /// adapters), registers it in its per-store handle table, and
    /// hands back a Value::Resource carrying the store_id + fresh
    /// handle_id.
    ///
    /// `interface` + `resource_name` MUST match a resource type
    /// declared by the guest component on a currently-instantiating
    /// HostImports-covered interface. Returns [`crate::RuntimeError`]
    /// if no such type is registered with the adapter (interface not
    /// in HostImports, or resource name not among the interface's
    /// WIT exports).
    ///
    /// `rep` is a host-defined 32-bit tag. Meaningful only to the
    /// emitting [`HostCall`] — the abstraction passes it through
    /// opaquely; the adapter uses it as the wasmtime resource's
    /// internal representation.
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value>;

    /// Recover the wasmtime `rep` a HostCall previously supplied to
    /// [`Self::new_host_resource`] from a [`Value::Resource`] the
    /// guest passed back.
    ///
    /// The rep is the host-defined 32-bit tag identifying a
    /// backend-owned handle; the abstraction's `Value::Resource`
    /// `handle_id` is a SEPARATE adapter-internal counter that
    /// changes per-lift (guest → host resource marshalling registers
    /// a fresh handle_id even for a resource the host previously
    /// emitted). Consumers that need to look up backend state by rep
    /// call this to bridge back.
    ///
    /// Landed at ADR-0029 Phase 6.2.b.3 for datalink-dynlink's
    /// `invoke` dispatch: the host mints a fresh handle in
    /// `resolve-by-id` (supplying rep=N + storing backend state at
    /// key N), guest calls invoke(handle, ...); the abstraction
    /// hands the host a Value::Resource with a fresh handle_id;
    /// resource_rep recovers N so the backend can look up its
    /// state.
    ///
    /// Returns [`crate::RuntimeError`] if the value isn't a
    /// [`Value::Resource`] or if no rep was recorded for the
    /// resource's `(store_id, handle_id)` — the latter happens for
    /// resources the guest created (never went through
    /// `new_host_resource`) or resources from a different store.
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32>;
}

/// The per-call context threaded through [`HostCall::call`]. Exposes
/// adapter services the HostCall may need during dispatch.
///
/// Constructed by the adapter for each host-call invocation and
/// dropped when the call returns. HostCalls that don't need any of
/// the exposed services can ignore the parameter; those that do
/// call methods like [`Self::new_host_resource`] inline.
///
/// See [`HostCallCtxImpl`] for the underlying adapter trait; this
/// wrapper hides the adapter's concrete type from consumers.
pub struct HostCallContext<'a> {
    inner: &'a mut (dyn HostCallCtxImpl + Send),
}

impl<'a> HostCallContext<'a> {
    /// **Adapter-facing.** Wrap an adapter's [`HostCallCtxImpl`] for
    /// passing into a [`HostCall::call`] invocation. Consumers
    /// receive contexts via HostCall — never construct one directly.
    ///
    /// The `Send` bound lets the wrapping HostCall future stay Send,
    /// which wasmtime's async host-call surface requires.
    pub fn new(inner: &'a mut (dyn HostCallCtxImpl + Send)) -> Self {
        Self { inner }
    }

    /// Allocate a fresh host-owned resource handle. See
    /// [`HostCallCtxImpl::new_host_resource`] for semantics.
    ///
    /// The returned [`Value::Resource`] can be included in the
    /// HostCall's return vec; the standard Value::Resource marshal
    /// path handles the guest-facing side.
    pub fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        self.inner.new_host_resource(interface, resource_name, rep)
    }

    /// Recover a host-supplied `rep` from a [`Value::Resource`]. See
    /// [`HostCallCtxImpl::resource_rep`] for semantics.
    pub fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        self.inner.resource_rep(value)
    }
}

/// A callback that implements one WIT interface's methods.
///
/// Registered against a WIT interface name (e.g. `"wasmos:host/websocket"`),
/// the callback fires when the guest component calls any method on
/// that interface. `method` is the WIT method name (e.g. `"open"`,
/// `"send"`, `"close"`); `args` are the guest's arguments already
/// marshalled through the [`Value`] abstraction; the returned
/// `Vec<Value>` becomes the guest-visible return.
///
/// ## Errors
///
/// Return an `Err(RuntimeError)` to signal a host-side failure.
/// Adapters translate to whatever their runtime uses for host-call
/// errors — for wasmtime, this becomes a guest-visible trap.
///
/// ## Threading
///
/// `Send + Sync + 'static` is required because the callback is
/// stored inside a `Store<AdapterHostState>` (which itself is `Send`
/// under the async-configured wasmtime).
#[async_trait]
pub trait HostCall: Send + Sync + 'static {
    /// Handle one guest-to-host call on the registered interface.
    ///
    /// `ctx` exposes per-call adapter services — today just fresh-
    /// host-resource allocation via
    /// [`HostCallContext::new_host_resource`]. HostCalls that don't
    /// need these services ignore the parameter.
    ///
    /// `method` is the WIT method name; `args` are the guest's
    /// arguments already lifted to [`Value`]; return value gets
    /// lowered back to the guest.
    ///
    /// ## Migration note (ADR-0029 Phase 6.2.b.2)
    ///
    /// This signature gained a `ctx: &mut HostCallContext<'_>`
    /// parameter at Phase 6.2.b.2. The context lets HostCalls that
    /// need to RETURN fresh host-owned resource handles to the guest
    /// (e.g. `compose:dynlink/linker.resolve-by-id` handing back a
    /// new `instance` handle) allocate them inline; without it, the
    /// abstraction had no way to serve host-created resource handles
    /// to guests. Consumers unaffected — HostCalls that don't
    /// allocate resources ignore the arg.
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;
}

/// The set of host interfaces a caller is registering for a specific
/// instantiation. Attached to [`crate::ExecutionContext`] via
/// [`crate::ExecutionContext::with_host_imports`].
///
/// ## Interface naming
///
/// Interface names follow WIT's `namespace:pkg/iface[@version]`
/// grammar. The adapter matches against the component's declared
/// imports — if the guest imports `wasmos:host/websocket@0.1.0`
/// and the caller registers `"wasmos:host/websocket@0.1.0"`, every
/// method the guest calls on that interface routes to the callback.
///
/// **Interface names must match the component's import verbatim**,
/// including the version tag when present. A `@0.1.0` registration
/// does NOT match a `@0.2.0` import — this deliberately prevents
/// silent version drift.
#[derive(Clone, Default)]
pub struct HostImports {
    /// Interface name → callback. `BTreeMap` for deterministic
    /// iteration order (cache-key + telemetry stability).
    pub(crate) interfaces: BTreeMap<String, Arc<dyn HostCall>>,
}

impl HostImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self { interfaces: BTreeMap::new() }
    }

    /// Register a callback for a WIT interface. Every method the
    /// guest calls on `iface` routes to `handler.call(method, args)`.
    ///
    /// The same interface registered twice with different handlers
    /// keeps the LAST registration — no error, deliberate silent
    /// override so a caller can build up an environment with a
    /// generic default handler and override specific interfaces.
    pub fn register(mut self, iface: impl Into<String>, handler: Arc<dyn HostCall>) -> Self {
        self.interfaces.insert(iface.into(), handler);
        self
    }

    /// Iterate the registered `(iface, handler)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Arc<dyn HostCall>)> {
        self.interfaces.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Look up a handler by interface name. Returns `None` when
    /// nothing is registered for that interface.
    ///
    /// Adapter-facing: the wasmtime LTS adapter calls this while
    /// walking a component's imports to decide whether a given
    /// interface should be wired.
    pub fn get(&self, iface: &str) -> Option<&Arc<dyn HostCall>> {
        self.interfaces.get(iface)
    }

    /// True when no interfaces are registered.
    pub fn is_empty(&self) -> bool {
        self.interfaces.is_empty()
    }

    /// Number of registered interfaces.
    pub fn len(&self) -> usize {
        self.interfaces.len()
    }
}

impl std::fmt::Debug for HostImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostImports")
            .field("interfaces", &self.interfaces.keys().collect::<Vec<_>>())
            .finish()
    }
}
