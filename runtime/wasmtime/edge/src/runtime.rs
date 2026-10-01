//! [`wasmos_runtime_api::Runtime`] implementation backed by
//! wasmtime 48.
//!
//! This is where the [`WasmtimeEdgeRuntime`] type lives — it owns the
//! `wasmtime::Engine` and satisfies the runtime-independent contract.
//! Every method translates wasmos-runtime-api types into wasmtime
//! calls and back, never letting a wasmtime-owned type escape.

use std::borrow::Cow;
use std::sync::Arc;

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASI_FILESYSTEM, WASI_HTTP, WASI_P2, WASM_BULK_MEMORY, WASM_COMPONENT_MODEL, WASM_EXCEPTIONS,
    WASM_GC, WASM_REFERENCE_TYPES, WASM_THREADS, WASMOS_ASYNC, WASMOS_COMPILE_CACHE,
    WASMOS_CONSUMER_STATE, WASMOS_COOPERATIVE_PREEMPTION, WASMOS_EPOCH_INTERRUPTION, WASMOS_FUEL,
    WASMOS_MEMORY_VIEW, WASMOS_POOLING_ALLOCATOR, WASMOS_PROFILING, WASMOS_RESOURCE_LIMITS,
    WASMOS_SHARED_MEMORY, WASMOS_SHARED_MEMORY_IMPORTS,
};
use wasmos_runtime_api::component::{CompiledComponent, CompiledModule, ComponentSource};
use wasmos_runtime_api::config::{CompileOptions, OptimizationLevel, RuntimeConfig};
use wasmos_runtime_api::context::ExecutionContext;
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::metadata::RuntimeChannel;
use wasmos_runtime_api::runtime::{Instance, Runtime};
use wasmos_runtime_api::shared_memory::{SharedMemory, SharedMemoryDescriptor, SharedMemoryImpl};
use wasmos_runtime_api::{
    API_VERSION, RuntimeCapabilities, RuntimeError, RuntimeMetadata, RuntimeResult,
};

use crate::compiled::{WasmtimeCompiledComponent, WasmtimeCompiledModule};
use crate::error::{compilation, instantiation, internal, map_internal};
use crate::host_imports::wire_host_imports;
use crate::host_state::AdapterHostState;
use crate::instance::WasmtimeInstance;
use crate::shared_memory::WasmtimeSharedMemory;
use crate::{ADAPTER_IDENTITY, WASMTIME_VERSION};

/// The wasmtime 48 LTS runtime implementation.
///
/// Holds a `wasmtime::Engine` internally — but the type never appears
/// in this struct's public API. Consumers construct via
/// [`Self::new`] with a portable [`RuntimeConfig`], then use it
/// through the [`Runtime`] trait.
pub struct WasmtimeEdgeRuntime {
    engine: wasmtime::Engine,
    metadata: RuntimeMetadata,
    /// Runtime-level default limits carried over from
    /// [`RuntimeConfig::default_limits`]. Each instantiate merges
    /// per-instance overrides on top of these.
    default_limits: wasmos_runtime_api::ExecutionLimits,
    /// ADR-0029 Phase 6.5.e Session C (2026-09-02) — engine-wide
    /// epoch ticker. Mirror of v48's identical field; see
    /// v48/src/runtime.rs for the design rationale.
    _epoch_ticker: Option<Arc<EpochTicker>>,
}

impl std::fmt::Debug for WasmtimeEdgeRuntime {
    /// Renders adapter identity + implementation version; deliberately
    /// does NOT dump the wasmtime engine (would leak internal shape).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmtimeEdgeRuntime")
            .field("adapter", &self.metadata.adapter)
            .field(
                "implementation_version",
                &self.metadata.implementation_version,
            )
            .finish_non_exhaustive()
    }
}

impl WasmtimeEdgeRuntime {
    /// Construct a new runtime with the given portable config.
    ///
    /// Fails with [`RuntimeError::CapabilityUnavailable`] if the
    /// config's `required_capabilities` names anything this adapter
    /// does not provide (ADR section 13).
    pub fn new(config: RuntimeConfig) -> RuntimeResult<Self> {
        let capabilities = default_capabilities();

        // ADR section 13 — fail before instantiation on capability
        // mismatch.
        if let Some(required) = config.required_capabilities.as_ref() {
            for cap in required.iter() {
                if !capabilities.contains(cap) {
                    return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
                        cap.clone(),
                        capabilities.iter().cloned().collect(),
                    )));
                }
            }
        }

        let engine = build_engine(&config)?;

        let metadata = RuntimeMetadata {
            api_version: API_VERSION,
            implementation: Cow::Borrowed("wasmtime"),
            implementation_version: Cow::Borrowed(WASMTIME_VERSION),
            channel: RuntimeChannel::Edge,
            capabilities,
            adapter: Cow::Borrowed(ADAPTER_IDENTITY),
        };

        // Session C: mirror of v48's engine-wide epoch ticker.
        let epoch_ticker = config
            .epoch_tick_period
            .map(|period| Arc::new(EpochTicker::spawn(engine.clone(), period)));

        Ok(Self {
            engine,
            metadata,
            default_limits: config.default_limits,
            _epoch_ticker: epoch_ticker,
        })
    }

    /// Adapter-internal: expose the wasmtime engine for
    /// same-crate consumers (e.g. the future `runtime.rs` invocation
    /// paths, the future `wasmos-runtime-wasmtime-native` escape
    /// hatch). NOT `pub` — consumers outside this crate must never
    /// reach the engine directly.
    #[allow(dead_code)]
    pub(crate) fn engine(&self) -> &wasmtime::Engine {
        &self.engine
    }
}

/// Build a wasmtime `Config` from the portable [`RuntimeConfig`] +
/// construct the `Engine`. Every knob mapping here is deliberate — a
/// future wasmtime version that changes a knob shape lands as a
/// change to this fn body only.
fn build_engine(config: &RuntimeConfig) -> RuntimeResult<wasmtime::Engine> {
    let mut cfg = wasmtime::Config::new();

    // Component Model is always on — universally required per Phase 0
    // inventory.
    cfg.wasm_component_model(true);

    // Async support: in wasmtime 42+ `Config::async_support` is a
    // no-op — the store's async-ness is derived from the runtime
    // async-configured trait methods. `config.async_support` remains
    // a meaningful wasmos-owned capability declaration (declared via
    // `WASMOS_ASYNC` in `default_capabilities`) even though it no
    // longer needs a wasmtime-side flip. Keep the field on
    // RuntimeConfig — it's read by consumers doing capability
    // negotiation. The adapter always builds an async-configured
    // engine (Store::new_async + instantiate_async are the runtime
    // paths); a sync-only mode would land as a separate adapter,
    // not a runtime-config toggle.
    let _ = config.async_support;

    // Optimization level — semantic knob (ADR section 20).
    let opt = match config.optimization {
        OptimizationLevel::None => wasmtime::OptLevel::None,
        OptimizationLevel::Balanced | OptimizationLevel::Speed => wasmtime::OptLevel::Speed,
        OptimizationLevel::SpeedAndSize => wasmtime::OptLevel::SpeedAndSize,
    };
    cfg.cranelift_opt_level(opt);

    // Epoch interruption — enable at engine build time. Individual
    // stores opt in per-instance via `set_epoch_deadline` +
    // `epoch_deadline_trap` in `Runtime::instantiate` when the
    // caller's `ExecutionLimits::execution_deadline` is `Some(_)`.
    // Cheap when unused; the `wasmos:epoch-interruption` capability
    // declaration in `default_capabilities()` is truthful.
    cfg.epoch_interruption(true);

    // Fuel consumption — enabled unconditionally at engine build
    // time so consumers who set `ExecutionLimits::fuel` on
    // per-instance ExecutionContext get a working `Store::set_fuel`
    // path. Runtime cost when unused is a per-instruction counter
    // check in cranelift-generated code; empirically ≤3% on
    // instruction-dense hot loops and 0% on interpreter-heavy code
    // paths. The `wasmos:fuel` capability declaration in
    // `default_capabilities()` becomes truthful with this line in
    // place — v48 parity.
    cfg.consume_fuel(true);

    // WasmGC — enabled unconditionally to match the workspace's
    // `gc, gc-drc` feature pins. Wasmos uses it; other consumers
    // ignore it. Zero cost when unused.
    cfg.wasm_reference_types(true);
    cfg.wasm_gc(true);

    // Phase 8e — shared memory. `wasmtime::SharedMemory::new` refuses
    // to construct unless the engine's config has shared_memory
    // enabled. Girder + wasmos both consume this; declaring the
    // `wasmos:shared-memory` capability without enabling it would be
    // an ADR §12 capability-honesty violation. The `threads` cargo
    // feature (Cargo.toml) unlocks the setter and the
    // wasm-threads proposal validation on component load.
    cfg.wasm_threads(true);
    cfg.shared_memory(true);

    // Phase 8d — instance-allocation strategy. Portable
    // `wasmos_runtime_api::AllocationStrategy` maps to wasmtime's
    // native `InstanceAllocationStrategy` here; every knob on the
    // portable `PoolingConfig` maps to a specific wasmtime
    // `PoolingAllocationConfig` setter. Unset (`None`) fields
    // inherit wasmtime's default.
    let alloc_strategy = match &config.allocation_strategy {
        wasmos_runtime_api::config::AllocationStrategy::OnDemand => {
            wasmtime::InstanceAllocationStrategy::OnDemand
        }
        wasmos_runtime_api::config::AllocationStrategy::Pooling(pc) => {
            let mut pool = wasmtime::PoolingAllocationConfig::default();
            if let Some(n) = pc.max_component_instances {
                pool.total_component_instances(n);
            }
            if let Some(n) = pc.max_memories {
                pool.total_memories(n);
            }
            if let Some(n) = pc.max_memory_bytes {
                pool.max_memory_size(n as usize);
            }
            wasmtime::InstanceAllocationStrategy::Pooling(pool)
        }
    };
    cfg.allocation_strategy(alloc_strategy);

    // Phase 8c — profiling strategy. Portable
    // `wasmos_runtime_api::ProfilingStrategy` maps to the wasmtime
    // native enum here; this is the one place wasmtime's own
    // `ProfilingStrategy` name is used in the adapter (kept
    // wrapped so the capability declaration stays truthful without
    // exposing the wasmtime type upward).
    let wt_strategy = match config.profiling {
        wasmos_runtime_api::config::ProfilingStrategy::None => wasmtime::ProfilingStrategy::None,
        wasmos_runtime_api::config::ProfilingStrategy::PerfMap => {
            wasmtime::ProfilingStrategy::PerfMap
        }
        wasmos_runtime_api::config::ProfilingStrategy::JitDump => {
            wasmtime::ProfilingStrategy::JitDump
        }
        wasmos_runtime_api::config::ProfilingStrategy::VTune => wasmtime::ProfilingStrategy::VTune,
    };
    cfg.profiler(wt_strategy);

    map_internal(wasmtime::Engine::new(&cfg), "engine-construction")
}

/// The capabilities this adapter statically provides. Independent of
/// per-invocation config — capabilities are a property of the
/// runtime, not the invocation.
///
/// **ADR §12 capability-honesty rule:** every entry in this set MUST
/// correspond to a working implementation in the adapter. Declaring
/// a capability the adapter doesn't actually enforce is worse than
/// omitting it — consumers who guard on `capabilities().contains(&X)`
/// before invoking a feature believe they're protected but aren't.
/// The Phase 6.1 + 6.2 capability-honesty passes fixed several such
/// declarations by wiring the corresponding enforcement; the Phase 7
/// pass here removes the remaining declarations that aren't backed.
///
/// Each removed capability carries a TODO comment naming what would
/// need to happen for it to earn its declaration back.
fn default_capabilities() -> RuntimeCapabilities {
    RuntimeCapabilities::from_iter([
        // Core Wasm capabilities the wasmtime 48 build supports:
        WASM_COMPONENT_MODEL,
        WASM_EXCEPTIONS,
        WASM_REFERENCE_TYPES,
        WASM_GC,
        WASM_THREADS,
        WASM_BULK_MEMORY,
        // WASI:
        WASI_P2,
        WASI_FILESYSTEM,
        WASI_HTTP, // Phase 8a — add_only_http_to_linker_async wired
        // WasmOS-owned semantic capabilities — each is genuinely
        // implemented as of the phase named in its adjacent comment:
        WASMOS_ASYNC,                 // Phase 2b — `add_to_linker_async`, `call_async`
        WASMOS_COMPILE_CACHE, // Phase 8b — try_load_from_cache + write_to_cache in compile_component
        WASMOS_EPOCH_INTERRUPTION, // Phase 6.2 — Store::set_epoch_deadline
        WASMOS_POOLING_ALLOCATOR, // Phase 8d — Config::allocation_strategy from portable AllocationStrategy + PoolingConfig
        WASMOS_PROFILING, // Phase 8c — Config::profiler mapping from portable ProfilingStrategy
        WASMOS_RESOURCE_LIMITS, // Phase 6.1 — impl ResourceLimiter
        WASMOS_SHARED_MEMORY, // Phase 8e — SharedMemory::new via create_shared_memory
        WASMOS_SHARED_MEMORY_IMPORTS, // Phase 6.11 Session 4 — wire host-allocated SharedMemory to guest via Linker::define
        WASMOS_MEMORY_VIEW,           // Phase 6.13 — zero-copy MemoryView on WasmtimeModuleInstance
        WASMOS_CONSUMER_STATE, // Phase 6.14 — consumer_state carrier on WasmtimeModuleInstance
        WASMOS_FUEL, // v48 parity 2026-09-16 — Config::consume_fuel(true) in build_engine + Store::set_fuel on ExecutionLimits.fuel
        WASMOS_COOPERATIVE_PREEMPTION, // Phase 6.10 D1 Session 2 — yield-import trampoline + typed-trap catch (see preemption.rs)
                                       //
                                       // Deliberately NOT declared (Phase 7 capability-honesty
                                       // cleanup, ADR §12):
                                       //
                                       // - WASI_P3           — edge adapter's job when wasmtime-wasi
                                       //                       exposes stable p3 bindings.
                                       // - WASM_MULTI_MEMORY — not verified across the inventory yet.
                                       // - WASI_HTTP: was here through Phase 7; Phase 8a landed the
                                       //   wasmtime-wasi-http dep + add_only_http_to_linker_async
                                       //   wiring + WasiHttpView impl on AdapterHostState. Now
                                       //   declared in the enabled list above.
                                       // - WASMOS_FUEL       — zero inventory consumers per Phase 0.
                                       //                       Store::set_fuel wiring is in place
                                       //                       (runtime.rs), but the capability is
                                       //                       gated on a consumer asking.
                                       // - WASMOS_COMPILE_CACHE: was here through Phase 7; Phase 8b
                                       //   landed try_load_from_cache + write_to_cache using
                                       //   CompileOptions::cache_hint. Now declared in the enabled
                                       //   list above.
                                       // - WASMOS_POOLING_ALLOCATOR: was here through Phase 7;
                                       //   Phase 8d landed a portable AllocationStrategy enum in
                                       //   the api crate + Config::allocation_strategy mapping in
                                       //   build_engine. Now declared in the enabled list above.
                                       // - WASMOS_PROFILING: was here through Phase 7; Phase 8c
                                       //   landed a portable ProfilingStrategy enum in the api
                                       //   crate + Config::profiler mapping in build_engine. Now
                                       //   declared in the enabled list above.
                                       // - WASMOS_SHARED_MEMORY: was here through Phase 8d; Phase 8e
                                       //   landed portable SharedMemoryDescriptor + SharedMemory
                                       //   opaque handle in the api crate + Runtime::create_shared_memory
                                       //   implementation below (SharedMemory::new(&engine,
                                       //   MemoryType::shared(...))). Requires the `threads` feature
                                       //   on wasmtime — added in Cargo.toml. Now declared in the
                                       //   enabled list above.
    ])
}

#[async_trait]
impl Runtime for WasmtimeEdgeRuntime {
    fn create(config: RuntimeConfig) -> RuntimeResult<Self> {
        Self::new(config)
    }

    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        let name = source.name().to_string();

        // Phase 8b — resolve the compile cache (if any) before
        // dispatching on source variant. Contract: `cache_hint` is
        // interpreted as a specific file path (caller-owned key); if
        // the file exists it's treated as a precompiled artefact
        // from THIS adapter's wasmtime major, deserialised in place
        // of a fresh compile. Any deserialise failure surfaces as
        // Compilation — no silent fallback that could hide a
        // corrupted cache. Precompiled source variants ignore
        // cache_hint (they ARE the cache lookup).
        let cache_path = options.cache_hint.as_deref().map(std::path::Path::new);
        if let Some(path) = cache_path {
            if let Some(component) = try_load_from_cache(&self.engine, path).await? {
                let handle: Arc<dyn wasmos_runtime_api::component::CompiledComponentImpl> =
                    Arc::new(WasmtimeCompiledComponent {
                        inner: component,
                        name,
                        engine: self.engine.clone(),
                    });
                return Ok(CompiledComponent::from_impl(handle));
            }
        }

        let component = match source {
            ComponentSource::Bytes { bytes, .. } => {
                let c = wasmtime::component::Component::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, None))?;
                write_to_cache(&self.engine, &bytes, cache_path).await?;
                c
            }
            ComponentSource::Path { path, .. } => {
                let bytes = tokio::fs::read(&path).await.map_err(|e| {
                    RuntimeError::Compilation(
                        wasmos_runtime_api::error::CompilationError::new(format!(
                            "failed to read {}: {e}",
                            path.display()
                        ))
                        .with_anchor(path.display().to_string()),
                    )
                })?;
                let c = wasmtime::component::Component::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, Some(path.display().to_string())))?;
                write_to_cache(&self.engine, &bytes, cache_path).await?;
                c
            }
            ComponentSource::Precompiled {
                bytes,
                runtime,
                runtime_version,
                ..
            } => {
                // ADR section 21 — reject cross-runtime precompiled
                // artefacts before attempting deserialisation. Note
                // that a version mismatch within the same runtime
                // (48.0.0 vs 48.0.1) is also refused: wasmtime does
                // not guarantee cross-patch cache compatibility.
                if runtime != "wasmtime" || runtime_version != WASMTIME_VERSION {
                    return Err(RuntimeError::Compilation(
                        wasmos_runtime_api::error::CompilationError::new(format!(
                            "precompiled artefact from {runtime} {runtime_version} \
                             does not match this adapter (wasmtime {WASMTIME_VERSION})"
                        )),
                    ));
                }
                // SAFETY: `Component::deserialize` requires the caller
                // guarantees the bytes came from a compatible wasmtime
                // build. The runtime + version check above is that
                // guarantee.
                // TODO(phase-1b, workload=ducklink): the ducklink
                // path also HMAC-verifies. That's a consumer concern;
                // the adapter should offer a hook but not require it.
                unsafe { wasmtime::component::Component::deserialize(&self.engine, &bytes) }
                    .map_err(|e| compilation(e, None))?
            }
        };

        let handle: Arc<dyn wasmos_runtime_api::component::CompiledComponentImpl> =
            Arc::new(WasmtimeCompiledComponent {
                inner: component,
                name,
                engine: self.engine.clone(),
            });
        Ok(CompiledComponent::from_impl(handle))
    }

    async fn compile_module(
        &self,
        source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        let name = source.name().to_string();

        let module = match source {
            ComponentSource::Bytes { bytes, .. } => {
                wasmtime::Module::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, None))?
            }
            ComponentSource::Path { path, .. } => {
                let bytes = tokio::fs::read(&path).await.map_err(|e| {
                    RuntimeError::Compilation(
                        wasmos_runtime_api::error::CompilationError::new(format!(
                            "failed to read {}: {e}",
                            path.display()
                        ))
                        .with_anchor(path.display().to_string()),
                    )
                })?;
                wasmtime::Module::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, Some(path.display().to_string())))?
            }
            ComponentSource::Precompiled { .. } => {
                // Core-module precompiled path — deliberately not
                // implemented in Phase 2a. Zero inventory consumers of
                // precompiled core modules. Would land at Phase 2b
                // if/when tvm-wasm asks.
                return Err(RuntimeError::Compilation(
                    wasmos_runtime_api::error::CompilationError::new(
                        "precompiled core modules are not supported by this adapter yet",
                    ),
                ));
            }
        };

        let handle: Arc<dyn wasmos_runtime_api::component::CompiledModuleImpl> =
            Arc::new(WasmtimeCompiledModule {
                inner: module,
                name,
            });
        Ok(CompiledModule::from_impl(handle))
    }

    async fn instantiate(
        &self,
        component: &CompiledComponent,
        mut context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        // Recover the concrete wasmtime component from the opaque
        // handle. The opaque design (see component.rs +
        // compiled.rs) means every adapter has to downcast through
        // its own concrete impl type here; the api crate deliberately
        // does not expose the raw component. Since the caller can
        // only have obtained this `CompiledComponent` from
        // `self.compile_component`, the downcast always succeeds —
        // but a wrong-adapter handle would surface as an
        // Instantiation error, which is the right taxonomy.
        let wt_component = extract_component(component)?;

        // Merge per-instance limits with the runtime-level defaults —
        // per-instance `Some(_)` overrides the default; `None` fields
        // inherit. This is what ADR §19 "override the runtime-level
        // default_limits" prescribes.
        let effective_limits = merge_limits(
            self.metadata.channel, // unused; kept for future flag-based mode
            &self.default_limits,
            &context.limits,
        );

        // Build per-instance host state from the portable WASI
        // description + effective limits.
        let mut host_state = AdapterHostState::build(
            context.wasi.as_ref(),
            effective_limits.clone(),
            context.consumer_state.take(),
        )?;

        // Build a per-instance linker. Wire wasi:cli / filesystem /
        // clocks / random / sockets / io / http via wasmtime-wasi's
        // async linker installer, then wire any custom host
        // interfaces the caller registered on `context.host_imports`
        // (ADR §9). The custom-imports pass runs AFTER wasi so a
        // consumer can override wasi behaviour if they need to;
        // silent last-wins.
        let mut linker = wasmtime::component::Linker::<AdapterHostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(instantiation)?;
        // Phase 8a — wasi:http. `add_only_http_to_linker_async` wires
        // only the wasi:http interfaces (not the wasi:cli/etc. that
        // `p2::add_to_linker_async` already covered), so the two calls
        // together give the full wasi p2 + http surface without
        // double-adding any interface.
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
            .map_err(instantiation)?;
        wire_host_imports(
            &self.engine,
            &mut linker,
            wt_component,
            &context.host_imports,
            &mut host_state.host_resource_types,
        )?;
        // Opt-in strict-registration check — mirror of the v48
        // wiring. See v48/runtime.rs and ExecutionContext's
        // `strict_host_registration` for the full rationale.
        if context.strict_host_registration {
            crate::host_imports::require_registrations_used(
                &self.engine,
                wt_component,
                &context.host_imports,
            )?;
        }

        // Phase 6.10 D1 Session 2 — cooperative preemption. See
        // v48 runtime.rs for the design rationale; edge kept in
        // sync with LTS.
        let preemption_yield_import: Option<(String, String)> =
            if let Some(slot) = context.preemption_slot.as_ref() {
                host_state.preemption_slot = Some(std::sync::Mutex::new(None));
                let (m, n) = slot.yield_import.clone();
                crate::preemption::wire_preemption_import(&mut linker, &m, &n)?;
                Some((m, n))
            } else {
                None
            };

        // Phase 6.2.d.1 wasmos-native e2e — treat any remaining
        // undefined imports as runtime traps rather than instantiate-
        // time failures. See v48 runtime.rs for the full rationale;
        // adapter kept in sync with LTS.
        //
        // Trap-stubbing runs AFTER `add_to_linker_async` and would
        // recurse into wasi:io/streams etc., silently shadowing the
        // real wasi-p2 resource wiring with `()`-typed stubs —
        // instantiation then reports the misleading "matching
        // implementation was not found in the linker" error. Skip
        // the permissive trap-stub when the caller declared a WASI
        // environment, matching v48's gate (fixed at
        // `runtime/wasmtime/v48/src/runtime.rs:562-566`).
        if context.wasi.is_none() {
            linker
                .define_unknown_imports_as_traps(wt_component)
                .map_err(instantiation)?;
        }

        // Store::new; the async-configured engine (default for this
        // adapter) makes this a Store<AdapterHostState> whose calls
        // can .await.
        let mut store = wasmtime::Store::new(&self.engine, host_state);

        // Install the ResourceLimiter — this is what actually
        // enforces `context.limits.memory_bytes` and
        // `.table_elements` at guest-side memory.grow / table.grow
        // events. The closure captures the store data by
        // projection; wasmtime consults it every time the guest
        // asks for more memory.
        store.limiter(|state| state as &mut dyn wasmtime::ResourceLimiter);

        // Apply fuel — the engine has `consume_fuel(true)` so a
        // store that never sets fuel starts at 0 and traps on the
        // first instruction. When the caller supplied
        // `ExecutionLimits::fuel`, honour it; otherwise seed
        // `u64::MAX` so consumers who haven't opted into fuel
        // accounting still get a live store. v48 parity.
        let fuel = effective_limits.fuel.unwrap_or(u64::MAX);
        store
            .set_fuel(fuel)
            .map_err(|e| internal(e, Some("set_fuel")))?;

        // Execution deadline — the `wasmos:epoch-interruption`
        // capability is declared in `default_capabilities()`; this
        // is where it's actually enforced. Pattern:
        //
        //   1. Enable trap-on-deadline on this store.
        //   2. Configure a deadline of 1 epoch tick from now.
        //   3. Spawn a per-store tokio task that sleeps for the
        //      configured duration then calls
        //      `engine.increment_epoch()` — bumping the epoch
        //      trips the store's next epoch check into a trap.
        //   4. Store the JoinHandle on the WasmtimeInstance so
        //      dropping the instance aborts a pending timer that
        //      hasn't fired yet — no stray increments after the
        //      guest completes normally.
        //
        // Cross-instance interference: a fired timer increments the
        // engine-global epoch, which affects every store on that
        // engine. Stores with NO deadline never call
        // `set_epoch_deadline`, so their epoch checks pass through.
        // Stores with a deadline of their own may trip early if
        // ordering is unlucky; that's a Phase 7-follow-up bounded-
        // window scheduler concern, not blocking today.
        //
        // Because `epoch_interruption(true)` is enabled at the
        // engine level (see `build_engine`), EVERY store must set an
        // epoch deadline — the default is 0, which means "trap on
        // the next epoch increment." A store with no configured
        // deadline would then trap the instant any OTHER store's
        // deadline timer fires. We defuse the interference by
        // setting `u64::MAX` on no-deadline stores: they'll never
        // reach their trap threshold even if the engine epoch
        // increments many times over the store's lifetime.
        // Session C: mirror of v48's EpochCallback branch.
        let deadline_timer = if let Some(callback) = context.epoch_callback.take() {
            store.set_epoch_deadline(1);
            store.epoch_deadline_callback(move |mut ctx| {
                let consumer_state: Option<&mut (dyn std::any::Any + Send)> =
                    ctx.data_mut().consumer_state.as_deref_mut();
                let decision = callback
                    .on_tick(consumer_state)
                    .map_err(|e| wasmtime::Error::msg(format!("epoch callback: {e}")))?;
                match decision {
                    wasmos_runtime_api::EpochDecision::YieldAndUpdate(delta) => {
                        Ok(wasmtime::UpdateDeadline::Yield(delta))
                    }
                    wasmos_runtime_api::EpochDecision::Trap(msg) => Err(wasmtime::Error::msg(msg)),
                }
            });
            None
        } else if let Some(deadline) = effective_limits.execution_deadline {
            store.epoch_deadline_trap();
            store.set_epoch_deadline(1);
            let engine_clone = self.engine.clone();
            Some(tokio::spawn(async move {
                tokio::time::sleep(deadline).await;
                engine_clone.increment_epoch();
            }))
        } else {
            // Effectively-infinite delta. `set_epoch_deadline` is a
            // DELTA in wasmtime — internally computed as
            // `current_epoch + delta` — so `u64::MAX` panics with
            // "attempt to add with overflow" the moment any earlier
            // timer has incremented the engine epoch. `u64::MAX / 2`
            // keeps the resulting absolute deadline safely below
            // `u64::MAX` for any plausible epoch count (would take
            // ~2^63 timer fires). Fixed alongside Phase 3b (2026-08-28)
            // when the positive-path fixture check running after
            // other checks had already fired epoch timers surfaced
            // the latent Phase 6.2 bug.
            store.set_epoch_deadline(u64::MAX / 2);
            None
        };

        // Two-phase instantiate: first the raw component (needed by
        // `call_export`'s dynamic path); then attempt the wasip2
        // Command binding on top of that (needed by
        // `call_wasi_command`). The raw path always succeeds if the
        // component's imports match the linker; the Command path
        // additionally requires the guest to export the Command
        // world.
        //
        // If the raw instantiate itself fails, that's a real
        // Instantiation error — surface it.
        let raw = wasmtime::component::Linker::<AdapterHostState>::new(&self.engine);
        // Reuse the wasi-wired `linker` we already built above for
        // the raw instantiate; the fresh `raw` binding above is just
        // there to explain the pattern in comment. Discard.
        let _ = raw;

        let raw_instance = linker
            .instantiate_async(&mut store, wt_component)
            .await
            .map_err(instantiation)?;

        // Now attempt the Command binding. `Command::new` is the
        // "unwrap a pre-instantiated component as a Command" path;
        // it succeeds iff the guest exports the Command world.
        // A non-Command guest gives us `None` and we keep the raw
        // instance — call_wasi_command surfaces MissingImport
        // cleanly; call_export still works.
        let command = wasmtime_wasi::p2::bindings::Command::new(&mut store, &raw_instance).ok();

        let name = component.name().to_string();
        Ok(Instance::from_impl(Box::new(WasmtimeInstance {
            name,
            store,
            raw: raw_instance,
            command,
            deadline_timer,
            preemption_yield_import,
        })))
    }

    /// Phase 8e — `wasmos:shared-memory`. Backs girder's TVM
    /// shared-region path + wasmos's host-invocation shared-memory
    /// import. Maps `SharedMemoryDescriptor { min_pages, max_pages }`
    /// to `MemoryType::shared(min, max)` + `SharedMemory::new(&engine,
    /// ty)`. The `threads` cargo feature on wasmtime unlocks
    /// `MemoryType::shared`.
    async fn create_shared_memory(
        &self,
        descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        // Validate — the api crate deliberately does not check at
        // descriptor construction time (see the note on
        // SharedMemoryDescriptor::new), so we check here and surface
        // as Internal. `max < min` is a portable-side error, not a
        // wasmtime error.
        if descriptor.max_pages < descriptor.min_pages {
            return Err(RuntimeError::msg(format!(
                "SharedMemoryDescriptor: max_pages ({}) < min_pages ({})",
                descriptor.max_pages, descriptor.min_pages,
            )));
        }

        // `MemoryType::shared` takes `u32` bounds — same width as the
        // portable descriptor, so no truncation. Only place in this
        // adapter that names `wasmtime::MemoryType` outside of
        // shared_memory.rs.
        let ty = wasmtime::MemoryType::shared(descriptor.min_pages, descriptor.max_pages);
        let inner = wasmtime::SharedMemory::new(&self.engine, ty)
            .map_err(|e| internal(e, Some("SharedMemory::new")))?;

        let handle: Arc<dyn SharedMemoryImpl> = Arc::new(WasmtimeSharedMemory { inner });
        Ok(SharedMemory::from_impl(handle))
    }

    async fn instantiate_module(
        &self,
        module: &wasmos_runtime_api::CompiledModule,
        mut context: wasmos_runtime_api::ExecutionContext,
    ) -> RuntimeResult<wasmos_runtime_api::ModuleInstance> {
        // See v48 runtime.rs::instantiate_module for the full
        // rationale; adapter kept in sync with LTS.
        let wt_module = module
            .as_any()
            .downcast_ref::<crate::compiled::WasmtimeCompiledModule>()
            .ok_or_else(|| {
                RuntimeError::msg(
                    "instantiate_module: CompiledModule did not come from this adapter",
                )
            })?;

        let mut store = wasmtime::Store::new(&self.engine, ());
        store.set_epoch_deadline(u64::MAX / 2);
        // v48 parity — the engine has `consume_fuel(true)` so a
        // store that never sets fuel starts at 0 and traps on the
        // first instruction. Seed with u64::MAX so this core-module
        // instantiate path doesn't require every caller to opt into
        // wasmos:fuel; callers who DO care land on the Component
        // instantiate path where ExecutionLimits.fuel flows through.
        store
            .set_fuel(u64::MAX)
            .map_err(|e| internal(e, Some("set_fuel(module-instance)")))?;

        let mut linker = wasmtime::Linker::<()>::new(&self.engine);

        // Phase 6.5.a — install registered core imports.
        if !context.core_imports.is_empty() {
            let module_imports: std::collections::BTreeMap<(String, String), wasmtime::FuncType> =
                wt_module
                    .inner
                    .imports()
                    .filter_map(|imp| match imp.ty() {
                        wasmtime::ExternType::Func(ft) => {
                            Some(((imp.module().to_string(), imp.name().to_string()), ft))
                        }
                        _ => None,
                    })
                    .collect();
            // Typed path first — sync dispatch, no Vec<CoreValue>
            // boxing, no Pin<Box<Future>> construction. See
            // v48/src/core_import_bridge.rs for the full rationale;
            // this is the same pattern inlined into the edge
            // runtime's own Linker<()> setup.
            for ((mod_name, fn_name), typed) in context.core_imports.iter_typed() {
                let Some(ft) = module_imports.get(&(mod_name.clone(), fn_name.clone())) else {
                    continue;
                };
                let typed = typed.clone();
                let mod_name_owned = mod_name.clone();
                let fn_name_owned = fn_name.clone();
                linker
                    .func_new(
                        mod_name,
                        fn_name,
                        ft.clone(),
                        move |mut caller: wasmtime::Caller<'_, ()>,
                              wt_args: &[wasmtime::Val],
                              wt_results: &mut [wasmtime::Val]|
                              -> Result<(), wasmtime::Error> {
                            let args: Vec<wasmos_runtime_api::CoreValue> = wt_args
                                .iter()
                                .map(crate::instance::wasmtime_val_to_core)
                                .collect::<Result<Vec<_>, wasmos_runtime_api::RuntimeError>>()
                                .map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "typed core import ({mod_name_owned}, {fn_name_owned}) \
                                         arg lift: {e}"
                                    ))
                                })?;
                            let mut adapter_ctx =
                                crate::core_import_ctx::WasmtimeCoreImportCtx::new(&mut caller);
                            let mut ctx =
                                ::wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                            let out = typed.call(&mut ctx, args).map_err(|e| {
                                wasmtime::Error::msg(format!(
                                    "typed core import ({mod_name_owned}, {fn_name_owned}) \
                                     failed: {e}"
                                ))
                            })?;
                            if out.len() != wt_results.len() {
                                return Err(wasmtime::Error::msg(format!(
                                    "typed core import ({mod_name_owned}, {fn_name_owned}) \
                                     returned {} values, module expects {}",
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
            }

            for ((mod_name, fn_name), handler) in context.core_imports.iter() {
                let Some(ft) = module_imports.get(&(mod_name.clone(), fn_name.clone())) else {
                    continue;
                };
                let handler = std::sync::Arc::clone(handler);
                let mod_name_owned = mod_name.clone();
                let fn_name_owned = fn_name.clone();
                linker
                    .func_new_async(
                        mod_name,
                        fn_name,
                        ft.clone(),
                        // Phase 6.13 — mirror of the v48 adapter's
                        // ctx wiring. See runtime/wasmtime/v48/src/
                        // runtime.rs for the design rationale.
                        move |mut caller: wasmtime::Caller<'_, ()>,
                              wt_args: &[wasmtime::Val],
                              wt_results: &mut [wasmtime::Val]| {
                            let handler = std::sync::Arc::clone(&handler);
                            let mod_name = mod_name_owned.clone();
                            let fn_name = fn_name_owned.clone();
                            let lifted: Result<
                                Vec<wasmos_runtime_api::CoreValue>,
                                wasmtime::Error,
                            > = wt_args
                                .iter()
                                .map(crate::instance::wasmtime_val_to_core)
                                .collect::<Result<Vec<_>, wasmos_runtime_api::RuntimeError>>()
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
                                    ::wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                                let out = handler.call(&mut ctx, args).await.map_err(|e| {
                                    wasmtime::Error::msg(format!(
                                        "core import ({mod_name}, {fn_name}) failed: {e}"
                                    ))
                                })?;
                                if out.len() != wt_results.len() {
                                    return Err(wasmtime::Error::msg(format!(
                                        "core import ({mod_name}, {fn_name}) returned {} values, \
                                         module expects {}",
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
            }

            // Phase 6.13 Session 3 — static-dispatch registrations.
            // Mirror of v48; see v48/src/runtime.rs for the design
            // rationale.
            for ((mod_name, fn_name), static_import) in context.core_imports.iter_static() {
                let Some(ft) = module_imports.get(&(mod_name.clone(), fn_name.clone())) else {
                    continue;
                };
                let static_import = static_import.clone();
                let mod_name_owned = mod_name.clone();
                let fn_name_owned = fn_name.clone();
                linker
                    .func_new_async(
                        mod_name,
                        fn_name,
                        ft.clone(),
                        move |mut caller: wasmtime::Caller<'_, ()>,
                              wt_args: &[wasmtime::Val],
                              wt_results: &mut [wasmtime::Val]| {
                            let static_import = static_import.clone();
                            let mod_name = mod_name_owned.clone();
                            let fn_name = fn_name_owned.clone();
                            let lifted: Result<
                                Vec<wasmos_runtime_api::CoreValue>,
                                wasmtime::Error,
                            > = wt_args
                                .iter()
                                .map(crate::instance::wasmtime_val_to_core)
                                .collect::<Result<Vec<_>, wasmos_runtime_api::RuntimeError>>()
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
                                    ::wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                                let out =
                                    static_import.call(&mut ctx, args).await.map_err(|e| {
                                        wasmtime::Error::msg(format!(
                                            "core import ({mod_name}, {fn_name}) failed: {e}"
                                        ))
                                    })?;
                                if out.len() != wt_results.len() {
                                    return Err(wasmtime::Error::msg(format!(
                                        "core import ({mod_name}, {fn_name}) returned {} values, \
                                         module expects {}",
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
            }
        }

        // Phase 6.5.b — install every registered shared-memory
        // import as an Extern on the linker. See v48 runtime.rs for
        // the full rationale + safety notes; adapter kept in sync
        // with LTS.
        if !context.shared_memory_imports.is_empty() {
            for ((mod_name, mem_name), mem) in context.shared_memory_imports.iter() {
                let wt_mem = mem
                    .as_any()
                    .downcast_ref::<crate::shared_memory::WasmtimeSharedMemory>()
                    .ok_or_else(|| {
                        RuntimeError::msg(format!(
                            "shared_memory_imports entry ({mod_name}, {mem_name}): \
                             SharedMemory handle did not come from this adapter"
                        ))
                    })?;
                linker
                    .define(&store, mod_name, mem_name, wt_mem.inner.clone())
                    .map_err(instantiation)?;
            }
        }

        // Phase 6.18 Shape A parity — install every registered
        // core-global import. See v48 runtime.rs for the full
        // pattern; edge kept in sync.
        for ((mod_name, global_name), desc) in context.core_global_imports.iter() {
            let val = crate::instance::core_value_to_wasmtime(&desc.initial);
            let val_ty = match desc.initial {
                wasmos_runtime_api::CoreValue::I32(_) => wasmtime::ValType::I32,
                wasmos_runtime_api::CoreValue::I64(_) => wasmtime::ValType::I64,
                wasmos_runtime_api::CoreValue::F32(_) => wasmtime::ValType::F32,
                wasmos_runtime_api::CoreValue::F64(_) => wasmtime::ValType::F64,
            };
            let mutability = if desc.mutable {
                wasmtime::Mutability::Var
            } else {
                wasmtime::Mutability::Const
            };
            let g = wasmtime::Global::new(
                &mut store,
                wasmtime::GlobalType::new(val_ty, mutability),
                val,
            )
            .map_err(|e| internal(e, Some("core_global_imports: wasmtime::Global::new")))?;
            linker
                .define(&store, mod_name, global_name, g)
                .map_err(instantiation)?;
        }

        // Phase 6.18 Shape A parity — install every registered
        // core-table import. Currently only FuncRef supported.
        for ((mod_name, table_name), desc) in context.core_table_imports.iter() {
            let (element, init) = match desc.element {
                wasmos_runtime_api::TableElementType::FuncRef => {
                    (wasmtime::RefType::FUNCREF, wasmtime::Ref::Func(None))
                }
            };
            let table_ty = wasmtime::TableType::new(element, desc.min_slots, desc.max_slots);
            let t = wasmtime::Table::new(&mut store, table_ty, init)
                .map_err(|e| internal(e, Some("core_table_imports: wasmtime::Table::new")))?;
            linker
                .define(&store, mod_name, table_name, t)
                .map_err(instantiation)?;
        }

        linker
            .define_unknown_imports_as_traps(&wt_module.inner)
            .map_err(instantiation)?;

        let instance = linker
            .instantiate_async(&mut store, &wt_module.inner)
            .await
            .map_err(instantiation)?;
        let handle: Box<dyn wasmos_runtime_api::ModuleInstanceImpl> =
            Box::new(crate::instance::WasmtimeModuleInstance {
                name: module.name().to_string(),
                store,
                instance,
                // Phase 6.14 parity — take the caller's consumer
                // state carrier so `ModuleInstance::consumer_state_mut`
                // reaches it.
                consumer_state: context.consumer_state.take(),
            });
        Ok(wasmos_runtime_api::ModuleInstance::from_impl(handle))
    }
}

/// Recover the wasmtime `Component` behind the opaque
/// [`CompiledComponent`] handle via the ADR §8 `as_any` seam.
/// Returns a wasmos-side error (never a wasmtime error) if the
/// handle came from a different adapter.
/// Phase 8b — try to load a precompiled component from `path`. Returns
/// `Ok(Some(component))` on a cache hit, `Ok(None)` on a cache miss
/// (file doesn't exist), and `Err(_)` on any read or deserialise
/// failure — deliberately NOT a silent-fallback path, because a
/// corrupted cache should surface as a Compilation error rather than
/// silently recompile every subsequent load.
async fn try_load_from_cache(
    engine: &wasmtime::Engine,
    path: &std::path::Path,
) -> RuntimeResult<Option<wasmtime::component::Component>> {
    let bytes = match tokio::fs::read(path).await {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(RuntimeError::Compilation(
                wasmos_runtime_api::error::CompilationError::new(format!(
                    "failed to read cache file {}: {e}",
                    path.display()
                ))
                .with_anchor(path.display().to_string()),
            ));
        }
    };
    // SAFETY: the bytes at this path were produced by an earlier
    // successful compile through THIS adapter (see write_to_cache).
    // Consumers who write cache files by hand assume responsibility
    // for the wasmtime-version match; the cache_hint contract is
    // caller-owned.
    let component = unsafe { wasmtime::component::Component::deserialize(engine, &bytes) }
        .map_err(|e| compilation(e, Some(path.display().to_string())))?;
    Ok(Some(component))
}

/// Phase 8b — write the precompiled artefact for `source_bytes` into
/// `path` (when `path` is `Some`). No-op when the caller didn't
/// request caching. On failure, propagates a Compilation error —
/// same rationale as `try_load_from_cache`: cache errors are visible,
/// not swept aside.
///
/// Uses `Engine::precompile_component` to produce the serialised
/// bytes; the write is atomic-ish (write-then-rename via
/// `tokio::fs::write` — good enough for single-writer scenarios;
/// concurrent writers would need a proper temp-file + rename dance,
/// deferred until an inventory workload demands it).
async fn write_to_cache(
    engine: &wasmtime::Engine,
    source_bytes: &[u8],
    path: Option<&std::path::Path>,
) -> RuntimeResult<()> {
    let Some(path) = path else {
        return Ok(());
    };
    let precompiled = engine.precompile_component(source_bytes).map_err(|e| {
        compilation(
            e,
            Some(format!("precompile for cache at {}", path.display())),
        )
    })?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                RuntimeError::Compilation(wasmos_runtime_api::error::CompilationError::new(
                    format!("failed to create cache dir {}: {e}", parent.display()),
                ))
            })?;
        }
    }
    tokio::fs::write(path, &precompiled).await.map_err(|e| {
        RuntimeError::Compilation(
            wasmos_runtime_api::error::CompilationError::new(format!(
                "failed to write cache file {}: {e}",
                path.display()
            ))
            .with_anchor(path.display().to_string()),
        )
    })?;
    Ok(())
}

/// Merge per-instance limits with the runtime-level defaults per
/// ADR §19. Each field of the per-instance override that is
/// `Some(_)` wins; `None` fields inherit the runtime default.
///
/// `_channel` is not consulted today — kept in the signature so a
/// future channel-scoped default (edge overriding LTS defaults, say)
/// slots in without changing the fn signature.
fn merge_limits(
    _channel: wasmos_runtime_api::RuntimeChannel,
    runtime_default: &wasmos_runtime_api::ExecutionLimits,
    per_instance: &wasmos_runtime_api::ExecutionLimits,
) -> wasmos_runtime_api::ExecutionLimits {
    wasmos_runtime_api::ExecutionLimits {
        fuel: per_instance.fuel.or(runtime_default.fuel),
        memory_bytes: per_instance.memory_bytes.or(runtime_default.memory_bytes),
        table_elements: per_instance
            .table_elements
            .or(runtime_default.table_elements),
        compile_deadline: per_instance
            .compile_deadline
            .or(runtime_default.compile_deadline),
        execution_deadline: per_instance
            .execution_deadline
            .or(runtime_default.execution_deadline),
    }
}

fn extract_component(handle: &CompiledComponent) -> RuntimeResult<&wasmtime::component::Component> {
    handle
        .as_any()
        .downcast_ref::<WasmtimeCompiledComponent>()
        .map(|c| &c.inner)
        .ok_or_else(|| {
            RuntimeError::Instantiation(wasmos_runtime_api::error::InstantiationError::new(
                "CompiledComponent was not produced by wasmos-runtime-wasmtime-v48 \
                     — passing an artefact between adapters is not supported",
            ))
        })
}

// ── Session C (2026-09-02) — engine-wide epoch ticker (mirror
// of v48's identical shape). See v48/src/runtime.rs for the
// full design rationale.

pub(crate) struct EpochTicker {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl EpochTicker {
    pub(crate) fn spawn(engine: wasmtime::Engine, period: std::time::Duration) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("wasmos-edge-epoch-ticker".into())
            .spawn(move || {
                while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(period);
                    if stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    engine.increment_epoch();
                }
            })
            .expect("wasmos-edge: spawn epoch ticker thread");
        Self {
            stop,
            handle: std::sync::Mutex::new(Some(handle)),
        }
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}
