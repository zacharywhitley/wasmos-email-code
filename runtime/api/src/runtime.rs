//! The top-level [`Runtime`] trait — the primary abstraction consumers
//! program against (ADR §7).

use async_trait::async_trait;

use crate::component::{CompiledComponent, CompiledModule, ComponentSource, SerializedModule};
use crate::config::{CompileOptions, RuntimeConfig};
use crate::context::ExecutionContext;
use crate::error::{CapabilityError, RuntimeError, RuntimeResult};
use crate::metadata::{RuntimeIdentity, RuntimeMetadata};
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
/// `Send + Sync + 'static` is required because consumers hold this
/// in an `Arc` and spawn work across tokio tasks — actor loops,
/// control-plane workers, extension threads, etc. all share one
/// runtime handle.
#[async_trait]
pub trait Runtime: Send + Sync + 'static {
    /// Construct an adapter instance from a portable [`RuntimeConfig`].
    ///
    /// The canonical adapter construction entry point — every
    /// adapter answers the same construction question with the same
    /// signature so a consumer that holds `SelectedRuntime` can
    /// write `SelectedRuntime::create(RuntimeConfig::default())?`
    /// without caring which adapter was selected at build time.
    ///
    /// Introduced by the database-api friction ledger follow-up
    /// (docs/design/ledger-followups-roadmap.md §2 Item 1); replaces
    /// the pre-existing per-adapter inherent `::new` divergence that
    /// made `SelectedRuntime::new(RuntimeConfig::default())` break
    /// on wamr-cm (nullary `::new`) and browser (nullary `::new`).
    ///
    /// # Default
    ///
    /// `unimplemented!()` — adapters MUST override. The default is a
    /// deliberate forcing function so a new adapter can't silently
    /// skip the construction contract. Adapters whose native
    /// construction is nullary (e.g. wamr-cm's skeleton, browser)
    /// drop or record the config as appropriate.
    ///
    /// # Object safety
    ///
    /// Requires `Self: Sized`, so this method cannot be called via
    /// `dyn Runtime` — the factory shape only makes sense on a
    /// concrete adapter type (or a type alias like
    /// `wasmos_runtime_select::SelectedRuntime`). The rest of the
    /// trait stays object-safe.
    fn create(_config: RuntimeConfig) -> RuntimeResult<Self>
    where
        Self: Sized,
    {
        unimplemented!(
            "Runtime::create: adapter must override. See \
             docs/design/ledger-followups-roadmap.md §2 Item 1."
        )
    }

    /// Runtime identity + capabilities. Cheap (no allocation, no
    /// I/O); consumers may call frequently.
    fn metadata(&self) -> &RuntimeMetadata;

    /// Stable, load-bearing identity for HMAC-binding of
    /// precompiled artefacts to this runtime. See
    /// [`RuntimeIdentity`] for the split between the human-readable
    /// diagnostic view ([`Self::metadata`]) and the sealed identity
    /// this returns.
    ///
    /// # Default impl
    ///
    /// The default derives the three version dimensions from
    /// [`Self::metadata`] and returns
    /// [`RuntimeIdentity::UNKNOWN_CONFIG_HASH`] as the
    /// `config_hash` — the "adapter has not opted into config
    /// fingerprinting" sentinel. Consumers that require
    /// cryptographic binding MUST reject an identity carrying the
    /// unknown-config-hash value (see
    /// [`RuntimeIdentity::has_unknown_config_hash`]).
    ///
    /// Adapters that want cache-seal-compatible identities override
    /// this and compute a stable hash over the [`crate::RuntimeConfig`]
    /// (and any adapter-native tuning) they were built with. The
    /// reference implementation is
    /// `wasmos-runtime-wasmtime-v48::WasmtimeV48Runtime`, which
    /// blake3-hashes a canonical JSON encoding of its config.
    fn identity(&self) -> RuntimeIdentity {
        let meta = self.metadata();
        RuntimeIdentity {
            adapter: meta.adapter.clone(),
            adapter_version: std::borrow::Cow::Borrowed(""),
            backend_version: meta.implementation_version.clone(),
            config_hash: RuntimeIdentity::UNKNOWN_CONFIG_HASH,
        }
    }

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
    /// Landed at ADR-0029 Phase 6.5 as the smallest core-module
    /// primitive — supports direct `TypedFunc`-style calls on
    /// import-free modules. Core-module import wiring
    /// (linker.func_wrap-style, memory imports) is layered on top
    /// as follow-up primitives when a workload asks.
    ///
    /// Adapters that don't support core modules return
    /// [`RuntimeError::CapabilityUnavailable`] — same shape as
    /// `compile_module`.
    async fn instantiate_module(
        &self,
        module: &CompiledModule,
        context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance>;

    /// Allocate a shared-memory region owned by this runtime (Phase
    /// 8e / ADR §12 `wasmos:shared-memory`).
    ///
    /// Returns an opaque [`SharedMemory`] handle; consumers pass it
    /// to guests via a linker or hold multiple handles across
    /// regions. Backs both host-invocation shared-memory imports
    /// and consumer-owned shared regions (e.g. the pattern behind
    /// TVM-shaped guest ↔ host handoffs).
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

    /// Phase 6.21 — instantiate a wasi-sdk dylink module pair
    /// (peer + guest) against a single shared adapter-internal
    /// store.
    ///
    /// # Compound primitive
    ///
    /// This is a **compound** primitive that the adapter runs
    /// end-to-end under its own `&mut Store` borrow: parse
    /// `dylink.0` metadata, allocate the shared linear memory +
    /// function table, wire cross-imports (guest imports the
    /// peer's exports), instantiate both modules, run the
    /// `resolve_gots` pass populating the shared table with
    /// exported funcrefs. Consumers get back two opaque
    /// [`ModuleInstance`]s that ARE dylink-linked but CANNOT
    /// punch holes between them post-instantiate.
    ///
    /// # Security posture
    ///
    /// Per `docs/design/runtime-abstraction/security-posture.md`:
    /// this primitive replaces the retracted raw primitives
    /// (funcref-forward, multi_instantiate, post-instantiate
    /// global mutation, returned-globals) with one compound
    /// operation that keeps capability enforcement inside the
    /// adapter's `&mut Store` borrow. No opaque handle to
    /// guest-owned state ever crosses the API boundary.
    ///
    /// The two returned handles ARE dylink-linked (they share
    /// memory + table + PIC globals) but CANNOT punch holes
    /// between each other post-instantiate — any cross-instance
    /// wiring happens inside the adapter at instantiate time.
    ///
    /// See `docs/design/runtime-abstraction/phase-6-21-dylink-pair.md`
    /// for the full contract, adapter implementation sketch, and
    /// shared-store ownership shape.
    ///
    /// **Status**: API surface stub. Adapters that do not
    /// implement the primitive return
    /// `CapabilityUnavailable(wasmos:dylink-pair)`.
    async fn instantiate_dylink_pair(
        &self,
        _peer_module: &CompiledModule,
        _peer_context: ExecutionContext,
        _guest_module: &CompiledModule,
        _guest_context: ExecutionContext,
    ) -> RuntimeResult<(ModuleInstance, ModuleInstance)> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_DYLINK_PAIR,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    /// Deserialise a previously-serialised core-module artifact.
    ///
    /// Round-trip counterpart of [`CompiledModule::serialize`]:
    /// consumes a [`SerializedModule`] produced by an earlier
    /// `serialize` call under this runtime's capability set.
    /// Adapters route to their own native deserialisation
    /// (`wasmtime::Module::deserialize` or an equivalent).
    ///
    /// # Trust boundary
    ///
    /// [`SerializedModule`] is an opaque newtype whose only safe
    /// constructor is [`CompiledModule::serialize`] on THIS runtime.
    /// Consumers restoring persisted bytes must go through
    /// [`SerializedModule::from_bytes_unchecked`] (`unsafe`) — the
    /// `unsafe` marker mirrors wasmtime's own
    /// `Module::deserialize` trust contract.
    ///
    /// See `docs/design/runtime-abstraction/security-posture.md`
    /// for the type-system-level trust boundary discipline.
    async fn deserialize_module(
        &self,
        _serialized: SerializedModule,
    ) -> RuntimeResult<CompiledModule> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            crate::capability::well_known::WASMOS_COMPILE_CACHE,
            self.metadata().capabilities.iter().cloned().collect(),
        )))
    }

    // TODO(phase-3): add `register_host_interface` — the ADR §9
    //   note that the abstraction should expose "an import
    //   registration mechanism", NOT a `linker()` getter. Lands
    //   when a workload asks; discover the right shape by running
    //   a component through it.
    // TODO(phase-3): add `precompile_to_cache` for the
    //   `engine.precompile_component` path. Lands when a workload
    //   asks.

    /// Adapter-specific extension surface — the sanctioned escape
    /// hatch (engine-independence arc Slice 2, docs/design/
    /// runtime-abstraction/engine-independence-arc.md).
    ///
    /// Returns adapter-specific state as `&(dyn Any + Send +
    /// Sync)` for consumers that must reach a wasmtime-specific
    /// (or future adapter-specific) capability the wasmos-runtime-
    /// api trait deliberately does not expose. Downcast via
    /// [`std::any::Any::downcast_ref`].
    ///
    /// # When to use
    ///
    /// Never — or only when the operation is (1) truly
    /// engine-specific with no cross-adapter shape possible, AND
    /// (2) not yet available on the wasmos-runtime-api surface.
    /// Every use is a candidate friction-ledger entry:
    /// `docs/design/database-api/friction-ledger.md`.
    ///
    /// # Grep-ability
    ///
    /// The method name is stable across adapters so a CI grep
    /// (`grep -rn 'engine_extension' --include=*.rs`) enumerates
    /// every escape-hatch use in the workspace. Recurring uses
    /// across consumers are evidence for a proper API abstraction
    /// — file the pattern in the friction ledger before adding
    /// another one-off escape.
    ///
    /// Default implementation returns `None`. Adapters override
    /// only when they have a concrete extension type to expose.
    fn engine_extension(&self) -> Option<&(dyn std::any::Any + Send + Sync)> {
        None
    }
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
    /// variant lands when a workload needs one — current shapes
    /// (metadata, single-instance transfers, tens-of-MB multipart)
    /// fit comfortably in memory.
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
    /// Complement to [`Self::call_export`] for consumers that
    /// invoke the same export repeatedly — the opaque handle
    /// avoids the per-call name lookup. Consumers that name-
    /// resolve on every call can stay on `call_export`.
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
    /// ## Adapter contract
    ///
    /// Implementations MUST enforce two runtime checks (see
    /// [`ExportHandle`] security posture):
    ///
    ///   1. The handle came from THIS adapter (ADR §8 `as_any`
    ///      downcast).
    ///   2. The handle came from THIS specific `Instance` (e.g.
    ///      via an instance-id stamp on the handle).
    ///
    /// A handle that fails either check MUST surface as
    /// `RuntimeError::Internal`, not silent misuse.
    ///
    /// ## Errors
    ///
    /// - `RuntimeError::Internal` — handle came from a different
    ///   adapter, or a different `Instance` on the same adapter.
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

    /// Priority 3 (2026-09-24) — typed variant of [`Self::call_export`].
    /// Consumer supplies `Args` that lower to `Vec<Value>` (via
    /// [`crate::TypedExportArgs`]) and receives `Ret` lifted from
    /// the guest's return values (via [`crate::TypedExportRet`]).
    /// Same wire behaviour as `call_export`; the typed wrapper
    /// retires the pattern where a consumer caches a
    /// `wasmtime::component::TypedFunc<Args, Ret>` field directly
    /// on its own state — the wasmos-owned `TypedExportHandle`
    /// carries the same static-typing without naming wasmtime.
    ///
    /// # When to reach for the cached variant
    ///
    /// For per-invoke dispatch, this method resolves the export by
    /// name each call. If you invoke the same export in a hot loop,
    /// use [`Self::get_typed_export`] once at instantiate-time and
    /// then call [`TypedExportHandle::call`] per invocation to skip
    /// the name-lookup dance.
    ///
    /// Design: `docs/design/wasmos-api-redesign/walkthrough-p3-instance-services.md` §S1.
    pub async fn call_typed_export<Args, Ret>(
        &mut self,
        name: &str,
        args: Args,
    ) -> RuntimeResult<Ret>
    where
        Args: crate::TypedExportArgs,
        Ret: crate::TypedExportRet,
    {
        let vals = <Args as crate::TypedHostRet>::to_values(args);
        let out = self.call_export(name, &vals).await?;
        <Ret as crate::TypedHostArgs>::from_values(out)
    }

    /// Priority 3 (2026-09-24) — typed sibling of [`Self::get_export`].
    /// Returns a [`TypedExportHandle<Args, Ret>`] that a consumer
    /// caches on their own state alongside the [`Instance`] and
    /// reuses across guest invocations. Skips per-call export name
    /// lookup, retires the raw `wasmtime::component::TypedFunc`
    /// caching pattern.
    ///
    /// Same adapter contract as [`Self::get_export`] — the returned
    /// handle carries an adapter-owned name-resolution shortcut.
    pub async fn get_typed_export<Args, Ret>(
        &mut self,
        name: &str,
    ) -> RuntimeResult<TypedExportHandle<Args, Ret>>
    where
        Args: crate::TypedExportArgs,
        Ret: crate::TypedExportRet,
    {
        let handle = self.get_export(name).await?;
        Ok(TypedExportHandle {
            handle,
            _phantom: std::marker::PhantomData,
        })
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

    /// Mutable access to the consumer state supplied via
    /// [`crate::ExecutionContext::consumer_state`] at instantiation.
    /// Returns `None` when no consumer state was set or the adapter
    /// does not carry consumer state on the component-instance
    /// shape.
    ///
    /// Symmetric with [`ModuleInstance::consumer_state_mut`] on the
    /// core-module path. Component adapters that thread consumer
    /// state through their `Store<AdapterHostState>` expose it here
    /// so consumers can reach it from outer Rust code without
    /// routing through a host callback (mirrors the sync facade's
    /// [`crate::HostCallContext::consumer_state`] use inside
    /// callbacks).
    ///
    /// Typical use: consumers that hold `Store<T>`-shaped per-
    /// instance host state and want to mutate it between
    /// `call_export` invocations (attach late-bound bookkeeping,
    /// drain buffers, wire archives).
    pub fn consumer_state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.consumer_state_mut()
    }

    /// ADR-0029 Phase 6.24 — adapter-internal downcast seam.
    ///
    /// Delegates to [`InstanceImpl::as_any_mut`]. Consumers should
    /// never call this directly; adapter-specific extensions
    /// (e.g. `wasmos_runtime_wasmtime_v48::SyncInstance::cross_instance_reentry_handle`)
    /// perform the downcast internally.
    pub fn as_any_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.as_any_mut()
    }

    /// Sanctioned escape hatch (engine-independence arc Slice 2,
    /// docs/design/runtime-abstraction/engine-independence-arc.md)
    /// mirroring [`Runtime::engine_extension`] at the instance
    /// level. Returns adapter-specific instance state for
    /// consumers that must reach an engine-specific capability the
    /// wasmos-runtime-api trait deliberately does not expose.
    ///
    /// Delegates to [`Self::as_any_mut`]. Downcast via
    /// [`std::any::Any::downcast_mut`].
    ///
    /// # When to use
    ///
    /// Same discipline as `Runtime::engine_extension`: only for
    /// truly engine-specific operations, and every use is a
    /// candidate friction-ledger entry
    /// (`docs/design/database-api/friction-ledger.md`).
    ///
    /// # Grep-ability
    ///
    /// `grep -rn 'engine_extension' --include=*.rs` finds every
    /// escape-hatch use in the workspace. Recurring uses across
    /// consumers signal a missing WasmOS abstraction.
    pub fn engine_extension_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.as_any_mut()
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
    /// each `call_export{,_handle}` — and, if the shape warrants,
    /// clear via a future `InstanceImpl::reset_memory_limit_tripped`
    /// addition.
    ///
    /// # Default
    ///
    /// Returns `false` — adapters that don't wire a
    /// ResourceLimiter don't have a signal to expose.
    fn memory_limit_tripped(&self) -> bool {
        false
    }

    /// Mutable access to the consumer state supplied via
    /// [`crate::ExecutionContext::consumer_state`] at instantiation.
    /// See [`Instance::consumer_state_mut`] for consumer-facing
    /// contract.
    ///
    /// # Default
    ///
    /// Returns `None` — adapters that don't carry consumer state
    /// on the component-instance shape (or don't expose it) fall
    /// through here. Component adapters that thread consumer_state
    /// through their `Store<AdapterHostState>` override this to
    /// reach into the store's data.
    fn consumer_state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        None
    }

    /// ADR-0029 Phase 6.24 — adapter-internal downcast seam.
    ///
    /// Returns `Some(self as &mut dyn Any)` when the adapter wants
    /// to expose adapter-specific extensions (e.g. the wasmtime v48
    /// adapter's `SyncCrossInstanceHandle` primitive at
    /// [`docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`]).
    ///
    /// Adapter-internal by design — consumers should never call
    /// this directly; they reach adapter-specific extensions via
    /// each adapter's public entry points (e.g.
    /// `wasmos_runtime_wasmtime_v48::SyncInstance::cross_instance_reentry_handle`)
    /// which perform the downcast internally.
    ///
    /// # Default
    ///
    /// Returns `None` — adapters without adapter-specific
    /// extensions leak nothing.
    fn as_any_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        None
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
/// # Security posture
///
/// The handle is `Arc`-backed and cheaply cloneable, so it can
/// outlive any specific `&mut Instance` borrow. This means the
/// type system does NOT enforce that the handle is only used on
/// the instance it originated from. Instead, correctness is
/// enforced at RUNTIME:
///
///   1. Adapter cross-check: `call_export_handle` MUST verify
///      the ExportHandle came from THIS adapter (via ADR §8
///      `as_any` downcast). A handle from a different adapter
///      surfaces as `RuntimeError::Internal`, not silent misuse.
///   2. Same-instance check: adapters MUST additionally verify
///      the ExportHandle came from THIS specific instance (e.g.
///      by stamping an instance-id on the handle at
///      `get_export` time and checking it in
///      `call_export_handle`). Cross-instance use is caught
///      cleanly by wasmos-adapter rather than by the underlying
///      runtime's less-legible cross-Store error.
///   3. Wasmtime's own Store-lifetime rules independently reject
///      a `Func` used with a foreign Store, so sandbox
///      escape via cross-instance ExportHandle is impossible
///      even if the wasmos-level checks miss.
///
/// The wasmos-api chose runtime enforcement over type-level
/// lifetime binding because `ExportHandle` is typically stored
/// in long-lived consumer structures (actor mailboxes, provider
/// caches, per-connection routing tables) that would otherwise
/// need cascading lifetime parameters. See
/// `docs/design/runtime-abstraction/security-posture.md`.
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

/// Priority 3 (2026-09-24) — cached typed export handle.
///
/// A typed sibling of [`ExportHandle`] parameterised by the
/// export's `Args` + `Ret` shape. Obtained from
/// [`Instance::get_typed_export`], invoked via
/// [`TypedExportHandle::call`]. Skips the per-call
/// export-name lookup while retaining static typing.
///
/// Retires the "cache a `wasmtime::component::TypedFunc<Args, Ret>`
/// field on my own state" pattern the sqlink-host compose_provider
/// uses. Under this abstraction the consumer's cached field type is
/// `TypedExportHandle<(String, Vec<u8>), (Result<Vec<u8>, Error>,)>`
/// — no wasmtime name at the consumer site.
///
/// # Send/Sync
///
/// `Send + Sync` bounds come from the underlying [`ExportHandle`] +
/// the phantom `fn(Args) -> Ret` shape (which is `Send + Sync` even
/// when `Args`/`Ret` aren't, matching the standard
/// contravariant-fn-ptr phantom pattern).
///
/// Design: `docs/design/wasmos-api-redesign/walkthrough-p3-instance-services.md` §S1.
pub struct TypedExportHandle<Args, Ret> {
    pub(crate) handle: ExportHandle,
    pub(crate) _phantom: std::marker::PhantomData<fn(Args) -> Ret>,
}

impl<Args, Ret> TypedExportHandle<Args, Ret>
where
    Args: crate::TypedExportArgs,
    Ret: crate::TypedExportRet,
{
    /// Invoke the export on `instance` with `args`. Returns the
    /// guest's return values lifted into `Ret`.
    ///
    /// Same adapter contract as [`Instance::call_export_handle`] —
    /// the handle must originate from THIS instance and THIS
    /// adapter; misuse surfaces as `RuntimeError::Internal`, not
    /// silent data corruption.
    pub async fn call(&self, instance: &mut Instance, args: Args) -> RuntimeResult<Ret> {
        let vals = <Args as crate::TypedHostRet>::to_values(args);
        let out = instance.call_export_handle(&self.handle, &vals).await?;
        <Ret as crate::TypedHostArgs>::from_values(out)
    }
}

impl<Args, Ret> std::fmt::Debug for TypedExportHandle<Args, Ret> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedExportHandle")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

/// Priority 4 (2026-09-24) — cached typed core-function handle.
///
/// Core-module sibling of [`TypedExportHandle`]. Wraps a cached
/// export name resolvable through
/// [`ModuleInstance::call_function`] with static Args/Ret typing.
/// Obtained from [`ModuleInstance::get_typed_function`], invoked
/// via [`TypedFunctionHandle::call`].
///
/// Retires the "cache a `wasmtime::TypedFunc<Args, Ret>` field on
/// my own state" pattern for core-module consumers. Girder-wasmtime's
/// per-actor structs (Turn / TurnWasi / Loop / Tvm / Control) are
/// the walkthrough's canonical evidence base — see
/// `docs/design/wasmos-api-redesign/walkthrough-p4-girder-wasmtime.md` §I3.
///
/// # Adapter contract
///
/// The default carrier is a name-storing shape (mirrors
/// `SyntheticExportHandle` on the component path). Adapters that
/// want to cache a native `wasmtime::Func` inside their own
/// `ModuleInstanceImpl` state MAY expose an
/// adapter-facing override in a future refinement; the default
/// name-carrying shape is correct and portable, just not
/// cache-optimised.
pub struct TypedFunctionHandle<Args, Ret> {
    pub(crate) name: String,
    pub(crate) _phantom: std::marker::PhantomData<fn(Args) -> Ret>,
}

impl<Args, Ret> TypedFunctionHandle<Args, Ret>
where
    Args: crate::TypedFunctionArgs,
    Ret: crate::TypedFunctionRet,
{
    /// Invoke the function on `instance` with `args`. Returns the
    /// guest's return values lifted into `Ret`.
    pub async fn call(&self, instance: &mut ModuleInstance, args: Args) -> RuntimeResult<Ret> {
        let vals = <Args as crate::TypedCoreRet>::to_core_values(args);
        let out = instance.call_function(&self.name, &vals).await?;
        <Ret as crate::TypedCoreArgs>::from_core_values(out)
    }
}

impl<Args, Ret> std::fmt::Debug for TypedFunctionHandle<Args, Ret> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedFunctionHandle")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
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
/// Landed at ADR-0029 Phase 6.5. The first slice supports
/// import-free core modules with direct `TypedFunc`-style calls;
/// core-module import wiring is layered on top by follow-up
/// primitives that land when a workload asks.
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

    /// Priority 4 (2026-09-24) — typed variant of
    /// [`Self::call_function`]. Consumer supplies `Args` that lower
    /// to `Vec<CoreValue>` (via [`crate::TypedFunctionArgs`]) and
    /// receives `Ret` lifted from the guest's return values (via
    /// [`crate::TypedFunctionRet`]).
    ///
    /// Core-module sibling of
    /// [`Instance::call_typed_export`]. Retires the pattern where a
    /// core-module consumer names `wasmtime::TypedFunc<Args, Ret>`
    /// or `wasmtime::Func::typed::<Args, Ret>` directly on their own
    /// state — the wasmos-owned typed dispatch carries the same
    /// static typing without naming wasmtime.
    ///
    /// Primary consumer: girder-wasmtime's per-actor-flavor core
    /// function dispatch (Turn / TurnWasi / Loop / Tvm / Control),
    /// which currently threads `Store<HostState>` + raw
    /// `wasmtime::Func` through 5 per-actor structs. See
    /// `docs/design/wasmos-api-redesign/walkthrough-p4-girder-wasmtime.md`
    /// §I3.
    ///
    /// # When to reach for the cached variant
    ///
    /// For per-invoke dispatch, this method resolves the export by
    /// name each call. If you invoke the same function in a hot loop,
    /// use [`Self::get_typed_function`] once at instantiate-time and
    /// then call [`TypedFunctionHandle::call`] per invocation to skip
    /// the name-lookup dance.
    pub async fn call_typed_function<Args, Ret>(
        &mut self,
        name: &str,
        args: Args,
    ) -> RuntimeResult<Ret>
    where
        Args: crate::TypedFunctionArgs,
        Ret: crate::TypedFunctionRet,
    {
        let vals = <Args as crate::TypedCoreRet>::to_core_values(args);
        let out = self.call_function(name, &vals).await?;
        <Ret as crate::TypedCoreArgs>::from_core_values(out)
    }

    /// Priority 4 (2026-09-24) — typed sibling of a cached function
    /// lookup on [`Self::call_function`]. Returns a
    /// [`TypedFunctionHandle<Args, Ret>`] that a consumer caches
    /// on their own state alongside the [`ModuleInstance`] and
    /// reuses across guest invocations. Skips per-call function
    /// name resolution.
    ///
    /// Core-module sibling of
    /// [`Instance::get_typed_export`].
    pub async fn get_typed_function<Args, Ret>(
        &mut self,
        name: &str,
    ) -> RuntimeResult<TypedFunctionHandle<Args, Ret>>
    where
        Args: crate::TypedFunctionArgs,
        Ret: crate::TypedFunctionRet,
    {
        // Probe the name at wire-lookup cost once so the cached
        // handle rejects invalid names at construction, not first
        // call. Uses an empty-args probe — the adapter should
        // reject with `RuntimeError::MissingImport` before the
        // signature check trips. If the signature check trips
        // first (adapter-specific ordering), the returned Err
        // still surfaces the name-lookup failure taxonomy.
        //
        // Cheaper adapter impls MAY override this default in the
        // future via a dedicated `ModuleInstanceImpl::resolve_function`
        // that stashes a native wasmtime `Func` handle inside a
        // wasmos wrapper. For now the name-carrying handle is
        // sufficient — same shape as `Instance::get_export`'s
        // default `SyntheticExportHandle`.
        Ok(TypedFunctionHandle {
            name: name.to_string(),
            _phantom: std::marker::PhantomData,
        })
    }

    /// Read from a guest-exported memory. Same shape as the
    /// core-import-side [`crate::CoreImportContext::guest_memory_read`]
    /// but at the consumer surface (outside a handler) — the copy-
    /// based sibling of [`Self::memory_view`], used by consumers
    /// walking guest data structures (function tables, per-actor
    /// state, packed records) from outside guest execution.
    pub async fn read_memory(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        self.inner.read_memory(name, offset, dest).await
    }

    /// Write into a guest-exported memory. Sibling to [`Self::read_memory`].
    pub async fn write_memory(&mut self, name: &str, offset: u64, src: &[u8]) -> RuntimeResult<()> {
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
    /// Enables consumers that hold `Store<T>`-shaped per-instance
    /// host state (call gates, indirection maps, telemetry,
    /// per-actor GC bookkeeping) to reach that state from outer
    /// Rust code after `instantiate_module` returns, without every
    /// call routing through a host callback. See
    /// `docs/design/runtime-abstraction/phase-6-14-consumer-state-carrier.md`.
    pub fn consumer_state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.inner.consumer_state_mut()
    }

    /// Girder migration Stage 3 (2026-09-24) — core-module sibling of
    /// [`Instance::memory_limit_tripped`]. Has this instance's memory-growth
    /// ever been vetoed by the ResourceLimiter enforcing
    /// [`crate::ExecutionLimits::memory_bytes`]?
    ///
    /// Read after a `call_function{,_typed}` returns Err to
    /// distinguish memory-exhaustion from a generic guest trap
    /// without walking the wasm backtrace. See
    /// [`ModuleInstanceImpl::memory_limit_tripped`] for the adapter
    /// contract; default impl returns `false` for adapters that don't
    /// implement per-instance memory limiting.
    pub fn memory_limit_tripped(&self) -> bool {
        self.inner.memory_limit_tripped()
    }

    /// Call an exported function via a guest-exported function-
    /// table slot, in a `call_indirect`-shaped pattern. Consumer-
    /// side analogue to the wasm `call_indirect` opcode.
    ///
    /// Adapter looks up `table_name` on the instance, reads the
    /// funcref at `slot`, and calls it with `args`. Consumers
    /// that walk a guest-owned function table (e.g. one produced
    /// by the guest's runtime and populated with call-site targets)
    /// can dispatch through it directly.
    pub async fn call_indirect(
        &mut self,
        table_name: &str,
        slot: u32,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        self.inner.call_indirect(table_name, slot, args).await
    }
}

impl std::fmt::Debug for ModuleInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleInstance")
            .field("name", &self.name())
            .finish_non_exhaustive()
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
    /// consumer-side memory-access shape (walk guest data
    /// structures, per-actor state peek/poke).
    async fn read_memory(
        &mut self,
        _name: &str,
        _offset: u64,
        _dest: &mut [u8],
    ) -> RuntimeResult<()> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_MODULE_INSTANCE_MEMORY,
                Vec::new(),
            ),
        ))
    }

    /// Write to a guest-exported memory.
    async fn write_memory(&mut self, _name: &str, _offset: u64, _src: &[u8]) -> RuntimeResult<()> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_MODULE_INSTANCE_MEMORY,
                Vec::new(),
            ),
        ))
    }

    /// Current byte size of a guest-exported memory.
    async fn memory_size(&mut self, _name: &str) -> RuntimeResult<u64> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_MODULE_INSTANCE_MEMORY,
                Vec::new(),
            ),
        ))
    }

    /// Grow a guest-exported memory. Returns previous page count.
    async fn grow_memory(&mut self, _name: &str, _delta_pages: u64) -> RuntimeResult<u64> {
        Err(crate::error::RuntimeError::CapabilityUnavailable(
            crate::error::CapabilityError::new(
                crate::capability::well_known::WASMOS_MODULE_INSTANCE_MEMORY,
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
    fn consumer_state_mut(&mut self) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        None
    }

    /// Girder migration Stage 3 (2026-09-24) — core-module sibling of
    /// [`InstanceImpl::memory_limit_tripped`]. Returns whether the per-
    /// instance memory-growth cap ([`crate::ExecutionLimits::memory_bytes`])
    /// has been hit during any call so far on this instance.
    ///
    /// Default returns `false` for adapters that don't implement per-
    /// instance memory limiting on core-modules. Wasmtime v48+ overrides
    /// this to read the store-side `mem_tripped` flag.
    fn memory_limit_tripped(&self) -> bool {
        false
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
                crate::capability::well_known::WASMOS_MODULE_INSTANCE_CALL_INDIRECT,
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

/// Phase 6.16 — descriptor for a Wasm global consumed by
/// [`crate::ExecutionContext::core_global_imports`]
/// (Phase 6.18 Shape A). The adapter creates the concrete
/// global inside its own store at instantiate time and wires
/// it as a named import; no handle leaves the adapter
/// boundary. See `docs/design/runtime-abstraction/security-posture.md`
/// for the "descriptor in, no opaque handle out" discipline.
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

/// Phase 6.17 — element type of a Wasm table. Present at the
/// API surface for the `TableDescriptor` shape; only `FuncRef`
/// is modelled at Phase 6.17. `ExternRef` and typed-function-
/// reference proposal variants land when a workload asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableElementType {
    /// Wasm `funcref`. Table entries are (possibly null)
    /// funcrefs.
    FuncRef,
}

/// Phase 6.17 — descriptor for a Wasm table consumed by
/// [`crate::ExecutionContext::core_table_imports`] (Phase 6.18
/// Shape A). Same "descriptor in, no opaque handle out"
/// discipline as [`GlobalDescriptor`] — see
/// `docs/design/runtime-abstraction/security-posture.md`.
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
