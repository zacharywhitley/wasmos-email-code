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
//! move` block — trivial in Rust. Making the API sync and having
//! consumers reach for `block_on` in async host contexts deadlocks;
//! we forbid that shape at the type level.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::{RuntimeError, RuntimeResult};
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
    /// Landed at ADR-0029 Phase 6.2.b.3 for interfaces where the
    /// host mints a fresh handle in one WIT method (supplying
    /// `rep=N` + storing backend state at key N), the guest holds
    /// the handle, and a later WIT method receives the handle back
    /// (`invoke(handle, …)`, `close(handle)`, …); the abstraction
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

    /// Return a type-erased mutable reference to the consumer's own
    /// store data, if the adapter chose to expose it to the handler.
    ///
    /// Populated by adapters that bridge a `HostCall` / `SyncHostCall`
    /// into a consumer's own wasmtime store — the bridge stashes
    /// `&mut S` (where `S` is the consumer's store data type) into
    /// this slot so a wasmos-native handler can operate on the store's
    /// state without holding its own `Arc<Mutex<...>>` clone.
    ///
    /// ## Retrieval
    ///
    /// Consumers call [`HostCallContext::consumer_state`] with a
    /// concrete type parameter; that method does the `downcast_mut`
    /// against this slot. The concrete-type API is safer than
    /// downcasting on the raw `dyn Any` here.
    ///
    /// ## Default
    ///
    /// Returns `None`. The wasmos adapter's built-in
    /// `wire_host_imports` (which owns its store data via
    /// [`crate::HostImports`]-attached [`HostCall`]) has no separate
    /// consumer state to expose; the consumer-migration bridges in
    /// `wasmos-runtime-wasmtime-v48::sync_bridge_resource` are the
    /// primary populators.
    ///
    /// ## Added in ADR-0029 Phase 6.2.h.5
    ///
    /// Backward-compatible: default returns `None` so every existing
    /// [`HostCallCtxImpl`] compiles unchanged.
    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        None
    }

    /// Return a live [`ReentryCapability`] bound to the enclosing
    /// call_export's store context, if this dispatch context
    /// supports host-callback reentry into the same instance.
    ///
    /// Populated by adapters that advertise the
    /// [`crate::capability::WASMOS_HOST_CALLBACK_REENTRY`]
    /// capability. Consumers reach this through
    /// [`HostCallContext::reentry`], which surfaces `None` here as
    /// a `RuntimeError::CapabilityUnavailable` rather than a silent
    /// skip — so a workload that requires reentry surfaces the gap
    /// loudly on an adapter that doesn't support it.
    ///
    /// ## Default
    ///
    /// Returns `None`. Adapters that support host-callback reentry
    /// override; adapters that don't (e.g. a hypothetical wamr
    /// adapter with no `Caller`-equivalent primitive) leave the
    /// default in place.
    ///
    /// ## Added
    ///
    /// ADR-0029 Phase 6.22. See
    /// `docs/design/runtime-abstraction/phase-6-22-async-safe-reentry.md`.
    fn reentry_capability<'a>(&'a mut self) -> Option<ReentryCapability<'a>> {
        None
    }

    /// Engine-independence arc Slice 4 — return the enclosing
    /// call's deadline, if any is set. Default `None` = no
    /// deadline plumbed.
    ///
    /// Adapters override to expose the deadline the caller passed
    /// via [`crate::ExecutionLimits::execution_deadline`], adjusted
    /// for wall-clock elapsed since the call started. Consumers
    /// reach it via [`HostCallContext::deadline`] to make
    /// deadline-aware decisions (short-circuit slow lookups,
    /// return partial results, etc.) without observing the
    /// adapter's specific timer/store type.
    fn deadline(&self) -> Option<std::time::Instant> {
        None
    }

    /// Engine-independence arc Slice 4 — cooperative cancellation
    /// check. Default `false`. Adapters override to return `true`
    /// when the enclosing call has been asked to stop
    /// (e.g. epoch-callback yielded with a cancel decision, or
    /// the consumer set a cancel flag on their state).
    ///
    /// Consumers reach it via [`HostCallContext::cancelled`] to
    /// bail out cooperatively — return early with a partial /
    /// empty result rather than continuing work the guest no
    /// longer wants.
    ///
    /// # Cancellation model
    ///
    /// Intentionally minimal — a sync `bool` check, no future,
    /// no CancellationToken. Adapters that want richer signalling
    /// (Notify, Waker) build on top; the trait keeps the
    /// engine-independent contract narrow enough that a
    /// non-tokio adapter (WAMR, browser) can satisfy it.
    fn cancelled(&self) -> bool {
        false
    }

    /// Engine-independence arc Slice 4 — task identifier for
    /// tracing / correlation. Default `None`.
    ///
    /// Adapters override to expose a stable u64 the caller can
    /// join across log lines (typically derived from the
    /// underlying async task or thread id). Consumers reach it
    /// via [`HostCallContext::task_id`] to stamp their own trace
    /// records.
    fn task_id(&self) -> Option<u64> {
        None
    }

    /// IAM arc — identity of the caller that initiated this host
    /// call, if the runtime authenticated one. Type-erased via
    /// `dyn Any + Send + Sync` so `wasmos-runtime-api` stays free
    /// of identity-domain types (design §6.1 lean-crate invariant).
    ///
    /// Consumers downcast to the concrete `AuthenticatedPrincipal`
    /// they expect (typically `iam_types::AuthenticatedPrincipal`)
    /// via [`HostCallContext::identity`].
    ///
    /// Same shape as [`Self::consumer_state`] — this is the read-
    /// only sibling: adapters populate the slot at
    /// [`HostCallContext::new`] time with the principal derived
    /// from token verification / mTLS handshake / other
    /// authentication step; host imports read it downcast to
    /// their expected type.
    ///
    /// # Default
    ///
    /// Returns `None`. Adapters that don't participate in the
    /// identity plane (test rigs, headless embedders) leave the
    /// default in place; unauthenticated calls also see `None`.
    ///
    /// # Cardinality
    ///
    /// One identity per host call. Multi-party (delegation /
    /// on-behalf-of) is a claim of the authenticated principal —
    /// carried inside the concrete `AuthenticatedPrincipal` shape,
    /// not by threading multiple identities through the context.
    fn identity(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        None
    }

    /// Construct a host-produced value stream — a
    /// `stream<T>` handle the guest reads from. Values arrive via
    /// the supplied `producer` iterator; each yielded `Value` is
    /// marshalled by the adapter to whatever wasm-level type the
    /// stream carries.
    ///
    /// # Semantics
    ///
    /// - `interface` + `resource_name`: same shape as
    ///   [`Self::new_host_resource`] — must match a stream-typed
    ///   guest import.
    /// - `producer`: an owned iterator over `RuntimeResult<Value>`.
    ///   Each item is lifted into the stream. `Err` items abort
    ///   the stream mid-flight.
    /// - Returns a [`Value::Stream`] the caller includes in its
    ///   return vec. The adapter takes ownership of the producer
    ///   and drives it lazily as the guest reads.
    ///
    /// # Default
    ///
    /// Returns [`RuntimeError::CapabilityUnavailable`] naming
    /// [`crate::capability::well_known::WASMOS_HOST_STREAM`] —
    /// deferred-plan Item 4 (database-api). Adapters that support
    /// WASI 0.3 stream construction override this method.
    /// Consumers who require streaming surface the gap loudly
    /// rather than silently degrading.
    ///
    /// # Rationale for `Box<dyn Iterator>` shape
    ///
    /// The trait method is object-safe (no generics), so
    /// `HostCallCtxImpl` stays a trait object. Adapters that want
    /// concrete producer types (e.g., wasmtime's typed
    /// [`StreamProducer<T>`]) implement the erased iterator by
    /// materialising to Val::Record + wrapping in a wit-bindgen-
    /// generated batch type.
    ///
    /// # Added
    ///
    /// Deferred-plan Item 4 (2026-09-25). See
    /// [`docs/design/database-api/deferred-items-plan.md`](
    /// ../../../docs/design/database-api/deferred-items-plan.md)
    /// for the sequencing.
    fn new_host_stream(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_HOST_STREAM.clone(),
                Vec::new(),
            ),
        ))
    }
}

/// Adapter-facing hook backing [`ReentryCapability`]. Each runtime
/// adapter that advertises
/// [`crate::capability::WASMOS_HOST_CALLBACK_REENTRY`] implements this.
///
/// The lifetime `'a` binds the reborrow to the host handler's stack
/// frame — analogous to how wasmtime's `Caller<'a, T>` binds its
/// store reborrow. Consumers never see this trait; they hold the
/// wrapper [`ReentryCapability`] and call its methods.
///
/// **Not for consumer use.**
pub trait ReentryCapabilityImpl<'a>: Send + 'a {
    /// Same shape as [`crate::Instance::call_export`], but
    /// reborrows the enclosing call_export's store context instead
    /// of taking `&mut Instance`. The returned future's lifetime is
    /// tied to `'b` so the borrow of the enclosing store is
    /// preserved.
    fn call_export<'b>(
        &'b mut self,
        name: &'b str,
        args: &'b [Value],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'b>>
    where
        'a: 'b;

    /// Sync sibling of [`Self::call_export`]. Used by sync host
    /// handlers (registered via [`HostImports::register_sync`]) that
    /// need to reenter the enclosing call without an
    /// `async`/`.await` — the async form's `block_on` deadlocks when
    /// the caller already sits on the tokio executor thread the
    /// outer `call_export` is driving.
    ///
    /// Adapters route this through their sync-export bridge (or the
    /// same store-reborrow the async path uses, driven synchronously
    /// via wasmtime's sync `Func::call`).
    ///
    /// # Default
    ///
    /// Returns [`RuntimeError::CapabilityUnavailable`] naming
    /// [`crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY`]
    /// with a `sync-reentry` note. Adapters that support sync
    /// reentry override.
    fn call_export_sync(&mut self, _name: &str, _args: &[Value]) -> RuntimeResult<Vec<Value>> {
        Err(RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY,
                Vec::new(),
            ),
        ))
    }
}

/// Consumer-facing handle to the enclosing call_export's store
/// context. Handed out by [`HostCallContext::reentry`] inside a host
/// handler that was dispatched from a call_export supporting
/// reentry.
///
/// ## Usage
///
/// ```rust,ignore
/// async fn my_host_handler(
///     &self,
///     ctx: &mut HostCallContext<'_>,
///     args: Vec<Value>,
/// ) -> RuntimeResult<Vec<Value>> {
///     let mut reentry = ctx.reentry()?;
///     let nested = reentry
///         .call_export("my:iface/thing#exec", &[/* args */])
///         .await?;
///     // ... use `nested` ...
/// }
/// ```
///
/// ## Constraints
///
/// - The `ReentryCapability` must be dropped before the host handler
///   returns; the store reborrow is invalid after the handler
///   yields control back to the outer call_export.
/// - Only reaches back into the SAME instance that dispatched this
///   host handler. Reentry across instances is a separate future
///   primitive (see the design doc's §Open questions).
///
/// ## Added
///
/// ADR-0029 Phase 6.22. See
/// `docs/design/runtime-abstraction/phase-6-22-async-safe-reentry.md`.
pub struct ReentryCapability<'a> {
    inner: Box<dyn ReentryCapabilityImpl<'a> + 'a>,
}

impl<'a> ReentryCapability<'a> {
    /// **Adapter-facing.** Wrap an adapter's
    /// [`ReentryCapabilityImpl`] so [`HostCallCtxImpl::reentry_capability`]
    /// can return it. Consumers receive [`ReentryCapability`]s from
    /// [`HostCallContext::reentry`] — never construct one directly.
    pub fn new(inner: Box<dyn ReentryCapabilityImpl<'a> + 'a>) -> Self {
        Self { inner }
    }

    /// Dispatch a nested guest export on the same instance that
    /// dispatched this host handler. Semantics match
    /// [`crate::Instance::call_export`] — same name-resolution
    /// (`iface#method` or bare export name), same value marshalling,
    /// same trap-to-`RuntimeError` mapping.
    pub async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        self.inner.call_export(name, args).await
    }

    /// Sync sibling of [`Self::call_export`]. Used by sync host
    /// handlers (registered via [`HostImports::register_sync`])
    /// that need to reenter the enclosing call from a sync body —
    /// the async form's `block_on` deadlocks when the caller sits
    /// on the tokio executor thread driving the outer `call_export`.
    ///
    /// # Errors
    ///
    /// `RuntimeError::CapabilityUnavailable` naming
    /// [`crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY`]
    /// when the adapter does not implement sync reentry. Same
    /// diagnostic taxonomy as [`Self::call_export`] otherwise.
    pub fn call_export_sync(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        self.inner.call_export_sync(name, args)
    }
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

    /// Construct a host-produced value stream. See
    /// [`HostCallCtxImpl::new_host_stream`] for semantics.
    ///
    /// Returns [`RuntimeError::CapabilityUnavailable`] on adapters
    /// that don't support the WASI 0.3 stream primitive.
    /// Deferred-plan Item 4 (database-api).
    pub fn new_host_stream(
        &mut self,
        interface: &str,
        resource_name: &str,
        producer: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
    ) -> RuntimeResult<Value> {
        self.inner
            .new_host_stream(interface, resource_name, producer)
    }

    /// Phase 6.7.e — typed convenience over [`Self::new_host_resource`]:
    /// look up `T::INTERFACE` + `T::NAME` from the
    /// [`crate::HostResourceType`] impl and hand back the
    /// [`Value::Resource`] the caller can include in its return
    /// vec (or embed in a `Value::Variant` / `Value::Record`
    /// payload).
    ///
    /// Consumer example:
    ///
    /// ```rust,ignore
    /// let id = self.alloc_resource_id();
    /// self.registries.insert(id, PendingScalarRegistry::default());
    /// let handle = ctx.new_typed_resource::<ScalarCallback>(id)?;
    /// Ok(vec![Value::Variant {
    ///     discriminant: "scalar".into(),
    ///     payload: Some(Box::new(handle)),
    /// }])
    /// ```
    pub fn new_typed_resource<T: crate::HostResourceType>(
        &mut self,
        rep: u32,
    ) -> RuntimeResult<Value> {
        self.inner.new_host_resource(T::INTERFACE, T::NAME, rep)
    }

    /// Phase 6.7.e — typed convenience over [`Self::resource_rep`].
    /// The `T` type parameter is a documentation aid; the underlying
    /// call ignores it (resource_rep returns whatever rep the host
    /// originally recorded — the abstraction doesn't type-check
    /// that the caller's `T` matches).
    ///
    /// Kept as a typed method so consumers can grep for calls by
    /// resource type + so a future adapter that DOES enforce the
    /// type match has a stable API surface.
    pub fn typed_resource_rep<T: crate::HostResourceType>(
        &mut self,
        value: &Value,
    ) -> RuntimeResult<u32> {
        let _ = std::marker::PhantomData::<T>;
        self.inner.resource_rep(value)
    }

    /// Phase 6.2.h.5 — recover the consumer's own store data as
    /// `&mut T`, if the adapter populated the consumer-state slot.
    ///
    /// Returns `None` when:
    /// - The adapter didn't populate the slot (default for
    ///   [`HostCallCtxImpl::consumer_state`] is `None` — the wasmos
    ///   adapter's own `wire_host_imports` doesn't expose consumer
    ///   state because its Store data is the adapter's
    ///   `AdapterHostState`, not the consumer's).
    /// - The slot IS populated but with a different concrete type
    ///   than `T` — the downcast fails and this returns `None`.
    ///
    /// ## Primary populators
    ///
    /// The consumer-migration bridges in
    /// `wasmos-runtime-wasmtime-v48::sync_bridge_resource` (Phase
    /// 6.2.h.4+) populate this slot with `&mut S` where `S` is the
    /// wasmtime `Store<S>` data type on the consumer side. A
    /// wasmos-native handler bridged into a consumer's own wasmtime
    /// linker pulls its state via `ctx.consumer_state::<S>()` rather
    /// than holding its own `Arc<Mutex<...>>` clone — matches the
    /// store's actual state, no coherence gap.
    ///
    /// Example — a bridged sync-shaped host handler reaching its
    /// consumer state:
    ///
    /// ```rust,ignore
    /// fn acquire_exclusive(
    ///     &self,
    ///     ctx: &mut HostCallContext<'_>,
    ///     path: String,
    /// ) -> RuntimeResult<Result<Resource<LockHandle>, String>> {
    ///     let state = ctx.consumer_state::<MyStoreState>()
    ///         .ok_or_else(|| RuntimeError::msg(
    ///             "no consumer state in ctx — the bridge should \
    ///              have populated it"))?;
    ///     match state.acquire_exclusive_lock(&path) { ... }
    /// }
    /// ```
    pub fn consumer_state<T: 'static>(&mut self) -> Option<&mut T> {
        self.inner.consumer_state()?.downcast_mut::<T>()
    }

    /// Engine-independence arc Slice 4 — deadline for the
    /// enclosing call, if any. See
    /// [`HostCallCtxImpl::deadline`] for the adapter-side contract
    /// and cancellation-model rationale. Consumers make
    /// deadline-aware decisions (short-circuit slow lookups,
    /// return partial results) without observing the adapter's
    /// specific timer/store type.
    ///
    /// Every use of this method is a candidate friction-ledger
    /// entry when the shape turns out insufficient (e.g. deadline
    /// changes need to be observable). See
    /// `docs/design/database-api/friction-ledger.md`.
    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.inner.deadline()
    }

    /// Engine-independence arc Slice 4 — cooperative cancellation
    /// check. See [`HostCallCtxImpl::cancelled`] for the
    /// adapter-side contract. Returns `true` when the enclosing
    /// call has been asked to stop; handler should bail out
    /// early with a partial / empty result rather than continuing
    /// work the guest no longer wants.
    pub fn cancelled(&self) -> bool {
        self.inner.cancelled()
    }

    /// Engine-independence arc Slice 4 — task identifier for
    /// tracing / correlation. See [`HostCallCtxImpl::task_id`].
    /// Stable u64 that can be joined across log lines.
    pub fn task_id(&self) -> Option<u64> {
        self.inner.task_id()
    }

    /// IAM arc — identity of the caller that initiated this host
    /// call, downcast to the concrete type the consumer expects
    /// (typically `iam_types::AuthenticatedPrincipal`).
    ///
    /// Returns `None` when:
    /// - the adapter doesn't populate identity (the
    ///   [`HostCallCtxImpl::identity`] default is `None`), or
    /// - the call was unauthenticated (adapter chose not to attach
    ///   a principal), or
    /// - the stored identity has a different concrete type than
    ///   `T` — the downcast fails and this returns `None`.
    ///
    /// The `T: 'static` bound matches
    /// [`std::any::Any`]'s requirement. The `dyn Any` slot is
    /// read-only through this accessor — see [`Self::consumer_state`]
    /// for the mutable sibling that carries adapter-bridged store
    /// state.
    ///
    /// # Design boundary
    ///
    /// `wasmos-runtime-api` deliberately does NOT depend on
    /// `iam-types`; the type-erased shape keeps runtime/api at
    /// the design §6.1 lean-crate posture. The concrete type lives
    /// in `iam-types`; adapters that authenticate callers box the
    /// principal into `dyn Any + Send + Sync` at construction and
    /// consumers downcast here.
    ///
    /// # Ambient accessor bridge
    ///
    /// `wasmos_identity::identity()` remains the tokio-`task_local`
    /// ambient accessor for callers that don't have a
    /// `HostCallContext` in scope (application code, async request
    /// pipelines outside a host handler). This method is the
    /// host-handler-side path — call it directly from a host import
    /// receiving a `&mut HostCallContext<'_>`.
    pub fn identity<T: 'static>(&self) -> Option<&T> {
        self.inner.identity()?.downcast_ref::<T>()
    }

    /// ADR-0029 Phase 6.22 — obtain a [`ReentryCapability`] bound to
    /// the enclosing call_export's store context. Lets a host
    /// handler dispatch nested guest exports on the same instance
    /// that dispatched it, without stashing raw pointers or
    /// thread-local state.
    ///
    /// Returns `Err(RuntimeError::CapabilityUnavailable(WASMOS_HOST_CALLBACK_REENTRY))`
    /// when the current adapter does not advertise the capability.
    /// Consumers that require reentry surface the gap loudly rather
    /// than silently skipping the nested call.
    ///
    /// ## Lifetime rules
    ///
    /// The returned handle borrows `self`, so it must be dropped
    /// before the host handler returns. The store reborrow the
    /// adapter set up is only valid for the duration of the
    /// enclosing host-callback frame; the borrow-checker enforces
    /// this by tying `ReentryCapability<'_>`'s lifetime to the
    /// `&mut HostCallContext<'_>` borrow.
    ///
    /// See the design doc at
    /// `docs/design/runtime-abstraction/phase-6-22-async-safe-reentry.md`
    /// for the shape and rationale.
    pub fn reentry(&mut self) -> RuntimeResult<ReentryCapability<'_>> {
        self.inner.reentry_capability().ok_or_else(|| {
            RuntimeError::CapabilityUnavailable(crate::CapabilityError::new(
                crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY.clone(),
                Vec::new(),
            ))
        })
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
    /// allocate them inline; without it, the abstraction had no way
    /// to serve host-created resource handles to guests. HostCalls
    /// that don't allocate resources ignore the arg.
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;

    /// Handle a resource-drop notification from the guest runtime.
    ///
    /// Fires when the guest gives up ownership of a resource handle
    /// on this interface — either an explicit drop of an `own<T>`
    /// handle or an implicit drop as the guest's resource table
    /// releases the entry. `resource_name` is the WIT resource name
    /// (e.g. `"lock-handle"` on the `duckdb:runtime/file-lock`
    /// interface); `rep` is the raw 32-bit representation the host
    /// originally minted for that handle (via
    /// [`HostCallContext::new_typed_resource`] or the equivalent
    /// adapter-side allocation).
    ///
    /// ## Default behaviour
    ///
    /// No-op. Interfaces whose host state fits entirely inside the
    /// resource's own guest-visible payload need nothing to happen at
    /// drop; the wasmtime component-model machinery releases the
    /// handle's table entry on its own. Consumers who allocated
    /// side-table state at
    /// [`HostCallContext::new_typed_resource`] time (a callback
    /// registry entry, a pending-registration slot, a file lock)
    /// override this method to release that state.
    ///
    /// ## Ergonomic path
    ///
    /// The `#[host_iface]` macro auto-routes any
    /// `#[method("[resource-drop]xxx")]` fn to this hook — consumers
    /// keep their existing per-resource drop handlers; the macro
    /// generates the dispatch. See the macro docs for the recognized
    /// signature.
    ///
    /// ## Errors
    ///
    /// Return an `Err(RuntimeError)` to signal a drop-side failure.
    /// Adapters translate to whatever the underlying runtime uses for
    /// destructor errors — for wasmtime, this becomes a trap on the
    /// guest call that dropped the handle (or on the enclosing
    /// instantiation if the drop is deferred). Drop handlers should
    /// avoid returning errors for expected paths (e.g. an unknown
    /// rep just means the host already released its side table);
    /// return `Ok(())` and log if useful.
    ///
    /// ## Added in ADR-0029 Phase 6.2.f
    ///
    /// This method has a default no-op body so pre-6.2.f
    /// implementors compile unchanged. Consumers who want drop
    /// dispatch either override it directly or use the macro path
    /// above.
    async fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    /// Belt-and-suspenders marker so adapters can detect at wire time
    /// whether an [`Arc<dyn HostCall>`] was actually a
    /// [`SyncHostCallAdapter`]-wrapped [`SyncHostCall`] (registered via
    /// [`HostImports::register_sync`]) rather than a generic async
    /// impl (registered via [`HostImports::register`]).
    ///
    /// Under [`crate::RuntimeConfig::sync_dispatch`], the adapter
    /// polls host handlers via `now_or_never` with no executor. A
    /// generic async impl whose body contains a real `.await` on a
    /// wakeable primitive will return `Poll::Pending` on first poll
    /// and panic at dispatch time. The `register` docstring above
    /// spells this contract out, but there is no compile-time way to
    /// enforce it — `register` takes `Arc<dyn HostCall>` and can't
    /// tell a Ready-on-first-poll async body from a genuinely-async
    /// one.
    ///
    /// `is_sync` is the runtime hook adapters use to surface a
    /// diagnostic at wire time when the sync_dispatch + async-register
    /// combo shows up. Default returns `false` (async), matching the
    /// async-by-default trait shape.
    /// [`SyncHostCallAdapter`] overrides to return `true`.
    ///
    /// The method deliberately takes `&self` rather than a `Self`
    /// generic so it dispatches through the vtable on `dyn HostCall`
    /// — the adapter iterates `HostImports::iter()` and calls this on
    /// the trait object directly, without knowing the concrete type.
    fn is_sync(&self) -> bool {
        false
    }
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

/// Body-shape classification of a registered host import — carried
/// so the adapter can route sync-bodied impls to the sync linker
/// helper (`add_to_linker_sync`) and async-bodied impls to the async
/// one (`add_to_linker_async`), without the consumer naming either
/// wire choice.
///
/// Introduced by the P2 sync/async axis close
/// (`docs/design/wasmos-api-redesign/p2-sync-async-close-plan.md`
/// Slice 1). Set internally by [`HostImports::register`] (Async) and
/// [`HostImports::register_sync`] (Sync). Consumer code never names
/// this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostImportShape {
    /// Default. Body is `async fn` and may `.await`. Routed via
    /// `add_to_linker_async` on wasmtime adapters.
    Async,
    /// Body is synchronous — guaranteed `Poll::Ready` on first poll
    /// per the [`SyncHostCallAdapter`] contract. Routed via
    /// `add_to_linker_sync` on wasmtime adapters so the adapter can
    /// avoid the async executor overhead and keep the store's
    /// `async_required` flag `false`.
    Sync,
}

/// The per-instance host-interface registration surface described in
/// the preceding module doc. Pair this with
/// [`crate::ExecutionContext::with_host_imports`] to attach a set of
/// registered interfaces to a guest instantiation.
/// Collection of host-provided imports a wasm guest can bind
/// at link time. Added placeholder doc so the crate's
/// `#![deny(missing_docs)]` lint stays satisfied; the real
/// surface documentation lives on the methods below.
#[derive(Clone, Default)]
pub struct HostImports {
    /// Interface name → callback. `BTreeMap` for deterministic
    /// iteration order (cache-key + telemetry stability).
    pub(crate) interfaces: BTreeMap<String, Arc<dyn HostCall>>,
    /// Interface name → body-shape classification. P2 Slice 1
    /// addition — adapters consult this to pick between the sync
    /// and async linker helpers without the consumer naming the
    /// wire choice. Entries written in lockstep with `interfaces`;
    /// absence of a key reads as the default [`HostImportShape::Async`].
    pub(crate) shapes: BTreeMap<String, HostImportShape>,
}

impl HostImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self {
            interfaces: BTreeMap::new(),
            shapes: BTreeMap::new(),
        }
    }

    /// Register a callback for a WIT interface. Every method the
    /// guest calls on `iface` routes to `handler.call(method, args)`.
    ///
    /// The same interface registered twice with different handlers
    /// keeps the LAST registration — no error, deliberate silent
    /// override so a caller can build up an environment with a
    /// generic default handler and override specific interfaces.
    ///
    /// # Contract under `RuntimeConfig::sync_dispatch`
    ///
    /// Handlers registered via `register` are POLLED FROM SYNC CONTEXT
    /// when the runtime's `sync_dispatch` config knob is on: the
    /// adapter drives them via `now_or_never` (see the v48 adapter's
    /// `poll_sync_handler`), NOT via a tokio or `futures::executor`
    /// runtime. Under sync_dispatch, a handler MUST be Ready on first
    /// poll — either register a genuinely-sync body via
    /// [`Self::register_sync`] (recommended: `SyncHostCallAdapter`
    /// guarantees Ready-on-first-poll) or ensure any `.await` your
    /// async handler contains yields Ready synchronously (e.g. an
    /// already-set `tokio::sync::Mutex` that can lock without waking
    /// the reactor). A handler that returns `Poll::Pending` under
    /// sync_dispatch will panic loudly at dispatch time — the sync
    /// facade cannot drive a genuinely-async body without engaging
    /// an executor, and nesting `futures::executor::block_on` under
    /// a callback chain (wasm → host → wasm → host) is refused with
    /// "cannot execute LocalPool from within another executor".
    ///
    /// Prefer [`Self::register_sync`] for handlers that don't need
    /// to `.await` — it makes the contract obvious at the call site.
    /// Wrap the handler registered under `iface` in a
    /// [`crate::policy::CapabilityPolicy`] decorator. Opt-in
    /// authority gate — see the `policy` module for the rationale
    /// and the `ExecutionContext::with_authority` shortcut.
    /// Returns `Err(RuntimeError::MissingImport)` if no handler
    /// is registered under `iface`.
    pub fn protect(
        mut self,
        iface: &str,
        policy: Arc<dyn crate::policy::CapabilityPolicy>,
    ) -> RuntimeResult<Self> {
        let existing = self.interfaces.get(iface).cloned().ok_or_else(|| {
            RuntimeError::MissingImport(crate::error::MissingImportError::interface(
                iface.to_string(),
            ))
        })?;
        let wrapped: Arc<dyn HostCall> =
            Arc::new(crate::policy::AuthorizedHostCall::new(existing, iface, policy));
        self.interfaces.insert(iface.to_string(), wrapped);
        Ok(self)
    }

    /// Register a callback for a WIT interface. Every method the
    /// guest calls on `iface` routes to `handler.call(method, args)`.
    /// Second registration under the same name silently overrides.
    pub fn register(mut self, iface: impl Into<String>, handler: Arc<dyn HostCall>) -> Self {
        let name: String = iface.into();
        self.shapes.insert(name.clone(), HostImportShape::Async);
        self.interfaces.insert(name, handler);
        self
    }

    /// Ergonomic sync sibling of [`Self::register`]. Wraps a
    /// [`SyncHostCall`] in [`SyncHostCallAdapter`] so the sync body
    /// runs verbatim inside the async host-call dispatch — no tokio
    /// bridging, no `block_on`. Consumers whose `impl Host for _`
    /// bodies are naturally sync reach for this instead of writing
    /// `async fn call { sync_body }`.
    ///
    /// Same silent-override semantics as [`Self::register`] on
    /// duplicate interface registration.
    ///
    /// This is the preferred registration path under
    /// `RuntimeConfig::sync_dispatch`: `SyncHostCallAdapter`
    /// guarantees `Poll::Ready` on first poll, matching the
    /// no-executor sync dispatch expectation. See [`Self::register`]
    /// for the sync_dispatch contract in detail.
    pub fn register_sync<S: SyncHostCall>(mut self, iface: impl Into<String>, handler: S) -> Self {
        let name: String = iface.into();
        self.shapes.insert(name.clone(), HostImportShape::Sync);
        #[allow(deprecated)] // internal use of the deprecated-public SyncHostCallAdapter
        self.interfaces.insert(
            name,
            Arc::new(SyncHostCallAdapter::new(handler)) as Arc<dyn HostCall>,
        );
        self
    }

    /// Look up the body-shape classification for a registered
    /// interface. Returns [`HostImportShape::Async`] by default when
    /// no shape was recorded (matches pre-P2 behaviour where every
    /// registered import routed through the async wire).
    ///
    /// Adapter-facing — the wasmtime adapters consult this to pick
    /// between `add_to_linker_sync` and `add_to_linker_async` per
    /// interface. Consumers never call this.
    pub fn shape_of(&self, iface: &str) -> HostImportShape {
        self.shapes
            .get(iface)
            .copied()
            .unwrap_or(HostImportShape::Async)
    }

    /// True when every registered interface is
    /// [`HostImportShape::Sync`]-bodied. Adapters use this at
    /// instantiate time to decide whether to install imports on the
    /// sync linker helper for the whole component (consistent with
    /// wasmtime's engine-level async_support constraint).
    ///
    /// `true` on an empty set (vacuously).
    pub fn all_sync(&self) -> bool {
        self.interfaces
            .keys()
            .all(|k| self.shape_of(k) == HostImportShape::Sync)
    }

    /// True when at least one registered interface is
    /// [`HostImportShape::Sync`]-bodied. The complement of
    /// [`Self::all_sync`] isn't quite the right check — an all-async
    /// set still wants the async wire. Adapters use this specifically
    /// to flag mixed sync/async sets (where the wire choice becomes
    /// non-trivial — Slice 2 open design question #1).
    pub fn any_sync(&self) -> bool {
        self.interfaces
            .keys()
            .any(|k| self.shape_of(k) == HostImportShape::Sync)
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

// ─── HostCallBuilder — consumer ergonomics (Phase 6.4) ─────────────
//
// A consumer HostCall impl today is boilerplate:
//
//     struct MyBackend { ... }
//     #[async_trait]
//     impl HostCall for MyBackend {
//         async fn call(
//             &self,
//             ctx: &mut HostCallContext<'_>,
//             method: &str,
//             args: Vec<Value>,
//         ) -> RuntimeResult<Vec<Value>> {
//             match method {
//                 "foo" => { ... }
//                 "bar" => { ... }
//                 other => Err(RuntimeError::msg(format!(
//                     "unknown method: {other}"))),
//             }
//         }
//     }
//
// HostCallBuilder collapses the ceremony into per-method
// registration:
//
//     use wasmos_runtime_api::{HostCallBuilder, MethodFuture};
//
//     let backend = HostCallBuilder::new()
//         .method("foo", |ctx, args| Box::pin(async move {
//             // ctx, args in scope; return Vec<Value>
//             Ok(vec![])
//         }))
//         .method("bar", |ctx, args| Box::pin(async move { ... }))
//         .build();
//
// Zero behavior change compared to the trait-impl form — the built
// HostCall matches on method name and dispatches to the registered
// closure. Unregistered method dispatches yield a clean
// `RuntimeError::msg` naming the missing method.
//
// Motivating benefit: reduces boilerplate for consumers with many
// host-import interfaces (dozens of interfaces × N methods each
// would otherwise need one `HostCall` impl per interface; the
// builder halves the ceremony per interface).

use std::future::Future;
use std::pin::Pin;

/// Future returned by a method handler registered on
/// [`HostCallBuilder`]. `Send` because wasmtime's async host-call
/// surface requires the returned future to be Send.
pub type MethodFuture<'a> = Pin<Box<dyn Future<Output = RuntimeResult<Vec<Value>>> + Send + 'a>>;

/// A single method's dispatch handler. Consumers usually register
/// closures; a blanket impl below covers that shape.
///
/// Two lifetimes on `dispatch`: `'a` is the outer borrow of `self`
/// + the mutable ctx borrow — the returned future is bound by this;
/// `'b` is the inner ctx lifetime (the underlying `dyn HostCallCtxImpl`
/// ref) which just has to outlive `'a`. Splitting them lets async_trait's
/// expansion of [`HostCall::call`] hand us the ctx with independent
/// outer/inner lifetimes without triggering a "must outlive" error.
pub trait MethodHandler: Send + Sync + 'static {
    /// Dispatch one method call. See [`HostCallBuilder`] docs for
    /// the registration pattern.
    fn dispatch<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut HostCallContext<'b>,
        args: Vec<Value>,
    ) -> MethodFuture<'a>;
}

/// Ergonomic wrapper: build a [`MethodHandler`] from an async block
/// without hand-writing the trait impl. Consumers do:
///
/// ```rust,ignore
/// use wasmos_runtime_api::method_handler;
///
/// let h = method_handler!(|ctx, args| async move {
///     // ctx: &mut HostCallContext<'_>, args: Vec<Value>
///     Ok(args)
/// });
/// ```
///
/// The macro expands to a private struct + `impl MethodHandler`
/// block, avoiding the closure-with-HRTB inference problem that
/// Rust's stable-2024 solver can't discharge cleanly.
#[macro_export]
macro_rules! method_handler {
    // The body must be an async-block expression (e.g. `async move
    // { ... }`); the macro pins it via Box::pin. Callers write
    // `method_handler!(|ctx, args| async move { ... })`.
    (|$ctx:ident, $args:ident| $body:expr) => {{
        struct __Handler;
        impl $crate::MethodHandler for __Handler {
            fn dispatch<'a, 'b: 'a>(
                &'a self,
                $ctx: &'a mut $crate::HostCallContext<'b>,
                $args: ::std::vec::Vec<$crate::Value>,
            ) -> $crate::MethodFuture<'a> {
                ::std::boxed::Box::pin($body)
            }
        }
        __Handler
    }};
}

/// Builder that assembles per-method handlers into a single
/// [`HostCall`] implementation. See the module-level docs for the
/// motivating pattern.
#[derive(Default)]
pub struct HostCallBuilder {
    methods: BTreeMap<String, Arc<dyn MethodHandler>>,
    /// Typed method registrations — checked FIRST at dispatch time.
    /// Grown at D2 polish (2026-09-02); mirror of
    /// [`SyncHostCallBuilder::typed_methods`] for the async path.
    typed_methods: BTreeMap<String, AsyncTypedMethodEntry>,
}

impl HostCallBuilder {
    /// Construct an empty builder.
    pub fn new() -> Self {
        Self {
            methods: BTreeMap::new(),
            typed_methods: BTreeMap::new(),
        }
    }

    /// Register a handler for `name`. Registering the same name
    /// twice keeps the LAST registration (silent override — matches
    /// [`HostImports::register`]).
    pub fn method<H: MethodHandler>(mut self, name: impl Into<String>, handler: H) -> Self {
        self.methods.insert(name.into(), Arc::new(handler));
        self
    }

    /// Async sibling of [`SyncHostCallBuilder::method_typed`].
    /// Register a typed async handler: instead of receiving a
    /// `Vec<Value>` and dispatching a `MethodFuture` manually, the
    /// closure declares its argument + return shape (see the same
    /// [`TypedHostArgs`] / [`TypedHostRet`] vocabulary the sync
    /// path uses) and the dispatch layer lifts + lowers around it.
    ///
    /// Consumers rarely construct a [`TypedMethodHandler`] impl
    /// by hand — the [`crate::typed_method_handler!`] macro
    /// expands an `async move { ... }` block into the right shape.
    ///
    /// # Perf shape
    ///
    /// Same scope as the sync typed path (slice 3): the
    /// `Vec<Value>` lift + return lower happen inside the erased
    /// dispatch fn, once per call, ergonomic gain today. The
    /// `Pin<Box<Future>>` construction the async trait needs is
    /// still on the critical path — that's an adapter-side
    /// optimization (route directly to the typed handler without
    /// packing a `Vec<Value>` at all), tracked separately.
    ///
    /// # Precedence
    ///
    /// Typed methods dispatch BEFORE untyped [`Self::method`]
    /// registrations for the same name. Same silent-override
    /// contract as the sync builder.
    pub fn method_typed<H, Args, Ret>(mut self, name: impl Into<String>, handler: H) -> Self
    where
        H: TypedMethodHandler<Args, Ret>,
        Args: TypedHostArgs,
        Ret: TypedHostRet,
    {
        let handler: Arc<dyn std::any::Any + Send + Sync> = Arc::new(handler);
        fn invoke<'a, H, Args, Ret>(
            handler: &'a (dyn std::any::Any + Send + Sync),
            ctx: &'a mut HostCallContext<'_>,
            args: Vec<Value>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'a>,
        >
        where
            H: TypedMethodHandler<Args, Ret>,
            Args: TypedHostArgs,
            Ret: TypedHostRet,
        {
            Box::pin(async move {
                let concrete = handler
                    .downcast_ref::<H>()
                    .expect("AsyncTypedMethodEntry: handler type erased incorrectly");
                let args = Args::from_values(args)?;
                let ret = concrete.call(ctx, args).await?;
                Ok(ret.to_values())
            })
        }
        self.typed_methods.insert(
            name.into(),
            AsyncTypedMethodEntry {
                handler,
                invoke: invoke::<H, Args, Ret>,
            },
        );
        self
    }

    /// Finalise into an `Arc<dyn HostCall>` ready to register on
    /// [`HostImports`].
    pub fn build(self) -> Arc<dyn HostCall> {
        Arc::new(BuiltHostCall {
            methods: self.methods,
            typed_methods: self.typed_methods,
        })
    }
}

/// The runtime type produced by [`HostCallBuilder::build`]. Not
/// public — consumers see it via `Arc<dyn HostCall>`.
struct BuiltHostCall {
    methods: BTreeMap<String, Arc<dyn MethodHandler>>,
    typed_methods: BTreeMap<String, AsyncTypedMethodEntry>,
}

#[async_trait]
impl HostCall for BuiltHostCall {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Typed FIRST — see `HostCallBuilder::method_typed`
        // precedence note.
        if let Some(typed) = self.typed_methods.get(method) {
            return typed.dispatch(ctx, args).await;
        }
        match self.methods.get(method) {
            Some(handler) => handler.dispatch(ctx, args).await,
            None => {
                let mut names: Vec<&str> = self
                    .methods
                    .keys()
                    .chain(self.typed_methods.keys())
                    .map(String::as_str)
                    .collect();
                names.sort_unstable();
                names.dedup();
                Err(crate::RuntimeError::msg(format!(
                    "HostCallBuilder: no handler registered for method {method:?}. \
                     Registered methods: {names:?}"
                )))
            }
        }
    }
}

// ────────────────────────────────────────────────────────────────────
// Sync sibling shapes.
//
// Motivating shape: some consumers' `impl Host for _` bodies are
// naturally sync (their backend does its work without awaiting),
// so every `HostCall::call` boils down to `async fn call {
// sync_body }` — a wrapper per method. Not a correctness or perf
// issue, but the wrappers add friction at every consumer with this
// shape. `SyncHostCall` + `SyncHostCallBuilder` +
// `sync_method_handler!` mirror the async surface but drop the
// `async fn` / `async move` boilerplate.
//
// At registration time we wrap the sync handler in an async adapter,
// so every adapter still sees the same `Arc<dyn HostCall>` shape as
// before — zero adapter-side change. The sync body runs on the
// calling thread; there's no tokio bridging, no `block_on`, no
// runtime handle threading. The adapter's async call site just
// gets a future that resolves immediately with the sync result.
//
// Consumers can use whichever surface fits their handler:
//   • Async body → `HostCallBuilder` + `method_handler!` (unchanged)
//   • Sync body  → `SyncHostCallBuilder` + `sync_method_handler!`
//   • Full trait impl → `impl HostCall` (async) or `impl SyncHostCall`;
//     the latter gets wrapped by `SyncHostCallAdapter` at registration.
// Registration goes through `HostImports::register` (async) or
// `HostImports::register_sync` (sync), the latter doing the wrap.
// ────────────────────────────────────────────────────────────────────

/// Sync sibling of [`MethodHandler`]. Dispatch runs synchronously —
/// no future, no boxing, no async_trait expansion. See the
/// `sync_method_handler!` macro (crate-exported) for the ergonomic
/// wrapper that turns a closure into an implementor.
///
/// The trait's dispatch signature is the sync equivalent of
/// [`MethodHandler::dispatch`]: same ctx + args in, same
/// `RuntimeResult<Vec<Value>>` out, minus the `MethodFuture` return.
pub trait SyncMethodHandler: Send + Sync + 'static {
    /// Dispatch one method call synchronously.
    fn dispatch(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;
}

/// Ergonomic wrapper: build a [`SyncMethodHandler`] from a closure
/// without hand-writing the trait impl. Mirror of the
/// `method_handler!` macro but the body is a plain expression (not
/// an `async move { ... }`).
///
/// ```rust,ignore
/// use wasmos_runtime_api::sync_method_handler;
///
/// let h = sync_method_handler!(|_ctx, args| {
///     // ctx: &mut HostCallContext<'_>, args: Vec<Value>
///     Ok(args)
/// });
/// ```
///
/// The macro expands to a private struct + `impl SyncMethodHandler`
/// block, matching the pattern in [`method_handler!`] so consumers
/// don't have to guess.
#[macro_export]
macro_rules! sync_method_handler {
    // The body is a plain expression returning
    // RuntimeResult<Vec<Value>>. Callers write
    // `sync_method_handler!(|ctx, args| { ... })`.
    (|$ctx:ident, $args:ident| $body:expr) => {{
        struct __Handler;
        impl $crate::SyncMethodHandler for __Handler {
            fn dispatch(
                &self,
                $ctx: &mut $crate::HostCallContext<'_>,
                $args: ::std::vec::Vec<$crate::Value>,
            ) -> $crate::RuntimeResult<::std::vec::Vec<$crate::Value>> {
                $body
            }
        }
        __Handler
    }};
}

/// Sync sibling of [`HostCall`]. Implementors write plain `fn call`
/// instead of `async fn call`. See the module-level docstring for
/// the motivating pattern (naturally-sync `impl Host for MyBackend`
/// bodies).
///
/// Registered on [`HostImports`] via [`HostImports::register_sync`],
/// which wraps the impl in [`SyncHostCallAdapter`] so the adapter
/// surface sees the same `Arc<dyn HostCall>` shape as before.
pub trait SyncHostCall: Send + Sync + 'static {
    /// Handle one guest-to-host call on the registered interface.
    /// Same contract as [`HostCall::call`] but sync.
    fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;

    /// Sync sibling of [`HostCall::on_resource_drop`]. Same contract,
    /// no `.await`. Default no-op; see [`HostCall::on_resource_drop`]
    /// for the full semantics and the `#[host_iface(sync)]` macro's
    /// auto-routing of `#[method("[resource-drop]xxx")]` fns to this
    /// hook.
    fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<()> {
        Ok(())
    }
}

/// Adapter that turns any [`SyncHostCall`] into an [`HostCall`] by
/// wrapping its sync body in an immediately-ready future. No tokio
/// bridging — the future resolves on the first poll.
///
/// Consumers rarely construct this directly; use
/// [`HostImports::register_sync`] instead. The type is public so
/// downstream code that keeps `Arc<dyn HostCall>` in its own
/// collections can build one explicitly.
///
/// **Deprecated as of P2 Slice 5 (2026-10-01).** The P2 sync/async
/// axis close
/// (`docs/design/wasmos-api-redesign/p2-sync-async-close-plan.md`)
/// retires manual `SyncHostCallAdapter::new(_)` wrapping in favour of
/// `HostImports::register_sync(iface, impl)`, which handles the
/// wrapping internally. Zero in-tree consumers construct this type
/// directly; keep for one release window to let external repos drop
/// explicit uses, then downgrade to `pub(crate)` in Slice 6.
#[deprecated(
    since = "0.5.0",
    note = "construct via HostImports::register_sync(iface, impl) — see docs/design/wasmos-api-redesign/p2-sync-async-close-plan.md Slice 5"
)]
pub struct SyncHostCallAdapter<S: SyncHostCall> {
    inner: S,
}

#[allow(deprecated)]
impl<S: SyncHostCall> SyncHostCallAdapter<S> {
    /// Wrap `inner` so it satisfies [`HostCall`].
    pub fn new(inner: S) -> Self {
        Self { inner }
    }
}

#[async_trait]
#[allow(deprecated)]
impl<S: SyncHostCall> HostCall for SyncHostCallAdapter<S> {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // No `.await` inside — the wrapping future returns Ready on
        // first poll and the adapter sees the sync result verbatim.
        self.inner.call(ctx, method, args)
    }

    async fn on_resource_drop(
        &self,
        ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        // Same sync-through-async wrapping as `call`. Sync SyncHostCall
        // impls whose backend needs no drop dispatch inherit the
        // default no-op via the trait default, so this forwards a
        // no-op without any per-consumer boilerplate.
        self.inner.on_resource_drop(ctx, resource_name, rep)
    }

    /// Override the trait default: a [`SyncHostCallAdapter`] wraps
    /// a genuine [`SyncHostCall`], so it is guaranteed
    /// Ready-on-first-poll under `sync_dispatch`. Consumers who reach
    /// this path via [`HostImports::register_sync`] therefore never
    /// trigger the adapter's `sync_dispatch + async-register`
    /// diagnostic.
    fn is_sync(&self) -> bool {
        true
    }
}

/// Builder that assembles per-method sync handlers into a single
/// [`HostCall`] implementation. Sync mirror of [`HostCallBuilder`];
/// `build()` returns the same `Arc<dyn HostCall>` shape so the two
/// paths compose interchangeably at the registration site.
#[derive(Default)]
pub struct SyncHostCallBuilder {
    methods: BTreeMap<String, Arc<dyn SyncMethodHandler>>,
    /// Typed method registrations — checked first at dispatch time
    /// (see [`BuiltSyncHostCall::call`]). Grown at D2 typed-args
    /// slice 3 (2026-09-02); consumers register via
    /// [`SyncHostCallBuilder::method_typed`].
    typed_methods: BTreeMap<String, SyncTypedMethodEntry>,
}

impl SyncHostCallBuilder {
    /// Construct an empty builder.
    pub fn new() -> Self {
        Self {
            methods: BTreeMap::new(),
            typed_methods: BTreeMap::new(),
        }
    }

    /// Register a handler for `name`. Registering the same name
    /// twice keeps the LAST registration (silent override — matches
    /// [`HostCallBuilder::method`]).
    pub fn method<H: SyncMethodHandler>(mut self, name: impl Into<String>, handler: H) -> Self {
        self.methods.insert(name.into(), Arc::new(handler));
        self
    }

    /// ADR-0029 D2 slice 3 — register a TYPED handler. Instead of
    /// receiving a `Vec<Value>` and unpacking manually, the closure
    /// declares its argument + return shape (see [`TypedHostArgs`]
    /// / [`TypedHostRet`] for the vocabulary), and the dispatch
    /// layer lifts + lowers around it.
    ///
    /// ```rust,ignore
    /// use wasmos_runtime_api::SyncHostCallBuilder;
    /// let hc = SyncHostCallBuilder::new()
    ///     .method_typed(
    ///         "now",
    ///         |_ctx, _: ()| -> wasmos_runtime_api::RuntimeResult<u64> {
    ///             Ok(1_700_000_000)
    ///         },
    ///     )
    ///     .method_typed(
    ///         "add",
    ///         |_ctx, (a, b): (i32, i32)|
    ///             -> wasmos_runtime_api::RuntimeResult<i32>
    ///         { Ok(a + b) },
    ///     )
    ///     .build();
    /// ```
    ///
    /// # Precedence
    ///
    /// Typed methods dispatch BEFORE untyped [`Self::method`]
    /// registrations for the same name, so a consumer mid-migration
    /// gets the typed path. Registering the same name twice via
    /// `method_typed` keeps the LAST registration (same silent
    /// override as [`Self::method`]).
    ///
    /// # Adapter-side note
    ///
    /// The `Vec<Value>` lift still happens here — it's inside
    /// `TypedHostArgs::from_values`, once, before the closure runs.
    /// Ergonomic gain today; a follow-up slice can teach adapters
    /// (v48 async_bridge / sync_bridge) to route directly to a
    /// typed handler without a `Vec<Value>` build.
    pub fn method_typed<H, Args, Ret>(mut self, name: impl Into<String>, handler: H) -> Self
    where
        H: SyncTypedMethodHandler<Args, Ret>,
        Args: TypedHostArgs,
        Ret: TypedHostRet,
    {
        let handler: Arc<dyn std::any::Any + Send + Sync> = Arc::new(handler);
        fn invoke<H, Args, Ret>(
            handler: &(dyn std::any::Any + Send + Sync),
            ctx: &mut HostCallContext<'_>,
            args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>>
        where
            H: SyncTypedMethodHandler<Args, Ret>,
            Args: TypedHostArgs,
            Ret: TypedHostRet,
        {
            let concrete = handler
                .downcast_ref::<H>()
                .expect("SyncTypedMethodEntry: handler type erased incorrectly");
            let args = Args::from_values(args)?;
            let ret = <H as SyncTypedMethodHandler<Args, Ret>>::call(concrete, ctx, args)?;
            Ok(ret.to_values())
        }
        self.typed_methods.insert(
            name.into(),
            SyncTypedMethodEntry {
                handler,
                invoke: invoke::<H, Args, Ret>,
            },
        );
        self
    }

    /// Finalise into an `Arc<dyn HostCall>` ready to register on
    /// [`HostImports`]. The returned handler dispatches
    /// synchronously; the async wrapping is an immediately-ready
    /// future that resolves on first poll.
    pub fn build(self) -> Arc<dyn HostCall> {
        Arc::new(BuiltSyncHostCall {
            methods: self.methods,
            typed_methods: self.typed_methods,
        })
    }
}

/// The runtime type produced by [`SyncHostCallBuilder::build`]. Not
/// public — consumers see it via `Arc<dyn HostCall>`.
struct BuiltSyncHostCall {
    methods: BTreeMap<String, Arc<dyn SyncMethodHandler>>,
    /// Typed handlers — dispatched with precedence over
    /// `methods`. See [`SyncHostCallBuilder::method_typed`].
    typed_methods: BTreeMap<String, SyncTypedMethodEntry>,
}

#[async_trait]
impl HostCall for BuiltSyncHostCall {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Typed handlers checked FIRST — a consumer that registered
        // both a typed and an untyped handler for the same method
        // (e.g. mid-migration) gets the typed dispatch. Precedence
        // documented on `SyncHostCallBuilder::method_typed`.
        if let Some(typed) = self.typed_methods.get(method) {
            return typed.dispatch(ctx, args);
        }
        match self.methods.get(method) {
            Some(handler) => handler.dispatch(ctx, args),
            None => {
                // D2 slice 3 polish (2026-09-02): list BOTH untyped
                // and typed registrations. A consumer that
                // registered only typed methods and mis-typed a
                // name previously saw an empty registered list;
                // now the typed_methods keys surface too.
                let mut names: Vec<&str> = self
                    .methods
                    .keys()
                    .chain(self.typed_methods.keys())
                    .map(String::as_str)
                    .collect();
                names.sort_unstable();
                names.dedup();
                Err(crate::RuntimeError::msg(format!(
                    "SyncHostCallBuilder: no handler registered for method {method:?}. \
                     Registered methods: {names:?}"
                )))
            }
        }
    }

    /// Override the trait default: every registered handler in a
    /// [`SyncHostCallBuilder`] is a [`SyncMethodHandler`] or
    /// [`SyncTypedMethodHandler`] — the `async fn call` body above
    /// returns `Ready` on first poll, so this builder's output is
    /// safe under `sync_dispatch`. Consumers registering the resulting
    /// `Arc<dyn HostCall>` via [`HostImports::register`] (rather than
    /// `register_sync`) therefore don't trigger the adapter's
    /// diagnostic.
    fn is_sync(&self) -> bool {
        true
    }
}

// ────────────────────────────────────────────────────────────────────
// ADR-0029 D2 typed-args slice 3 (2026-09-02) — typed method handlers
// on the SyncHostCallBuilder path.
//
// Sibling of the `TypedCoreImportFn` / `register_typed` path on
// CoreImports (slice 1, landed at wasmos 50ee5d4e). Consumers whose
// per-method handler signatures fit the typed Args/Ret vocabulary
// (primitives + `()` + String + Bytes + Option<T> + tuples arity 2-6)
// register a typed closure via `SyncHostCallBuilder::method_typed`
// and skip the per-call `Vec<Value>` unpack ceremony in the handler
// body.
//
// # Perf shape (api layer only in this slice)
//
// This slice lands the API surface + dispatch storage. The
// `Vec<Value>` unpack still runs — inside `TypedHostArgs::from_values`,
// once, before invoking the handler with the typed args. Compared
// to the untyped path where every handler body does its own
// `match args.as_slice() { [Value::S32(a), ...] => ..., other => Err }`,
// the typed path centralises + monomorphises that lift. Ergonomic
// win today; adapter-side wiring (v48 async_bridge / sync_bridge
// routing directly to typed handlers, skipping the `Vec<Value>`
// build entirely) is a follow-up slice.
//
// Corresponds to CoreImports slice 1 shape: api-only, adapter
// dispatch tracked separately.
//
// # Type vocabulary
//
// Covers: bool, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64,
// char, String, Bytes, () (unit), Option<T>, tuples of arity 2-6.
// Composable — `Option<Option<i32>>` and `(String, Vec<u8>)` shapes
// work by structural recursion. Not covered: records, variants,
// enums, flags, plain Vec<T> for T != u8 (use Bytes for u8 lists),
// Map, FixedLengthList, Resource. Handlers whose signature isn't
// expressible in the typed vocabulary keep using
// `SyncHostCallBuilder::method` unchanged.
// ────────────────────────────────────────────────────────────────────

/// Lift a `Vec<Value>` (as it appears on the wire) into typed
/// arguments for a [`SyncTypedMethodHandler`]. Failure carries a
/// diagnostic naming the expected shape and what was found —
/// consumers writing wrong registrations get a legible error, not
/// a silent variant mismatch.
///
/// Impl'd for the primitive + tuple + option + string/bytes
/// vocabulary listed on the module section docstring above.
pub trait TypedHostArgs: Send + Sized + 'static {
    /// Lift a wire `Vec<Value>` into the typed args shape, or
    /// return a shape-mismatch [`RuntimeError`].
    fn from_values(vals: Vec<Value>) -> RuntimeResult<Self>;
}

/// Lower a typed return into a `Vec<Value>` for the adapter. Same
/// vocabulary as [`TypedHostArgs`]; `()` lowers to an empty vec so
/// unit-return methods produce the right wire shape without extra
/// consumer boilerplate.
pub trait TypedHostRet: Send + 'static {
    /// Lower into a wire `Vec<Value>`.
    fn to_values(self) -> Vec<Value>;
}

/// Priority 3 (2026-09-24) — marker for a Rust type that a
/// consumer passes as typed args to a guest export via
/// [`crate::Instance::call_typed_export`] or
/// [`crate::TypedExportHandle::call`]. Semantic direction is the
/// mirror of [`TypedHostRet`]: on the host-import side,
/// `TypedHostRet::to_values` lowers a host handler's RETURN. On the
/// guest-export side, the same `to_values` lowers the consumer's
/// ARGS. Blanket impl'd so any type in the existing
/// `TypedHostRet` vocabulary (primitives, tuples up to arity 6,
/// unit, `()`) is a valid Args shape at zero migration cost.
pub trait TypedExportArgs: TypedHostRet {}
impl<T: TypedHostRet> TypedExportArgs for T {}

/// Priority 3 (2026-09-24) — marker for a Rust type a consumer
/// receives as the typed return from a guest export via
/// [`crate::Instance::call_typed_export`] or
/// [`crate::TypedExportHandle::call`]. Semantic direction is the
/// mirror of [`TypedHostArgs`]: on the host-import side,
/// `TypedHostArgs::from_values` lifts arriving args. On the
/// guest-export side, the same `from_values` lifts the guest's
/// returned Ret. Blanket impl'd over the same vocabulary as
/// `TypedHostArgs`.
pub trait TypedExportRet: TypedHostArgs {}
impl<T: TypedHostArgs> TypedExportRet for T {}

/// Priority 3 follow-up (2026-09-24) — opt a user-defined type
/// implementing [`crate::WitBridge`] (records via
/// `#[derive(WitRecord)]`, variants via `#[derive(WitVariant)]`,
/// enums via `#[derive(WitEnum)]`, or any hand-written
/// `impl WitBridge`) into typed host + export dispatch. Expands
/// the vocabulary beyond the primitives / tuples / containers
/// wasmos ships with, at ONE macro invocation per user type.
///
/// # Usage
///
/// ```rust,ignore
/// use wasmos_runtime_api::{WitRecord, WitBridge, impl_typed_host_for_wit_bridge};
///
/// #[derive(WitRecord, WitBridge)]
/// struct Point { x: i32, y: i32 }
///
/// impl_typed_host_for_wit_bridge!(Point);
///
/// // Point is now usable in Instance::call_typed_export /
/// // TypedExportHandle / TypedHostArgs / TypedHostRet slots.
/// ```
///
/// # Why not a blanket impl?
///
/// A blanket `impl<T: WitBridge> TypedHostArgs for T` would
/// conflict with the per-primitive impls this file ships (i32,
/// String, etc.) — each primitive would then have two impl
/// candidates. The opt-in macro lets user types add typed
/// dispatch without touching the impl-coherence surface.
///
/// # Send + 'static
///
/// The macro requires the wrapped type to be `Send + 'static`
/// (both required by `TypedHostArgs` / `TypedHostRet`). Types
/// that aren't `Send` (unusual for wit-derived types) will fail
/// to compile at the macro invocation with a clean rustc bound
/// error.
#[macro_export]
macro_rules! impl_typed_host_for_wit_bridge {
    ($ty:ty) => {
        impl $crate::TypedHostArgs for $ty {
            fn from_values(
                mut vals: ::std::vec::Vec<$crate::Value>,
            ) -> $crate::RuntimeResult<Self> {
                if vals.len() != 1 {
                    return ::std::result::Result::Err($crate::RuntimeError::msg(::std::format!(
                        "expected 1 value for {}, got {}",
                        ::std::stringify!($ty),
                        vals.len(),
                    )));
                }
                <$ty as $crate::WitBridge>::from_value(vals.pop().unwrap())
            }
        }
        impl $crate::TypedHostRet for $ty {
            fn to_values(self) -> ::std::vec::Vec<$crate::Value> {
                ::std::vec![<$ty as $crate::WitBridge>::to_value(&self)]
            }
        }
    };
}

/// A method handler whose signature is typed rather than
/// `Vec<Value>`-typed. Blanket-impl'd for closures of shape
/// `Fn(&mut HostCallContext<'_>, Args) -> RuntimeResult<Ret>` where
/// `Args: TypedHostArgs` and `Ret: TypedHostRet`.
///
/// Consumers rarely name this trait — they pass a closure to
/// [`SyncHostCallBuilder::method_typed`], and the blanket impl
/// picks it up.
pub trait SyncTypedMethodHandler<Args, Ret>: Send + Sync + 'static {
    /// Dispatch synchronously with typed args, return typed result.
    fn call(&self, ctx: &mut HostCallContext<'_>, args: Args) -> RuntimeResult<Ret>;
}

impl<F, Args, Ret> SyncTypedMethodHandler<Args, Ret> for F
where
    F: Fn(&mut HostCallContext<'_>, Args) -> RuntimeResult<Ret> + Send + Sync + 'static,
    Args: TypedHostArgs,
    Ret: TypedHostRet,
{
    fn call(&self, ctx: &mut HostCallContext<'_>, args: Args) -> RuntimeResult<Ret> {
        (self)(ctx, args)
    }
}

/// Erased typed-method entry. Stored inside
/// [`BuiltSyncHostCall::typed_methods`]; the concrete `Args`/`Ret`
/// generics live inside the fn-pointer `invoke` which does the
/// lift + dispatch + lower on each call.
///
/// Modelled on `TypedCoreImport` in [`crate::core_imports`] — same
/// erasure shape, different value type (`Value` vs `CoreValue`).
#[derive(Clone)]
pub struct SyncTypedMethodEntry {
    handler: Arc<dyn std::any::Any + Send + Sync>,
    invoke: for<'ctx> fn(
        handler: &'ctx (dyn std::any::Any + Send + Sync),
        ctx: &'ctx mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>,
}

impl SyncTypedMethodEntry {
    /// Dispatch: lift `args`, invoke handler, lower return.
    pub fn dispatch(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        (self.invoke)(&*self.handler, ctx, args)
    }
}

impl std::fmt::Debug for SyncTypedMethodEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncTypedMethodEntry")
            .finish_non_exhaustive()
    }
}

// ── TypedHostArgs / TypedHostRet primitive impls ─────────────────
//
// Each scalar impl accepts the naturally-matched Value variant.
// Same "expected [Value::X]" diagnostic shape as the CoreImports
// typed path for consistency.

macro_rules! typed_scalar_impl {
    ($ty:ty, $variant:ident) => {
        impl TypedHostArgs for $ty {
            fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
                if vals.len() != 1 {
                    return Err(crate::RuntimeError::msg(format!(
                        "expected 1 value, got {}",
                        vals.len()
                    )));
                }
                match vals.pop().unwrap() {
                    Value::$variant(v) => Ok(v),
                    other => Err(crate::RuntimeError::msg(format!(
                        "expected [Value::{}], got {other:?}",
                        stringify!($variant)
                    ))),
                }
            }
        }
        impl TypedHostRet for $ty {
            fn to_values(self) -> Vec<Value> {
                vec![Value::$variant(self)]
            }
        }
    };
}
typed_scalar_impl!(bool, Bool);
typed_scalar_impl!(i32, S32);
typed_scalar_impl!(i64, S64);
typed_scalar_impl!(u8, U8);
typed_scalar_impl!(u32, U32);
typed_scalar_impl!(u64, U64);
typed_scalar_impl!(f32, F32);
typed_scalar_impl!(f64, F64);
typed_scalar_impl!(char, Char);
typed_scalar_impl!(String, String);

// i8, i16, u16 — signed 8/16 and unsigned 16 don't have their own
// Value variants (they widen at wire time), so map to the closest
// carrier. Consumers writing typed handlers for `i8` args see
// values arrive as Value::S32 (wit lift widens the 8-bit type);
// same for u16 → U32. This keeps the typed path expressive without
// growing the Value vocabulary.
impl TypedHostArgs for i8 {
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::S32(v) => Ok(v as i8),
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::S32] (widened i8 carrier), got {other:?}"
            ))),
        }
    }
}
impl TypedHostRet for i8 {
    fn to_values(self) -> Vec<Value> {
        vec![Value::S32(self as i32)]
    }
}
impl TypedHostArgs for i16 {
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::S32(v) => Ok(v as i16),
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::S32] (widened i16 carrier), got {other:?}"
            ))),
        }
    }
}
impl TypedHostRet for i16 {
    fn to_values(self) -> Vec<Value> {
        vec![Value::S32(self as i32)]
    }
}
impl TypedHostArgs for u16 {
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::U32(v) => Ok(v as u16),
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::U32] (widened u16 carrier), got {other:?}"
            ))),
        }
    }
}
impl TypedHostRet for u16 {
    fn to_values(self) -> Vec<Value> {
        vec![Value::U32(self as u32)]
    }
}

// Bytes (from the re-exported bytes crate) accepts Value::Bytes.
// Handlers taking `Vec<u8>` args should use `bytes::Bytes` in the
// typed signature — the underlying Value::Bytes carries the same
// payload without a Vec<Value::U8> per-byte allocation.
impl TypedHostArgs for crate::Bytes {
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::Bytes(b) => Ok(b),
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::Bytes], got {other:?}"
            ))),
        }
    }
}
impl TypedHostRet for crate::Bytes {
    fn to_values(self) -> Vec<Value> {
        vec![Value::Bytes(self)]
    }
}

// Value itself: single-slot arg accepting any single Value shape.
// Used by consumers who don't need static-typing on a particular
// export's Args or Ret — the typed method still runs (skips manual
// vec construction), but the untyped Value is threaded through.
// Priority 3 follow-up: unblocks ducklink's opaque-payload dispatch
// (`Result<loadresult, duckerror>` where both sides are treated as
// opaque values by the caller).
impl TypedHostArgs for Value {
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value for Value, got {}",
                vals.len()
            )));
        }
        Ok(vals.pop().unwrap())
    }
}
impl TypedHostRet for Value {
    fn to_values(self) -> Vec<Value> {
        vec![self]
    }
}

// () (unit): 0 args in, 0 vals out.
impl TypedHostArgs for () {
    fn from_values(vals: Vec<Value>) -> RuntimeResult<Self> {
        if !vals.is_empty() {
            return Err(crate::RuntimeError::msg(format!(
                "expected 0 values for (), got {}",
                vals.len()
            )));
        }
        Ok(())
    }
}
impl TypedHostRet for () {
    fn to_values(self) -> Vec<Value> {
        Vec::new()
    }
}

// Option<T>: single-slot arg, either Value::Option(None) or
// Value::Option(Some(_)). Recursion delegated to T's Value pipeline
// via Value::Unit indirection: a T on the "some" branch is
// converted through a one-element Vec<Value>.
impl<T> TypedHostArgs for Option<T>
where
    T: TypedHostArgs,
{
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value for Option<T>, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::Option(None) => Ok(None),
            Value::Option(Some(inner)) => Ok(Some(T::from_values(vec![*inner])?)),
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::Option], got {other:?}"
            ))),
        }
    }
}
impl<T> TypedHostRet for Option<T>
where
    T: TypedHostRet,
{
    fn to_values(self) -> Vec<Value> {
        match self {
            None => vec![Value::Option(None)],
            Some(v) => {
                let mut inner = v.to_values();
                debug_assert_eq!(
                    inner.len(),
                    1,
                    "Option<T> requires T::to_values to produce exactly 1 Value"
                );
                vec![Value::Option(Some(Box::new(inner.pop().unwrap())))]
            }
        }
    }
}

// Result<T, E>: single-slot arg. Mirrors the Option<T> shape —
// recursion through T::to_values / from_values on a 1-element
// Vec<Value>. Ok/Err carry T or E respectively; unit-side (Result<(),
// E> or Result<T, ()>) uses Value::Option(None) as the empty slot,
// matching how Value::Result stores each side.
//
// Priority 3 (2026-09-24): unblocks sqlink's ResidentProvider.handle_fn
// migration whose TypedFunc return shape is (Result<Bytes, Err>,).
impl<T, E> TypedHostArgs for Result<T, E>
where
    T: TypedHostArgs,
    E: TypedHostArgs,
{
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value for Result<T, E>, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::Result(Ok(inner)) => match inner {
                None => Ok(Ok(T::from_values(Vec::new())?)),
                Some(boxed) => Ok(Ok(T::from_values(vec![*boxed])?)),
            },
            Value::Result(Err(inner)) => match inner {
                None => Ok(Err(E::from_values(Vec::new())?)),
                Some(boxed) => Ok(Err(E::from_values(vec![*boxed])?)),
            },
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::Result], got {other:?}"
            ))),
        }
    }
}
impl<T, E> TypedHostRet for Result<T, E>
where
    T: TypedHostRet,
    E: TypedHostRet,
{
    fn to_values(self) -> Vec<Value> {
        match self {
            Ok(v) => {
                let mut inner = v.to_values();
                let slot = match inner.len() {
                    0 => None,
                    1 => Some(Box::new(inner.pop().unwrap())),
                    n => panic!(
                        "Result<T, E> requires T::to_values to produce 0 or 1 Value, got {n}"
                    ),
                };
                vec![Value::Result(Ok(slot))]
            }
            Err(e) => {
                let mut inner = e.to_values();
                let slot = match inner.len() {
                    0 => None,
                    1 => Some(Box::new(inner.pop().unwrap())),
                    n => panic!(
                        "Result<T, E> requires E::to_values to produce 0 or 1 Value, got {n}"
                    ),
                };
                vec![Value::Result(Err(slot))]
            }
        }
    }
}

// Vec<T>: single-slot arg carrying Value::List. T's per-element
// mapping goes through T::to_values / from_values on a 1-element
// Vec<Value> — same recursion pattern as Option / Result.
//
// Consumers hitting Vec<u8> should prefer the `Bytes` impl above —
// it stores as `Value::Bytes(Bytes)` and skips the per-element
// Vec<Value::U8> allocation.
impl<T> TypedHostArgs for Vec<T>
where
    T: TypedHostArgs,
{
    fn from_values(mut vals: Vec<Value>) -> RuntimeResult<Self> {
        if vals.len() != 1 {
            return Err(crate::RuntimeError::msg(format!(
                "expected 1 value for Vec<T>, got {}",
                vals.len()
            )));
        }
        match vals.pop().unwrap() {
            Value::List(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    out.push(T::from_values(vec![e])?);
                }
                Ok(out)
            }
            other => Err(crate::RuntimeError::msg(format!(
                "expected [Value::List], got {other:?}"
            ))),
        }
    }
}
impl<T> TypedHostRet for Vec<T>
where
    T: TypedHostRet,
{
    fn to_values(self) -> Vec<Value> {
        let mut elems = Vec::with_capacity(self.len());
        for item in self {
            let mut inner = item.to_values();
            debug_assert_eq!(
                inner.len(),
                1,
                "Vec<T> requires T::to_values to produce exactly 1 Value per element"
            );
            elems.push(inner.pop().unwrap());
        }
        vec![Value::List(elems)]
    }
}

// ── Tuple impls (arity 2..=6) ────────────────────────────────────

macro_rules! typed_host_tuple_impl {
    ($($ty:ident $idx:tt),+) => {
        impl<$($ty),+> TypedHostArgs for ($($ty,)+)
        where
            $($ty: TypedHostArgs),+
        {
            fn from_values(vals: Vec<Value>) -> RuntimeResult<Self> {
                let expected = 0 $(+ { let _ = stringify!($idx); 1 })+;
                if vals.len() != expected {
                    return Err(crate::RuntimeError::msg(format!(
                        "expected {} values, got {}",
                        expected, vals.len()
                    )));
                }
                let mut iter = vals.into_iter();
                Ok((
                    $(
                        $ty::from_values(vec![iter.next().unwrap()])?,
                    )+
                ))
            }
        }
        impl<$($ty),+> TypedHostRet for ($($ty,)+)
        where
            $($ty: TypedHostRet),+
        {
            fn to_values(self) -> Vec<Value> {
                let mut out = Vec::new();
                $(
                    out.extend(self.$idx.to_values());
                )+
                out
            }
        }
    };
}
// 1-tuple (T,) — handled separately from the macro because the
// arity-1 shape is what wasmtime's TypedFunc convention uses for
// component function returns (a `-> T` component export produces a
// wasmtime `TypedFunc<Args, (T,)>`). Priority 3's sqlink migration
// smoke test needs `(Result<Bytes, ComposeError>,)` to reach
// `TypedHostArgs` / `TypedHostRet` via this 1-tuple.
impl<A> TypedHostArgs for (A,)
where
    A: TypedHostArgs,
{
    fn from_values(vals: Vec<Value>) -> RuntimeResult<Self> {
        Ok((A::from_values(vals)?,))
    }
}
impl<A> TypedHostRet for (A,)
where
    A: TypedHostRet,
{
    fn to_values(self) -> Vec<Value> {
        self.0.to_values()
    }
}
typed_host_tuple_impl!(A 0, B 1);
typed_host_tuple_impl!(A 0, B 1, C 2);
typed_host_tuple_impl!(A 0, B 1, C 2, D 3);
typed_host_tuple_impl!(A 0, B 1, C 2, D 3, E 4);
typed_host_tuple_impl!(A 0, B 1, C 2, D 3, E 4, F 5);

// ────────────────────────────────────────────────────────────────────
// ADR-0029 D2 polish (2026-09-02) — async typed variant on
// HostCallBuilder.
//
// Async sibling of the sync typed path above. The dispatch
// shape is trickier because `async fn` in a trait method can't
// be part of a `Fn` blanket impl (Rust's async-in-trait +
// closures don't compose cleanly yet), so the ergonomic wrapper
// is a MACRO (`typed_method_handler!`) that expands an
// `async move { ... }` block into a `TypedMethodHandler` impl.
//
// This matches the existing `method_handler!` macro shape used
// for the untyped async path — consumers already know the
// pattern.
// ────────────────────────────────────────────────────────────────────

/// The Future type returned by a [`TypedMethodHandler::call`].
/// Sibling of [`MethodFuture`] but the output is a typed `Ret`
/// rather than `Vec<Value>`.
pub type TypedMethodFuture<'a, Ret> =
    std::pin::Pin<Box<dyn std::future::Future<Output = RuntimeResult<Ret>> + Send + 'a>>;

/// Async sibling of [`SyncTypedMethodHandler`]. Dispatch returns
/// a boxed future because Rust's async-in-trait + closure blanket
/// impls don't compose cleanly today; the [`crate::typed_method_handler!`]
/// macro is the ergonomic path — consumers write
/// `typed_method_handler!(|ctx, args: (i32, i64)| async move { ... })`.
pub trait TypedMethodHandler<Args, Ret>: Send + Sync + 'static {
    /// Dispatch one typed method call. `args` arrives already
    /// lifted from `Vec<Value>` by the caller-side machinery.
    fn call<'a>(
        &'a self,
        ctx: &'a mut HostCallContext<'_>,
        args: Args,
    ) -> TypedMethodFuture<'a, Ret>;
}

/// Ergonomic wrapper: build a [`TypedMethodHandler`] from a
/// typed async block without hand-writing the trait impl. Mirror
/// of [`crate::method_handler!`] but the closure declares its
/// typed arg + return shapes explicitly.
///
/// ```rust,ignore
/// use wasmos_runtime_api::{typed_method_handler, HostCallBuilder,
///     RuntimeResult};
///
/// let hc = HostCallBuilder::new()
///     .method_typed(
///         "add",
///         typed_method_handler!(|_ctx, args: (i32, i32)| -> i32 {
///             let (a, b) = args;
///             Ok(a + b)
///         }),
///     )
///     .build();
/// ```
///
/// # Why the ret-type is spelled inline
///
/// The macro expands to a private struct + a NON-generic
/// `impl TypedMethodHandler<Args, Ret>` block, so both `Args` and
/// `Ret` need to be nameable at expansion time. Making the impl
/// generic-over-`Ret` breaks inference at the call site (the
/// blanket needs to nail Ret to compile `Box::pin`'s output type).
/// The `-> Ret { ... }` slot spells it out explicitly.
///
/// The body IS the block that would follow `async move` — the
/// macro wraps it in `Box::pin(async move { ... })` automatically.
/// Return `Ok(some_typed_value)` at the end; the outer machinery
/// lowers it back to a `Vec<Value>`.
#[macro_export]
macro_rules! typed_method_handler {
    (|$ctx:ident, $args:ident : $args_ty:ty| -> $ret_ty:ty $body:block) => {{
        struct __TypedHandler;
        impl $crate::TypedMethodHandler<$args_ty, $ret_ty> for __TypedHandler {
            fn call<'a>(
                &'a self,
                $ctx: &'a mut $crate::HostCallContext<'_>,
                $args: $args_ty,
            ) -> $crate::TypedMethodFuture<'a, $ret_ty> {
                ::std::boxed::Box::pin(async move { $body })
            }
        }
        __TypedHandler
    }};
}

/// Erased async typed-method entry. Stored inside
/// [`BuiltHostCall::typed_methods`]; the concrete `Args`/`Ret`
/// generics live inside the fn-pointer `invoke` which does the
/// lift + dispatch + lower on each call and returns a boxed
/// future.
///
/// Modelled on [`SyncTypedMethodEntry`] — same erasure shape,
/// only the invoke fn-pointer's return type differs
/// (`Pin<Box<Future<Output = ...>>>` vs `RuntimeResult<Vec<Value>>`).
#[derive(Clone)]
pub struct AsyncTypedMethodEntry {
    handler: Arc<dyn std::any::Any + Send + Sync>,
    invoke: for<'a> fn(
        handler: &'a (dyn std::any::Any + Send + Sync),
        ctx: &'a mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'a>,
    >,
}

impl AsyncTypedMethodEntry {
    /// Dispatch asynchronously: lift args, invoke handler, lower.
    pub fn dispatch<'a>(
        &'a self,
        ctx: &'a mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'a>>
    {
        (self.invoke)(&*self.handler, ctx, args)
    }
}

impl std::fmt::Debug for AsyncTypedMethodEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncTypedMethodEntry")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod shape_tests {
    //! P2 sync/async axis close Slice 1 — verify the HostImportShape
    //! carrier records the right classification per registration path
    //! and that the shape_of/all_sync/any_sync accessors read it back
    //! correctly.

    use super::*;

    struct DummyAsyncHostCall;
    #[async_trait]
    impl HostCall for DummyAsyncHostCall {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            Ok(Vec::new())
        }
    }

    struct DummySyncHostCall;
    impl SyncHostCall for DummySyncHostCall {
        fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn register_marks_shape_async() {
        let imports = HostImports::new().register("iface:a/b", Arc::new(DummyAsyncHostCall));
        assert_eq!(imports.shape_of("iface:a/b"), HostImportShape::Async);
        assert!(!imports.any_sync());
    }

    #[test]
    fn register_sync_marks_shape_sync() {
        let imports = HostImports::new().register_sync("iface:a/b", DummySyncHostCall);
        assert_eq!(imports.shape_of("iface:a/b"), HostImportShape::Sync);
        assert!(imports.all_sync());
        assert!(imports.any_sync());
    }

    #[test]
    fn mixed_registrations_report_mixed_shapes() {
        let imports = HostImports::new()
            .register("iface:async/b", Arc::new(DummyAsyncHostCall))
            .register_sync("iface:sync/b", DummySyncHostCall);
        assert_eq!(imports.shape_of("iface:async/b"), HostImportShape::Async);
        assert_eq!(imports.shape_of("iface:sync/b"), HostImportShape::Sync);
        assert!(!imports.all_sync());
        assert!(imports.any_sync());
    }

    #[test]
    fn shape_of_unknown_defaults_async() {
        let imports = HostImports::new();
        assert_eq!(imports.shape_of("never-registered"), HostImportShape::Async);
        assert!(imports.all_sync()); // vacuous
        assert!(!imports.any_sync());
    }
}

#[cfg(test)]
mod builder_tests {
    //! Phase 6.4 — verify HostCallBuilder shape works end-to-end
    //! at the api layer. Doesn't need a running adapter — we exercise
    //! the built HostCall via a fake HostCallCtxImpl that records
    //! what the handlers see.

    use super::*;

    /// A HostCallCtxImpl that never gets asked for resources —
    /// enough to satisfy the HostCallContext contract for a handler
    /// that doesn't touch `ctx`.
    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!("test handler shouldn't allocate host resources")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!("test handler shouldn't recover rep")
        }
    }

    #[tokio::test]
    async fn builder_dispatches_registered_method() {
        let host_call = HostCallBuilder::new()
            .method(
                "echo",
                crate::method_handler!(|_ctx, args| async move { Ok(args) }),
            )
            .method(
                "count",
                crate::method_handler!(|_ctx, args| async move {
                    Ok(vec![Value::U32(args.len() as u32)])
                }),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);

        let out = host_call
            .call(&mut ctx, "echo", vec![Value::String("hi".into())])
            .await
            .expect("echo dispatch");
        assert_eq!(out, vec![Value::String("hi".into())]);

        let out = host_call
            .call(
                &mut ctx,
                "count",
                vec![Value::U32(1), Value::U32(2), Value::U32(3)],
            )
            .await
            .expect("count dispatch");
        assert_eq!(out, vec![Value::U32(3)]);
    }

    #[tokio::test]
    async fn builder_returns_clean_error_for_unregistered_method() {
        let host_call = HostCallBuilder::new()
            .method(
                "known",
                crate::method_handler!(|_ctx, _args| async move { Ok(vec![]) }),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);

        let err = host_call
            .call(&mut ctx, "unknown", vec![])
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("unknown"), "err = {msg}");
        assert!(
            msg.contains("known"),
            "err should list registered methods; got {msg}"
        );
    }

    #[tokio::test]
    async fn builder_last_registration_wins() {
        // Same registration key twice — LAST handler wins. Mirrors
        // HostImports::register's silent-override contract.
        let host_call = HostCallBuilder::new()
            .method(
                "dup",
                crate::method_handler!(|_ctx, _args| async move {
                    Ok(vec![Value::String("first".into())])
                }),
            )
            .method(
                "dup",
                crate::method_handler!(|_ctx, _args| async move {
                    Ok(vec![Value::String("second".into())])
                }),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let out = host_call.call(&mut ctx, "dup", vec![]).await.unwrap();
        assert_eq!(out, vec![Value::String("second".into())]);
    }
}

#[cfg(test)]
mod sync_builder_tests {
    //! Sync sibling of the async builder suite above. Verifies:
    //!  * `SyncHostCallBuilder` + `sync_method_handler!` dispatch
    //!    a registered method's sync body verbatim
    //!  * Unknown-method error surface mirrors the async builder's
    //!  * Last-registration-wins on duplicate methods (silent
    //!    override, matching the async path)
    //!  * `HostImports::register_sync` wraps a full `impl SyncHostCall`
    //!    and coexists in one `HostImports` set with async handlers
    //!    registered via `HostImports::register`
    //!  * The wrapping future resolves without touching a tokio
    //!    runtime — the sync body is called on the polling thread

    use super::*;

    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!("sync test handler shouldn't allocate host resources")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!("sync test handler shouldn't recover rep")
        }
    }

    #[tokio::test]
    async fn sync_builder_dispatches_registered_method() {
        let host_call = SyncHostCallBuilder::new()
            .method("echo", crate::sync_method_handler!(|_ctx, args| Ok(args)))
            .method(
                "count",
                crate::sync_method_handler!(|_ctx, args| Ok(vec![Value::U32(args.len() as u32)])),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);

        let out = host_call
            .call(&mut ctx, "echo", vec![Value::String("hi".into())])
            .await
            .expect("echo dispatch");
        assert_eq!(out, vec![Value::String("hi".into())]);

        let out = host_call
            .call(
                &mut ctx,
                "count",
                vec![Value::U32(1), Value::U32(2), Value::U32(3)],
            )
            .await
            .expect("count dispatch");
        assert_eq!(out, vec![Value::U32(3)]);
    }

    #[tokio::test]
    async fn sync_builder_returns_clean_error_for_unregistered_method() {
        let host_call = SyncHostCallBuilder::new()
            .method(
                "only-me",
                crate::sync_method_handler!(|_ctx, _args| Ok(vec![])),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let err = host_call
            .call(&mut ctx, "not-registered", vec![])
            .await
            .expect_err("unregistered method should error");
        let msg = format!("{err}");
        assert!(
            msg.contains("SyncHostCallBuilder") && msg.contains("not-registered"),
            "error should name the builder + unregistered method: {msg}"
        );
    }

    #[tokio::test]
    async fn sync_builder_last_registration_wins() {
        let host_call = SyncHostCallBuilder::new()
            .method(
                "dup",
                crate::sync_method_handler!(|_ctx, _args| Ok(vec![Value::String("first".into())])),
            )
            .method(
                "dup",
                crate::sync_method_handler!(|_ctx, _args| Ok(vec![Value::String("second".into())])),
            )
            .build();

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let out = host_call.call(&mut ctx, "dup", vec![]).await.unwrap();
        assert_eq!(out, vec![Value::String("second".into())]);
    }

    /// Full `impl SyncHostCall for MyBackend` — the sync-consumer
    /// path. Verifies `HostImports::register_sync` wraps this
    /// end-to-end.
    struct SyncBackend {
        counter: std::sync::atomic::AtomicU32,
    }

    impl SyncHostCall for SyncBackend {
        fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            match method {
                "tick" => {
                    let n = self
                        .counter
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(vec![Value::U32(n)])
                }
                other => Err(crate::RuntimeError::msg(format!(
                    "SyncBackend: unknown method {other:?}"
                ))),
            }
        }
    }

    #[tokio::test]
    async fn register_sync_wraps_impl_sync_host_call() {
        let backend = SyncBackend {
            counter: std::sync::atomic::AtomicU32::new(0),
        };
        let imports = HostImports::new().register_sync("test:sync/backend", backend);

        let handler = imports.get("test:sync/backend").expect("iface registered");
        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);

        let out = handler.call(&mut ctx, "tick", vec![]).await.unwrap();
        assert_eq!(out, vec![Value::U32(0)]);
        let out = handler.call(&mut ctx, "tick", vec![]).await.unwrap();
        assert_eq!(out, vec![Value::U32(1)]);
    }

    #[tokio::test]
    async fn sync_and_async_handlers_coexist_in_one_host_imports() {
        // Async handler on interface A.
        let async_handler = HostCallBuilder::new()
            .method(
                "greet",
                crate::method_handler!(|_ctx, _args| async move {
                    Ok(vec![Value::String("async-hi".into())])
                }),
            )
            .build();

        // Sync handler on interface B, registered via register_sync.
        struct SyncGreeter;
        impl SyncHostCall for SyncGreeter {
            fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                Ok(vec![Value::String("sync-hi".into())])
            }
        }

        let imports = HostImports::new()
            .register("test:mixed/async-iface", async_handler)
            .register_sync("test:mixed/sync-iface", SyncGreeter);

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);

        let out = imports
            .get("test:mixed/async-iface")
            .unwrap()
            .call(&mut ctx, "greet", vec![])
            .await
            .unwrap();
        assert_eq!(out, vec![Value::String("async-hi".into())]);

        let out = imports
            .get("test:mixed/sync-iface")
            .unwrap()
            .call(&mut ctx, "greet", vec![])
            .await
            .unwrap();
        assert_eq!(out, vec![Value::String("sync-hi".into())]);
    }

    /// The sync-body-runs-on-poll-thread contract. If the
    /// `SyncHostCallAdapter` accidentally spawned or scheduled the
    /// sync body onto a separate executor, this test would fail
    /// because the thread ID observed inside the sync body would
    /// differ from the caller's thread. It stays a single-thread
    /// tokio runtime so the "no bridging" claim is straightforward
    /// to check.
    #[tokio::test(flavor = "current_thread")]
    async fn sync_body_runs_on_caller_thread() {
        let caller_tid = std::thread::current().id();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(None));

        struct ThreadCheck {
            slot: std::sync::Arc<std::sync::Mutex<Option<std::thread::ThreadId>>>,
        }
        impl SyncHostCall for ThreadCheck {
            fn call(
                &self,
                _ctx: &mut HostCallContext<'_>,
                _method: &str,
                _args: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                *self.slot.lock().unwrap() = Some(std::thread::current().id());
                Ok(vec![])
            }
        }

        let imports = HostImports::new().register_sync(
            "test:sync/threadcheck",
            ThreadCheck {
                slot: observed.clone(),
            },
        );

        let mut stub = StubCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        imports
            .get("test:sync/threadcheck")
            .unwrap()
            .call(&mut ctx, "any", vec![])
            .await
            .unwrap();

        assert_eq!(
            *observed.lock().unwrap(),
            Some(caller_tid),
            "sync body must run on the poll thread — no tokio bridging"
        );
    }
}

#[cfg(test)]
mod reentry_tests {
    //! Phase 6.22 — verify `HostCallContext::reentry` surfaces
    //! `CapabilityUnavailable` when the underlying
    //! `HostCallCtxImpl::reentry_capability` returns `None`
    //! (the default). Real adapter-side reentry is exercised in
    //! `wasmos-runtime-wasmtime-v48`'s integration tests.
    //!
    //! Note: the default trait method returns `None`, so no adapter
    //! that hasn't overridden it will hand out a reentry
    //! capability — even in tests. This test locks the shape of
    //! the error surface consumers see when reentry is unavailable
    //! at their adapter, so a workload that requires reentry can
    //! catch the gap loudly at runtime.
    use super::*;
    use crate::error::CapabilityError;
    use crate::error::RuntimeError;

    struct NoReentryCtx;
    impl HostCallCtxImpl for NoReentryCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!("reentry test handler doesn't allocate host resources")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!("reentry test handler doesn't recover rep")
        }
        // Deliberately DO NOT override reentry_capability — exercise
        // the trait's default `None` return.
    }

    #[test]
    fn reentry_returns_capability_unavailable_when_adapter_does_not_support() {
        let mut stub = NoReentryCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        // Pattern-match rather than `unwrap_err` — ReentryCapability
        // isn't Debug (it wraps a dyn trait; Debug would need
        // manual impl and the surface never surfaces the handle in
        // a Debug-shaped context).
        match ctx.reentry() {
            Err(RuntimeError::CapabilityUnavailable(CapabilityError { required, .. })) => {
                assert_eq!(
                    required,
                    crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY
                );
            }
            Err(other) => panic!(
                "expected RuntimeError::CapabilityUnavailable(WASMOS_HOST_CALLBACK_REENTRY), \
                 got {other:?}"
            ),
            Ok(_) => panic!("default adapter should not hand out a reentry capability"),
        }
    }

    // Verify that a HostCallCtxImpl that DOES override
    // reentry_capability produces a working ReentryCapability
    // through the wrapper. A stubbed impl that dispatches
    // in-process (no adapter) suffices for this API-shape check.
    struct StubReentry;
    impl<'a> ReentryCapabilityImpl<'a> for StubReentry {
        fn call_export<'b>(
            &'b mut self,
            _name: &'b str,
            _args: &'b [Value],
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'b>,
        >
        where
            'a: 'b,
        {
            Box::pin(async { Ok(vec![Value::U32(42)]) })
        }
    }

    struct ReentrySupportedCtx;
    impl HostCallCtxImpl for ReentrySupportedCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!("reentry test handler doesn't allocate host resources")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!("reentry test handler doesn't recover rep")
        }
        fn reentry_capability<'a>(&'a mut self) -> Option<ReentryCapability<'a>> {
            Some(ReentryCapability::new(Box::new(StubReentry)))
        }
    }

    #[tokio::test]
    async fn reentry_dispatches_call_export_when_adapter_supports() {
        let mut stub = ReentrySupportedCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let mut reentry = match ctx.reentry() {
            Ok(r) => r,
            Err(e) => panic!("reentry expected available, got {e:?}"),
        };
        let result = reentry
            .call_export("some:iface/thing#exec", &[])
            .await
            .expect("stub returns Ok");
        assert_eq!(result, vec![Value::U32(42)]);
    }

    // Sync reentry — the default trait method returns
    // CapabilityUnavailable naming WASMOS_HOST_CALLBACK_REENTRY so
    // consumers that need sync reentry catch the missing adapter
    // support loudly.
    #[test]
    fn call_export_sync_default_returns_capability_unavailable() {
        let mut stub = ReentrySupportedCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let mut reentry = ctx.reentry().expect("reentry available");
        match reentry.call_export_sync("some:iface/thing#exec", &[]) {
            Err(RuntimeError::CapabilityUnavailable(CapabilityError { required, .. })) => {
                assert_eq!(
                    required,
                    crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY
                );
            }
            Err(other) => panic!(
                "expected CapabilityUnavailable(WASMOS_HOST_CALLBACK_REENTRY), got {other:?}"
            ),
            Ok(v) => panic!("default impl should surface as CapabilityUnavailable, got Ok({v:?})"),
        }
    }

    // An adapter that overrides `call_export_sync` on
    // ReentryCapabilityImpl delivers the sync-reentry surface all
    // the way through the wrapper.
    struct SyncReentryStub;
    impl<'a> ReentryCapabilityImpl<'a> for SyncReentryStub {
        fn call_export<'b>(
            &'b mut self,
            _name: &'b str,
            _args: &'b [Value],
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = RuntimeResult<Vec<Value>>> + Send + 'b>,
        >
        where
            'a: 'b,
        {
            Box::pin(async { Ok(vec![Value::U32(100)]) })
        }
        fn call_export_sync(&mut self, _name: &str, _args: &[Value]) -> RuntimeResult<Vec<Value>> {
            Ok(vec![Value::U32(200)])
        }
    }
    struct SyncReentryCtx;
    impl HostCallCtxImpl for SyncReentryCtx {
        fn new_host_resource(&mut self, _: &str, _: &str, _: u32) -> RuntimeResult<Value> {
            unreachable!()
        }
        fn resource_rep(&mut self, _: &Value) -> RuntimeResult<u32> {
            unreachable!()
        }
        fn reentry_capability<'a>(&'a mut self) -> Option<ReentryCapability<'a>> {
            Some(ReentryCapability::new(Box::new(SyncReentryStub)))
        }
    }

    #[test]
    fn call_export_sync_dispatches_when_adapter_overrides() {
        let mut stub = SyncReentryCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let mut reentry = ctx.reentry().expect("reentry available");
        let result = reentry
            .call_export_sync("some:iface/thing#exec", &[])
            .expect("stub returns Ok");
        assert_eq!(result, vec![Value::U32(200)]);
    }
}

#[cfg(test)]
mod is_sync_tests {
    //! `HostCall::is_sync` is the runtime hook adapters use under
    //! `RuntimeConfig::sync_dispatch` to surface an async-registration
    //! diagnostic at wire time (v48 adapter's `wire_host_imports`
    //! emits the warning). These tests lock the trait-default `false`
    //! + `SyncHostCallAdapter`-override `true` shape so an adapter's
    //! belt-and-suspenders check stays load-bearing.
    use super::*;
    use async_trait::async_trait;

    struct AsyncStub;
    #[async_trait]
    impl HostCall for AsyncStub {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            Ok(Vec::new())
        }
    }

    struct SyncStub;
    impl SyncHostCall for SyncStub {
        fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn async_hostcall_reports_is_sync_false() {
        let handler: Arc<dyn HostCall> = Arc::new(AsyncStub);
        assert!(
            !handler.is_sync(),
            "the trait default is_sync should return false for a plain async HostCall"
        );
    }

    #[test]
    fn sync_hostcall_adapter_reports_is_sync_true() {
        let handler: Arc<dyn HostCall> = Arc::new(SyncHostCallAdapter::new(SyncStub));
        assert!(
            handler.is_sync(),
            "SyncHostCallAdapter must override is_sync to return true — this is what \
             the v48 adapter's sync_dispatch diagnostic keys on to skip the warning"
        );
    }

    #[test]
    fn register_sync_produces_is_sync_true_entry() {
        let imports = HostImports::new().register_sync("example:host/iface", SyncStub);
        let (_, handler) = imports.iter().next().expect("one registration");
        assert!(
            handler.is_sync(),
            "register_sync wraps in SyncHostCallAdapter, so the stored Arc<dyn HostCall> \
             must report is_sync == true"
        );
    }

    #[test]
    fn register_async_produces_is_sync_false_entry() {
        let imports = HostImports::new().register("example:host/iface", Arc::new(AsyncStub) as _);
        let (_, handler) = imports.iter().next().expect("one registration");
        assert!(
            !handler.is_sync(),
            "register accepts a raw Arc<dyn HostCall>; a plain async handler must report \
             is_sync == false so the v48 adapter surfaces its diagnostic under sync_dispatch"
        );
    }

    #[test]
    fn sync_hostcall_builder_reports_is_sync_true() {
        let handler = SyncHostCallBuilder::new()
            .method("noop", sync_method_handler!(|_ctx, _args| Ok(Vec::new())))
            .build();
        assert!(
            handler.is_sync(),
            "BuiltSyncHostCall's `async fn call` body is a synchronous dispatch — its \
             future returns Ready on first poll, so is_sync is true"
        );
    }

    #[test]
    fn host_call_builder_reports_is_sync_false() {
        let handler = HostCallBuilder::new()
            .method(
                "noop",
                method_handler!(|_ctx, _args| async move { Ok(Vec::new()) }),
            )
            .build();
        assert!(
            !handler.is_sync(),
            "BuiltHostCall's methods are genuinely async (MethodFuture), so is_sync stays \
             at the trait default false"
        );
    }

    // Priority 3 (2026-09-24) — typed export marker traits blanket
    // over the host-import typed vocabulary (scalars + tuples up
    // to arity 6 + unit + Bytes + Option + Result + Vec). Compile-
    // only checks verify the vocabulary reaches every shape the
    // sqlink migration target names.

    #[test]
    fn typed_export_args_covers_sqlink_handle_fn_args_shape() {
        // sqlink's ResidentProvider.handle_fn takes (String, list<u8>).
        // In the typed vocabulary, list<u8> materialises as
        // `bytes::Bytes` — the Vec<u8>-to-Bytes conversion at the
        // migration boundary is a ~1-line consumer change.
        fn assert_args<T: TypedExportArgs>() {}
        assert_args::<(String, crate::Bytes)>();
    }

    #[test]
    fn typed_export_ret_covers_sqlink_handle_fn_ret_shape() {
        // sqlink's ResidentProvider.handle_fn returns
        // `(Result<Bytes, SomeError>,)` — the trailing tuple wraps
        // matches wasmtime's TypedFunc convention. Using u32 as the
        // error stand-in (any TypedHostArgs type works); sqlink's
        // real ComposeError impls WitBridge and drops in identically.
        fn assert_ret<T: TypedExportRet>() {}
        assert_ret::<(Result<crate::Bytes, u32>,)>();
    }

    #[test]
    fn typed_export_args_ret_reach_primitive_leaves() {
        // Cheap coverage: primitive scalars + tuples + unit + Bytes
        // + Option + Result + Vec, at every combination the
        // walkthrough named.
        fn args<T: TypedExportArgs>() {}
        fn ret<T: TypedExportRet>() {}
        args::<()>();
        args::<u32>();
        args::<(u32, u64)>();
        args::<crate::Bytes>();
        args::<Option<u32>>();
        args::<Result<u32, u64>>();
        args::<Vec<u32>>();
        ret::<()>();
        ret::<u32>();
        ret::<(u32, u64)>();
        ret::<crate::Bytes>();
        ret::<Option<u32>>();
        ret::<Result<u32, u64>>();
        ret::<Vec<u32>>();
    }

    #[test]
    fn result_lift_lower_round_trips_ok_and_err_shapes() {
        // Ok side with primitive T.
        let ok: Result<u32, String> = Ok(42);
        let vals = <Result<u32, String> as TypedHostRet>::to_values(ok);
        assert_eq!(vals.len(), 1);
        let round: Result<u32, String> =
            <Result<u32, String> as TypedHostArgs>::from_values(vals).unwrap();
        assert_eq!(round, Ok(42));

        // Err side with String E.
        let err: Result<u32, String> = Err("boom".to_string());
        let vals = <Result<u32, String> as TypedHostRet>::to_values(err);
        assert_eq!(vals.len(), 1);
        let round: Result<u32, String> =
            <Result<u32, String> as TypedHostArgs>::from_values(vals).unwrap();
        assert_eq!(round, Err("boom".to_string()));
    }

    #[test]
    fn vec_lift_lower_round_trips_nested_typed() {
        let v: Vec<u32> = vec![1, 2, 3, 4];
        let vals = <Vec<u32> as TypedHostRet>::to_values(v.clone());
        assert_eq!(vals.len(), 1);
        let round: Vec<u32> = <Vec<u32> as TypedHostArgs>::from_values(vals).unwrap();
        assert_eq!(round, v);
    }
}

#[cfg(test)]
mod identity_tests {
    //! IAM arc — HostCallContext.identity() type-erased accessor.
    //! Verifies:
    //!   1. Default trait impl returns None → accessor returns None.
    //!   2. Adapter that populates the identity slot with any
    //!      concrete type is downcast-recovered by consumers that
    //!      ask for the matching T.
    //!   3. Wrong-type downcast returns None (not a panic).
    //!
    //! The concrete AuthenticatedPrincipal lives in `iam-types`;
    //! runtime/api stays free of identity-domain types. This test
    //! uses a stand-in concrete struct to prove the shape works.
    use super::*;

    /// Stand-in for `iam_types::AuthenticatedPrincipal`. Any
    /// `T: Any + Send + Sync + 'static` works here — the point is
    /// that runtime/api doesn't hard-code the identity type.
    #[derive(Debug, PartialEq, Eq)]
    struct FakePrincipal {
        subject: String,
    }

    /// A different type — used to verify wrong-type downcast returns
    /// None instead of Some(bogus).
    #[derive(Debug)]
    struct OtherType;

    struct NoIdentityCtx;
    impl HostCallCtxImpl for NoIdentityCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!()
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!()
        }
    }

    struct AuthenticatedCtx {
        principal: FakePrincipal,
    }
    impl HostCallCtxImpl for AuthenticatedCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            unreachable!()
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            unreachable!()
        }
        fn identity(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
            Some(&self.principal)
        }
    }

    #[test]
    fn identity_defaults_to_none() {
        let mut inner = NoIdentityCtx;
        let ctx = HostCallContext::new(&mut inner);
        assert!(ctx.identity::<FakePrincipal>().is_none());
    }

    #[test]
    fn identity_downcasts_to_correct_type() {
        let mut inner = AuthenticatedCtx {
            principal: FakePrincipal {
                subject: "wasmos://component/cobalt/api".into(),
            },
        };
        let ctx = HostCallContext::new(&mut inner);
        let observed = ctx
            .identity::<FakePrincipal>()
            .expect("adapter populated identity slot");
        assert_eq!(observed.subject, "wasmos://component/cobalt/api");
    }

    #[test]
    fn identity_wrong_type_returns_none_not_panic() {
        let mut inner = AuthenticatedCtx {
            principal: FakePrincipal {
                subject: "test".into(),
            },
        };
        let ctx = HostCallContext::new(&mut inner);
        // Ask for the wrong concrete type; downcast fails cleanly.
        assert!(ctx.identity::<OtherType>().is_none());
    }
}
