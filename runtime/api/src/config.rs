//! Runtime + execution + compilation configuration (ADR §19, §20).
//!
//! **Portable-only.** Runtime-specific configuration (wasmtime's
//! `Config::wasm_component_model_async` toggle, `RegallocAlgorithm`,
//! `ProfilingStrategy`, …) must NOT leak into these types. Adapters
//! that need such knobs expose them via a separate adapter-specific
//! API (ADR §17 native escape hatch).

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::capability::RuntimeCapabilities;

/// Runtime-level configuration — the knobs an embedder sets when
/// constructing a [`crate::Runtime`] instance. Distinct from
/// [`ExecutionLimits`], which scope per-invocation.
///
/// See ADR §20 — this type is deliberately small. Adapters that need
/// runtime-native tuning (fuel budgets on wasmtime, pooling allocator
/// slot counts, `WasmBacktraceDetails::Environment`, …) expose those
/// via their own adapter-specific config type.
/// # Forwards-compatibility
///
/// Prefer the builder methods (`.with_optimization`,
/// `.with_async_support`, …) plus `..Default::default()` over
/// exhaustive struct-literal construction. Wasmos adds new fields
/// as workload derivation surfaces them, and downstream sites
/// that use `..Default::default()` (or the builders) survive
/// those additions without a compile-error ripple. Phase 6.22's
/// `allow_host_callback_reentry` field landing broke tvm-wasm's
/// exhaustive struct-literal sites — a real signal that the
/// pattern is worth adopting.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Compile-time optimisation policy for the runtime. Adapters map
    /// to their native representation (wasmtime's `OptLevel::None`,
    /// `Speed`, `SpeedAndSize`). Consumers who want a specific policy
    /// set explicitly; `Default` means "adapter picks".
    pub optimization: OptimizationLevel,

    /// Whether the runtime should be configured to support async host
    /// imports and async guest invocation (ADR §18). See
    /// [`crate::capability::well_known::WASMOS_ASYNC`].
    ///
    /// The [`crate::Runtime`] trait itself is async-first — every
    /// invocation method returns a future. This flag is the
    /// runtime-config-level toggle that gates async-specific adapter
    /// setup (wasmtime's async-configured Store, for example); a
    /// future adapter offering a sync-only mode would honour this
    /// flag by refusing async-configured requests.
    pub async_support: bool,

    /// Default [`ExecutionLimits`] applied to every instance unless
    /// overridden per-invocation via [`crate::ExecutionContext`].
    pub default_limits: ExecutionLimits,

    /// Capabilities the caller REQUIRES the runtime to support.
    /// Validated before the runtime is handed back — construction
    /// fails with a [`crate::CapabilityError`] if any are unavailable
    /// (ADR §13). `None` means "no explicit requirement" — the caller
    /// tests via [`crate::RuntimeCapabilities::contains`] at use
    /// sites.
    pub required_capabilities: Option<RuntimeCapabilities>,

    /// Runtime profiling strategy. Runtimes that declare the
    /// [`crate::capability::well_known::WASMOS_PROFILING`] capability
    /// honour this — no-profiler runtimes silently accept but ignore.
    /// Default is [`ProfilingStrategy::None`] which produces no
    /// profiling output.
    pub profiling: ProfilingStrategy,

    /// Instance-allocation strategy. Runtimes that declare the
    /// [`crate::capability::well_known::WASMOS_POOLING_ALLOCATOR`]
    /// capability honour a `Pooling(_)` value; the default is
    /// [`AllocationStrategy::OnDemand`] which every runtime supports.
    pub allocation_strategy: AllocationStrategy,

    /// ADR-0029 Phase 6.5.e Session A (2026-09-02) — engine-wide
    /// epoch tick period. When `Some(period)`, the runtime spawns
    /// a background task on construction that calls
    /// `engine.increment_epoch()` every `period`. Enables per-
    /// instance [`crate::EpochCallback`]s to fire on a regular
    /// cadence.
    ///
    /// When `None` (the default), no engine-wide ticker runs.
    /// Per-instance `execution_deadline` timers still work (they
    /// spawn their own one-shot timer), but epoch callbacks
    /// installed via [`crate::ExecutionContext::with_epoch_callback`]
    /// will never fire — the instance runs uninterrupted.
    ///
    /// # Typical values
    ///
    /// - `Some(Duration::from_millis(10))` — a common fairness
    ///   cadence. Coarse enough that the ticker overhead is
    ///   negligible; fine enough that a runaway guest gets
    ///   pre-empted within ~10ms.
    /// - `None` — no ticker, no fairness preemption. Fine for
    ///   consumers that don't need it.
    #[serde(default)]
    pub epoch_tick_period: Option<Duration>,

    /// W5 — Whether the engine emits fuel-decrement instructions
    /// on every backedge. Default is `true` — enables per-instance
    /// fuel budgets via [`ExecutionLimits::fuel`]. Consumers with a
    /// trusted-tier runner engine where fuel budgeting is dead
    /// weight (e.g. sqlink's own CLI runner) flip this to `false`
    /// to avoid the codegen cost.
    ///
    /// Trade-off: when `false`, per-instance `ExecutionLimits::fuel`
    /// is a no-op (the engine has no fuel counter). Adapters MUST
    /// reject a `Some(_)` fuel budget under a `consume_fuel = false`
    /// runtime with a [`crate::CapabilityError`] naming
    /// [`crate::capability::well_known::WASMOS_FUEL`] — silent
    /// downgrade is an ADR §12 violation.
    ///
    /// Wasmtime maps this to `Config::consume_fuel`. Other adapters
    /// that don't have a codegen-time fuel toggle honour it as a
    /// runtime-only enable/disable, or ignore it if they never
    /// support fuel at all.
    #[serde(default = "default_consume_fuel")]
    pub consume_fuel: bool,

    /// W4 — Enable the WASM exception-handling proposal. Off by
    /// default (matches wasmtime's default). Consumers that need
    /// C++ exceptions or the try/throw/catch flavours from
    /// component-model-async flip this on.
    ///
    /// Portable: any WASM engine can implement the exception-
    /// handling proposal. Adapters that don't support it and see
    /// this set to `true` reject at construction with a
    /// [`crate::CapabilityError`] naming
    /// [`crate::capability::well_known::WASM_EXCEPTIONS`].
    #[serde(default)]
    pub wasm_exceptions: bool,

    /// W4 — Enable the WASM memory64 proposal (64-bit linear
    /// memory addressing). Off by default. Wasm32-wasip2 doesn't
    /// need it; wasm64-wasip2 and any 64-bit-addressing component
    /// requires this on.
    ///
    /// Portable: WASM spec feature. Adapters without memory64
    /// support reject at construction with a
    /// [`crate::CapabilityError`].
    #[serde(default)]
    pub wasm_memory64: bool,

    /// W4 — Enable the WASM multi-memory proposal (multiple linear
    /// memories per module). Off by default. Consumers with
    /// multi-pool memory strategies (see tvm-guest-mm) flip this
    /// on.
    ///
    /// Portable: WASM spec feature. Adapters without multi-memory
    /// support reject at construction with a
    /// [`crate::CapabilityError`].
    #[serde(default)]
    pub wasm_multi_memory: bool,

    /// W1 — On-disk compile cache. When `Some`, the adapter wires
    /// its native compilation-artefact cache to the named directory
    /// (creating it if missing) with the optional size cap. When
    /// `None`, no on-disk cache is configured; every
    /// [`crate::Runtime::compile_component`] call recomputes from
    /// source.
    ///
    /// The cache is portable in intent (any adapter with a compile
    /// cache can honour the directory + cap); the wire-shape of
    /// artefacts inside the directory is adapter-private. Two
    /// runtimes from different adapters MUST NOT be pointed at the
    /// same directory.
    ///
    /// Advertised via
    /// [`crate::capability::well_known::WASMOS_COMPILE_CACHE`];
    /// adapters that don't implement compile caching either drop
    /// the capability or reject `Some(_)` at construction with a
    /// [`crate::CapabilityError`].
    #[serde(default)]
    pub compile_cache: Option<CompileCacheConfig>,

    /// ADR-0029 Phase 6.22 — opt-in support for host-callback
    /// reentry into the same instance via
    /// [`crate::HostCallContext::reentry`].
    ///
    /// When `true`, adapters that implement reentry configure their
    /// underlying runtime to permit nested `call_export` from
    /// within a host handler. On the LTS wasmtime v48 adapter this
    /// means running with `wasm_component_model_async(false)` +
    /// `concurrency_support(false)`, trading stream / future
    /// component-model support for reentry.
    ///
    /// When `false` (the default), the adapter runs its
    /// stream/future-capable config; a host handler that calls
    /// `ctx.reentry()?.call_export(...)` traps with
    /// `CannotEnterComponent` at the wasmtime layer.
    ///
    /// The corresponding capability id
    /// ([`crate::capability::well_known::WASMOS_HOST_CALLBACK_REENTRY`])
    /// is advertised in the runtime's capability set iff this
    /// config field is `true` AND the adapter supports the
    /// primitive. Consumers on the workload-derivation path
    /// (ducklink-host's `primary_nested_exec`) opt in
    /// here; workloads that use streams / futures leave it off.
    ///
    /// Mutually exclusive with async streams / futures on the LTS
    /// wasmtime adapter — enabling it will fail engine construction
    /// with a [`crate::CapabilityError`] if the config also
    /// (implicitly via `WASMOS_ASYNC` requirement) demands async
    /// component-model support.
    #[serde(default)]
    pub allow_host_callback_reentry: bool,

    /// **DEPRECATED as of Phase 2 (2026-09-24).** The `sync_dispatch`
    /// knob names a wasmtime-shaped wire choice
    /// (`add_to_linker_sync` vs `add_to_linker_async`) that a
    /// portable wasmos consumer should not need to name at all. It
    /// is retained during the deprecation window so existing
    /// consumers keep working, and its retirement is gated on a
    /// wasmos-owned replacement that expresses the CONSUMER'S
    /// downstream intent (a plan to call
    /// `SyncInstance::call_export_reentrant`, say) rather than
    /// which wasmtime linker helper the adapter should use.
    ///
    /// Consumers who set this today should keep setting it; the
    /// migration path is a follow-up walkthrough item (see
    /// `docs/design/wasmos-api-redesign/walkthrough-p2-sync-async.md`
    /// §9.6 for the intent-vs-mechanism split the replacement will
    /// need to make).
    ///
    /// # Semantics (unchanged during the deprecation window)
    ///
    /// When `false` (the default), the wasmtime v48 adapter wires
    /// WASI + registered host imports through wasmtime's `*_async`
    /// APIs (`add_to_linker_async`, `func_new_async`). Any component
    /// with imports then produces an `InstancePre` whose
    /// `Asyncness::Yes` flips the store's `async_required` flag at
    /// instantiate time — after that, sync `Func::call` on the same
    /// store is refused with "store configuration requires that
    /// `*_async` functions are used instead", even when the caller
    /// disabled `wasm_component_model_async` on their own
    /// `wasmtime::Config`.
    ///
    /// When `true`, the adapter wires everything through wasmtime's
    /// sync APIs (`add_to_linker_sync`, `func_new`) and uses
    /// `linker.instantiate` (sync) at instantiate time.
    ///
    /// This flag is orthogonal to
    /// [`Self::allow_host_callback_reentry`]: the two knobs address
    /// disjoint reentry shapes and can be enabled independently.
    #[cfg(feature = "legacy-sync-dispatch")]
    #[serde(default)]
    #[deprecated(
        since = "0.4.0",
        note = "wasmtime-shaped wire choice; P2 Slice 2 auto-derives from registered-import shape — see p2-sync-async-close-plan.md Slice 6"
    )]
    pub sync_dispatch: bool,
}

/// serde default fn for [`RuntimeConfig::consume_fuel`]. Returns
/// `true` — the historical wasmos default before W5. Consumers who
/// want the trusted-tier codegen (no fuel-decrement) call
/// [`RuntimeConfig::with_consume_fuel(false)`] explicitly.
fn default_consume_fuel() -> bool {
    true
}

impl Default for RuntimeConfig {
    /// Field-by-field default — mostly delegates to each field's own
    /// `Default`, EXCEPT `consume_fuel` which defaults to `true`
    /// (bool's derive-default would give `false`, but the W5 knob's
    /// semantics require fuel on by default for backward compat
    /// with pre-W5 callers who never named the field).
    fn default() -> Self {
        Self {
            optimization: OptimizationLevel::default(),
            async_support: false,
            default_limits: ExecutionLimits::default(),
            required_capabilities: None,
            profiling: ProfilingStrategy::default(),
            allocation_strategy: AllocationStrategy::default(),
            epoch_tick_period: None,
            consume_fuel: default_consume_fuel(),
            wasm_exceptions: false,
            wasm_memory64: false,
            wasm_multi_memory: false,
            compile_cache: None,
            allow_host_callback_reentry: false,
            #[cfg(feature = "legacy-sync-dispatch")]
            #[allow(deprecated)]
            sync_dispatch: false,
        }
    }
}

impl RuntimeConfig {
    /// Set the optimization level. Builder-style; returns self.
    pub fn with_optimization(mut self, level: OptimizationLevel) -> Self {
        self.optimization = level;
        self
    }

    /// Toggle async support. Builder-style; returns self.
    pub fn with_async_support(mut self, enabled: bool) -> Self {
        self.async_support = enabled;
        self
    }

    /// Set the default execution limits every instance inherits.
    /// Builder-style; returns self.
    pub fn with_default_limits(mut self, limits: ExecutionLimits) -> Self {
        self.default_limits = limits;
        self
    }

    /// Set the required-capabilities gate. Builder-style; returns self.
    pub fn with_required_capabilities(mut self, caps: RuntimeCapabilities) -> Self {
        self.required_capabilities = Some(caps);
        self
    }

    /// Set the profiling strategy. Builder-style; returns self.
    pub fn with_profiling(mut self, strategy: ProfilingStrategy) -> Self {
        self.profiling = strategy;
        self
    }

    /// Set the instance-allocation strategy. Builder-style; returns self.
    pub fn with_allocation_strategy(mut self, strategy: AllocationStrategy) -> Self {
        self.allocation_strategy = strategy;
        self
    }

    /// Set the engine-wide epoch tick cadence. Builder-style; returns
    /// self. See the field's docstring for guidance on typical values.
    pub fn with_epoch_tick_period(mut self, period: std::time::Duration) -> Self {
        self.epoch_tick_period = Some(period);
        self
    }

    /// Opt into host-callback reentry — the wasmos-native equivalent
    /// of wasmtime's re-entrancy-via-Caller pattern. Builder-style;
    /// returns self. See the field's docstring for the streams /
    /// futures / threading trade-off. Phase 6.22.
    pub fn with_host_callback_reentry(mut self) -> Self {
        self.allow_host_callback_reentry = true;
        self
    }

    /// Configure the on-disk compile cache. Builder-style; returns
    /// self. See [`Self::compile_cache`] for semantics.
    pub fn with_compile_cache(mut self, cache: CompileCacheConfig) -> Self {
        self.compile_cache = Some(cache);
        self
    }

    /// Enable the WASM exception-handling proposal (W4).
    /// Builder-style; returns self.
    pub fn with_wasm_exceptions(mut self, enable: bool) -> Self {
        self.wasm_exceptions = enable;
        self
    }

    /// Enable the WASM memory64 proposal (W4). Builder-style;
    /// returns self.
    pub fn with_wasm_memory64(mut self, enable: bool) -> Self {
        self.wasm_memory64 = enable;
        self
    }

    /// Enable the WASM multi-memory proposal (W4). Builder-style;
    /// returns self.
    pub fn with_wasm_multi_memory(mut self, enable: bool) -> Self {
        self.wasm_multi_memory = enable;
        self
    }

    /// Toggle codegen-time fuel-decrement emission (W5). Builder-
    /// style; returns self. See [`Self::consume_fuel`] for the
    /// trade-off (per-instance fuel budgets become no-ops when
    /// this is `false`).
    pub fn with_consume_fuel(mut self, enable: bool) -> Self {
        self.consume_fuel = enable;
        self
    }

    /// **DEPRECATED as of Phase 2 (2026-09-24).** See
    /// [`Self::sync_dispatch`] for the migration status — the
    /// wasmtime-shaped wire choice this exposes is scheduled for
    /// retirement once a wasmos-owned replacement lands. Existing
    /// consumers should keep calling this method during the
    /// deprecation window; the compiler warning is a marker for
    /// tracking migration surface, not a directive to switch APIs
    /// today.
    ///
    /// # Semantics (unchanged during the deprecation window)
    ///
    /// See [`Self::sync_dispatch`] for the trade-offs — sync
    /// mode requires all registered host handlers to be
    /// synchronously invokable (typically via
    /// [`crate::HostImports::register_sync`]), and disables
    /// wasmtime's async component-model paths on the produced
    /// instances so `SyncInstance::call_export_reentrant` (sync
    /// `Func::call`) works.
    #[cfg(feature = "legacy-sync-dispatch")]
    #[deprecated(
        since = "0.4.0",
        note = "P2 Slice 2 auto-derives sync wire from register_sync host imports — see p2-sync-async-close-plan.md Slice 6"
    )]
    pub fn with_sync_dispatch(mut self, enable: bool) -> Self {
        #[allow(deprecated)]
        {
            self.sync_dispatch = enable;
        }
        self
    }
}

/// On-disk compilation-artefact cache configuration (W1). Adapters
/// with a compile cache back this with their native mechanism
/// (wasmtime's `CacheConfig` + `Cache`; a filesystem KV for WAMR AOT;
/// a keyed IndexedDB for a hypothetical JS-side compile cache).
///
/// The cache is opt-in on [`RuntimeConfig::compile_cache`]; when unset
/// no cache is configured. Adapters that don't implement compile
/// caching either drop the
/// [`crate::capability::well_known::WASMOS_COMPILE_CACHE`] capability
/// declaration or reject `Some(_)` at construction with a
/// [`crate::CapabilityError`] naming the missing capability — silent
/// downgrade is an ADR §12 violation.
///
/// # Cross-adapter contract
///
/// Two runtimes built from DIFFERENT adapters MUST NOT be pointed at
/// the same `directory`. The on-disk artefact layout is adapter-
/// private; sharing a directory between adapters yields undefined
/// behaviour ranging from silent hit-miss to panic on load.
///
/// Two runtimes built from the SAME adapter MAY share a directory —
/// the adapter is expected to key its artefacts by
/// `blake3(source + adapter-config)` so runs with different configs
/// coexist cleanly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompileCacheConfig {
    /// Filesystem path holding cached artefacts. Created on adapter
    /// construction if missing. Adapters that can't create the
    /// directory (permissions, filesystem full) fail runtime
    /// construction with a [`crate::RuntimeError`].
    pub directory: PathBuf,

    /// Optional cap on the on-disk size of the cache. `None` = no
    /// cap; the adapter's native default policy applies. `Some(n)`
    /// = adapter aims to keep the cache under `n` bytes; eviction
    /// policy is adapter-defined (typically LRU-ish).
    ///
    /// Adapters that don't support size caps ignore this field.
    #[serde(default)]
    pub max_size_bytes: Option<u64>,
}

impl CompileCacheConfig {
    /// Construct from a directory path with no size cap. Sugar for
    /// the common case; use struct-literal syntax for the full
    /// shape.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            max_size_bytes: None,
        }
    }

    /// Set the on-disk size cap. Builder-style; returns self.
    pub fn with_max_size_bytes(mut self, bytes: u64) -> Self {
        self.max_size_bytes = Some(bytes);
        self
    }
}

/// Portable instance-allocation strategy — mirrors wasmtime's
/// `InstanceAllocationStrategy` semantically. The default is
/// [`AllocationStrategy::OnDemand`] which every runtime supports.
/// `Pooling(_)` requires the runtime declare
/// [`crate::capability::well_known::WASMOS_POOLING_ALLOCATOR`];
/// runtimes that don't may honour it as OnDemand or reject at
/// construction — the ADR §12 pattern applies.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AllocationStrategy {
    /// On-demand allocator — each Store creates and drops memories,
    /// tables, and stacks as needed. Best for infrequent
    /// instantiations. Adapter default; no configuration required.
    #[default]
    OnDemand,
    /// Pre-allocated pool — better for high-throughput scenarios
    /// where many instances are created and dropped. Caller supplies
    /// pool caps.
    Pooling(PoolingConfig),
}

/// Portable pooling-allocator caps. Every field is `Option<_>` —
/// unset fields inherit the runtime's default. Only a subset of
/// wasmtime's `PoolingAllocationConfig` knobs is modelled here (the
/// three most commonly-configured); tuning that needs additional
/// knobs drops through to the ADR §17 native escape hatch until a
/// workload asks for more.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PoolingConfig {
    /// Maximum concurrent component instances the pool holds. Maps
    /// to wasmtime's `total_component_instances`.
    pub max_component_instances: Option<u32>,
    /// Maximum linear memories the pool holds. Maps to wasmtime's
    /// `total_memories`.
    pub max_memories: Option<u32>,
    /// Per-memory size cap in bytes. Maps to wasmtime's
    /// `max_memory_size`.
    pub max_memory_bytes: Option<u64>,
}

/// Portable profiling strategy — mirrors wasmtime's
/// `ProfilingStrategy` semantically but stays wasmos-owned. Runtimes
/// that don't support a specific strategy MUST accept it as a
/// build-time no-op (returning silently) rather than failing —
/// operator diagnostics rely on being able to request profiling
/// without knowing exactly which adapter is running.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfilingStrategy {
    /// No profiling. Adapter default; produces no profiler output.
    #[default]
    None,
    /// Collect function-name info in the Linux `perf` "perf map" file
    /// format. Runtimes that use `perf` for CPU profiling read the
    /// map to attribute samples to Wasm function names.
    PerfMap,
    /// Collect profiling info in the Linux `perf` `jitdump` format,
    /// which carries more detail than `PerfMap` (line-level, not just
    /// function-level).
    JitDump,
    /// Emit ittapi hooks for VTune. Consumed by Intel VTune Profiler.
    VTune,
}

/// Compile-time optimisation preference. Adapters map to their native
/// setting; the API defines the intent, not the mechanism.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizationLevel {
    /// No optimisation. Fastest compilation, slowest execution. Good
    /// for CI test-suite runs (matches wasmtime's `OptLevel::None`).
    None,
    /// Balanced. **Adapter default** — this is what you get when you
    /// don't set it explicitly.
    #[default]
    Balanced,
    /// Optimise for execution speed. Matches wasmtime's `OptLevel::Speed`.
    Speed,
    /// Optimise for code size + speed. Matches wasmtime's
    /// `OptLevel::SpeedAndSize`.
    SpeedAndSize,
}

/// Per-invocation execution limits (ADR §19). Applied on top of the
/// runtime's [`RuntimeConfig::default_limits`]; adapters map to their
/// native mechanisms.
///
/// Wasmtime maps these to a mix of `StoreLimits`, epoch interruption,
/// `ResourceLimiter`, and fuel. Other runtimes may use entirely
/// different mechanisms — the API defines the semantic intent, not
/// the implementation.
///
/// **Consumer contract:** every field is `None`-by-default, meaning
/// "no limit". Adapters that don't implement a specific limit
/// (e.g. a runtime without fuel) MUST reject the config with
/// [`crate::CapabilityError`] pointing at the relevant capability id
/// rather than silently ignoring — silent limit-drop is a security
/// footgun.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ExecutionLimits {
    /// Fuel budget (opaque units). Requires the
    /// [`crate::capability::well_known::WASMOS_FUEL`] capability.
    pub fuel: Option<u64>,

    /// Maximum bytes the guest may grow linear memory to. Requires
    /// [`crate::capability::well_known::WASMOS_RESOURCE_LIMITS`].
    /// Corresponds to a `ResourceLimiter::memory_growing` return-
    /// `false` trip on the underlying runtime.
    pub memory_bytes: Option<u64>,

    /// Maximum table elements the guest may grow to. Same capability
    /// as `memory_bytes`. Corresponds to `ResourceLimiter::table_growing`.
    pub table_elements: Option<u32>,

    /// Wall-clock deadline for the compile + link phase — the
    /// engine cranking cranelift, the wit-bindgen linker
    /// resolving imports. Bounded before the guest runs a single
    /// instruction. Requires the same
    /// [`crate::capability::well_known::WASMOS_EPOCH_INTERRUPTION`]
    /// capability as `execution_deadline`; adapters that support
    /// the epoch mechanism SHOULD apply this as a per-compile
    /// deadline on the compilation store (see the wasmtime v48
    /// adapter for the reference implementation).
    ///
    /// Semantic distinction from `execution_deadline`: exceeding
    /// this deadline traps during `compile_component` /
    /// `instantiate` with a runtime error, before the guest
    /// starts running. Operators use it to bound cold-JIT
    /// latency separately from guest execution time — the two
    /// failure modes are different diagnostic stories.
    ///
    /// `None` = no limit. Adapters that don't implement it
    /// treat `Some(_)` as an error via
    /// [`crate::CapabilityError`] rather than silently drop.
    pub compile_deadline: Option<Duration>,

    /// Wall-clock deadline for a single invocation. Requires
    /// [`crate::capability::well_known::WASMOS_EPOCH_INTERRUPTION`].
    /// Wasmtime adapters may implement this via
    /// `set_epoch_deadline` + a per-store yield-decision callback
    /// paired with a background tokio timer that pings
    /// `increment_epoch`.
    pub execution_deadline: Option<Duration>,
}

/// Compile-time options for [`crate::Runtime::compile_component`] /
/// [`crate::Runtime::compile_module`]. Distinct from
/// [`RuntimeConfig`] — those apply to the whole runtime, these apply
/// to a single artefact compilation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CompileOptions {
    /// Optional cache-key hint. If the runtime has a serialised /
    /// precompiled artefact cache and this hint identifies a prior
    /// entry, the adapter MAY use it. `None` means "compile fresh".
    ///
    /// Consumers who want deterministic caching pre-hash the
    /// component bytes plus any adapter-config that affects the
    /// artefact (ADR §22 lists the required cache-key inputs).
    ///
    /// TODO(phase-1b): loaders using
    /// `unsafe { Component::deserialize }` need this to be
    /// stronger — an actual `Cache` handle rather than a hint.
    /// Revisit when a workload asks for the stronger shape.
    pub cache_hint: Option<String>,

    /// Whether to enable component-model async streams/futures for
    /// this specific compilation. Overrides the runtime-level
    /// `async_support` for this artefact only.
    ///
    /// `None` means "inherit runtime default". `Some(true)` forces
    /// on; `Some(false)` forces off.
    pub async_override: Option<bool>,
}

impl CompileOptions {
    /// Set the cache-key hint. Builder-style; returns self. See
    /// [`Self::cache_hint`] for semantics.
    pub fn with_cache_hint(mut self, hint: impl Into<String>) -> Self {
        self.cache_hint = Some(hint.into());
        self
    }

    /// Override the runtime-level async-support flag for this
    /// specific compilation. Builder-style; returns self. See
    /// [`Self::async_override`] for semantics.
    pub fn with_async_override(mut self, enabled: bool) -> Self {
        self.async_override = Some(enabled);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_has_expected_defaults() {
        let c = RuntimeConfig::default();
        assert!(matches!(c.optimization, OptimizationLevel::Balanced));
        assert!(!c.async_support);
        assert!(c.required_capabilities.is_none());
        assert!(c.epoch_tick_period.is_none());
        assert!(!c.allow_host_callback_reentry);
        #[cfg(feature = "legacy-sync-dispatch")]
        {
            #[allow(deprecated)]
            {
                assert!(!c.sync_dispatch);
            }
        }
    }

    #[cfg(feature = "legacy-sync-dispatch")]
    #[test]
    fn with_sync_dispatch_sets_the_field() {
        #[allow(deprecated)]
        {
            let c = RuntimeConfig::default().with_sync_dispatch(true);
            assert!(c.sync_dispatch);
        }
    }

    #[test]
    fn builders_return_a_modified_config() {
        let c = RuntimeConfig::default()
            .with_optimization(OptimizationLevel::Speed)
            .with_async_support(true)
            .with_host_callback_reentry();
        assert!(matches!(c.optimization, OptimizationLevel::Speed));
        assert!(c.async_support);
        assert!(c.allow_host_callback_reentry);
    }

    #[test]
    fn compile_options_builders_set_expected_fields() {
        let opts = CompileOptions::default()
            .with_cache_hint("component-42")
            .with_async_override(true);
        assert_eq!(opts.cache_hint.as_deref(), Some("component-42"));
        assert_eq!(opts.async_override, Some(true));
    }

    #[test]
    fn builders_are_order_independent() {
        // Same fields set via different call orders should yield
        // the same config — mixing builder+struct-literal patterns
        // gives predictable results.
        let a = RuntimeConfig::default()
            .with_optimization(OptimizationLevel::SpeedAndSize)
            .with_async_support(true);
        let b = RuntimeConfig::default()
            .with_async_support(true)
            .with_optimization(OptimizationLevel::SpeedAndSize);
        assert_eq!(
            format!("{a:?}"),
            format!("{b:?}"),
            "builder order should not affect the final config"
        );
    }
}
