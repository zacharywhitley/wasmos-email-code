//! Concrete `cognition_runtime::Engine` adapter for OpenVINO.
//!
//! # Status — scaffold
//!
//! [`OpenVinoEngine::runtime`] returns
//! `RuntimeRequirement::new("cognition:openvino")` so the
//! registry can dispatch by string; [`OpenVinoEngine::load`]
//! returns [`EngineError::runtime_unavailable`] because the
//! OpenVINO runtime is not yet linked into this build.
//!
//! Real inference wiring lands with Phase 1 (see
//! `docs/spec/cognition-openvino.md` §0.3) once OpenVINO
//! 2026.3.1 is installed on a target host.  Phase 1's first
//! open decision is whether to depend on the `openvino` crate
//! (community bindings) or hand-roll the `cognition_ov_*` C ABI
//! shim documented in spec §8.
//!
//! # Phase 0 verdict (2026-09-01)
//!
//! The Phase 0 spike (`docs/spec/OPENVINO-UPSTREAM-SPIKE.md`
//! §5) landed the wasi-sdk feasibility verdict as **No-blocked
//! (hard)**:
//!
//! - OpenVINO 2026.x CPU plugin requires AVX2 (256-bit x86 JIT
//!   via xbyak); wasm32-wasip2 SIMD is 128-bit ~SSE-class, so
//!   the kernels literally will not execute on any Wasm target.
//! - Upstream CMake has zero first-class Wasm support (no
//!   toolchain file, the one Emscripten reference in
//!   `cmake/features.cmake` is negative:
//!   `ov_dependent_option(ENABLE_JS ... "NOT EMSCRIPTEN" OFF)`).
//!
//! Consequence: Phase 2 splits.  Phase 2N (native component
//! boundary) proceeds with Phase 4; Phase 2B (browser
//! componentization) is deferred as a distinct research arc.
//! This crate sits under the native track and does not need to
//! think about the browser path for now.
//!
//! # Wiring
//!
//! ```no_run
//! use cognition_openvino_adapter::OpenVinoEngine;
//! use cognition_runtime::Registry;
//! use cognition_id::RuntimeRequirement;
//! use std::sync::Arc;
//!
//! let mut registry = Registry::new();
//! registry.register(
//!     RuntimeRequirement::new("cognition:openvino"),
//!     Arc::new(OpenVinoEngine::new()),
//! );
//! ```
//!
//! Once Phase 1 wiring lands, `cognition-id` will grow a
//! `RuntimeRequirement::openvino()` helper (parallel to
//! `RuntimeRequirement::ort()` et al.) so registration reads
//! `RuntimeRequirement::openvino()` at call sites.

use cognition_id::{ImplementationMetadata, RuntimeRequirement};
use cognition_runtime::{Engine, EngineError, LoadedModel};

pub mod planner;
pub use planner::{PerfDatabase, PerfSample, PlannerKey};

pub mod device;
pub use device::{descriptors_from_raw_list, DeviceClass, DeviceDescriptor};

pub mod tensor_meta;
pub use tensor_meta::{ModelSignature, TensorRole, TensorSlot};

pub mod model_source;
pub use model_source::{ModelFile, ModelFormat, ModelSource, PairedIrError};

pub mod intent;
pub use intent::ExecutionIntent;

pub mod policy;
pub use policy::{ExecutionPolicy, FallbackChain, FallbackEntry, PolicyRenderError};

pub mod telemetry;
pub use telemetry::{
    EventOutcome, NullTelemetry, RecordingTelemetry, Telemetry, TelemetryEvent,
};

pub mod scoring;
pub use scoring::{pick_lowest_score, CandidateCost, ScoringPolicy};

pub mod limits;
pub use limits::{LimitViolation, MemoryReport, ResourceLimits};

pub mod lifecycle;
pub use lifecycle::{pick_eviction, EvictionInfo, EvictionPolicy, LifecycleState};

pub mod metadata;
pub use metadata::{ComponentMetadata, VersionRecord};

pub mod error;
pub use error::{classify_engine_error, ErrorDetail, InferenceError};

pub mod security;
pub use security::{ArtifactCheck, ArtifactFormat, RejectionReason};

pub mod diagnostics;
pub use diagnostics::{
    explain_selection, render_engine_detail, render_engines_table, render_planner_explain,
    AlternativeRow, EnginesRow, ExplainResult,
};

pub mod selector;
pub use selector::{apply_selector, EngineSelector, SelectionOutcome};

pub mod bench;
pub use bench::{render_bench_table, win_loss_summary, BenchResults};

pub mod request_pool;
pub use request_pool::{PoolReason, RequestPool, RequestPoolConfig, SlotLease};

pub mod build_info;
pub use build_info::{BuildInfo, COMPILE_OPTIONS, EMSCRIPTEN_VERSION, OPENVINO_COMMIT, OPENVINO_VERSION};

pub mod ci;
pub use ci::{render_matrix_plan, CiPhase, CiTarget, CI_MATRIX, CI_PHASES};

#[cfg(feature = "real-runtime")]
pub mod real;

/// `Engine` impl for OpenVINO.
///
/// - Without `--features real-runtime`, every `load` call
///   returns [`EngineError::runtime_unavailable`] — the crate
///   carries no OpenVINO dependency, useful for consumers that
///   want the type surface without pulling in the native
///   runtime.
/// - With `--features real-runtime`, `load` delegates to
///   [`real::real_load`] which drives the upstream OpenVINO C
///   API (`ov_core_create` → `ov_core_read_model_from_memory_buffer`
///   → `ov_core_compile_model`).  The infer path is queued
///   as the next Phase 1 slice.
pub struct OpenVinoEngine {
    runtime: RuntimeRequirement,
    /// Device passed to `ov_core_compile_model`.  Defaults to
    /// `"CPU"`; can be overridden per spec §11 device
    /// abstraction (raw OpenVINO strings — `"GPU"`, `"NPU"`,
    /// `"AUTO"`, `"HETERO:GPU,CPU"` etc.).  Cognition normalizes
    /// the taxonomy above this crate; the engine adapter passes
    /// the OpenVINO-native string straight through.
    device: String,
    /// Phase 4 §14 performance goal. Maps to OpenVINO's
    /// `PERFORMANCE_HINT` property. `None` = leave the OpenVINO
    /// plugin defaults untouched.
    performance_hint: Option<PerformanceHint>,
    /// Phase 4 §15 request-pool hint. Maps to OpenVINO's
    /// `PERFORMANCE_HINT_NUM_REQUESTS` — a hint the plugin uses
    /// when THROUGHPUT mode picks a request pool size.
    hint_num_requests: Option<u32>,
    /// Phase 4 thread controls. Maps to OpenVINO's
    /// `NUM_STREAMS` — how many parallel inference streams the
    /// plugin runs. `None` leaves the plugin default.
    num_streams: Option<u32>,
    /// Phase 4 thread controls. Maps to OpenVINO's
    /// `INFERENCE_NUM_THREADS` — the thread-pool cap per stream.
    /// `None` leaves the plugin default (usually all CPU cores).
    inference_num_threads: Option<u32>,
    /// Phase 4 §21 compilation cache directory. Maps to
    /// OpenVINO's `CACHE_DIR`. When set, the plugin transparently
    /// caches compiled models under this directory keyed by an
    /// internal digest that already includes model + device +
    /// plugin version, so a re-compile of an identical model
    /// hits the cache instead of re-doing the ~273 ms compile.
    ///
    /// The Cognition-native cache-key discipline (§21/§22 —
    /// SHA256 of model_digest + openvino_version + device_arch
    /// + driver + adapter_version) is a separate slice on top —
    /// this one is the plugin-managed cache dir.
    cache_dir: Option<String>,
}

/// Cognition-side performance goal from spec §14. Maps to
/// OpenVINO's `PERFORMANCE_HINT` property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerformanceHint {
    /// Optimize for lowest single-request latency. Maps to
    /// OpenVINO's `LATENCY` mode. This is what a chat / speech
    /// pipeline usually wants — first-token time dominates.
    Latency,
    /// Optimize for maximum throughput at higher batch /
    /// request-pool sizes. Maps to OpenVINO's `THROUGHPUT`.
    /// Bulk-inference use cases (dataset labelling) want this.
    Throughput,
    /// Cumulative throughput mode — combines multiple compiled
    /// models' work. Maps to OpenVINO's `CUMULATIVE_THROUGHPUT`.
    CumulativeThroughput,
}

impl PerformanceHint {
    /// The exact OpenVINO property-value string the plugin
    /// expects. Kept here as a private mapping so callers work
    /// through the Cognition-taxonomy enum.
    #[allow(dead_code)] // consumed under real-runtime
    pub(crate) fn ov_value(self) -> &'static str {
        match self {
            Self::Latency => "LATENCY",
            Self::Throughput => "THROUGHPUT",
            Self::CumulativeThroughput => "CUMULATIVE_THROUGHPUT",
        }
    }
}

/// Meta-device dispatch strings per spec §12 + §13. The
/// adapter passes the rendered string to `ov_core_compile_model`
/// unchanged; the plugin then dispatches / partitions internally.
///
/// - `Auto(devices)` → OpenVINO picks one device dynamically
///   based on model + load pattern. `AUTO` with an empty list
///   lets OpenVINO scan every advertised device; supplying an
///   explicit priority list narrows the pool. Preferred for
///   throughput / convenience execution.
/// - `Hetero(devices)` → the model is PARTITIONED across the
///   listed devices — ops that GPU can execute go to GPU, the
///   rest fall to CPU. Distinct from AUTO in that BOTH devices
///   execute the same request.
/// - `Multi(devices)` → REPLICATES the model on every listed
///   device, running requests round-robin. Distinct from AUTO
///   in that ALL listed devices execute in parallel across
///   different requests.
///
/// See `MetaDevice::to_device_string` for the exact wire
/// format the OpenVINO plugin expects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MetaDevice {
    /// Dynamic device selection at compile time. Empty list =
    /// let AUTO pick from every advertised device.
    Auto(Vec<String>),
    /// Static graph partition across the listed devices in
    /// order of preference. Order matters — first device tries
    /// each op first.
    Hetero(Vec<String>),
    /// Model replication across the listed devices with
    /// round-robin request dispatch.
    Multi(Vec<String>),
}

impl MetaDevice {
    /// Render the meta-device into the exact OpenVINO device
    /// string the plugin expects.
    ///
    /// Examples:
    /// - `Auto(vec![])` → `"AUTO"`
    /// - `Auto(vec!["GPU", "CPU"])` → `"AUTO:GPU,CPU"`
    /// - `Hetero(vec!["GPU", "CPU"])` → `"HETERO:GPU,CPU"`
    /// - `Multi(vec!["GPU", "CPU"])` → `"MULTI:GPU,CPU"`
    pub fn to_device_string(&self) -> String {
        let (prefix, list) = match self {
            Self::Auto(l) => ("AUTO", l),
            Self::Hetero(l) => ("HETERO", l),
            Self::Multi(l) => ("MULTI", l),
        };
        if list.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}:{}", list.join(","))
        }
    }

    /// Convenience `AUTO` with no explicit priority list.
    pub fn auto_any() -> Self {
        Self::Auto(Vec::new())
    }
}

/// Read-only snapshot of an [`OpenVinoEngine`]'s Phase 4
/// production-hardening knobs — see the `with_*` builders on
/// [`OpenVinoEngine`] for the wire-through semantics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HardeningConfig<'a> {
    /// Configured performance goal (§14). `None` = plugin default.
    pub performance_hint: Option<PerformanceHint>,
    /// Configured request-pool hint (§15). `None` = plugin default.
    pub hint_num_requests: Option<u32>,
    /// Configured parallel inference streams. `None` = plugin default.
    pub num_streams: Option<u32>,
    /// Configured thread-pool cap per stream. `None` = plugin default.
    pub inference_num_threads: Option<u32>,
    /// Configured on-disk compilation cache dir (§21). `None` =
    /// no plugin-managed cache; every compile re-does the work.
    pub cache_dir: Option<&'a str>,
}

impl OpenVinoEngine {
    pub fn new() -> Self {
        Self {
            runtime: RuntimeRequirement::new("cognition:openvino"),
            device: "CPU".to_string(),
            performance_hint: None,
            hint_num_requests: None,
            num_streams: None,
            inference_num_threads: None,
            cache_dir: None,
        }
    }

    /// Override the registered runtime string — mainly a test
    /// hook so a fixture can register the engine under a
    /// non-default requirement.  Production callers should use
    /// [`Self::new`].
    pub fn with_runtime(mut self, runtime: RuntimeRequirement) -> Self {
        self.runtime = runtime;
        self
    }

    /// Override the OpenVINO device string used at compile.
    /// See spec §11.  Only honoured under `real-runtime`.
    pub fn with_device(mut self, device: impl Into<String>) -> Self {
        self.device = device.into();
        self
    }

    /// Read the current device string this engine is configured
    /// to compile against. Useful for callers that want to log
    /// what device a load call is about to hit.
    pub fn device(&self) -> &str {
        &self.device
    }

    /// Phase 4 §14 performance goal — maps to OpenVINO's
    /// `PERFORMANCE_HINT` property. Applied to the core BEFORE
    /// compile via `ov_core_set_property`, so the plugin picks
    /// stream + thread defaults consistent with the requested
    /// intent.
    ///
    /// Default is the plugin's own default (LATENCY on CPU).
    /// Cognition callers should pick based on workload shape:
    /// interactive/generation → `Latency`, bulk labelling →
    /// `Throughput`.
    pub fn with_performance_hint(mut self, hint: PerformanceHint) -> Self {
        self.performance_hint = Some(hint);
        self
    }

    /// Phase 4 §15 request-pool hint — maps to OpenVINO's
    /// `PERFORMANCE_HINT_NUM_REQUESTS`. Only meaningful when
    /// `performance_hint = Throughput`; the plugin uses it to
    /// pick a request-pool size that keeps N in flight.
    pub fn with_hint_num_requests(mut self, n: u32) -> Self {
        self.hint_num_requests = Some(n);
        self
    }

    /// Phase 4 thread control — maps to OpenVINO's
    /// `NUM_STREAMS`. Number of parallel inference streams
    /// per compiled model on this device.
    pub fn with_num_streams(mut self, n: u32) -> Self {
        self.num_streams = Some(n);
        self
    }

    /// Phase 4 thread control — maps to OpenVINO's
    /// `INFERENCE_NUM_THREADS`. Thread-pool cap PER stream.
    /// Total CPU thread budget = `num_streams * inference_num_threads`.
    pub fn with_inference_num_threads(mut self, n: u32) -> Self {
        self.inference_num_threads = Some(n);
        self
    }

    /// Phase 4 §21 compilation cache dir — maps to OpenVINO's
    /// `CACHE_DIR`. When set, the plugin transparently caches
    /// compiled models under this directory so re-compiles of
    /// identical models hit the cache instead of re-doing the
    /// ~273 ms compile pass.
    ///
    /// The Cognition-native cache-key discipline (§21/§22 —
    /// SHA256 of model_digest + openvino_version + device_arch
    /// + driver + adapter_version) is a separate slice on top;
    /// the plugin cache is the pragmatic first-cut same-machine
    /// speedup.
    pub fn with_cache_dir(mut self, path: impl Into<String>) -> Self {
        self.cache_dir = Some(path.into());
        self
    }

    /// Snapshot of the currently-configured Phase 4 knobs.
    /// Advisory accessor for tests + logging.
    pub fn hardening_config(&self) -> HardeningConfig<'_> {
        HardeningConfig {
            performance_hint: self.performance_hint,
            hint_num_requests: self.hint_num_requests,
            num_streams: self.num_streams,
            inference_num_threads: self.inference_num_threads,
            cache_dir: self.cache_dir.as_deref(),
        }
    }

    /// Phase 8 §12/§13 meta-device dispatch. Convenience over
    /// [`Self::with_device`] that constructs the correct
    /// `AUTO` / `HETERO:...` / `MULTI:...` string from a typed
    /// [`MetaDevice`] variant.
    ///
    /// Preferred over raw `with_device("HETERO:GPU,CPU")` —
    /// the typed builder makes the caller's intent explicit
    /// and keeps the delimiter discipline consistent.
    pub fn with_meta_device(self, meta: MetaDevice) -> Self {
        self.with_device(meta.to_device_string())
    }

    // ── Phase 5/6 device-class discovery ────────────────

    /// Phase 5 opener — return the concrete GPU devices this
    /// host's plugin registry advertises. Empty list = no GPU
    /// plugin loaded (typical on Apple Silicon; on Linux
    /// without Intel GPU driver installed).
    ///
    /// Multiple GPUs show up as `GPU.0`, `GPU.1`, ... — the
    /// list preserves whatever OpenVINO reports.
    #[cfg(feature = "real-runtime")]
    pub fn gpu_devices(&self) -> Result<Vec<String>, EngineError> {
        let all = self.list_available_devices()?;
        Ok(all
            .into_iter()
            .filter(|d| d == "GPU" || d.starts_with("GPU."))
            .collect())
    }

    #[cfg(not(feature = "real-runtime"))]
    pub fn gpu_devices(&self) -> Result<Vec<String>, EngineError> {
        Err(EngineError::runtime_unavailable(
            "gpu_devices needs `--features real-runtime`",
        ))
    }

    /// Phase 6 opener — return the concrete NPU devices this
    /// host's plugin registry advertises. Empty list = no NPU
    /// (typical everywhere except Intel Core Ultra hardware
    /// with drivers installed).
    #[cfg(feature = "real-runtime")]
    pub fn npu_devices(&self) -> Result<Vec<String>, EngineError> {
        let all = self.list_available_devices()?;
        Ok(all
            .into_iter()
            .filter(|d| d == "NPU" || d.starts_with("NPU."))
            .collect())
    }

    #[cfg(not(feature = "real-runtime"))]
    pub fn npu_devices(&self) -> Result<Vec<String>, EngineError> {
        Err(EngineError::runtime_unavailable(
            "npu_devices needs `--features real-runtime`",
        ))
    }

    /// Phase 5 sanity — quick "is any GPU available?" check.
    #[cfg(feature = "real-runtime")]
    pub fn has_gpu(&self) -> Result<bool, EngineError> {
        self.gpu_devices().map(|v| !v.is_empty())
    }

    #[cfg(not(feature = "real-runtime"))]
    pub fn has_gpu(&self) -> Result<bool, EngineError> {
        Err(EngineError::runtime_unavailable(
            "has_gpu needs `--features real-runtime`",
        ))
    }

    /// Phase 6 sanity — quick "is any NPU available?" check.
    #[cfg(feature = "real-runtime")]
    pub fn has_npu(&self) -> Result<bool, EngineError> {
        self.npu_devices().map(|v| !v.is_empty())
    }

    #[cfg(not(feature = "real-runtime"))]
    pub fn has_npu(&self) -> Result<bool, EngineError> {
        Err(EngineError::runtime_unavailable(
            "has_npu needs `--features real-runtime`",
        ))
    }

    /// Enumerate the OpenVINO devices the host's plugin
    /// registry advertises (`ov_core_get_available_devices`).
    ///
    /// Under `--features real-runtime` this hits the real
    /// OpenVINO Core. Without the feature it returns
    /// `RuntimeUnavailable` — the OpenVINO C API isn't linked.
    ///
    /// Returned strings are the CONCRETE devices any of which
    /// [`Self::with_device`] will accept. Meta-devices
    /// (`AUTO`, `HETERO:GPU,CPU`, `MULTI:GPU,CPU`) are computed
    /// by the plugin from what's advertised here and are NOT
    /// in the returned list — pass them to `with_device`
    /// directly if the concrete devices they name are present.
    ///
    /// Cheap. Does not compile a model; just walks the plugin
    /// registry. Safe to call before every `load` if a caller
    /// wants to pick dynamically.
    #[cfg(feature = "real-runtime")]
    pub fn list_available_devices(&self) -> Result<Vec<String>, EngineError> {
        real::real_list_available_devices()
    }

    #[cfg(not(feature = "real-runtime"))]
    pub fn list_available_devices(&self) -> Result<Vec<String>, EngineError> {
        Err(EngineError::runtime_unavailable(
            "list_available_devices needs `--features real-runtime`; the \
             OpenVINO Core API is not linked in this build.",
        ))
    }
}

impl Default for OpenVinoEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// §22 Cognition-native compilation-cache key.  The plugin's
/// own `CACHE_DIR` fingerprints inputs internally, but a
/// cross-machine cache (build farm, CI, browser OPFS store)
/// needs a stable, portable key we control.  This is that key.
///
/// Definition (see spec §22):
///
///   SHA256(
///     model_digest || openvino_version || device_arch || driver_version || adapter_version
///   )
///
/// - `model_digest`     — the artifact's own content digest (sha256:...).
/// - `openvino_version` — e.g. "2026.3.1".
/// - `device_arch`      — target device family + capability
///   string (e.g. "CPU:avx2+bf16", "GPU:Xe-HPG").  The
///   compiled kernel depends on it, so it must be part of the
///   key.
/// - `driver_version`   — GPU/NPU driver version; irrelevant on
///   pure CPU but still hashed for shape stability (pass "" on CPU-only).
/// - `adapter_version`  — this crate's own version so a
///   post-fix rebuild invalidates stale entries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompileCacheKey {
    /// Hex-encoded lowercase digest (32 bytes → 64 chars).
    pub digest_hex: String,
}

impl CompileCacheKey {
    /// Compute the key from its inputs.  Component strings are
    /// joined with an ASCII `\x1f` (Unit Separator) sentinel so
    /// "a"+"bc" and "ab"+"c" never collide.
    pub fn compute(
        model_digest: &str,
        openvino_version: &str,
        device_arch: &str,
        driver_version: &str,
        adapter_version: &str,
    ) -> Self {
        use sha2::{Digest, Sha256};
        let sep = b"\x1f";
        let mut h = Sha256::new();
        h.update(model_digest.as_bytes());
        h.update(sep);
        h.update(openvino_version.as_bytes());
        h.update(sep);
        h.update(device_arch.as_bytes());
        h.update(sep);
        h.update(driver_version.as_bytes());
        h.update(sep);
        h.update(adapter_version.as_bytes());
        let bytes = h.finalize();
        let mut out = String::with_capacity(64);
        for b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        Self { digest_hex: out }
    }

    /// Render as `sha256:<hex>` — matches the ResourceId digest
    /// format the rest of the workspace uses.
    pub fn as_qualified(&self) -> String {
        format!("sha256:{}", self.digest_hex)
    }
}

/// §19 Dynamic-shape descriptor — one axis of an input tensor.
/// A model that declares `[N, 3, 224, 224]` where `N` is
/// dynamic surfaces as `[Dyn { min: Some(1), max: None }, Fix(3), Fix(224), Fix(224)]`.
///
/// The OpenVINO C API takes ranges on `ov_partial_shape_create`
/// with `min`/`max` bounds; this type is the Cognition-side
/// mirror so callers can specify dimensions without pulling
/// the openvino crate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Dim {
    /// Exact dimension size.
    Fix(u64),
    /// Dynamic dimension with optional lower + upper bounds.
    /// `min == None` means "no lower bound"; `max == None`
    /// means "no upper bound".  Both `None` = completely free.
    Dyn { min: Option<u64>, max: Option<u64> },
}

impl Dim {
    /// True when the dimension is a static, single value.
    pub fn is_static(&self) -> bool {
        matches!(self, Dim::Fix(_))
    }
}

/// Full shape of an input — an ordered list of dimensions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DynamicShape(pub Vec<Dim>);

impl DynamicShape {
    /// Every dim is static → the shape is fully static.
    pub fn is_static(&self) -> bool {
        self.0.iter().all(|d| d.is_static())
    }

    /// Render as the OpenVINO string format
    /// (`[1..8,3,224,224]` for `[Dyn{1,8}, Fix(3), Fix(224), Fix(224)]`).
    /// Used for logging + plugin diagnostics only; the C API
    /// takes structured shapes directly.
    pub fn to_openvino_string(&self) -> String {
        let mut s = String::from("[");
        for (i, d) in self.0.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            match d {
                Dim::Fix(n) => s.push_str(&n.to_string()),
                Dim::Dyn { min, max } => match (min, max) {
                    (None, None) => s.push('?'),
                    (Some(lo), None) => s.push_str(&format!("{lo}..?")),
                    (None, Some(hi)) => s.push_str(&format!("?..{hi}")),
                    (Some(lo), Some(hi)) => s.push_str(&format!("{lo}..{hi}")),
                },
            }
        }
        s.push(']');
        s
    }
}

/// §27 Device properties — the plugin's per-device metadata
/// (name, full-name, capabilities).  Populated from
/// `ov_core_get_property(...)` under `real-runtime`; the
/// pure-Rust struct is here so callers can construct + test
/// against the shape without the plugin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceProperties {
    /// The OpenVINO device string (`"CPU"`, `"GPU.0"`, `"NPU"`).
    pub name: String,
    /// The plugin's `FULL_DEVICE_NAME` string (e.g.
    /// `"Intel(R) Core(TM) Ultra 7 155H"` for CPU).  `None` when
    /// the plugin doesn't expose it.
    pub full_name: Option<String>,
    /// Capabilities the plugin advertises (`OPTIMIZATION_CAPABILITIES`
    /// — e.g. `["FP32", "FP16", "INT8", "EXPORT_IMPORT"]`).
    pub capabilities: Vec<String>,
}

impl DeviceProperties {
    /// Convenience: does the plugin advertise a specific
    /// capability?
    pub fn has_capability(&self, cap: &str) -> bool {
        self.capabilities.iter().any(|c| c == cap)
    }
}

impl Engine for OpenVinoEngine {
    fn runtime(&self) -> RuntimeRequirement {
        self.runtime.clone()
    }

    #[cfg(feature = "real-runtime")]
    fn load(
        &self,
        artifact: &[u8],
        implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        real::real_load(
            &self.runtime,
            artifact,
            implementation,
            &self.device,
            &self.hardening_config(),
        )
    }

    #[cfg(not(feature = "real-runtime"))]
    fn load(
        &self,
        _artifact: &[u8],
        _implementation: &ImplementationMetadata,
    ) -> Result<Box<dyn LoadedModel>, EngineError> {
        Err(EngineError::runtime_unavailable(
            "OpenVINO runtime not linked in this build — rebuild with \
             `--features real-runtime` and OpenVINO installed on the host \
             (see docs/spec/OPENVINO-UPSTREAM-SPIKE.md §2).",
        ))
    }
}

#[cfg(test)]
mod tests {
    //! Trait-object-safety checks + scaffold-behavior tests.
    //! If either object-safety helper fails to compile, the
    //! `Engine` / `LoadedModel` traits grew a non-object-safe
    //! method upstream and the sibling adapters break too.

    use super::*;
    use cognition_id::{Digest, ResourceId, ResourceKind, Revision};
    use std::sync::Arc;

    fn _obj_safe_engine(_: Arc<dyn Engine>) {}
    fn _obj_safe_loaded(_: Box<dyn LoadedModel>) {}

    fn sample_impl(runtime: RuntimeRequirement) -> ImplementationMetadata {
        // Same pattern as the sibling ort-adapter tests — build
        // a minimal metadata record so `load()` can be called.
        let impl_digest = Digest::sha256_of(format!("impl-for-{}", runtime).as_bytes());
        let model_digest = Digest::sha256_of(b"scaffold-openvino-model");
        let impl_id = ResourceId::new(
            ResourceKind::Implementation,
            "tegmentum",
            "openvino-scaffold",
            Some(Revision::Digest(impl_digest)),
        )
        .unwrap();
        let model_id = ResourceId::new(
            ResourceKind::Model,
            "tegmentum",
            "openvino-scaffold-model",
            Some(Revision::Digest(model_digest)),
        )
        .unwrap();
        ImplementationMetadata::new(impl_id, model_id, runtime)
    }

    #[test]
    fn compile_cache_key_is_stable_and_hex() {
        let k1 = CompileCacheKey::compute(
            "sha256:abcd",
            "2026.3.1",
            "CPU:avx2",
            "",
            "0.1.0",
        );
        // 64 hex chars → 32 bytes.
        assert_eq!(k1.digest_hex.len(), 64);
        assert!(k1.digest_hex.chars().all(|c| c.is_ascii_hexdigit()));
        // Same inputs → same key.
        let k2 = CompileCacheKey::compute(
            "sha256:abcd",
            "2026.3.1",
            "CPU:avx2",
            "",
            "0.1.0",
        );
        assert_eq!(k1, k2);
    }

    #[test]
    fn compile_cache_key_distinct_when_component_differs() {
        let a = CompileCacheKey::compute("m", "2026.3.1", "CPU", "", "0.1.0");
        let b = CompileCacheKey::compute("m", "2026.3.2", "CPU", "", "0.1.0");
        assert_ne!(a, b, "version bump must invalidate the key");
        let c = CompileCacheKey::compute("m", "2026.3.1", "GPU", "", "0.1.0");
        assert_ne!(a, c, "device change must invalidate the key");
        let d = CompileCacheKey::compute("m2", "2026.3.1", "CPU", "", "0.1.0");
        assert_ne!(a, d, "model digest change must invalidate the key");
    }

    #[test]
    fn compile_cache_key_no_boundary_collision() {
        // Without the unit-separator sentinel, ("a", "bc") and
        // ("ab", "c") would produce the same hash.  Prove they don't.
        let a = CompileCacheKey::compute("a", "bc", "CPU", "", "0.1.0");
        let b = CompileCacheKey::compute("ab", "c", "CPU", "", "0.1.0");
        assert_ne!(a, b, "unit-separator must prevent boundary collision");
    }

    #[test]
    fn compile_cache_key_qualified_form_is_sha256_hex() {
        let k = CompileCacheKey::compute("m", "v", "d", "", "0.1.0");
        let q = k.as_qualified();
        assert!(q.starts_with("sha256:"));
        assert_eq!(q.len(), 7 + 64);
    }

    #[test]
    fn dynamic_shape_static_check() {
        let all_fix = DynamicShape(vec![Dim::Fix(1), Dim::Fix(3), Dim::Fix(224), Dim::Fix(224)]);
        assert!(all_fix.is_static());
        let with_dyn = DynamicShape(vec![
            Dim::Dyn { min: Some(1), max: Some(8) },
            Dim::Fix(3),
        ]);
        assert!(!with_dyn.is_static());
    }

    #[test]
    fn dynamic_shape_string_renders_expected_shape() {
        let s = DynamicShape(vec![
            Dim::Dyn { min: Some(1), max: Some(8) },
            Dim::Fix(3),
            Dim::Fix(224),
            Dim::Dyn { min: None, max: None },
        ]);
        assert_eq!(s.to_openvino_string(), "[1..8,3,224,?]");
    }

    #[test]
    fn device_properties_has_capability() {
        let dp = DeviceProperties {
            name: "CPU".into(),
            full_name: Some("Test CPU".into()),
            capabilities: vec!["FP32".into(), "BF16".into()],
        };
        assert!(dp.has_capability("BF16"));
        assert!(!dp.has_capability("FP8"));
    }

    #[test]
    fn default_runtime_is_cognition_openvino() {
        let e = OpenVinoEngine::new();
        assert_eq!(e.runtime().as_str(), "cognition:openvino");
    }

    #[test]
    fn with_runtime_overrides_the_key() {
        let custom = RuntimeRequirement::new("cognition:openvino-test");
        let e = OpenVinoEngine::new().with_runtime(custom.clone());
        assert_eq!(e.runtime(), custom);
    }

    /// Stub-behaviour test: only runs when the crate is built
    /// WITHOUT `real-runtime`.  Under `real-runtime`, `load`
    /// exercises the real C API and would return a
    /// [`EngineError::LoadFailed`] on an empty artifact
    /// (parsed as an invalid ONNX model), not
    /// `RuntimeUnavailable`.  The real path has its own
    /// integration coverage in `tests/`.
    #[cfg(not(feature = "real-runtime"))]
    #[test]
    fn load_returns_runtime_unavailable_stub() {
        // Use `match` rather than `.expect_err()` — LoadedModel
        // is not Debug-bound, matching the sibling adapters'
        // idiom (see cognition-runtime::registry tests).
        let e = OpenVinoEngine::new();
        let meta = sample_impl(e.runtime());
        match e.load(&[], &meta) {
            Ok(_) => panic!("stub must not succeed"),
            Err(EngineError::RuntimeUnavailable(_)) => { /* ok */ }
            Err(other) => panic!("expected RuntimeUnavailable, got {other:?}"),
        }
    }

    /// Under `real-runtime`, an empty artifact must be rejected
    /// by the ONNX parser as `LoadFailed`, not silently
    /// succeed.  Exercises the load pipeline (core creation +
    /// read_model) end-to-end without needing a real model
    /// fixture.
    #[cfg(feature = "real-runtime")]
    #[test]
    fn load_rejects_empty_artifact_under_real_runtime() {
        let e = OpenVinoEngine::new();
        let meta = sample_impl(e.runtime());
        match e.load(&[], &meta) {
            Ok(_) => panic!("empty artifact must not parse as a model"),
            Err(EngineError::LoadFailed(_)) => { /* ok */ }
            Err(other) => panic!("expected LoadFailed, got {other:?}"),
        }
    }
}
