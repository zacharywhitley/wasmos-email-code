//! Runtime + execution + compilation configuration (ADR §19, §20).
//!
//! **Portable-only.** Runtime-specific configuration (wasmtime's
//! `Config::wasm_component_model_async` toggle, `RegallocAlgorithm`,
//! `ProfilingStrategy`, …) must NOT leak into these types. Adapters
//! that need such knobs expose them via a separate adapter-specific
//! API (ADR §17 native escape hatch).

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
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
