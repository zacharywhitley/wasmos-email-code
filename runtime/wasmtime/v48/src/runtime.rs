//! [`wasmos_runtime_api::Runtime`] implementation backed by
//! wasmtime 48.
//!
//! This is where the [`WasmtimeV48Runtime`] type lives — it owns the
//! `wasmtime::Engine` and satisfies the runtime-independent contract.
//! Every method translates wasmos-runtime-api types into wasmtime
//! calls and back, never letting a wasmtime-owned type escape.

use std::borrow::Cow;
use std::sync::Arc;

use async_trait::async_trait;

use wasmos_runtime_api::capability::CapabilityId;
use wasmos_runtime_api::capability::well_known::{
    WASI_FILESYSTEM, WASI_HTTP, WASI_P2, WASM_BULK_MEMORY, WASM_COMPONENT_MODEL, WASM_EXCEPTIONS,
    WASM_GC, WASM_REFERENCE_TYPES, WASM_THREADS, WASMOS_ASYNC, WASMOS_COMPILE_CACHE,
    WASMOS_CONSUMER_STATE, WASMOS_COOPERATIVE_PREEMPTION, WASMOS_DYLINK_PAIR,
    WASMOS_EPOCH_INTERRUPTION, WASMOS_FUEL, WASMOS_HOST_CALLBACK_REENTRY, WASMOS_MEMORY_VIEW,
    WASMOS_POOLING_ALLOCATOR, WASMOS_PROFILING, WASMOS_RESOURCE_LIMITS, WASMOS_SHARED_MEMORY,
    WASMOS_SHARED_MEMORY_IMPORTS,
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
use crate::error::{compilation, instantiation, internal, internal_msg, map_internal};
use crate::host_imports::wire_host_imports;
use crate::host_state::AdapterHostState;
use crate::instance::{WasmtimeInstance, next_instance_id};
use crate::shared_memory::WasmtimeSharedMemory;
use crate::tuning::{self, WasmtimeV48Tuning};
use crate::{ADAPTER_IDENTITY, WASMTIME_VERSION};

/// The wasmtime 48 LTS runtime implementation.
///
/// Holds a `wasmtime::Engine` internally — but the type never appears
/// in this struct's public API. Consumers construct via
/// [`Self::new`] with a portable [`RuntimeConfig`], then use it
/// through the [`Runtime`] trait.
pub struct WasmtimeV48Runtime {
    engine: wasmtime::Engine,
    metadata: RuntimeMetadata,
    /// Runtime-level default limits carried over from
    /// [`RuntimeConfig::default_limits`]. Each instantiate merges
    /// per-instance overrides on top of these.
    default_limits: wasmos_runtime_api::ExecutionLimits,
    /// ADR-0029 Phase 6.5.e Session A (2026-09-02) — engine-wide
    /// epoch ticker. When `Some(_)`, a background thread advances
    /// `engine.increment_epoch()` every
    /// [`RuntimeConfig::epoch_tick_period`]; on last-clone drop the
    /// thread is signalled + joined. Enables per-instance
    /// [`wasmos_runtime_api::EpochCallback`]s to fire on a regular
    /// cadence.
    _epoch_ticker: Option<Arc<EpochTicker>>,
    /// Blake3 hash of the canonical JSON serialisation of the
    /// [`RuntimeConfig`] this runtime was built with. Returned via
    /// [`wasmos_runtime_api::Runtime::identity`] as the load-bearing
    /// fingerprint consumers HMAC-seal precompiled artefacts
    /// against. Computed once at construction; cheap to return
    /// (`[u8; 32]` copy) on every `identity()` call.
    config_hash: [u8; 32],
    /// W5 — snapshot of `RuntimeConfig::consume_fuel` at
    /// construction. Instantiate consults it to decide whether to
    /// call `Store::set_fuel` (would trap on a fuel-disabled
    /// engine) and whether to reject caller-supplied fuel budgets
    /// with a CapabilityError.
    consume_fuel: bool,
    /// Foundational-correctness follow-up (2026-09-22) — snapshot of
    /// [`wasmos_runtime_api::RuntimeConfig::sync_dispatch`] at
    /// construction. Instantiate consults it to decide between the
    /// async wire (`add_to_linker_async`, `func_new_async`,
    /// `instantiate_async`) and the sync wire
    /// (`add_to_linker_sync`, `func_new`, `linker.instantiate`);
    /// the flag is threaded onto each [`WasmtimeInstance`] so
    /// [`Instance::call_export`] picks the matching sync `Func::call`
    /// path — keeping the store's `async_required` flag `false`
    /// end-to-end so `SyncInstance::call_export_reentrant` succeeds
    /// on the produced instance.
    ///
    /// P2 Slice 6 (2026-10-01) gates the field behind the
    /// `legacy-sync-dispatch` feature. When OFF, the auto-derive from
    /// `HostImports.all_sync()` is the sole input to the wire choice.
    #[cfg(feature = "legacy-sync-dispatch")]
    sync_dispatch: bool,
}

impl WasmtimeV48Runtime {
    /// Whether `sync_dispatch` was requested on the config this
    /// runtime was built from. `SyncRuntime` propagates this to
    /// [`crate::sync_runtime::SyncInstance`] so the sync facade
    /// methods can skip `tokio.block_on` (which enters the private
    /// tokio runtime as an ambient Handle on the current thread —
    /// enough to make wasmtime-wasi's `in_tokio` reach for it
    /// during a nested reentrant callback and panic with
    /// "Cannot start a runtime from within a runtime").
    ///
    /// Returns `false` when the `legacy-sync-dispatch` feature is
    /// off — the field no longer exists and callers get the
    /// auto-derive-only shape.
    pub fn is_sync_dispatch(&self) -> bool {
        #[cfg(feature = "legacy-sync-dispatch")]
        {
            self.sync_dispatch
        }
        #[cfg(not(feature = "legacy-sync-dispatch"))]
        {
            false
        }
    }
}

impl std::fmt::Debug for WasmtimeV48Runtime {
    /// Renders adapter identity + implementation version; deliberately
    /// does NOT dump the wasmtime engine (would leak internal shape).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmtimeV48Runtime")
            .field("adapter", &self.metadata.adapter)
            .field(
                "implementation_version",
                &self.metadata.implementation_version,
            )
            .finish_non_exhaustive()
    }
}

impl WasmtimeV48Runtime {
    /// Construct a new runtime with the given portable config.
    ///
    /// Fails with [`RuntimeError::CapabilityUnavailable`] if the
    /// config's `required_capabilities` names anything this adapter
    /// does not provide (ADR section 13).
    pub fn new(config: RuntimeConfig) -> RuntimeResult<Self> {
        Self::new_with_tuning(config, WasmtimeV48Tuning::default())
    }

    /// Adapter-native constructor that also takes wasmtime-specific
    /// tuning knobs — the ADR §17 native escape hatch for
    /// configuration that has no portable analogue on
    /// [`RuntimeConfig`]. See [`WasmtimeV48Tuning`] for the knobs
    /// and the design rationale.
    ///
    /// Both the portable [`RuntimeConfig`] and the adapter-native
    /// [`WasmtimeV48Tuning`] participate in
    /// [`wasmos_runtime_api::Runtime::identity`] — changing either
    /// invalidates precompiled artefacts sealed against the
    /// previous identity.
    pub fn new_with_tuning(
        config: RuntimeConfig,
        tuning: WasmtimeV48Tuning,
    ) -> RuntimeResult<Self> {
        let capabilities = default_capabilities(&config);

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

        let engine = build_engine_with_tuning(&config, &tuning)?;

        let metadata = RuntimeMetadata {
            api_version: API_VERSION,
            implementation: Cow::Borrowed("wasmtime"),
            implementation_version: Cow::Borrowed(WASMTIME_VERSION),
            channel: RuntimeChannel::Lts,
            capabilities,
            adapter: Cow::Borrowed(ADAPTER_IDENTITY),
        };

        // Config fingerprint for `Runtime::identity()`. Hashes a
        // canonical JSON serialisation of the (config, tuning)
        // tuple so adapter-native tuning also participates in
        // identity distinctness. Serde-derived Serialize on
        // RuntimeConfig walks its fields in declaration order, so
        // the byte sequence is stable across builds for a given
        // config+tuning value pair.
        let config_hash = serde_json::to_vec(&(&config, &tuning))
            .map(|bytes| *blake3::hash(&bytes).as_bytes())
            .unwrap_or(wasmos_runtime_api::RuntimeIdentity::UNKNOWN_CONFIG_HASH);

        // Session A: spawn the engine-wide epoch ticker when the
        // config asks for one. Persistent thread; Drop signals stop
        // + join on last-Arc drop.
        let epoch_ticker = config
            .epoch_tick_period
            .map(|period| Arc::new(EpochTicker::spawn(engine.clone(), period)));

        Ok(Self {
            engine,
            metadata,
            default_limits: config.default_limits,
            _epoch_ticker: epoch_ticker,
            config_hash,
            consume_fuel: config.consume_fuel,
            #[cfg(feature = "legacy-sync-dispatch")]
            sync_dispatch: {
                #[allow(deprecated)]
                {
                    config.sync_dispatch
                }
            },
        })
    }

    /// Construct a runtime from an externally-supplied
    /// `wasmtime::Engine`.
    ///
    /// **Adapter-specific escape hatch** — per ADR §17. Names
    /// `wasmtime::Engine`, so it lives on the concrete adapter type
    /// rather than the portable [`crate::Runtime`] trait. Consumers
    /// who already own a wasmtime execution substrate — a codebase
    /// migrating incrementally into wasmos, an adapter-specific
    /// tuning scenario needing knobs outside [`RuntimeConfig`], or
    /// an instance-sharing pool that reuses one engine across
    /// several wasmos runtimes — use this constructor to keep engine
    /// identity between their own linkers/stores and the modules
    /// wasmos produces.
    ///
    /// [`Self::new`] remains the portable-config path that builds
    /// its own engine internally.
    ///
    /// # Contract
    ///
    /// The caller is responsible for having built the engine with
    /// the wasmtime knobs their workloads require. Wasmos does NOT
    /// re-validate the engine's [`wasmtime::Config`]; it trusts the
    /// caller. `RuntimeConfig` fields whose semantics are
    /// engine-scoped (`optimization`, `async_support`,
    /// `allocation_strategy`, `profiling`) are advisory here — the
    /// engine already encodes them. Only `default_limits`,
    /// `required_capabilities`, and `epoch_tick_period` affect
    /// this runtime's downstream behavior when constructed via
    /// `from_engine`.
    ///
    /// **Required engine knobs** — wasmos's instantiate flow calls
    /// `Store::set_fuel` and `Store::set_epoch_deadline` even when
    /// `ExecutionLimits.fuel` / `.execution_deadline` are `None`
    /// (there's a per-call `set_fuel(u64::MAX)` sentinel and epoch
    /// bookkeeping). The caller's engine MUST have been built with
    /// `consume_fuel(true)` + `epoch_interruption(true)` or store
    /// setup traps with "fuel is not configured in this store" /
    /// "epoch deadline not configured". `Self::new`'s internal
    /// [`build_engine`] enables both unconditionally — mirror those
    /// settings when handing an engine in through `from_engine`, or
    /// prefer [`Self::new`] when the config-carry isn't essential.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::CapabilityUnavailable`] if
    /// `config.required_capabilities` names any capability this
    /// adapter does not declare — same early-fail shape as
    /// [`Self::new`].
    pub fn from_engine(engine: wasmtime::Engine, config: RuntimeConfig) -> RuntimeResult<Self> {
        let capabilities = default_capabilities(&config);

        // ADR section 13 — fail before instantiation on capability
        // mismatch, mirroring `Self::new`.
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

        let metadata = RuntimeMetadata {
            api_version: API_VERSION,
            implementation: Cow::Borrowed("wasmtime"),
            implementation_version: Cow::Borrowed(WASMTIME_VERSION),
            channel: RuntimeChannel::Lts,
            capabilities,
            adapter: Cow::Borrowed(ADAPTER_IDENTITY),
        };

        // Session A: spawn the engine-wide epoch ticker when the
        // config asks for one. Uses the caller-supplied engine so
        // per-instance epoch callbacks fire on that engine's ticker.
        let epoch_ticker = config
            .epoch_tick_period
            .map(|period| Arc::new(EpochTicker::spawn(engine.clone(), period)));

        // Config fingerprint — same shape as `Self::new`. The
        // engine may be caller-supplied here but the identity still
        // covers only the wasmos-visible RuntimeConfig; if the
        // caller tuned their engine outside wasmos, that is by
        // definition not part of the wasmos-observable identity.
        let config_hash = serde_json::to_vec(&config)
            .map(|bytes| *blake3::hash(&bytes).as_bytes())
            .unwrap_or(wasmos_runtime_api::RuntimeIdentity::UNKNOWN_CONFIG_HASH);

        Ok(Self {
            engine,
            metadata,
            default_limits: config.default_limits,
            _epoch_ticker: epoch_ticker,
            config_hash,
            consume_fuel: config.consume_fuel,
            #[cfg(feature = "legacy-sync-dispatch")]
            sync_dispatch: {
                #[allow(deprecated)]
                {
                    config.sync_dispatch
                }
            },
        })
    }

    /// Adapter-native escape hatch (ADR §17) — expose the wasmtime
    /// engine.
    ///
    /// **Migration-only.** Consumers eliminating raw `wasmtime::Engine`
    /// usage from their code go through this to get the underlying
    /// engine for interop with code that hasn't migrated yet
    /// (bindgen'd `add_to_linker` calls, `Store::new`, etc.). The
    /// long-term shape is `runtime.compile_component` +
    /// `runtime.instantiate` + `ExecutionContext` — nothing else in
    /// wasmos's portable surface exposes the wasmtime type.
    ///
    /// Named `engine` (not `engine_ref` / `wasmtime_engine`) so grep
    /// discovery ties this to the sqlink S1 migration pattern
    /// (`self.runtime.engine()`).
    pub fn engine(&self) -> &wasmtime::Engine {
        &self.engine
    }
}

/// Build a wasmtime `Config` from the portable [`RuntimeConfig`] +
/// construct the `Engine`. Every knob mapping here is deliberate — a
/// future wasmtime version that changes a knob shape lands as a
/// change to this fn body only.
///
/// Peer helper for the tuning-free path — delegates to
/// [`build_engine_with_tuning`] with default tuning.
fn build_engine(config: &RuntimeConfig) -> RuntimeResult<wasmtime::Engine> {
    build_engine_with_tuning(config, &WasmtimeV48Tuning::default())
}

/// Adapter-native variant of [`build_engine`] that also applies
/// wasmtime-specific tuning knobs after every portable knob has been
/// mapped. Called from [`WasmtimeV48Runtime::new_with_tuning`].
fn build_engine_with_tuning(
    config: &RuntimeConfig,
    tuning: &WasmtimeV48Tuning,
) -> RuntimeResult<wasmtime::Engine> {
    let mut cfg = wasmtime::Config::new();

    // Component Model is always on — universally required per Phase 0
    // inventory.
    cfg.wasm_component_model(true);

    // wasip3-adjacent Val flavours (Phase 5.3 in
    // `runtime/wasmtime/v48/src/value.rs`) map to `Val::Future`,
    // `Val::Stream`, and `Val::ErrorContext`, and error-context is
    // gated behind an explicit engine flag. Enable it so components
    // exporting `func() -> error-context` (see
    // `runtime/fixtures-p3/wit/world.wit`) instantiate cleanly.
    // Async component-model support is separately gated too — turn
    // it on since streams+futures cross the same threshold.
    //
    // ADR-0029 Phase 6.22 — opt-out: consumers who need
    // host-callback reentry (`ctx.reentry()?.call_export(...)`)
    // set `RuntimeConfig::allow_host_callback_reentry`. That
    // trades wasm_component_model_async for reentry — wasmtime's
    // async component model enforces a per-guest-task entered-
    // instance check via `Store::may_enter`, and without the
    // async flag we hit the `concurrent_disabled` shim where
    // may_enter unconditionally permits reentry. Ducklink-host's
    // `primary_nested_exec` migration off the sync escape hatch
    // depends on this trade-off. See phase-6-22-async-safe-reentry.md.
    if config.allow_host_callback_reentry {
        cfg.wasm_component_model_async(false);
        cfg.concurrency_support(false);
        // error_context is on wasmtime's `requires_concurrency`
        // feature set — must be off when concurrency_support is off.
        cfg.wasm_component_model_error_context(false);
    } else {
        cfg.wasm_component_model_async(true);
        cfg.wasm_component_model_error_context(true);
    }

    // W4 portable knobs — WASM proposal toggles. Default is off
    // (matches wasmtime's own defaults); consumers that need them
    // flip via `RuntimeConfig::with_wasm_*`.
    cfg.wasm_exceptions(config.wasm_exceptions);
    cfg.wasm_memory64(config.wasm_memory64);
    // Multi-memory is an INTERNAL requirement of wasmtime's own
    // component-model translator, not just a guest capability. When
    // composing components where multiple sub-components each carry
    // their own linear memory (the common case for any composition
    // beyond a single component with one memory), wasmtime auto-
    // generates an adapter module that references all the memories
    // — the wasmtime source acknowledges this in
    // `wasmtime-environ/src/component/translate/adapt.rs`:
    //   "Note that multi-memory is specifically enabled here since
    //    the adapter module is highly likely to use that if anything
    //    is actually indirected through memory."
    // The adapter validator inherits its features from the top-level
    // wasmparser::Validator (this Config), so if `wasm_multi_memory`
    // is off, the adapter module fails to translate with
    // `invalid adapter module generated: multiple memories`. That
    // rejection is not about guest capability at all — it's the
    // runtime's own translator failing.
    //
    // We force it ON regardless of `config.wasm_multi_memory` (which
    // remains a legitimate guest-capability declaration for OTHER
    // paths). If a strict-guest-caps mode is ever added, it should
    // gate whether GUEST modules can declare multiple memories —
    // NOT whether the runtime's own composition translator can
    // build adapters.
    let _ = config.wasm_multi_memory;
    cfg.wasm_multi_memory(true);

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

    // W5 — fuel-decrement codegen. Default is on (`consume_fuel:
    // true`) so per-instance `ExecutionLimits::fuel` works as
    // documented; consumers with a trusted-tier runner that never
    // wants fuel checks flip
    // `RuntimeConfig::with_consume_fuel(false)`. When disabled,
    // adapters MUST reject `Some(_)` per-instance fuel budgets with
    // `CapabilityError(WASMOS_FUEL)` — see the docstring on
    // `RuntimeConfig::consume_fuel`. Enforcement of that in
    // `Runtime::instantiate` is the v48 instance module's
    // responsibility.
    cfg.consume_fuel(config.consume_fuel);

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
    //
    // Phase 6.22 opt-out: threading + shared-memory require
    // concurrency_support, which we disable under
    // `allow_host_callback_reentry`. Trade documented in the
    // config field's docstring.
    if !config.allow_host_callback_reentry {
        cfg.wasm_threads(true);
        cfg.shared_memory(true);
    }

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

    // W4 adapter-native tuning — wasmtime-specific knobs with no
    // portable analogue. Applied after every portable knob so that
    // future overlap ordering is unambiguous.
    tuning::apply(&mut cfg, tuning);

    // W1 — on-disk compile cache. Wasmtime's `Cache` is initialised
    // from a `CacheConfig` naming the directory (created on first
    // touch). We ensure the directory exists before handing it to
    // wasmtime so the failure mode is a clear wasmos `RuntimeError`,
    // not a lazy wasmtime error deep in the compile path.
    if let Some(cache_cfg) = config.compile_cache.as_ref() {
        if let Err(e) = std::fs::create_dir_all(&cache_cfg.directory) {
            return Err(internal_msg(
                format!(
                    "create compile-cache directory {}: {e}",
                    cache_cfg.directory.display()
                ),
                "compile-cache-mkdir",
            ));
        }
        let mut wt_cache_cfg = wasmtime::CacheConfig::new();
        wt_cache_cfg.with_directory(&cache_cfg.directory);
        // `max_size_bytes` deferred to a follow-up: wasmtime 48's
        // CacheConfig exposes a size cap via `.with_worker_max_bytes`
        // on some builds; not on the shape we build against here.
        // Consumers that need a cap can rotate the directory
        // externally today.
        let _ = cache_cfg.max_size_bytes;
        let cache = wasmtime::Cache::new(wt_cache_cfg).map_err(|e| {
            internal_msg(
                format!(
                    "init compile cache at {}: {e}",
                    cache_cfg.directory.display()
                ),
                "compile-cache-init",
            )
        })?;
        cfg.cache(Some(cache));
    }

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
fn default_capabilities(config: &RuntimeConfig) -> RuntimeCapabilities {
    let mut caps: Vec<CapabilityId> = vec![
        // Core Wasm capabilities the wasmtime 48 build supports:
        WASM_COMPONENT_MODEL,
        WASM_EXCEPTIONS,
        WASM_REFERENCE_TYPES,
        WASM_GC,
        WASM_BULK_MEMORY,
        // WASI:
        WASI_P2,
        WASI_FILESYSTEM,
        WASI_HTTP, // Phase 8a — add_only_http_to_linker_async wired
        // WasmOS-owned semantic capabilities — each is genuinely
        // implemented as of the phase named in its adjacent comment:
        WASMOS_ASYNC,                  // Phase 2b — `add_to_linker_async`, `call_async`
        WASMOS_COMPILE_CACHE, // Phase 8b — try_load_from_cache + write_to_cache in compile_component
        WASMOS_EPOCH_INTERRUPTION, // Phase 6.2 — Store::set_epoch_deadline
        WASMOS_FUEL, // 2026-09-16 — Config::consume_fuel(true) in build_engine + Store::set_fuel on ExecutionLimits.fuel
        WASMOS_POOLING_ALLOCATOR, // Phase 8d — Config::allocation_strategy from portable AllocationStrategy + PoolingConfig
        WASMOS_PROFILING, // Phase 8c — Config::profiler mapping from portable ProfilingStrategy
        WASMOS_RESOURCE_LIMITS, // Phase 6.1 — impl ResourceLimiter
        WASMOS_MEMORY_VIEW, // Phase 6.13 — zero-copy MemoryView via wasmtime::Memory::data
        WASMOS_CONSUMER_STATE, // Phase 6.14 — consumer_state carrier on ModuleInstance
        WASMOS_COOPERATIVE_PREEMPTION, // Phase 6.10 D1 Session 2 — yield-import trampoline + typed-trap catch (see preemption.rs)
        WASMOS_DYLINK_PAIR, // Phase 6.21 — instantiate_dylink_pair compound primitive (see dylink_pair.rs)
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
                            // - WASMOS_FUEL       — declared 2026-09-16 (webmachine-execd
                            //                       is the first consumer via
                            //                       CapabilityProfile.cpus). engine built
                            //                       with consume_fuel(true) in build_engine.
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
    ];

    // Phase 6.22 — host-callback reentry is opt-in via
    // `RuntimeConfig::allow_host_callback_reentry`. Enabling it
    // configures wasmtime with `wasm_component_model_async(false)`
    // + `concurrency_support(false)`, trading stream/future/threading
    // support for the ability to reenter the same component
    // instance from a host handler. Threading capabilities are
    // therefore advertised ONLY when reentry is off.
    //
    // Capability model must be truthful (ADR §12): advertise
    // WASM_THREADS / WASMOS_SHARED_MEMORY / WASMOS_SHARED_MEMORY_IMPORTS
    // only when the engine actually supports them, and advertise
    // WASMOS_HOST_CALLBACK_REENTRY only under the opposite config.
    if config.allow_host_callback_reentry {
        caps.push(WASMOS_HOST_CALLBACK_REENTRY);
    } else {
        caps.push(WASM_THREADS);
        caps.push(WASMOS_SHARED_MEMORY);
        caps.push(WASMOS_SHARED_MEMORY_IMPORTS);
    }

    RuntimeCapabilities::from_iter(caps)
}

#[async_trait]
impl Runtime for WasmtimeV48Runtime {
    fn create(config: RuntimeConfig) -> RuntimeResult<Self> {
        Self::new(config)
    }

    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    fn identity(&self) -> wasmos_runtime_api::RuntimeIdentity {
        wasmos_runtime_api::RuntimeIdentity {
            adapter: Cow::Borrowed("wasmos-runtime-wasmtime-v48"),
            adapter_version: Cow::Borrowed(env!("CARGO_PKG_VERSION")),
            backend_version: Cow::Borrowed(WASMTIME_VERSION),
            config_hash: self.config_hash,
        }
    }

    async fn compile_component(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        let name = source.name().to_string();
        // Enforce `ExecutionLimits::compile_deadline` (ADR-0001 in
        // tegmentum-health-wasm-security). Wrap the compile body
        // in `tokio::time::timeout` so any await point in the
        // compile pipeline (cache probe, tokio::fs::read on
        // ComponentSource::Path) preempts on deadline. A 100%
        // CPU-bound cranelift call inside `from_binary` holds the
        // executor thread until it returns, so the timeout only
        // fires once that sync block yields — enforcement holds
        // for the common case where compile IO or cache-warmup
        // dominates. Full preemption of a JIT-bomb needs
        // wasmtime's async compilation config on Engine::new, a
        // follow-up.
        let engine = self.engine.clone();
        let cache_path = options.cache_hint.as_deref().map(std::path::Path::new);
        let cache_path_owned = cache_path.map(std::path::PathBuf::from);
        let body_name = name.clone();
        let body = async move {
            let cache_path = cache_path_owned.as_deref();
            if let Some(path) = cache_path {
                if let Some(component) = try_load_from_cache(&engine, path).await? {
                    let handle: Arc<dyn wasmos_runtime_api::component::CompiledComponentImpl> =
                        Arc::new(WasmtimeCompiledComponent {
                            inner: component,
                            name: body_name,
                            engine: engine.clone(),
                        });
                    return Ok(CompiledComponent::from_impl(handle));
                }
            }

            let component = match source {
                ComponentSource::Bytes { bytes, .. } => {
                    // Run cranelift on tokio's blocking pool so the
                    // executor thread stays responsive and the outer
                    // `tokio::time::timeout` (see compile_deadline)
                    // fires even when from_binary is CPU-bound.
                    // Caveat: on timeout the spawn_blocking task
                    // keeps running to completion — wasmtime v48
                    // has no async compile / cancellation hook, so
                    // the leaked task consumes one blocking-pool
                    // thread until cranelift finishes. See ADR-0001.
                    let engine_c = engine.clone();
                    let bytes_c = bytes.clone();
                    let c = tokio::task::spawn_blocking(move || {
                        wasmtime::component::Component::from_binary(&engine_c, &bytes_c)
                    })
                    .await
                    .map_err(|e| {
                        RuntimeError::Compilation(wasmos_runtime_api::error::CompilationError::new(
                            format!("spawn_blocking join error while compiling: {e}"),
                        ))
                    })?
                    .map_err(|e| compilation(e, None))?;
                    write_to_cache(&engine, &bytes, cache_path).await?;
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
                    let engine_c = engine.clone();
                    let bytes_c = bytes.clone();
                    let path_str = path.display().to_string();
                    let c = tokio::task::spawn_blocking(move || {
                        wasmtime::component::Component::from_binary(&engine_c, &bytes_c)
                    })
                    .await
                    .map_err(|e| {
                        RuntimeError::Compilation(
                            wasmos_runtime_api::error::CompilationError::new(format!(
                                "spawn_blocking join error while compiling {path_str}: {e}"
                            ))
                            .with_anchor(path_str.clone()),
                        )
                    })?
                    .map_err(|e| compilation(e, Some(path_str)))?;
                    write_to_cache(&engine, &bytes, cache_path).await?;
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
                    unsafe { wasmtime::component::Component::deserialize(&engine, &bytes) }
                        .map_err(|e| compilation(e, None))?
                }
            };

            let handle: Arc<dyn wasmos_runtime_api::component::CompiledComponentImpl> =
                Arc::new(WasmtimeCompiledComponent {
                    inner: component,
                    name: body_name,
                    engine: engine.clone(),
                });
            Ok(CompiledComponent::from_impl(handle))
        };

        match self.default_limits.compile_deadline {
            Some(deadline) => match tokio::time::timeout(deadline, body).await {
                Ok(res) => res,
                Err(_) => Err(RuntimeError::Compilation(
                    wasmos_runtime_api::error::CompilationError::new(format!(
                        "compile_deadline ({deadline:?}) exceeded while compiling {name:?}"
                    ))
                    .with_anchor(name),
                )),
            },
            None => body.await,
        }
    }

    async fn compile_module(
        &self,
        source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        let name = source.name().to_string();

        // Two paths: bytes-in-hand vs read-from-disk. Both leave
        // `raw_bytes` set for the dylink.0 detection below.
        let (module, raw): (wasmtime::Module, Option<Vec<u8>>) = match source {
            ComponentSource::Bytes { bytes, .. } => (
                wasmtime::Module::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, None))?,
                Some(bytes.to_vec()),
            ),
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
                let module = wasmtime::Module::from_binary(&self.engine, &bytes)
                    .map_err(|e| compilation(e, Some(path.display().to_string())))?;
                (module, Some(bytes))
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

        // Phase 6.21 — stash raw bytes only when the module carries
        // a `dylink.0` custom section. Plain non-PIC modules pay zero
        // memory overhead; PIC modules get their bytes cached for a
        // later `instantiate_dylink_pair` call. Errors from the parse
        // walk are non-fatal here — worst case we don't stash bytes
        // and the dylink primitive re-fails with a clean error at
        // its own callsite.
        let raw_bytes = match raw {
            Some(bytes) => match crate::dylink::parse_module_dylink(&bytes) {
                Ok(Some(_)) => Some(<Arc<[u8]> as From<Vec<u8>>>::from(bytes)),
                _ => None,
            },
            None => None,
        };

        let handle: Arc<dyn wasmos_runtime_api::component::CompiledModuleImpl> =
            Arc::new(WasmtimeCompiledModule {
                inner: module,
                name,
                raw_bytes,
            });
        Ok(CompiledModule::from_impl(handle))
    }

    async fn deserialize_module(
        &self,
        serialized: wasmos_runtime_api::SerializedModule,
    ) -> RuntimeResult<CompiledModule> {
        // SAFETY: `wasmtime::Module::deserialize` is unsafe because it
        // trusts the bytes were produced by a compatible wasmtime
        // build. The `SerializedModule` newtype is a wasmos-api
        // type-system anchor for this trust boundary: its only
        // constructors are `CompiledModule::serialize` (produced by
        // this runtime, so provenance is guaranteed) and
        // `SerializedModule::from_bytes_unchecked` (which is `unsafe`
        // and puts the trust obligation on the caller). Either way,
        // reaching this point means someone has already accepted the
        // wasmtime trust contract at a higher layer.
        let bytes = serialized.into_bytes();
        let module = unsafe {
            wasmtime::Module::deserialize(&self.engine, &bytes)
                .map_err(|e| RuntimeError::msg(format!("wasmtime Module::deserialize: {e}")))?
        };
        let handle: Arc<dyn wasmos_runtime_api::component::CompiledModuleImpl> =
            Arc::new(WasmtimeCompiledModule {
                inner: module,
                name: "<deserialized>".to_string(),
                // Deserialised modules come from a precompiled `.cwasm`,
                // NOT the original wasm — a dylink-pair call against a
                // deserialised module would have no raw bytes to parse
                // the `dylink.0` section from. If a workload asks for
                // dylink-through-cache, the cache write side would need
                // to bundle the raw bytes alongside the `.cwasm`.
                raw_bytes: None,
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
            context.http_allowlist.clone(),
            context.socket_allowlist.clone(),
        )?;

        // Build a per-instance linker. Wire wasi:cli / filesystem /
        // clocks / random / sockets / io / http via wasmtime-wasi's
        // async linker installer, then wire any custom host
        // interfaces the caller registered on `context.host_imports`
        // (ADR §9). The custom-imports pass runs AFTER wasi so a
        // consumer can override wasi behaviour if they need to;
        // silent last-wins.
        let mut linker = wasmtime::component::Linker::<AdapterHostState>::new(&self.engine);
        // Foundational-correctness follow-up (2026-09-22) — sync/async
        // wire branch. `sync_dispatch` mode uses wasmtime's sync
        // `add_to_linker_sync` + `func_new` so the produced
        // InstancePre's asyncness stays `No`; the store's
        // `async_required` flag then stays `false` post-instantiate
        // and sibling sync `Func::call` (via
        // `SyncInstance::call_export_reentrant`) succeeds. The two
        // branches wire the same wasi + host-import surface — sync
        // mode is a pure dispatch-shape difference, not a capability
        // reduction.
        //
        // P2 Slice 2 (2026-10-01): auto-derive from the registered
        // host imports' body shape. If every registered import is
        // #[host_iface(sync)]-bodied, pick the sync wire automatically.
        // Falls back to the config field for backward compat with
        // consumers who still name `with_sync_dispatch(true)` (gated
        // behind `legacy-sync-dispatch` by Slice 6).
        let auto_sync_wire =
            !context.host_imports.is_empty() && context.host_imports.all_sync();
        #[cfg(feature = "legacy-sync-dispatch")]
        let sync_wire = self.sync_dispatch || auto_sync_wire;
        #[cfg(not(feature = "legacy-sync-dispatch"))]
        let sync_wire = auto_sync_wire;
        if sync_wire {
            wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(instantiation)?;
        } else {
            wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(instantiation)?;
        }
        // Phase 8a — wasi:http. `add_only_http_to_linker_async` wires
        // only the wasi:http interfaces (not the wasi:cli/etc. that
        // `p2::add_to_linker_async` already covered), so the two calls
        // together give the full wasi p2 + http surface without
        // double-adding any interface.
        //
        // Fine-grained WASI opt-in: consumers whose guests don't
        // import wasi:http can pass `WasiEnvironment { enable_http:
        // false, .. }` (or `.without_http()` on the builder) to
        // skip the wasi:http linker installation. Saves the
        // per-instance linker-registration work and gives a
        // clean MissingImport diagnostic if the guest accidentally
        // imports wasi:http anyway.
        let http_enabled = context.wasi.as_ref().map(|w| w.enable_http).unwrap_or(true);
        if http_enabled {
            if sync_wire {
                wasmtime_wasi_http::p2::add_only_http_to_linker_sync(&mut linker)
                    .map_err(instantiation)?;
            } else {
                wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
                    .map_err(instantiation)?;
            }
        }
        wire_host_imports(
            &self.engine,
            &mut linker,
            wt_component,
            &context.host_imports,
            &mut host_state.host_resource_types,
            sync_wire,
        )?;
        // Opt-in strict-registration check: fail early when the caller
        // registered a handler for an interface the guest doesn't
        // import. Off by default so a shared HostImports set can be
        // reused across components that each need only some of the
        // interfaces; consumers who want conformance-tight behavior
        // (audits, first-run gates) set the flag on ExecutionContext.
        if context.strict_host_registration {
            crate::host_imports::require_registrations_used(
                &self.engine,
                wt_component,
                &context.host_imports,
            )?;
        }

        // Phase 6.10 D1 Session 2 — cooperative preemption. If the
        // caller declared a `preemption_slot` on the context,
        // initialise the store's `preemption_slot` cell + bind the
        // yield-import trampoline on the linker so the guest's
        // yield-import invocations reach whatever handler
        // `install_preemption_handler` most recently swapped in.
        // Otherwise the two `Instance` preemption methods return
        // `CapabilityUnavailable` (see the trait defaults in
        // wasmos-runtime-api).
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
        // time failures. Callers that expect strict-mode behavior
        // (fail early on missing imports) can add a post-instantiate
        // check via HostImports::get; the abstraction defaults to
        // permissive so a fixture with imports the caller doesn't
        // exercise doesn't force them to stub-register every
        // interface.
        //
        // Motivation: added `import provider: interface { ... }` to
        // the runtime/fixtures WIT so a wasmos-native conformance
        // check can exercise the host-resource round-trip
        // (previously proven only cross-repo via ducklink). Existing
        // conformance checks that don't touch drive-provider
        // shouldn't have to register a stub provider host import to
        // keep instantiating.
        // Trap-stubbing behavior. `wasmtime::Linker::define_unknown_imports_as_traps`
        // recurses into instance-typed imports (wasi:io/streams@0.2.12
        // etc.) and unconditionally re-defines every child resource
        // with a stub `ResourceType::host::<()>` — silently shadowing
        // the real wasi-p2 wiring `add_to_linker_async` just installed.
        // Instantiation then trips on the type-shape mismatch
        // (`wasmtime_wasi_io::streams::DynInputStream` vs `()`) and
        // reports the misleading "matching implementation was not
        // found in the linker" error.
        //
        // Skip the permissive trap-stub when the caller declared a
        // WASI environment (they are hosting a real wasi component
        // whose imports we've just wired for real — trap-stubbing is
        // wrong for them). For fixture callers with no WASI, keep the
        // permissive semantic so a `import provider: interface {..}`
        // that the caller doesn't exercise doesn't force strict
        // stub-registration.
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

        // Apply fuel. Behaviour splits on the runtime-level
        // `RuntimeConfig::consume_fuel` toggle (W5):
        //
        //   * `consume_fuel: true` (default) — engine emits fuel
        //     decrements; `Store::set_fuel` is a valid path. Two
        //     sub-cases:
        //       - Caller opted into a specific budget →
        //         `Store::set_fuel(N)`.
        //       - Caller didn't set fuel → `Store::set_fuel(u64::MAX)`
        //         so `consume_fuel(true)` doesn't starve a guest
        //         that never asked for fuel accounting.
        //   * `consume_fuel: false` (trusted-tier flip) — engine
        //     has no fuel counter; `Store::set_fuel` traps with
        //     "fuel is not configured". We MUST NOT call it.
        //     Caller-supplied fuel budgets are honoured as a hard
        //     capability error per the ADR §12 rule (documented on
        //     `RuntimeConfig::consume_fuel`).
        if self.consume_fuel {
            let fuel_to_set = effective_limits.fuel.unwrap_or(u64::MAX);
            store
                .set_fuel(fuel_to_set)
                .map_err(|e| internal(e, Some("set_fuel")))?;
        } else if effective_limits.fuel.is_some() {
            return Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
                wasmos_runtime_api::capability::well_known::WASMOS_FUEL,
                self.metadata.capabilities.iter().cloned().collect(),
            )));
        }

        // Bump component-model hostcall fuel — the byte budget for
        // data copied across the guest/host boundary in one call.
        // Wasmtime 48 defaults to 128 MiB per hostcall, which traps
        // guest→host session::load calls for AI models larger than
        // a few tens of MiB (Piper voices are ~60 MiB, LLM weights
        // hundreds of MiB to several GB).  Empirically 1 GiB is not
        // enough for a 60 MiB Piper model on this adapter — the
        // component-model call machinery consumes fuel at some
        // multiple of the payload; usize::MAX takes the DoS guard
        // off the critical path and defers the "principled cap"
        // question to a real `ExecutionContext::with_hostcall_fuel`
        // knob (follow-up).  This is a data-copy budget, not a
        // compute or memory limit; hard caps live in
        // `effective_limits.memory_bytes` and the epoch deadline.
        //
        // Mirrors cognition's `wasmtime_hostcall_fuel_default` memory:
        // peers had been reaching into wasmtime::Store directly to
        // bump this per consumer; centralising here saves each
        // downstream (embed-*-wasmos-linked, wasi-nn-native-host,
        // piper-actor-driver) that same one-liner.
        store.set_hostcall_fuel(usize::MAX);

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
        // Session A: if the caller attached an EpochCallback, wire
        // that path first. It takes precedence over the
        // `execution_deadline` hard-trap timer — the callback body
        // can implement its own deadline logic against consumer
        // state if needed (girder does).
        let deadline_timer = if let Some(callback) = context.epoch_callback.take() {
            // First tick fires after 1 engine-epoch tick — the
            // engine ticker (spawned at Runtime::new time) advances
            // the epoch on the configured cadence; the store's
            // deadline check fires the callback once that count is
            // reached.
            store.set_epoch_deadline(1);
            store.epoch_deadline_callback(move |mut ctx| {
                // Project consumer state and invoke the abstract
                // callback. Consumer state is stored inside the
                // AdapterHostState (Session 5 addition); this
                // projection matches the sqlink-pattern
                // `store.data_mut() as &mut dyn Any + Send` route.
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
            None // no one-shot timer — the engine ticker drives us
        } else if let Some(deadline) = effective_limits.execution_deadline {
            store.epoch_deadline_trap();
            store.set_epoch_deadline(1);
            let engine_clone = self.engine.clone();
            Some(tokio::spawn(async move {
                tokio::time::sleep(deadline).await;
                engine_clone.increment_epoch();
            }))
        } else {
            // Effectively-infinite delta so cross-store timer fires
            // never trip this store's epoch check. `set_epoch_deadline`
            // is a DELTA in wasmtime — internally it computes
            // `current_epoch + delta`, so passing `u64::MAX` panics
            // with "attempt to add with overflow" the moment any
            // earlier timer has incremented the engine epoch (which
            // Phase 6.2's initial code hit only latently — surfaced
            // by the Phase 3b positive-path fixture check running
            // after other checks had already fired epoch timers).
            // `u64::MAX / 2` keeps the absolute deadline safely below
            // `u64::MAX` for any plausible engine-epoch count (would
            // require ~2^63 timer fires to reach), and never triggers
            // the trap.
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

        let raw_instance = if sync_wire {
            // Sync-dispatch instantiate: mirror the sync host-import
            // wire. The InstancePre's asyncness is `No` (every method
            // handler was registered via `func_new`, WASI via
            // `add_to_linker_sync`), so `linker.instantiate` succeeds
            // without flipping the store's `async_required` flag.
            // Post-instantiate the store still supports sync
            // `Func::call` — that's what
            // `SyncInstance::call_export_reentrant` needs.
            linker
                .instantiate(&mut store, wt_component)
                .map_err(instantiation)?
        } else {
            linker
                .instantiate_async(&mut store, wt_component)
                .await
                .map_err(instantiation)?
        };

        // ADR-0029 Phase 6.22 — stash the raw Instance on
        // AdapterHostState so host-callback handlers dispatched
        // during a call_export can reach it back via
        // HostCallCtxAdapter for the reentry surface. Instance is
        // Copy in wasmtime 48 (it wraps a Stored<Option<...>>
        // handle), so this is a cheap value copy.
        store.data_mut().current_instance = Some(raw_instance);

        // Now attempt the Command binding. `Command::new` is the
        // "unwrap a pre-instantiated component as a Command" path;
        // it succeeds iff the guest exports the Command world.
        // A non-Command guest gives us `None` and we keep the raw
        // instance — call_wasi_command surfaces MissingImport
        // cleanly; call_export still works.
        //
        // sync_dispatch: when the caller opts into
        // `RuntimeConfig::sync_dispatch`, the store was wired with
        // wasmtime-wasi's sync `add_to_linker_sync` variants — the
        // async `Command::call_run(...).await` no longer works on
        // that store (its `async_required` flag stays false). Bind
        // the sync `sync::Command` shape instead; `call_wasi_command`
        // routes through it. Same for the http Proxy binding below.
        let (command, command_sync) = if sync_wire {
            let sync =
                wasmtime_wasi::p2::bindings::sync::Command::new(&mut store, &raw_instance).ok();
            (None, sync)
        } else {
            let async_variant =
                wasmtime_wasi::p2::bindings::Command::new(&mut store, &raw_instance).ok();
            (async_variant, None)
        };

        // Same shape for the wasi:http/proxy binding. `Proxy::new`
        // succeeds iff the guest exports the wasi:http/proxy world
        // (i.e. `wasi:http/incoming-handler.handle`); non-http
        // guests get `None`, and call_wasi_http_incoming_handler
        // surfaces MissingImport cleanly.
        let (proxy, proxy_sync) = if sync_wire {
            let sync =
                wasmtime_wasi_http::p2::bindings::sync::Proxy::new(&mut store, &raw_instance).ok();
            (None, sync)
        } else {
            let async_variant =
                wasmtime_wasi_http::p2::bindings::Proxy::new(&mut store, &raw_instance).ok();
            (async_variant, None)
        };

        let name = component.name().to_string();
        Ok(Instance::from_impl(Box::new(WasmtimeInstance {
            name,
            store,
            raw: raw_instance,
            command,
            command_sync,
            proxy,
            proxy_sync,
            deadline_timer,
            preemption_yield_import,
            instance_id: next_instance_id(),
            sync_dispatch: sync_wire,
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
        // Phase 6.5 + 6.5.a — core-module direct-call primitive with
        // host import wiring. Instantiation uses a fresh
        // `wasmtime::Store<ModuleStoreState>` — the state carrier
        // holds the `ResourceLimiter` that honours
        // `ExecutionContext::limits.memory_bytes` (Girder Stage 2+3,
        // 2026-09-24). The linker installs any callbacks the caller
        // registered on `context.core_imports` via
        // `linker.func_new_async(module, name, FuncType, closure)`.
        //
        // ExecutionContext.wasi is IGNORED for core modules —
        // wasi-p2 is a component-model concept. Fuel + deadline are
        // deferred until a core-module workload asks.
        let wt_module = module
            .as_any()
            .downcast_ref::<crate::compiled::WasmtimeCompiledModule>()
            .ok_or_else(|| {
                RuntimeError::msg(
                    "instantiate_module: CompiledModule did not come from this adapter",
                )
            })?;

        let store_state = crate::instance::ModuleStoreState::new(
            context.limits.memory_bytes,
            context.consumer_state.take(),
        );
        let mut store = wasmtime::Store::new(&self.engine, store_state);
        // Wire the ResourceLimiter — wasmtime consults it before
        // every `memory.grow`; a `desired > memory_bytes` grow
        // gets vetoed and the flag on `ModuleStoreState` is set
        // (girder classifies this trap as `ResourceExhausted`,
        // §8.4 / B2).
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        // Girder Stage 5 Path A (2026-09-24) — wire the
        // ExecutionContext::epoch_callback for the core-module path
        // (previously component-only). The callback reads consumer
        // state off `ModuleStoreState` — the same slot core-import
        // handlers see through `ctx.consumer_state()`.
        if let Some(callback) = context.epoch_callback.take() {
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
        } else {
            // The engine has epoch_interruption(true); a store's
            // default deadline is 0, so any code that checks the
            // epoch trips immediately. u64::MAX/2 avoids arithmetic
            // overflow in the +delta computation (Phase 6.2 latent
            // bug).
            store.set_epoch_deadline(u64::MAX / 2);
        }
        // Same rationale for fuel — but W5-aware. When the runtime
        // was built with `consume_fuel: true` the engine has fuel
        // decrements, so a fresh store starts at 0 and would trap
        // on the first instruction. Seed with u64::MAX so this
        // core-module instantiate path doesn't require every
        // caller to opt into the wasmos:fuel capability. When the
        // runtime was built with `consume_fuel: false` the engine
        // has no fuel counter and `set_fuel` would trap; skip the
        // call entirely.
        if self.consume_fuel {
            store
                .set_fuel(u64::MAX)
                .map_err(|e| internal(e, Some("set_fuel(module-instance)")))?;
        }

        let mut linker = wasmtime::Linker::<crate::instance::ModuleStoreState>::new(&self.engine);

        // Phase 6.5.a — install every registered core import as a
        // func_new_async on the linker. We walk the caller's
        // registrations and derive the FuncType from the module's
        // matching import declaration; any registration whose
        // (module, name) doesn't appear in the module's imports is
        // silently unused (matches HostImports semantics).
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
                        // Phase 6.13 — wrap the wasmtime Caller in a
                        // WasmtimeCoreImportCtx so the handler can
                        // reach into guest-exported memory. Caller is
                        // moved into the async block so its lifetime
                        // covers the .await.
                        move |mut caller: wasmtime::Caller<
                            '_,
                            crate::instance::ModuleStoreState,
                        >,
                              wt_args: &[wasmtime::Val],
                              wt_results: &mut [wasmtime::Val]| {
                            let handler = std::sync::Arc::clone(&handler);
                            let mod_name = mod_name_owned.clone();
                            let fn_name = fn_name_owned.clone();
                            // Lift args synchronously (before the
                            // async block takes ownership of caller).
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
                                // Build the ctx inside the async body
                                // so its borrow lifetime matches the
                                // future's lifetime.
                                let mut adapter_ctx =
                                    crate::core_import_ctx::WasmtimeCoreImportCtx::new_module(
                                        &mut caller,
                                    );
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

            // Phase 6.13 Session 3 — install monomorphized-dispatch
            // registrations alongside the dynamic ones. Same wiring
            // pattern as the loop above; only the inner
            // handler-invocation differs (via
            // `StaticCoreImport::call` fn-ptr instead of trait-
            // object `.call`).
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
                        move |mut caller: wasmtime::Caller<
                            '_,
                            crate::instance::ModuleStoreState,
                        >,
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
                                    crate::core_import_ctx::WasmtimeCoreImportCtx::new_module(
                                        &mut caller,
                                    );
                                let mut ctx =
                                    ::wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
                                // Fn-ptr dispatch — no vtable walk.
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

            // ADR-0029 D2 follow-up — install typed-args registrations
            // (`register_typed`). Sync dispatch, no `Vec<CoreValue>` boxing,
            // no `Pin<Box<Future>>` construction. Mirrors the typed loop in
            // `core_import_bridge::install_core_imports`; installed here so
            // consumers on the wasmos-native `Runtime::instantiate_module`
            // path get typed handlers alongside dynamic + static ones. Sync
            // `func_new` composes with `async_support(true)` because typed
            // dispatch never blocks (CPU-only lift + handler + lower).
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
                        move |mut caller: wasmtime::Caller<
                            '_,
                            crate::instance::ModuleStoreState,
                        >,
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
                                crate::core_import_ctx::WasmtimeCoreImportCtx::new_module(
                                    &mut caller,
                                );
                            let mut ctx =
                                wasmos_runtime_api::CoreImportContext::new(&mut adapter_ctx);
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
        }

        // Phase 6.5.b — install every registered shared-memory
        // import as an Extern on the linker. Downcasts each portable
        // `SharedMemory` handle to this adapter's concrete
        // `WasmtimeSharedMemory` via the ADR §8 as_any seam; a
        // handle from a different adapter surfaces as
        // `RuntimeError::msg` at this call, not a silent no-op. The
        // memory is `.clone()`d (wasmtime::SharedMemory is Arc-
        // backed — cheap; the underlying region is genuinely
        // shared).
        //
        // Registrations whose (module, name) don't appear as an
        // imported memory in the module are still installed — the
        // linker holds them until instantiate; if unused they're
        // simply dropped. This matches core_imports semantics for
        // symmetry (over-registration is not an error).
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

        // Phase 6.18 Shape A — install every registered global
        // import. Creates the wasmtime::Global in `store` from
        // the descriptor, then defines it as a named import.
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

        // Phase 6.18 Shape A — install every registered table
        // import. Creates the wasmtime::Table (currently only
        // FuncRef supported) in `store` from the descriptor,
        // then defines it as a named import.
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

        // Trap-stub any remaining unbound imports (matches the
        // component-model instantiate path's post-Phase-6.2.d.1
        // permissive-import policy).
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
            });
        Ok(wasmos_runtime_api::ModuleInstance::from_impl(handle))
    }

    /// Phase 6.21 — instantiate a wasi-sdk dylink module pair
    /// (peer + guest) against a single shared adapter-internal
    /// store, with shared linear memory + shared function table +
    /// standard PIC-import wiring + peer→guest export re-exposure.
    ///
    /// # Security posture (audited against
    /// `docs/design/runtime-abstraction/security-posture.md`)
    ///
    /// * `&mut Store` lives inside this fn and inside the returned
    ///   [`crate::dylink_pair::WasmtimeSharedStoreInstance`]'s
    ///   `Arc<tokio::sync::Mutex<...>>`. No wasmtime handle
    ///   escapes.
    /// * The two returned [`wasmos_runtime_api::ModuleInstance`]
    ///   handles share the store via `Arc` — either can outlive
    ///   the other; the store dies with the last one. Neither can
    ///   punch cross-instance holes after this call returns.
    /// * `context.core_imports` (async host callbacks) is rejected
    ///   with a clean error — callbacks re-entering the shared
    ///   store would deadlock the async mutex.
    /// * `dylink.0` mem-info + table-info are hard-clamped by
    ///   [`crate::dylink_pair::SharedLayout::plan`] so a corrupted
    ///   dylink payload can't allocate unbounded shared resources.
    async fn instantiate_dylink_pair(
        &self,
        peer_module: &CompiledModule,
        peer_context: ExecutionContext,
        guest_module: &CompiledModule,
        guest_context: ExecutionContext,
    ) -> RuntimeResult<(
        wasmos_runtime_api::ModuleInstance,
        wasmos_runtime_api::ModuleInstance,
    )> {
        instantiate_dylink_pair_impl(
            &self.engine,
            self.consume_fuel,
            peer_module,
            peer_context,
            guest_module,
            guest_context,
        )
        .await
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

// ── Session A (2026-09-02) — engine-wide epoch ticker ──────────
//
// Wasmtime advances the engine's epoch on demand via
// `engine.increment_epoch()`; it doesn't advance on its own. To
// let per-instance `EpochCallback`s fire on a regular cadence,
// we spawn a background thread on runtime construction that
// bumps the epoch every `RuntimeConfig::epoch_tick_period`.
//
// Persistent thread (not tokio task) so it survives across all
// consumer tokio runtimes and doesn't require an executor to be
// available at drop time. Last-Arc drop signals shutdown.

/// Engine-wide epoch ticker — one per [`WasmtimeV48Runtime`]
/// clone-set. Owned via `Arc<EpochTicker>` so clones share the
/// same thread; Drop on last-Arc signals stop + joins.
pub(crate) struct EpochTicker {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl EpochTicker {
    pub(crate) fn spawn(engine: wasmtime::Engine, period: std::time::Duration) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("wasmos-v48-epoch-ticker".into())
            .spawn(move || {
                while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                    // Sleep first so a very fast drop (period > 0 but
                    // never used) doesn't do a stray increment.
                    std::thread::sleep(period);
                    if stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    engine.increment_epoch();
                }
            })
            .expect("wasmos-v48: spawn epoch ticker thread");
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
            // Best-effort join; the ticker's sleep is bounded by
            // `period`, so this waits at most one period.
            let _ = handle.join();
        }
    }
}

/// Produce a runtime-private precompiled `.cwasm` artefact for the
/// given source component bytes.
///
/// The resulting bytes are wasmtime-version-pinned to
/// [`crate::WASMTIME_VERSION`] and are guaranteed to load via the
/// [`ComponentSource::Precompiled`] arm on a runtime built by
/// [`WasmtimeV48Runtime::new`] with the supplied `RuntimeConfig`
/// (the same [`build_engine`] path). Callers should attach
/// `("wasmtime", WASMTIME_VERSION)` as the `runtime` +
/// `runtime_version` fields when they later build the
/// `ComponentSource::Precompiled`.
///
/// This is a thin public wrapper over `wasmtime::Engine::precompile_component`
/// with the adapter's engine configuration applied, so the artefact
/// is portable across processes that use the same adapter version +
/// same `RuntimeConfig`.
///
/// # Errors
///
/// Returns [`RuntimeError::Compilation`] on cranelift failure or if
/// the engine can't be constructed from `config`.
pub fn precompile_component(config: &RuntimeConfig, bytes: &[u8]) -> RuntimeResult<Vec<u8>> {
    let engine = build_engine(config)?;
    engine
        .precompile_component(bytes)
        .map_err(|e| compilation(e, None))
}

// ─── Phase 6.21 — dylink pair impl (co-located with runtime) ────

/// Body of [`WasmtimeV48Runtime::instantiate_dylink_pair`]. Kept
/// as a free fn so the (relatively long) implementation can live
/// separately from the trait's method body. Callable only from
/// inside the trait — never exposed as a public API.
async fn instantiate_dylink_pair_impl(
    engine: &wasmtime::Engine,
    consume_fuel: bool,
    peer_module: &CompiledModule,
    mut peer_context: ExecutionContext,
    guest_module: &CompiledModule,
    mut guest_context: ExecutionContext,
) -> RuntimeResult<(
    wasmos_runtime_api::ModuleInstance,
    wasmos_runtime_api::ModuleInstance,
)> {
    // ── 1. Recover both CompiledModule backings and confirm each
    //       came from THIS adapter. Wasmos-side check surfaces a
    //       clean error rather than a wasmtime downcast failure.
    let peer_wt = peer_module
        .as_any()
        .downcast_ref::<WasmtimeCompiledModule>()
        .ok_or_else(|| {
            RuntimeError::msg(
                "instantiate_dylink_pair: peer CompiledModule did not come from \
                 this adapter (wasmos-runtime-wasmtime-v48)",
            )
        })?;
    let guest_wt = guest_module
        .as_any()
        .downcast_ref::<WasmtimeCompiledModule>()
        .ok_or_else(|| {
            RuntimeError::msg(
                "instantiate_dylink_pair: guest CompiledModule did not come from \
                 this adapter (wasmos-runtime-wasmtime-v48)",
            )
        })?;

    // ── 2. Refuse core_imports (async host callbacks). Callback
    //       re-entry into the shared store would deadlock the
    //       tokio::sync::Mutex on the shared-store instance.
    //       Descriptor-based imports (globals, tables, shared mem)
    //       are safe because they resolve at instantiate time.
    for (label, ctx) in [("peer", &peer_context), ("guest", &guest_context)] {
        if !ctx.core_imports.is_empty() {
            return Err(RuntimeError::msg(format!(
                "instantiate_dylink_pair: {label}_context.core_imports is non-empty. \
                 Async host callbacks are not supported on the shared-store dylink \
                 primitive (re-entry into the shared store would deadlock the mutex). \
                 Use core_global_imports / core_table_imports / shared_memory_imports \
                 for wiring instead, or wait for a follow-on that lands a re-entrancy-\
                 safe callback path."
            )));
        }
    }

    // ── 3. Parse dylink.0 metadata for both. Missing raw_bytes
    //       means the module wasn't a PIC module OR the caller
    //       deserialised it (which throws away the raw bytes).
    let peer_bytes = peer_wt.raw_bytes.as_ref().ok_or_else(|| {
        RuntimeError::msg(format!(
            "instantiate_dylink_pair: peer module {:?} has no raw bytes cached \
             (dylink.0 parsing requires the original wasm; a deserialised .cwasm \
             module has only the precompiled artefact)",
            peer_wt.name
        ))
    })?;
    let guest_bytes = guest_wt.raw_bytes.as_ref().ok_or_else(|| {
        RuntimeError::msg(format!(
            "instantiate_dylink_pair: guest module {:?} has no raw bytes cached",
            guest_wt.name
        ))
    })?;

    let peer_dylink = crate::dylink::parse_module_dylink(peer_bytes)
        .map_err(|e| {
            RuntimeError::msg(format!(
                "instantiate_dylink_pair: peer {:?} dylink.0 parse: {e}",
                peer_wt.name
            ))
        })?
        .ok_or_else(|| {
            RuntimeError::msg(format!(
                "instantiate_dylink_pair: peer {:?} carries a dylink.0 hint but the \
                 parser found no section — module cache inconsistency",
                peer_wt.name
            ))
        })?;
    let guest_dylink = crate::dylink::parse_module_dylink(guest_bytes)
        .map_err(|e| {
            RuntimeError::msg(format!(
                "instantiate_dylink_pair: guest {:?} dylink.0 parse: {e}",
                guest_wt.name
            ))
        })?
        .ok_or_else(|| {
            RuntimeError::msg(format!(
                "instantiate_dylink_pair: guest {:?} carries a dylink.0 hint but the \
                 parser found no section — module cache inconsistency",
                guest_wt.name
            ))
        })?;

    // ── 4. Plan the shared layout. Fails with a Compilation-shaped
    //       error if either side's dylink mem/table info would
    //       exceed the hard ceilings.
    let layout = crate::dylink_pair::SharedLayout::plan(&peer_dylink, &guest_dylink)?;

    // ── 5. Create the shared store + shared linear memory + shared
    //       function table. All under this fn's own `&mut store`
    //       borrow — nothing escapes.
    // Build the WASI-p1 context from the peer side's WasiEnvironment
    // (WASI is store-scoped; the peer, typically wasi-sdk libc.so,
    // is the side that publishes wasi_snapshot_preview1 imports).
    // If neither side supplies one, `build_wasi_p1_ctx(None)`
    // returns a fully-sandboxed default so libc's `_initialize`
    // chain (environ / random / clock metadata) still completes.
    let wasi = crate::host_state::build_wasi_p1_ctx(peer_context.wasi.as_ref())?;
    let mut store = wasmtime::Store::new(engine, crate::dylink_pair::DylinkPairState { wasi });
    // Match instantiate_module: seed epoch + fuel to sentinels so
    // a caller that hasn't opted into deadline/fuel accounting
    // still gets a live store. Fuel seeding is skipped when the
    // runtime was built with `consume_fuel: false` — the engine
    // has no fuel counter and `set_fuel` would trap.
    store.set_epoch_deadline(u64::MAX / 2);
    if consume_fuel {
        store
            .set_fuel(u64::MAX)
            .map_err(|e| internal(e, Some("dylink_pair: set_fuel")))?;
    }

    // Non-shared linear memory. Matches wasi-sdk's default PIC
    // output — env::memory declared without the `shared` flag —
    // and imposes no thread-safety semantics that the primitive's
    // single-store design does not already impose (both module
    // instances live in ONE `wasmtime::Store<DylinkPairState>` behind
    // `Arc<Mutex<Store>>`, so a plain `wasmtime::Memory` already
    // backs both instances). A caller whose PIC modules are built
    // with `-pthread` (import declares `shared`) can pre-wire a
    // shared memory via `ExecutionContext::shared_memory_imports`
    // on the peer before invoking this primitive; the linker's
    // duplicate-define check will surface any incompatibility.
    let pair_mem_ty =
        wasmtime::MemoryType::new(layout.mem_pages_initial, Some(layout.mem_pages_max));
    let shared_mem = wasmtime::Memory::new(&mut store, pair_mem_ty)
        .map_err(|e| internal(e, Some("dylink_pair: wasmtime::Memory::new")))?;

    let shared_table_ty = wasmtime::TableType::new(
        wasmtime::RefType::FUNCREF,
        layout.table_initial,
        Some(layout.table_max),
    );
    let shared_table = wasmtime::Table::new(&mut store, shared_table_ty, wasmtime::Ref::Func(None))
        .map_err(|e| internal(e, Some("dylink_pair: wasmtime::Table::new")))?;

    // ── 6. Instantiate the peer. Standard PIC imports auto-wired
    //       here; caller-supplied descriptor imports (globals,
    //       tables, shared_mem) still honoured. Also returns the
    //       side's GOT.func / GOT.mem bindings for step 7.5.
    let (peer_instance, peer_gots) = instantiate_pic_side(
        engine,
        &mut store,
        &peer_wt.inner,
        &peer_context,
        shared_mem,
        &shared_table,
        layout.peer_mem_base,
        layout.peer_table_base,
        None, // peer has no peer-exports to import
    )
    .map_err(|e| {
        RuntimeError::msg(format!(
            "instantiate_dylink_pair: peer {:?} instantiate: {e}",
            peer_wt.name
        ))
    })?;

    // ── 7. Instantiate the guest. Same as peer, but also expose the
    //       peer's function exports so the guest's imports resolve.
    let (guest_instance, guest_gots) = instantiate_pic_side(
        engine,
        &mut store,
        &guest_wt.inner,
        &guest_context,
        shared_mem,
        &shared_table,
        layout.guest_mem_base,
        layout.guest_table_base,
        Some(&peer_instance),
    )
    .map_err(|e| {
        RuntimeError::msg(format!(
            "instantiate_dylink_pair: guest {:?} instantiate: {e}",
            guest_wt.name
        ))
    })?;

    // ── 7.5. resolve_gots pass. Populate each side's GOT.func.*
    //         mutable i32 globals with real table slot indices and
    //         GOT.mem.* globals with real memory offsets, using the
    //         peer's + guest's exports. Runs BEFORE ctors so the
    //         ctor body's data-segment relocation reads see
    //         resolved pointers instead of the placeholder zeros
    //         (which would either trap on indirect_call or fault
    //         on null-pointer deref of a data address). Symbols
    //         with no exporter are LEFT at zero — the guest still
    //         traps if it dereferences them, but the trap is
    //         cleaner than a link-time failure.
    resolve_gots(
        &mut store,
        &shared_table,
        &peer_instance,
        &peer_gots,
        &guest_instance,
        &guest_gots,
    )
    .map_err(|e| RuntimeError::msg(format!("instantiate_dylink_pair: resolve_gots: {e}")))?;

    // ── 8. Wasi-sdk PIC runtime-linker sequence per side, in the
    //       order libc.so's ctors expect:
    //
    //       (a) `__wasm_apply_data_relocs` — rewrite pointers baked
    //           into data segments so they carry the module's
    //           post-instantiation memory base. Must fire AFTER
    //           `resolve_gots` (step 7.5) — data relocs reference
    //           GOT globals — and BEFORE `_initialize`, whose
    //           environ / clock ctors dereference those pointers.
    //       (b) `__wasm_call_ctors` OR `_initialize` — the higher-
    //           level init entry point. wasi-sdk emitters pick one
    //           convention or the other; call the first one that's
    //           exported and stop.
    //
    //       All entries are optional (a non-PIC module may export
    //       none of them). Absent entries are silently skipped.
    for (label, inst) in [("peer", &peer_instance), ("guest", &guest_instance)] {
        // (a) data relocs. Wasi-sdk PIC modules that ship any
        //     relocated data segment export this; modules without
        //     baked pointers may omit it.
        if let Some(f) = inst.get_func(&mut store, "__wasm_apply_data_relocs") {
            let params: [wasmtime::Val; 0] = [];
            let mut results: [wasmtime::Val; 0] = [];
            f.call_async(&mut store, &params, &mut results)
                .await
                .map_err(|e| {
                    RuntimeError::msg(format!(
                        "instantiate_dylink_pair: {label} __wasm_apply_data_relocs trapped: {e}"
                    ))
                })?;
        }

        // (b) ctor / initialize entry. Best-effort: wasi-sdk PIC
        //     libc's `_initialize` chain touches environ / clock
        //     metadata via WASI-p1, and wasmtime_wasi's p1 impl
        //     resolves the "memory" export on the calling
        //     instance to find where to write out-params. PIC
        //     modules IMPORT `env::memory` — they do not EXPORT
        //     "memory" — so those wasi calls can trap on
        //     otherwise-healthy PIC pairs. Treat that as
        //     non-fatal: log to stderr and continue. The
        //     `__wasm_apply_data_relocs` step above stays strict
        //     because a trap there means the module's own data
        //     structures are corrupt.
        for entry in ["__wasm_call_ctors", "_initialize"] {
            if let Some(f) = inst.get_func(&mut store, entry) {
                let params: [wasmtime::Val; 0] = [];
                let mut results: [wasmtime::Val; 0] = [];
                if let Err(e) = f.call_async(&mut store, &params, &mut results).await {
                    eprintln!("[wasmos dylink_pair] {label} {entry} trapped (non-fatal): {e}");
                }
                // First matching entry per side is enough — the
                // wasi-sdk emitter picks one convention or the
                // other, not both.
                break;
            }
        }
    }

    // ── 9. Wrap both instances behind Arc<Mutex<Store>>. Same
    //       Arc handed to both sides so the store lives while
    //       either side does; both sides get distinct instance_ids
    //       so future cross-instance defense checks fire correctly.
    let store_arc = std::sync::Arc::new(tokio::sync::Mutex::new(store));
    let peer_handle: Box<dyn wasmos_runtime_api::ModuleInstanceImpl> =
        Box::new(crate::dylink_pair::WasmtimeSharedStoreInstance {
            name: peer_wt.name.clone(),
            store: std::sync::Arc::clone(&store_arc),
            instance: peer_instance,
            instance_id: crate::instance::next_instance_id(),
            // Phase 6.14 — each side carries its own consumer
            // state slot; wasmos-migration Slice D (fiji-jit-broker)
            // is the first workload to consume this on the guest
            // side. Peer-side slot lands for API symmetry.
            consumer_state: peer_context.consumer_state.take(),
            shared_memory: shared_mem,
        });
    let guest_handle: Box<dyn wasmos_runtime_api::ModuleInstanceImpl> =
        Box::new(crate::dylink_pair::WasmtimeSharedStoreInstance {
            name: guest_wt.name.clone(),
            store: store_arc,
            instance: guest_instance,
            instance_id: crate::instance::next_instance_id(),
            consumer_state: guest_context.consumer_state.take(),
            shared_memory: shared_mem,
        });

    Ok((
        wasmos_runtime_api::ModuleInstance::from_impl(peer_handle),
        wasmos_runtime_api::ModuleInstance::from_impl(guest_handle),
    ))
}

/// Per-side GOT.func / GOT.mem placeholder globals kept by
/// [`instantiate_pic_side`] so [`resolve_gots`] can fill them in
/// once both sides are up.
#[derive(Default)]
struct GotBindings {
    /// `GOT.func.<name>` → the mutable i32 global this side
    /// imported for it. On resolve, we install a funcref for
    /// `<name>` into the shared table and write the slot index
    /// here.
    funcs: std::collections::HashMap<String, wasmtime::Global>,
    /// `GOT.mem.<name>` → the mutable i32 global this side
    /// imported for it. On resolve, we look up `<name>` as an
    /// exported i32 global (wasi-sdk emits data-symbol addresses
    /// that way) and copy its value here.
    mems: std::collections::HashMap<String, wasmtime::Global>,
}

/// Shared instantiation body for one PIC side. Handles:
///
/// * Descriptor-import wiring (globals, tables, shared memory) from
///   the caller's [`ExecutionContext`] — same shape as
///   `instantiate_module`, minus the async-callback loop that
///   `dylink_pair` deliberately rejects up-front.
/// * Standard PIC-import auto-wiring:
///   - `env.memory` = shared memory
///   - `env.__indirect_function_table` = shared table
///   - `env.__memory_base` = const i32 (this side's data offset)
///   - `env.__table_base` = const i32 (this side's table offset)
///   - `env.__stack_pointer` = mutable i32, initialised to the top
///     of shared memory (guest bumps down from here)
/// * Peer-export re-exposure: when `peer_exports` is `Some`, every
///   export the peer publishes is defined as an `env.<name>` import
///   on the linker so the guest's `env.malloc` etc. resolves.
/// * GOT.func.* / GOT.mem.* pre-wire: every `GOT.func.<name>` or
///   `GOT.mem.<name>` import that wasi-sdk PIC emits gets a fresh
///   mutable i32 global with initial value 0 defined for it. The
///   returned [`GotBindings`] tracks each `<name>` → global so
///   [`resolve_gots`] (called from
///   [`instantiate_dylink_pair_impl`] after both sides are up)
///   can populate the real value before ctors run.
/// * Remaining unbound imports are trap-stubbed by
///   `define_unknown_imports_as_traps`, matching the existing
///   `instantiate_module` policy.
///
/// Returns the raw `wasmtime::Instance` plus its
/// [`GotBindings`] — the caller wraps the instance in the shared-
/// store handle and hands the bindings to `resolve_gots`.
#[allow(clippy::too_many_arguments)]
fn instantiate_pic_side(
    engine: &wasmtime::Engine,
    store: &mut wasmtime::Store<crate::dylink_pair::DylinkPairState>,
    module: &wasmtime::Module,
    context: &ExecutionContext,
    shared_mem: wasmtime::Memory,
    shared_table: &wasmtime::Table,
    mem_base: u32,
    table_base: u32,
    peer_exports: Option<&wasmtime::Instance>,
) -> Result<(wasmtime::Instance, GotBindings), wasmtime::Error> {
    use crate::dylink_pair::{
        PIC_MEMORY_BASE, PIC_MEMORY_IMPORT, PIC_STACK_POINTER, PIC_TABLE_BASE, PIC_TABLE_IMPORT,
    };

    let mut linker = wasmtime::Linker::<crate::dylink_pair::DylinkPairState>::new(engine);

    // WASI-p1 host functions. Wasi-sdk libc.so's `_initialize`
    // chain calls into `wasi_snapshot_preview1::environ_sizes_get`
    // etc. unconditionally; without this, the peer traps at
    // instantiation. Cost when the module imports no WASI: the
    // linker registrations remain unused. Store state accessor
    // returns `&mut WasiP1Ctx` directly — the ctx is always
    // present (built at `instantiate_dylink_pair_impl` entry).
    wasmtime_wasi::p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi)
        .map_err(|e| wasmtime::Error::from(e))?;

    // PIC compatibility shim for wasi_snapshot_preview1::random_get.
    //
    // The stock `wasmtime_wasi::p1` implementation of `random_get`
    // (and several other WASI-p1 memory-writing calls) resolves
    // the destination memory via
    // `Caller::get_export("memory")`. PIC modules IMPORT
    // `env::memory` and do not necessarily re-export it — so on a
    // dylink pair, the stock call fails with "missing required
    // memory export" the first time any guest touches Rust
    // `std::collections::HashMap::new()` or any other RandomState
    // consumer. Symptom fires deep inside a caller-invoked wasm
    // function (e.g. a JIT compile call), long after
    // instantiation succeeded.
    //
    // Fix: shadow the linker entry with an implementation that
    // writes into the pair's shared memory (the actual linear
    // memory both modules use), bypassing the export-lookup
    // path. Deterministic PRNG suffices — RandomState only
    // needs entropy for hashmap salt, not cryptographic
    // guarantees. Callers who need CSPRNG can install their
    // own shadow after this primitive returns (linker is not
    // exposed, so they'd re-instantiate via a different code
    // path — a future capability if the workload appears).
    //
    // Only `random_get` is shadowed here — the other
    // memory-writing WASI-p1 calls (`environ_get`, `args_get`,
    // `fd_read`, …) are not exercised by common wasi-sdk PIC
    // ctor chains. `_initialize`'s environ setup traps in
    // `environ_sizes_get` for the same underlying reason but
    // that trap is caught non-fatally at the ctor loop. If a
    // downstream workload asks, add matching shadows here.
    linker.allow_shadowing(true);
    let shim_mem = shared_mem;
    linker
        .func_wrap(
            "wasi_snapshot_preview1",
            "random_get",
            move |mut caller: wasmtime::Caller<'_, crate::dylink_pair::DylinkPairState>,
                  buf: i32,
                  buf_len: i32|
                  -> i32 {
                let mut bytes = vec![0u8; buf_len as usize];
                let mut seed: u32 = 0x9E37_79B9;
                for b in bytes.iter_mut() {
                    seed = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
                    *b = (seed >> 24) as u8;
                }
                if shim_mem.write(&mut caller, buf as usize, &bytes).is_err() {
                    return 21; // WASI ERRNO_INVAL
                }
                0 // WASI ERRNO_SUCCESS
            },
        )
        .map_err(|e| wasmtime::Error::from(e))?;

    // Descriptor imports first — they fail fast on adapter/version
    // mismatch so we don't do the more expensive auto-wire before
    // learning that the caller passed a foreign handle.
    for ((mod_name, mem_name), mem) in context.shared_memory_imports.iter() {
        let wt_mem = mem
            .as_any()
            .downcast_ref::<crate::shared_memory::WasmtimeSharedMemory>()
            .ok_or_else(|| {
                wasmtime::Error::msg(format!(
                    "dylink_pair: shared_memory_imports entry ({mod_name}, {mem_name}) \
                     did not come from this adapter"
                ))
            })?;
        linker.define(&*store, mod_name, mem_name, wt_mem.inner.clone())?;
    }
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
            &mut *store,
            wasmtime::GlobalType::new(val_ty, mutability),
            val,
        )?;
        linker.define(&*store, mod_name, global_name, g)?;
    }
    for ((mod_name, table_name), desc) in context.core_table_imports.iter() {
        let (element, init) = match desc.element {
            wasmos_runtime_api::TableElementType::FuncRef => {
                (wasmtime::RefType::FUNCREF, wasmtime::Ref::Func(None))
            }
        };
        let t = wasmtime::Table::new(
            &mut *store,
            wasmtime::TableType::new(element, desc.min_slots, desc.max_slots),
            init,
        )?;
        linker.define(&*store, mod_name, table_name, t)?;
    }

    // ── Standard PIC imports ─────────────────────────────────
    linker.define(
        &*store,
        PIC_MEMORY_IMPORT.0,
        PIC_MEMORY_IMPORT.1,
        shared_mem,
    )?;
    linker.define(
        &*store,
        PIC_TABLE_IMPORT.0,
        PIC_TABLE_IMPORT.1,
        *shared_table,
    )?;

    let mem_base_global = wasmtime::Global::new(
        &mut *store,
        wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Const),
        wasmtime::Val::I32(mem_base as i32),
    )?;
    linker.define(
        &*store,
        PIC_MEMORY_BASE.0,
        PIC_MEMORY_BASE.1,
        mem_base_global,
    )?;

    let table_base_global = wasmtime::Global::new(
        &mut *store,
        wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Const),
        wasmtime::Val::I32(table_base as i32),
    )?;
    linker.define(
        &*store,
        PIC_TABLE_BASE.0,
        PIC_TABLE_BASE.1,
        table_base_global,
    )?;

    // Stack pointer starts at the TOP of shared memory (guests
    // decrement to allocate). Mutable — the guest owns it after
    // instantiate.
    let sp_top = shared_mem.data_size(&*store).min(u32::MAX as usize) as i32;
    let sp_global = wasmtime::Global::new(
        &mut *store,
        wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Var),
        wasmtime::Val::I32(sp_top),
    )?;
    linker.define(&*store, PIC_STACK_POINTER.0, PIC_STACK_POINTER.1, sp_global)?;

    // ── Peer export re-exposure ─────────────────────────────
    // When instantiating the guest, walk the peer instance's
    // exports and define each as an `env.<name>` import. This is
    // the shape wasi-sdk PIC output expects: `env.malloc`,
    // `env.free`, etc. resolve to functions the peer (libc.so)
    // published.
    if let Some(peer) = peer_exports {
        // Collect first, then define — can't hold the exports
        // iterator across the linker.define calls (both take
        // `&Store`).
        let peer_exports_snapshot: Vec<(String, wasmtime::Extern)> = peer
            .exports(&mut *store)
            .map(|e| (e.name().to_string(), e.into_extern()))
            .collect();
        for (name, ext) in peer_exports_snapshot {
            // Don't clobber the PIC standard imports we just wired
            // — the peer typically re-exports `memory` and
            // `__indirect_function_table` too, but the guest
            // MUST see the shared versions, not the peer's copies.
            match (name.as_str(), &ext) {
                ("memory", wasmtime::Extern::Memory(_))
                | ("__indirect_function_table", wasmtime::Extern::Table(_))
                | ("__memory_base", wasmtime::Extern::Global(_))
                | ("__table_base", wasmtime::Extern::Global(_))
                | ("__stack_pointer", wasmtime::Extern::Global(_)) => continue,
                _ => {}
            }
            // `Linker::get` returns `Result<Extern, _>` where `Err`
            // means "not yet defined". A duplicate define errors,
            // so skip when already wired (peer typically re-
            // exports the standard PIC symbols we handled above,
            // but the `match` guard already skips those — this
            // second guard covers any other name collision).
            if linker.get(&mut *store, "env", &name).is_err() {
                linker.define(&*store, "env", &name, ext)?;
            }
        }
    }

    // ── GOT.func.* / GOT.mem.* pre-wire ─────────────────────
    // Every wasi-sdk PIC module emits an import for each cross-
    // module function pointer (`GOT.func.<name>` — mutable i32
    // holding the shared-table slot) and each cross-module data
    // symbol (`GOT.mem.<name>` — mutable i32 holding the shared-
    // memory offset). We satisfy those imports here with fresh
    // mutable i32 globals initialised to zero; `resolve_gots`
    // (called from `instantiate_dylink_pair_impl` after both
    // sides come up) walks these and writes real slot indices /
    // offsets before any ctor runs.
    let mut got_bindings = GotBindings::default();
    for imp in module.imports() {
        let is_i32_global = match imp.ty() {
            wasmtime::ExternType::Global(gt) => {
                matches!(gt.content(), wasmtime::ValType::I32)
            }
            _ => false,
        };
        if !is_i32_global {
            continue;
        }
        let (bucket, kind_module) = match imp.module() {
            "GOT.func" => (&mut got_bindings.funcs, "GOT.func"),
            "GOT.mem" => (&mut got_bindings.mems, "GOT.mem"),
            _ => continue,
        };
        // Skip if a caller-supplied descriptor import already
        // defined this pair — descriptor imports win (caller intent
        // wins over the auto-wire).
        if linker.get(&mut *store, kind_module, imp.name()).is_ok() {
            continue;
        }
        let g = wasmtime::Global::new(
            &mut *store,
            wasmtime::GlobalType::new(wasmtime::ValType::I32, wasmtime::Mutability::Var),
            wasmtime::Val::I32(0),
        )?;
        linker.define(&*store, kind_module, imp.name(), g)?;
        bucket.insert(imp.name().to_string(), g);
    }

    // Trap-stub everything else — mirrors instantiate_module.
    linker.define_unknown_imports_as_traps(module)?;

    let instance = linker.instantiate(&mut *store, module)?;
    Ok((instance, got_bindings))
}

/// Populate each side's GOT.func.* / GOT.mem.* placeholder globals
/// with real values by scanning the peer's and guest's exports for
/// symbol matches. Runs from
/// [`instantiate_dylink_pair_impl`] AFTER both sides instantiate
/// (so exports are visible) but BEFORE ctors fire (so data-
/// relocation reads see resolved pointers, not zeros).
///
/// Resolution shape:
///
/// * For each `GOT.func.<name>` on either side: search peer's
///   exports first, then guest's, for a function export named
///   `<name>`. On hit, grow the shared table by 1 with that
///   function as the initial funcref, then write the newly-
///   allocated slot index into the placeholder global.
/// * For each `GOT.mem.<name>` on either side: search the same
///   way for an exported i32 global (wasi-sdk emits data-symbol
///   addresses as globals). Copy the exporter's current value
///   into the placeholder global.
///
/// A symbol with no exporter is left at zero. That preserves the
/// pre-resolve behavior (guest traps on first use of the pointer)
/// while making the common case — cross-module symbol references
/// that DO have an exporter — actually work.
fn resolve_gots(
    store: &mut wasmtime::Store<crate::dylink_pair::DylinkPairState>,
    shared_table: &wasmtime::Table,
    peer_instance: &wasmtime::Instance,
    peer_bindings: &GotBindings,
    guest_instance: &wasmtime::Instance,
    guest_bindings: &GotBindings,
) -> Result<(), wasmtime::Error> {
    // Snapshot exports up-front so we can iterate them repeatedly
    // without re-holding the &Store for each lookup.
    let peer_exports: Vec<(String, wasmtime::Extern)> = peer_instance
        .exports(&mut *store)
        .map(|e| (e.name().to_string(), e.into_extern()))
        .collect();
    let guest_exports: Vec<(String, wasmtime::Extern)> = guest_instance
        .exports(&mut *store)
        .map(|e| (e.name().to_string(), e.into_extern()))
        .collect();

    let find_export = |name: &str| -> Option<wasmtime::Extern> {
        peer_exports
            .iter()
            .chain(guest_exports.iter())
            .find(|(n, _)| n == name)
            .map(|(_, ext)| ext.clone())
    };

    for bindings in [peer_bindings, guest_bindings] {
        for (name, global) in bindings.funcs.iter() {
            if let Some(wasmtime::Extern::Func(func)) = find_export(name) {
                let slot = shared_table.grow(&mut *store, 1, wasmtime::Ref::Func(Some(func)))?;
                global.set(&mut *store, wasmtime::Val::I32(slot as i32))?;
            }
            // else: no exporter — leave at zero (null funcref
            // in the table + null slot index). Guest traps on
            // first deref, same as under the pre-GOT-pass
            // trap-stub behavior.
        }
        for (name, global) in bindings.mems.iter() {
            if let Some(wasmtime::Extern::Global(g)) = find_export(name)
                && let wasmtime::Val::I32(v) = g.get(&mut *store)
            {
                global.set(&mut *store, wasmtime::Val::I32(v))?;
            }
        }
    }
    Ok(())
}
