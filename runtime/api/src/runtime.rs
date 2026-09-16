//! The top-level [`Runtime`] trait — the primary abstraction consumers
//! program against (ADR §7).

use async_trait::async_trait;

use crate::component::{CompiledComponent, CompiledModule, ComponentSource};
use crate::config::CompileOptions;
use crate::context::ExecutionContext;
use crate::error::{CapabilityError, RuntimeError, RuntimeResult};
use crate::metadata::RuntimeMetadata;
use crate::preemption::{
    BoxedPreemptionHandler, PreemptionHandler, PreemptionOutcome,
    cooperative_preemption_unavailable,
};
use crate::shared_memory::{SharedMemory, SharedMemoryDescriptor};
use crate::value::{CoreValue, Value};

/// The wasmos runtime. One instance per adapter build; consumers
/// hold it behind an `Arc` and share it across tasks.
///
/// ## Async
///
/// The trait is `async` because ADR §18 makes async a first-class
/// concept. Sync-only runtimes (WAMR core-Wasm, dev-only) can
/// implement the async methods with synchronous bodies wrapped in
/// `async` — the trait doesn't require the implementation to await
/// anything.
///
/// ## Send + Sync
///
/// `Send + Sync + 'static` is required because every real consumer
/// holds this in an `Arc` and spawns work across tokio tasks (girder
/// actor loops, wasmos control-plane, ducklink extension threads).
#[async_trait]
pub trait Runtime: Send + Sync + 'static {
    /// Runtime identity + capabilities. Cheap (no allocation, no
    /// I/O); consumers may call frequently.
    fn metadata(&self) -> &RuntimeMetadata;

    /// Compile a Wasm component from source bytes/path/precompiled.
    ///
    /// Returns an opaque [`CompiledComponent`] handle. Adapters
    /// implement whatever caching + serialisation they support behind
    /// [`CompileOptions::cache_hint`]; the API does not expose the
    /// specific cache mechanism.
    async fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent>;

    /// Compile a core-Wasm module. Adapters that do not implement
    /// core-Wasm return [`crate::RuntimeError::CapabilityUnavailable`]
    /// with the missing capability.
    async fn compile_module(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledModule>;

    /// Instantiate a compiled component under the given execution
    /// context. Returns an opaque [`Instance`] handle.
    ///
    /// The [`ExecutionContext`]'s `wasi` field controls which WASI
    /// imports are wired into the guest's linker. `None` = no WASI;
    /// `Some(_)` = the described WASI environment.
    async fn instantiate(
        &self,
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<Instance>;

    /// Instantiate a compiled core-Wasm module. Returns an opaque
    /// [`ModuleInstance`] handle whose functions can be called via
    /// [`ModuleInstance::call_function`].
    ///
    /// Landed at ADR-0029 Phase 6.5 as the smallest primitive
    /// unblocking girder-runtime's SharedMemory TVM path (direct
    /// `TypedFunc<(i64,i64), i64>`-style calls). This first slice
    /// supports import-free modules only — core-module import
    /// wiring (linker.func_wrap-style, memory imports) is a
    /// follow-up primitive that lands with a concrete workload.
    ///
    /// Adapters that don't support core modules return
    /// [`RuntimeError::CapabilityUnavailable`] — same shape as
    /// `compile_module`.
    async fn instantiate_module(
        &self,
        module: &CompiledModule,
        context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance>;

    /// Phase 6.20 — instantiate multiple core modules into a
    /// single shared adapter-internal Store.
    ///
    /// Motivating workload: fiji-jit-broker's dylink loader
    /// which needs `libc.so` peer + `fiji_jit_guest.wasm` to
    /// share ONE store so their exported functions can be
    /// forwarded into a shared function table via Phase 6.19's
    /// `install_funcref_into_table` primitive. Wasmtime's
    /// funcref rules require source + destination in the same
    /// store; today `instantiate_module` creates a fresh store
    /// per instance, so cross-instance funcref sharing is
    /// impossible without this primitive.
    ///
    /// Each `plan` entry specifies a module + its context
    /// (imports, consumer_state, etc.). Adapters instantiate
    /// them in-order into one shared internal store; each
    /// returned `ModuleInstance` observes the same store's
    /// state. The instances share the store's fuel/deadline/
    /// resource-limits — per-instance limits from each
    /// context are merged with the shared runtime defaults
    /// following the existing precedence rules.
    ///
    /// **Status**: API surface stub. Wire-up deferred to a
    /// consuming workload (fiji-jit-broker migration).
    /// Adapters return `CapabilityUnavailable(wasmos:multi-
    /// instantiate)`. See design doc
    /// `docs/design/runtime-abstraction/phase-6-20-multi-instantiate.md`.
    async fn multi_instantiate(
        &self,
        _plan: Vec<MultiInstantiatePlanItem<'_>>,
    ) -> RuntimeResult<Vec<ModuleInstance>> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_MULTI_INSTANTIATE,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Allocate a shared-memory region owned by this runtime (Phase
    /// 8e / ADR §12 `wasmos:shared-memory`).
    ///
    /// Backs girder's TVM shared-region path and wasmos's
    /// host-invocation shared-memory import. Returns an opaque
    /// [`SharedMemory`] handle; consumers pass it to guests via a
    /// linker or hold multiple handles across regions.
    ///
    /// Adapters that do not implement shared memory return
    /// [`RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:shared-memory` — the default body below does exactly
    /// that, so an adapter that omits the capability only has to
    /// omit implementing this method.
    async fn create_shared_memory(
        &self,
        _descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_SHARED_MEMORY,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Phase 6.19 — install a caller-side exported function
    /// into a slot in a Wasm table exported by a
    /// [`ModuleInstance`].
    ///
    /// Motivating workload: fiji-jit-broker's dylink loader
    /// post-instantiation phase, which resolves guest+peer
    /// funcref cross-references by mutating shared table
    /// slots. In wasmtime terms:
    ///
    /// ```ignore
    /// let f = source.get_func(&mut store, "some_export")?;
    /// dest_table.set(&mut store, slot, Ref::Func(Some(f)))?;
    /// ```
    ///
    /// **Status**: API stub. The Fiji-jit-broker migration
    /// (Rank #2) needs this AFTER the PreparedInstance / import-
    /// wire-up phase (6.16-6.18) has landed; the two primitives
    /// compose. Adapters return
    /// `CapabilityUnavailable(wasmos:table-funcref-forward)`.
    /// See design doc
    /// `docs/design/runtime-abstraction/phase-6-19-table-funcref-forward.md`.
    async fn install_funcref_into_table(
        &self,
        _dest_instance: &mut ModuleInstance,
        _dest_table_name: &str,
        _slot: u32,
        _source_instance: &ModuleInstance,
        _source_export_name: &str,
    ) -> RuntimeResult<()> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_TABLE_FUNCREF_FORWARD,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Phase 6.18 — begin a two-phase instantiation via a
    /// [`PreparedInstance`] builder.
    ///
    /// Motivating workload: activate Phase 6.16 Global +
    /// Phase 6.17 Table stubs — the linker-install shape
    /// that lets host-side values be wired as instance imports
    /// before instantiation.
    ///
    /// **Status**: API surface stub. Design doc
    /// `docs/design/runtime-abstraction/phase-6-18-prepared-instance.md`
    /// documents shape A (extend `ExecutionContext` maps) as
    /// the recommended landing when a workload consumes it,
    /// and shape B (this builder) as the future dynamic
    /// composition path. Adapters return
    /// `CapabilityUnavailable(wasmos:prepared-instance)`.
    async fn prepare(
        &self,
        _module: &CompiledModule,
    ) -> RuntimeResult<PreparedInstance> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_PREPARED_INSTANCE,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Phase 6.17 — allocate a Wasm function table.
    ///
    /// Motivating workload: fiji-jit-broker's
    /// `jit_guest_loader.rs` shared function-table between
    /// libc peer and fiji-jit-guest (single `Table` sized to
    /// cover both dylink `table_size` regions, funcref element
    /// type; guest exported functions install into slots the
    /// broker computes per-symbol).
    ///
    /// **Design status**: API surface only, like Phase 6.16.
    /// The linker-install wire-up primitive that installs a
    /// `Table` as an imported binding on a `ModuleInstance`
    /// isn't landed yet — the PreparedInstance / core-table-
    /// imports shape is the same design gate as Global.
    /// Adapters currently return
    /// `CapabilityUnavailable(wasmos:table)`; see design doc
    /// `docs/design/runtime-abstraction/phase-6-17-table-primitive.md`.
    async fn create_table(
        &self,
        _descriptor: TableDescriptor,
    ) -> RuntimeResult<Table> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_TABLE,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Phase 6.16 — allocate a Wasm global.
    ///
    /// Motivating workload: fiji-jit-broker's
    /// `jit_guest_loader.rs` PIC dylink imports (5 globals:
    /// `__memory_base`, `__table_base`, `__stack_pointer`,
    /// `__memory_base_libc`, per-symbol `GOT.*` placeholders).
    ///
    /// **Design status**: API surface only. The linker
    /// wire-up primitive that installs a `Global` as an
    /// imported binding on a `ModuleInstance` isn't landed
    /// yet — see the design doc
    /// `docs/design/runtime-abstraction/phase-6-16-global-primitive.md`
    /// for the sequencing plan. Adapters currently return
    /// `CapabilityUnavailable(wasmos:global)`; the primitive
    /// activates when the `PreparedInstance` linker-shape
    /// lands (session-blocked pending design iteration).
    async fn create_global(
        &self,
        _descriptor: GlobalDescriptor,
    ) -> RuntimeResult<Global> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_GLOBAL,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Deserialise a previously-serialised core-module artifact.
    ///
    /// Round-trip counterpart of [`CompiledModule::serialize`]: consumes
    /// bytes produced by an earlier `serialize` call under this
    /// runtime's capability set. Adapters route to their own native
    /// deserialisation (`wasmtime::Module::deserialize`,
    /// `girder::Sir::from_bytes`, …).
    ///
    /// **Trust boundary**: bytes are trusted (the consumer previously
    /// serialised them; the adapter's format is opaque). Consumers
    /// wanting cross-run cache safety should include a runtime
    /// fingerprint in their cache key alongside the bytes — see
    /// `wasmos:compile-cache` capability contract.
    ///
    /// Landed for the fiji-substrate → wasmos migration
    /// (`doctrine/forks/wasmos-migration-2026-09-15/openjdk-core-interior-audit-2026-09-16.md`)
    /// to unblock openjdk-core's `artifacts.rs::try_deserialize` after
    /// the wider compile-instantiate chain lands.
    async fn deserialize_module(
        &self,
        _bytes: Vec<u8>,
    ) -> RuntimeResult<CompiledModule> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_COMPILE_CACHE,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    // TODO(phase-3, workload=ducklink): add `register_host_interface`
    //   — the ADR §9 note that the abstraction should expose "an
    //   import registration mechanism", NOT a `linker()` getter.
    //   Discover the right shape by running a component through.
    // TODO(phase-3, workload=ducklink): add `precompile_to_cache` for
    //   the `engine.precompile_component` path.
}

/// Opaque per-instantiation instance handle. Owns the runtime's
/// backing store, resource table, WASI context, and instance data.
///
/// The API surface below is grown per-workload — each new
/// `call_<world>` method lands only when a workload actually needs
/// it (ADR §7: derive from real workloads, don't speculate).
pub struct Instance {
    inner: Box<dyn InstanceImpl>,
}

impl Instance {
    /// **Adapter-facing.** Wrap an adapter's implementation into the
    /// opaque handle. Consumers never call this directly.
    pub fn from_impl(inner: Box<dyn InstanceImpl>) -> Self {
        Self { inner }
    }

    /// Human-readable name (from the [`CompiledComponent`] that was
    /// instantiated). For diagnostics only.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// Call the `wasi:cli/run/run` export of a wasip2 Command
    /// component.
    ///
    /// This is the wasip2 Command world's single entry point — a
    /// component that implements the Command world exports exactly
    /// one function taking no arguments and returning
    /// `result<_, _>` (Wasm-side); Ok is `Ok(())`, guest-signalled
    /// failure is `Err(())`.
    ///
    /// Adapters return [`crate::RuntimeError::MissingImport`] if the
    /// instantiated component does not expose the Command world.
    pub async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        self.inner.call_wasi_command().await
    }

    /// Call the `wasi:http/incoming-handler.handle` export of a
    /// wasi:http/proxy component with a portable
    /// [`crate::HttpRequest`] and receive the guest's
    /// [`crate::HttpResponse`].
    ///
    /// The adapter is responsible for constructing the guest-side
    /// `IncomingRequest` and `ResponseOutparam` resources from the
    /// portable request, driving the guest's `handle` export, and
    /// collecting the response body to EOF before returning.
    ///
    /// Adapters return [`crate::RuntimeError::MissingImport`] if the
    /// instantiated component does not expose the wasi:http/proxy
    /// world (i.e. no `wasi:http/incoming-handler.handle` export).
    /// Adapters that do not implement wasi:http return
    /// [`crate::RuntimeError::CapabilityUnavailable`] naming
    /// `wasi:http`.
    ///
    /// Bodies are buffered end-to-end (Vec<u8>). A streaming
    /// variant lands when a workload asks for it — DICOMweb
    /// today serves single-instance-shape requests that fit
    /// comfortably in memory.
    pub async fn call_wasi_http_incoming_handler(
        &mut self,
        request: crate::HttpRequest,
    ) -> RuntimeResult<crate::HttpResponse> {
        self.inner.call_wasi_http_incoming_handler(request).await
    }

    /// Dynamically call an exported function by name, passing
    /// [`Value`] arguments and receiving [`Value`] results.
    ///
    /// This is the ADR §7 "operation, not machinery" surface — the
    /// analogue of wasmtime's `Func::call` on the component-model
    /// dynamic path (`wasmtime::component::Val`). Migrating consumers
    /// from raw wasmtime typically funnel here: any place they had
    /// `let func = instance.get_func(&mut store, "name").unwrap();
    /// func.call(&mut store, &[Val::...], &mut results)?;` becomes
    /// `instance.call_export("name", &[Value::...]).await?`.
    ///
    /// ## Naming
    ///
    /// `name` follows wasmtime's dotted convention:
    /// `"foo"` for a root-level export, `"iface#method"` for an
    /// interface method (e.g. `"wasmos:host/websocket#open"`), and
    /// dotted paths for nested. Adapters translate to their native
    /// export-lookup mechanism.
    ///
    /// ## Errors
    ///
    /// - `RuntimeError::MissingImport` when no export by `name`
    ///   exists on the instance. (Naming is `MissingImport` per the
    ///   [`crate::error::MissingImportError`] taxonomy — it covers
    ///   both host-side missing imports and guest-side missing
    ///   exports at the same "wire-time cannot resolve a name" level.)
    /// - `RuntimeError::Trap` when the call succeeds but the guest
    ///   traps during execution.
    /// - `RuntimeError::Internal` for other runtime-side failures
    ///   (value-marshalling mismatch, resource-table exhaustion).
    pub async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
        self.inner.call_export(name, args).await
    }

    /// Look up an exported function by name and return an opaque
    /// [`ExportHandle`] the caller can invoke repeatedly without
    /// re-resolving the name. Complement to [`Self::call_export`]
    /// (which does name lookup on every call).
    ///
    /// The primary consumer is wasm-cm's `ComponentRuntime`
    /// provider pattern (ADR-014), which uses `FuncHandle` as an
    /// opaque associated type — see the Phase 6.8 wasm-cm recon.
    /// For consumers who name-resolve on every call,
    /// `call_export` remains the simpler surface.
    ///
    /// ## Errors
    ///
    /// - `RuntimeError::MissingImport` when no export by `name`
    ///   exists on the instance. Same taxonomy as
    ///   [`Self::call_export`].
    pub async fn get_export(&mut self, name: &str) -> RuntimeResult<ExportHandle> {
        self.inner.get_export(name).await
    }

    /// Call an [`ExportHandle`] previously obtained from
    /// [`Self::get_export`]. Adapters that cache the export
    /// reference in the handle skip the name-lookup cost on each
    /// call; the default `InstanceImpl` trait fallback synthesises
    /// a name-carrying handle and calls back through
    /// [`Self::call_export`].
    ///
    /// ## Errors
    ///
    /// - `RuntimeError::Internal` if the handle was produced by a
    ///   different adapter (adapter-boundary check via the ADR §8
    ///   `as_any` seam).
    /// - `RuntimeError::Trap` when the guest traps during
    ///   execution.
    /// - Value-marshalling errors as `RuntimeError::Internal`.
    pub async fn call_export_handle(
        &mut self,
        handle: &ExportHandle,
        args: &[Value],
    ) -> RuntimeResult<Vec<Value>> {
        self.inner.call_export_handle(handle, args).await
    }

    /// ADR-0029 Phase 6.5.e follow-up (2026-09-02) — has this
    /// instance's memory-growth ever been vetoed by the
    /// ResourceLimiter enforcing
    /// [`crate::ExecutionLimits::memory_bytes`]?
    ///
    /// Read after a `call_export{,_handle}` returns Err to
    /// distinguish memory-exhaustion from a generic guest trap
    /// without walking the wasm backtrace. See
    /// [`InstanceImpl::memory_limit_tripped`] for the adapter
    /// contract.
    pub fn memory_limit_tripped(&self) -> bool {
        self.inner.memory_limit_tripped()
    }

    /// Install a cooperative-preemption handler (ADR-0029 Phase
    /// 6.10 D1). The handler's [`PreemptionHandler::on_yield`]
    /// fires on every guest yield during subsequent
    /// [`Self::call_export_preemptible`] invocations.
    ///
    /// Requires the instance to have been instantiated with an
    /// [`ExecutionContext::preemption_slot`] set — the adapter
    /// binds the yield import at instantiate time using the
    /// slot's `(module, name)`. Calling this method on an
    /// instance without a preemption slot returns
    /// [`RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:cooperative-preemption`.
    ///
    /// The `module` and `name` arguments MUST match the slot's
    /// `(module, name)` — an adapter that finds a mismatch
    /// returns `CapabilityUnavailable` rather than binding a
    /// second import at post-instantiate time (WAMR-family
    /// runtimes cannot bind imports post-instantiate; the API
    /// keeps the same shape across all adapters).
    ///
    /// Installing a handler twice replaces the previous
    /// handler. Adapters that support only one active handler
    /// per instance accept the second install as a swap; no
    /// error.
    ///
    /// ## Errors
    ///
    /// - `CapabilityUnavailable` — the runtime does not declare
    ///   `wasmos:cooperative-preemption`, OR the
    ///   `ExecutionContext.preemption_slot` was `None` at
    ///   instantiate time, OR the passed `(module, name)`
    ///   doesn't match the slot's `(module, name)`.
    pub async fn install_preemption_handler(
        &mut self,
        module: &str,
        name: &str,
        handler: impl PreemptionHandler,
    ) -> RuntimeResult<()> {
        self.inner
            .install_preemption_handler(module, name, Box::new(handler))
            .await
    }

    /// Call an exported function under the currently-installed
    /// preemption handler (ADR-0029 Phase 6.10 D1). See
    /// [`Self::install_preemption_handler`].
    ///
    /// Returns a [`PreemptionOutcome`] distinguishing:
    ///
    /// - `Completed(values)` — guest returned normally.
    /// - `Preempted` — the handler returned
    ///   [`crate::YieldDecision::RequestFreeze`]; guest halted
    ///   mid-call; caller drives freeze/thaw workflow.
    /// - `Trapped(err)` — non-preemption trap (out-of-bounds
    ///   memory, `unreachable`, etc.). Distinct from
    ///   `Preempted` so the caller can tell them apart.
    ///
    /// The variant naming aligns with wasm-continuity's existing
    /// `RunOutcome` shape, so migrating consumers get a 1:1
    /// mapping.
    ///
    /// ## Errors
    ///
    /// Never returns `Err` for a valid preemption-enabled
    /// instance — trap-during-execution surfaces as
    /// `PreemptionOutcome::Trapped(err)` rather than as an outer
    /// `Err`. Returns `Err(CapabilityUnavailable)` under the
    /// same three conditions as
    /// [`Self::install_preemption_handler`]: no
    /// `wasmos:cooperative-preemption`, no preemption slot on
    /// the instance, no handler installed.
    ///
    /// A `MissingImport` error surfaces here (not as
    /// `PreemptionOutcome::Trapped`) when the export name is
    /// unknown — same taxonomy as [`Self::call_export`].
    pub async fn call_export_preemptible(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> RuntimeResult<PreemptionOutcome> {
        self.inner.call_export_preemptible(name, args).await
    }
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// Adapter-facing trait — implemented by each adapter for its
/// per-instantiation handle. Not consumer-visible; consumers only see
/// the opaque [`Instance`] wrapper.
///
/// Method surface grows per-workload. Phase 2b lands
/// [`Self::call_wasi_command`] to satisfy the hello-world workload.
/// Additional methods (typed export invocation, guest-facing resource
/// creation, cancellation, streaming) land as workloads justify.
#[async_trait]
pub trait InstanceImpl: Send + 'static {
    /// Human-readable name from the [`CompiledComponent`] this
    /// instance was made from.
    fn name(&self) -> &str;

    /// Call the wasip2 `wasi:cli/run/run` export. See
    /// [`Instance::call_wasi_command`].
    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>>;

    /// Call the `wasi:http/incoming-handler.handle` export. See
    /// [`Instance::call_wasi_http_incoming_handler`].
    ///
    /// # Default
    ///
    /// Adapters that don't implement wasi:http return
    /// [`RuntimeError::CapabilityUnavailable`] naming `wasi:http`.
    /// Adapters that DO wire the wasi:http linker imports
    /// (see [`crate::capability::well_known::WASI_HTTP`]) MUST
    /// override this with a real implementation.
    async fn call_wasi_http_incoming_handler(
        &mut self,
        _request: crate::HttpRequest,
    ) -> RuntimeResult<crate::HttpResponse> {
        Err(RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASI_HTTP,
                Vec::new(),
            ),
        ))
    }

    /// Dynamically call an exported function by name. See
    /// [`Instance::call_export`].
    async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>>;

    /// ADR-0029 Phase 6.5.e follow-up (2026-09-02) — has this
    /// instance's memory-growth ever been vetoed by the
    /// ResourceLimiter enforcing
    /// [`crate::ExecutionLimits::memory_bytes`]?
    ///
    /// Returns `true` once the limit tripped, stays `true` for
    /// the lifetime of the instance. Consumers that need
    /// per-call semantics should read this immediately after
    /// each `call_export{,_handle}` (like girder's
    /// `classify_wasmos_failure` does) — and, if the shape
    /// warrants, clear via a future
    /// `InstanceImpl::reset_memory_limit_tripped` addition.
    ///
    /// # Default
    ///
    /// Returns `false` — adapters that don't wire a
    /// ResourceLimiter don't have a signal to expose.
    fn memory_limit_tripped(&self) -> bool {
        false
    }

    /// Look up an exported function by name and return an opaque
    /// [`ExportHandle`] for repeated invocation. See
    /// [`Instance::get_export`].
    ///
    /// Default impl produces a name-carrying synthetic handle —
    /// adapters that want the perf win (skip name resolution per
    /// call) override with a handle wrapping their native
    /// function reference.
    async fn get_export(&mut self, name: &str) -> RuntimeResult<ExportHandle> {
        Ok(ExportHandle::from_impl(::std::sync::Arc::new(
            SyntheticExportHandle {
                name: name.to_string(),
            },
        )))
    }

    /// Call an [`ExportHandle`] returned by [`Self::get_export`].
    /// See [`Instance::call_export_handle`].
    ///
    /// Default impl extracts the name from a synthetic handle
    /// (produced by the default `get_export`) and delegates to
    /// [`Self::call_export`]. Adapters that overrode `get_export`
    /// with a real function reference override this too.
    async fn call_export_handle(
        &mut self,
        handle: &ExportHandle,
        args: &[Value],
    ) -> RuntimeResult<Vec<Value>> {
        let synth = handle
            .as_any()
            .downcast_ref::<SyntheticExportHandle>()
            .ok_or_else(|| {
                crate::RuntimeError::msg(
                    "InstanceImpl::call_export_handle default: ExportHandle did not \
                     come from this adapter's synthetic default (adapter must override \
                     both get_export + call_export_handle together)",
                )
            })?;
        self.call_export(&synth.name, args).await
    }

    /// Install a cooperative-preemption handler. See
    /// [`Instance::install_preemption_handler`]. Default impl
    /// returns [`RuntimeError::CapabilityUnavailable`] naming
    /// `wasmos:cooperative-preemption` — adapters that
    /// implement the primitive override this.
    ///
    /// The default's `available` list is empty because the
    /// default impl cannot see the adapter's capability set;
    /// adapters that override this method for a real impl
    /// return the CapabilityUnavailable error via
    /// [`cooperative_preemption_unavailable`] passing their
    /// current capability list. Adapters that DON'T implement
    /// preemption typically don't override either method — the
    /// default's empty list is a diagnostic that "this adapter
    /// does not support preemption at all", distinct from
    /// "adapter supports preemption but this instance wasn't
    /// preemption-enabled" (which returns a populated
    /// available list from the adapter's override).
    async fn install_preemption_handler(
        &mut self,
        _module: &str,
        _name: &str,
        _handler: BoxedPreemptionHandler,
    ) -> RuntimeResult<()> {
        Err(cooperative_preemption_unavailable(Vec::new()))
    }

    /// Call an exported function under the currently-installed
    /// preemption handler. See
    /// [`Instance::call_export_preemptible`]. Default impl
    /// returns [`RuntimeError::CapabilityUnavailable`] — same
    /// shape + rationale as
    /// [`Self::install_preemption_handler`].
    async fn call_export_preemptible(
        &mut self,
        _name: &str,
        _args: &[Value],
    ) -> RuntimeResult<PreemptionOutcome> {
        Err(cooperative_preemption_unavailable(Vec::new()))
    }
}

/// Opaque handle to an instance's exported function. Returned by
/// [`Instance::get_export`], consumed by
/// [`Instance::call_export_handle`]. The interior is adapter-
/// specific — consumers treat as opaque + downcast only inside
/// a same-adapter path.
///
/// Motivating consumer: wasm-cm's `ComponentRuntime` provider
/// pattern (ADR-014) uses `FuncHandle` as an opaque associated
/// type. See `phase-6-8-wasm-cm-recon.md`.
pub struct ExportHandle {
    inner: ::std::sync::Arc<dyn ExportHandleImpl>,
}

impl ExportHandle {
    /// **Adapter-facing.** Wrap an adapter's impl into the opaque
    /// handle. Consumers never call this directly.
    pub fn from_impl(inner: ::std::sync::Arc<dyn ExportHandleImpl>) -> Self {
        Self { inner }
    }

    /// ADR §8 downcast seam. Adapters + the trait's default impl
    /// reach the concrete impl type here.
    pub fn as_any(&self) -> &dyn ::std::any::Any {
        self.inner.as_any()
    }
}

impl ::std::fmt::Debug for ExportHandle {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        f.debug_struct("ExportHandle").finish_non_exhaustive()
    }
}

impl Clone for ExportHandle {
    fn clone(&self) -> Self {
        Self {
            inner: ::std::sync::Arc::clone(&self.inner),
        }
    }
}

/// Adapter-facing trait — implemented by each adapter for its
/// concrete export-handle shape. Not consumer-visible; consumers
/// only see the opaque [`ExportHandle`] wrapper.
pub trait ExportHandleImpl: ::std::any::Any + Send + Sync + 'static {
    /// ADR §8 downcast seam.
    fn as_any(&self) -> &dyn ::std::any::Any;
}

/// Adapter-facing default: a synthetic handle carrying only the
/// export's name. Used by [`InstanceImpl::get_export`]'s default
/// impl so pre-existing adapters that only implement
/// [`InstanceImpl::call_export`] continue to work — the default
/// `call_export_handle` extracts the name and delegates back.
#[doc(hidden)]
pub struct SyntheticExportHandle {
    pub name: String,
}

impl ExportHandleImpl for SyntheticExportHandle {
    fn as_any(&self) -> &dyn ::std::any::Any {
        self
    }
}

/// Opaque per-instantiation handle for a core-Wasm module. Analogous
/// to [`Instance`] but for the core-Wasm (non-component-model)
/// execution path.
///
/// Landed at ADR-0029 Phase 6.5 to unblock girder-runtime's
/// SharedMemory TVM path (direct `TypedFunc`-style calls into a
/// core module). This first slice supports import-free modules
/// only; core-module import wiring is a follow-up primitive.
pub struct ModuleInstance {
    inner: Box<dyn ModuleInstanceImpl>,
}

impl ModuleInstance {
    /// **Adapter-facing.** Wrap an adapter's impl. Consumers get
    /// instances from [`Runtime::instantiate_module`].
    pub fn from_impl(inner: Box<dyn ModuleInstanceImpl>) -> Self {
        Self { inner }
    }

    /// Human-readable name from the [`CompiledModule`] this
    /// instance was made from. Diagnostics only.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// Call an exported core-Wasm function by name with
    /// [`CoreValue`] arguments.
    ///
    /// The abstraction analogue of wasmtime's
    /// `TypedFunc::call(store, params)` on the core-Wasm side —
    /// consumers pass the module's declared param types via
    /// `CoreValue`; adapters marshal to the runtime's native
    /// function-call primitive.
    ///
    /// ## Errors
    ///
    /// - `RuntimeError::MissingImport` when no export by `name`
    ///   exists on the module instance. (Same taxonomy as
    ///   [`Instance::call_export`] — the "wire-time cannot resolve
    ///   a name" error.)
    /// - `RuntimeError::Internal` when the call surface is
    ///   otherwise mismatched (arg count wrong, arg type wrong,
    ///   runtime-side marshalling failure).
    /// - `RuntimeError::Trap` when the guest traps during
    ///   execution.
    pub async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        self.inner.call_function(name, args).await
    }

    /// Read from a guest-exported memory. Same shape as the
    /// core-import-side [`crate::CoreImportContext::guest_memory_read`]
    /// but at the consumer surface (outside a handler). Motivating
    /// workload: fiji-shell's JNI dispatch walks the guest's env
    /// function-table and needs to read u32 pointers out of guest
    /// memory from the consumer side.
    pub async fn read_memory(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        self.inner.read_memory(name, offset, dest).await
    }

    /// Write into a guest-exported memory. Sibling to [`Self::read_memory`].
    pub async fn write_memory(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
        self.inner.write_memory(name, offset, src).await
    }

    /// Current byte size of a guest-exported memory.
    pub async fn memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        self.inner.memory_size(name).await
    }

    /// Grow a guest-exported memory by `delta_pages` (64 KiB
    /// each). Returns previous page count (matches the wasm
    /// `memory.grow` opcode semantics + wasmtime's `Memory::grow`).
    pub async fn grow_memory(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64> {
        self.inner.grow_memory(name, delta_pages).await
    }

    /// Phase 6.13 — zero-copy borrow-scoped view of a guest-
    /// exported memory. The returned [`MemoryView`] borrows this
    /// `ModuleInstance` for its lifetime; the view's `.bytes()` /
    /// `.bytes_mut()` accessors hand out `&[u8]` / `&mut [u8]`
    /// slices into the underlying linear-memory buffer without
    /// copying.
    ///
    /// Adapters that cannot provide zero-copy access should
    /// return [`crate::RuntimeError::CapabilityUnavailable`]
    /// naming `wasmos:memory-view`. See
    /// `docs/design/runtime-abstraction/phase-6-13-guest-memory-view.md`
    /// for the design motivation and consumer contract.
    pub fn memory_view(&mut self, name: &str) -> RuntimeResult<MemoryView<'_>> {
        self.inner.memory_view(name)
    }

    /// Phase 6.14 — mutable access to the consumer state supplied
    /// via [`crate::ExecutionContext::consumer_state`] at
    /// instantiation. Returns `None` if the consumer did not
    /// register any state, or the concrete type escape hatch
    /// (`Any`-downcast) fails — callers apply `.downcast_mut::<T>()`
    /// to reach their concrete type.
    ///
    /// Symmetric to the host-callback side's
    /// [`crate::HostCallContext::consumer_state`]: this method
    /// gives the outer Rust code (the caller of
    /// [`Runtime::instantiate_module`]) the same handle,
    /// letting VM-side state persist across export calls without
    /// each call routing through a host-callback closure.
    ///
    /// Motivating workload: fiji-substrate's openjdk-core, whose
    /// `WasmVm` holds `Store<VmState>` today with dozens of
    /// custom fields (`call_gate`, `indirection_map`, telemetry,
    /// GC bookkeeping). Migration to wasmos requires reaching that
    /// state from the outer Rust code. See
    /// `docs/design/runtime-abstraction/phase-6-14-consumer-state-carrier.md`.
    pub fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.consumer_state_mut()
    }

    /// Call an exported function via a guest-exported function-
    /// table slot, in a `call_indirect`-shaped pattern. Consumer-
    /// side analogue to the wasm `call_indirect` opcode.
    ///
    /// Adapter looks up `table_name` on the instance, reads the
    /// funcref at `slot`, and calls it with `args`. Motivating
    /// workload: fiji-shell's JNI dispatch walks the guest's env
    /// jvalue-table (reading the u32 func-pointer out of guest
    /// memory) and calls it via `__indirect_function_table` +
    /// slot.
    pub async fn call_indirect(
        &mut self,
        table_name: &str,
        slot: u32,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        self.inner.call_indirect(table_name, slot, args).await
    }

    /// Host-side compile-and-install primitive. See
    /// [`ModuleInstanceImpl::compile_module_and_install_into_table`]
    /// for full contract.
    ///
    /// Compiles `module_bytes` into a nested module, wires the
    /// `imports` (each binding an inner-module import to a caller
    /// export), instantiates into this instance's store, retrieves
    /// the exported function `export_func_name`, grows the table
    /// `table_name` by 1 with that function as the initial value,
    /// and returns the new slot index (which the caller can
    /// register for later `call_indirect` dispatch).
    ///
    /// Pass an empty `imports` slice for fully self-contained inner
    /// modules (same shape as the callback-scope
    /// `compile_module_and_install_into_table`).
    pub async fn compile_module_and_install_into_table(
        &mut self,
        module_bytes: &[u8],
        export_func_name: &str,
        table_name: &str,
        imports: &[CallerExportImport],
    ) -> RuntimeResult<u32> {
        self.inner
            .compile_module_and_install_into_table(
                module_bytes,
                export_func_name,
                table_name,
                imports,
            )
            .await
    }
}

impl std::fmt::Debug for ModuleInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleInstance")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// Import binding used by
/// [`ModuleInstance::compile_module_and_install_into_table`].
///
/// Wires one of the inner (nested) module's imports to an export
/// already present on the parent [`ModuleInstance`]. The parent's
/// `caller_export` (e.g. its `"memory"` or
/// `"__indirect_function_table"` export) is bound as the inner
/// module's `(inner_module, inner_field)` import (e.g. `("env",
/// "memory")`).
///
/// Motivating workload: fiji-jit-broker's `arm_threshold` /
/// `drain_once` install path (host-driven, outside a guest
/// callback). Its emitted modules import `env.memory` (field
/// access, W3-α) and `env.__indirect_function_table`
/// (pre-resolved invokes, W3-β) — both satisfied by the parent
/// JVM instance's own exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerExportImport {
    /// Import module name on the inner module (e.g. `"env"`).
    pub inner_module: String,
    /// Import field name on the inner module (e.g. `"memory"`).
    pub inner_field: String,
    /// Export name on the parent [`ModuleInstance`] used to
    /// satisfy that import.
    pub caller_export: String,
}

impl CallerExportImport {
    /// Convenience constructor from three string-ish inputs. Any
    /// `Into<String>` works — literals, owned strings, borrowed.
    pub fn new(
        inner_module: impl Into<String>,
        inner_field: impl Into<String>,
        caller_export: impl Into<String>,
    ) -> Self {
        Self {
            inner_module: inner_module.into(),
            inner_field: inner_field.into(),
            caller_export: caller_export.into(),
        }
    }
}

/// Adapter-facing trait — implemented by each adapter for its
/// core-module per-instantiation handle. Not consumer-visible.
#[async_trait]
pub trait ModuleInstanceImpl: Send + 'static {
    /// Human-readable name.
    fn name(&self) -> &str;

    /// Dynamically call an exported core-Wasm function.
    async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>>;

    /// Read from a guest-exported memory. Default returns
    /// `CapabilityUnavailable`; adapters implement this for the
    /// consumer-side memory-access workloads (fiji-shell's JNI
    /// dispatch, per-actor state peek/poke).
    async fn read_memory(
        &mut self,
        _name: &str,
        _offset: u64,
        _dest: &mut [u8],
    ) -> RuntimeResult<()> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:module-instance-memory"),
                Vec::new(),
            ),
        ))
    }

    /// Write to a guest-exported memory.
    async fn write_memory(
        &mut self,
        _name: &str,
        _offset: u64,
        _src: &[u8],
    ) -> RuntimeResult<()> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:module-instance-memory"),
                Vec::new(),
            ),
        ))
    }

    /// Current byte size of a guest-exported memory.
    async fn memory_size(&mut self, _name: &str) -> RuntimeResult<u64> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:module-instance-memory"),
                Vec::new(),
            ),
        ))
    }

    /// Grow a guest-exported memory. Returns previous page count.
    async fn grow_memory(&mut self, _name: &str, _delta_pages: u64) -> RuntimeResult<u64> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:module-instance-memory"),
                Vec::new(),
            ),
        ))
    }

    /// Phase 6.13 — zero-copy borrow-scoped memory view.
    /// Default returns `CapabilityUnavailable(wasmos:memory-view)`;
    /// adapters that expose the guest linear-memory buffer as
    /// a `&[u8]` under a borrow lifetime override this.
    fn memory_view(&mut self, _name: &str) -> RuntimeResult<MemoryView<'_>> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_MEMORY_VIEW,
                Vec::new(),
            ),
        ))
    }

    /// Phase 6.14 — mutable access to the consumer state supplied
    /// via [`crate::ExecutionContext::consumer_state`] at
    /// instantiation. Default returns `None`; adapters that
    /// carry consumer state on their module-instance shape
    /// override this to expose the state to outer-Rust callers.
    fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        None
    }

    /// Call a guest-exported function-table slot with the given
    /// args (`call_indirect` shape).
    async fn call_indirect(
        &mut self,
        _table_name: &str,
        _slot: u32,
        _args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:module-instance-call-indirect"),
                Vec::new(),
            ),
        ))
    }

    /// Compile a nested wasm module from bytes, wire the requested
    /// imports from this instance's own exports, instantiate INTO
    /// this instance's store, retrieve the named exported function,
    /// grow the named table by 1 with that function as the initial
    /// value, and return the new slot index.
    ///
    /// Host-side counterpart of
    /// [`CoreImportContext::compile_module_and_install_into_table`] —
    /// callable from consumer code outside a guest callback. Unlike
    /// the callback-scope variant, this one lets the caller specify
    /// which of the parent instance's exports satisfy which imports
    /// on the inner module, so it can compile modules that are not
    /// self-contained (e.g. JIT-emitted bodies that import
    /// `env.memory` and `env.__indirect_function_table`).
    ///
    /// Motivating workload: fiji-jit-broker's `JitBroker::arm_threshold`
    /// / `drain_once` — the host-driven JIT install path. The host
    /// owns compilation (translator runs in Rust) and needs to
    /// install compiled bodies into the guest's indirect-function
    /// table with `env.memory` + `env.__indirect_function_table`
    /// wired from the JVM substrate's own exports.
    ///
    /// ## Errors
    ///
    /// - `CapabilityUnavailable` — the adapter does not support
    ///   nested-module compilation into the instance's store.
    /// - `Internal` — module compile / instantiate failure, missing
    ///   inner export, missing caller export, import type mismatch,
    ///   table not found, table grow rejected.
    ///
    /// ## Default
    ///
    /// Returns `CapabilityUnavailable`. Adapters that support the
    /// pattern (wasmtime v48) override.
    async fn compile_module_and_install_into_table(
        &mut self,
        _module_bytes: &[u8],
        _export_func_name: &str,
        _table_name: &str,
        _imports: &[CallerExportImport],
    ) -> RuntimeResult<u32> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::CapabilityId::from("wasmos:jit-install-into-table"),
                Vec::new(),
            ),
        ))
    }
}

/// Phase 6.13 — borrow-scoped zero-copy view of a guest-
/// exported memory. Returned by [`ModuleInstance::memory_view`].
///
/// The `'a` lifetime is tied to the borrow of the parent
/// [`ModuleInstance`]. While the view is live, the parent
/// instance's memory buffer cannot be grown or invalidated by
/// wasm execution — the borrow checker enforces this at the
/// Rust level.
///
/// See `docs/design/runtime-abstraction/phase-6-13-guest-memory-view.md`.
pub struct MemoryView<'a> {
    inner: Box<dyn MemoryViewImpl + 'a>,
}

impl<'a> MemoryView<'a> {
    /// Adapter-facing constructor.
    pub fn from_impl(inner: Box<dyn MemoryViewImpl + 'a>) -> Self {
        Self { inner }
    }

    /// Read-only slice of the memory's current pages.
    pub fn bytes(&self) -> &[u8] {
        self.inner.bytes()
    }

    /// Mutable slice of the memory's current pages. Consumers
    /// MUST NOT call any parent-instance method that could
    /// grow the memory or execute guest code while this borrow
    /// is live — the borrow checker enforces this.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.inner.bytes_mut()
    }

    /// Size in Wasm pages (64 KiB each).
    pub fn size_pages(&self) -> u64 {
        self.inner.size_pages()
    }
}

impl<'a> std::fmt::Debug for MemoryView<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryView")
            .field("size_pages", &self.size_pages())
            .field("size_bytes", &self.bytes().len())
            .finish_non_exhaustive()
    }
}

/// Phase 6.16 — descriptor for a Wasm global to be created
/// via [`Runtime::create_global`]. Motivating workload:
/// fiji-jit-broker's PIC dylink imports.
#[derive(Debug, Clone, Copy)]
pub struct GlobalDescriptor {
    /// Initial value. Its variant (`I32`/`I64`/`F32`/`F64`)
    /// is the global's Wasm type — no separate type field is
    /// carried because the value uniquely determines it.
    pub initial: CoreValue,
    /// If true the global is `mut`, otherwise immutable (`const`
    /// in the Wasm binary spec).
    pub mutable: bool,
}

/// Phase 6.16 — opaque handle to a Wasm global allocated by
/// the runtime. Currently defined at the API surface for the
/// consumer-facing shape; adapters implement `GlobalImpl` when
/// the `PreparedInstance` linker-install primitive lands.
///
/// See `docs/design/runtime-abstraction/phase-6-16-global-primitive.md`
/// for the sequencing plan and the deferred linker-install
/// design.
#[derive(Clone)]
pub struct Global {
    inner: ::std::sync::Arc<dyn GlobalImpl>,
}

impl Global {
    /// Adapter-facing constructor.
    pub fn from_impl(inner: ::std::sync::Arc<dyn GlobalImpl>) -> Self {
        Self { inner }
    }
    /// ADR §8 downcast seam.
    pub fn as_any(&self) -> &dyn ::std::any::Any {
        self.inner.as_any()
    }
}

impl std::fmt::Debug for Global {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Global").finish_non_exhaustive()
    }
}

/// Adapter-facing trait for [`Global`]. Not consumer-visible.
pub trait GlobalImpl: Send + Sync + 'static {
    /// ADR §8 downcast seam — recover the adapter's concrete
    /// type (e.g. a `wasmtime::Global` wrapper).
    fn as_any(&self) -> &dyn ::std::any::Any;
}

/// Phase 6.17 — element type of a Wasm table. Present at the
/// API surface for the `TableDescriptor` shape; only `FuncRef`
/// is modelled at Phase 6.17 (the fiji-jit-broker workload).
/// `ExternRef` and typed-function-reference proposal variants
/// land when a workload asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableElementType {
    /// Wasm `funcref`. Table entries are (possibly null)
    /// funcrefs.
    FuncRef,
}

/// Phase 6.17 — descriptor for a Wasm table to be created
/// via [`Runtime::create_table`]. Motivating workload:
/// fiji-jit-broker's shared function table between the libc
/// peer and the fiji-jit-guest.
#[derive(Debug, Clone, Copy)]
pub struct TableDescriptor {
    /// Element type. Phase 6.17 supports `FuncRef` only.
    pub element: TableElementType,
    /// Initial slot count.
    pub min_slots: u32,
    /// Maximum slot count. `None` = unbounded (adapter clamps
    /// to its own limit).
    pub max_slots: Option<u32>,
}

/// Phase 6.17 — opaque handle to a Wasm table allocated by
/// the runtime. Currently defined at the API surface for the
/// consumer-facing shape; adapters implement `TableImpl` when
/// the linker-install primitive lands.
///
/// See `docs/design/runtime-abstraction/phase-6-17-table-primitive.md`.
#[derive(Clone)]
pub struct Table {
    inner: ::std::sync::Arc<dyn TableImpl>,
}

impl Table {
    /// Adapter-facing constructor.
    pub fn from_impl(inner: ::std::sync::Arc<dyn TableImpl>) -> Self {
        Self { inner }
    }
    /// ADR §8 downcast seam.
    pub fn as_any(&self) -> &dyn ::std::any::Any {
        self.inner.as_any()
    }
}

impl std::fmt::Debug for Table {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Table").finish_non_exhaustive()
    }
}

/// Adapter-facing trait for [`Table`]. Not consumer-visible.
pub trait TableImpl: Send + Sync + 'static {
    /// ADR §8 downcast seam — recover the adapter's concrete
    /// type (e.g. a `wasmtime::Table` wrapper).
    fn as_any(&self) -> &dyn ::std::any::Any;
}

/// Phase 6.20 — one entry in a
/// [`Runtime::multi_instantiate`] plan.
///
/// Groups a compiled module with the [`ExecutionContext`]
/// that carries its imports (via
/// [`ExecutionContext::core_global_imports`] etc.) and
/// per-instance limits. The `'a` lifetime is on the module
/// borrow — the plan's items reference caller-owned modules
/// so the runtime doesn't have to take ownership of them.
pub struct MultiInstantiatePlanItem<'a> {
    /// The compiled module to instantiate.
    pub module: &'a CompiledModule,
    /// Per-instance context (imports, consumer_state,
    /// per-instance limits). The `core_*_imports` maps here
    /// are wired inside the SHARED store — meaning a global
    /// declared in item[0]'s context is visible ONLY to
    /// item[0]'s instance, but every instance sees the same
    /// underlying store state (fuel counter, resource limits).
    pub context: ExecutionContext,
}

impl<'a> MultiInstantiatePlanItem<'a> {
    /// Construct a plan item.
    pub fn new(module: &'a CompiledModule, context: ExecutionContext) -> Self {
        Self { module, context }
    }
}

impl std::fmt::Debug for MultiInstantiatePlanItem<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiInstantiatePlanItem")
            .field("module", &self.module.name())
            .finish_non_exhaustive()
    }
}

/// Phase 6.18 — opaque handle to a partially-configured
/// instance under construction, returned by
/// [`Runtime::prepare`]. Consumers add host-provided imports
/// (globals, tables, memories, closure funcs), then call
/// `instantiate(context)` to finish.
///
/// **Status**: API stub. See
/// `docs/design/runtime-abstraction/phase-6-18-prepared-instance.md`
/// for the sequencing plan; the `Shape A` (extend
/// `ExecutionContext` maps) landing is expected before this
/// builder ships its wire-up.
pub struct PreparedInstance {
    inner: Box<dyn PreparedInstanceImpl>,
}

impl PreparedInstance {
    /// Adapter-facing constructor.
    pub fn from_impl(inner: Box<dyn PreparedInstanceImpl>) -> Self {
        Self { inner }
    }

    /// Install a Wasm global as a named import on the
    /// module-under-construction. See
    /// [`PreparedInstanceImpl::add_global_import`] for the
    /// contract.
    pub fn add_global_import(
        &mut self,
        module: &str,
        name: &str,
        descriptor: GlobalDescriptor,
    ) -> RuntimeResult<()> {
        self.inner.add_global_import(module, name, descriptor)
    }

    /// Install a Wasm function table as a named import.
    pub fn add_table_import(
        &mut self,
        module: &str,
        name: &str,
        descriptor: TableDescriptor,
    ) -> RuntimeResult<()> {
        self.inner.add_table_import(module, name, descriptor)
    }

    /// Finish the two-phase construction and instantiate.
    /// Consumes the PreparedInstance; the resulting
    /// `ModuleInstance` inherits everything the builder wired.
    pub async fn instantiate(
        self,
        context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        self.inner.instantiate(context).await
    }
}

impl std::fmt::Debug for PreparedInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedInstance").finish_non_exhaustive()
    }
}

/// Adapter-facing trait for [`PreparedInstance`]. Not
/// consumer-visible; adapters implement when they land the
/// linker-install wire-up.
#[async_trait]
pub trait PreparedInstanceImpl: Send + 'static {
    /// See [`PreparedInstance::add_global_import`].
    fn add_global_import(
        &mut self,
        module: &str,
        name: &str,
        descriptor: GlobalDescriptor,
    ) -> RuntimeResult<()>;

    /// See [`PreparedInstance::add_table_import`].
    fn add_table_import(
        &mut self,
        module: &str,
        name: &str,
        descriptor: TableDescriptor,
    ) -> RuntimeResult<()>;

    /// See [`PreparedInstance::instantiate`].
    async fn instantiate(
        self: Box<Self>,
        context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance>;
}

/// Adapter-facing trait — implemented by each adapter for its
/// concrete memory-view backing. Not consumer-visible; consumers
/// call [`MemoryView`]'s methods, which forward here.
pub trait MemoryViewImpl {
    /// See [`MemoryView::bytes`].
    fn bytes(&self) -> &[u8];
    /// See [`MemoryView::bytes_mut`].
    fn bytes_mut(&mut self) -> &mut [u8];
    /// See [`MemoryView::size_pages`].
    fn size_pages(&self) -> u64;
}
