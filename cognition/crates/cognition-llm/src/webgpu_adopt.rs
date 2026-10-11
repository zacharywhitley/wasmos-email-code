//! §30 WebGPU host boundary — ggml consumption of the
//! `browser:webgpu@0.9.0` adopt lane.
//!
//! The adopt lane itself already lives in `web/src/adopt/…`;
//! this module ships the Rust-side capability shape a
//! ggml-webgpu backend advertises + probes so the planner
//! (§29 / §38) can score it uniformly with the CPU + other
//! device families.
//!
//! # Wire shape
//!
//! Under `--features webgpu`, `ggml-webgpu` calls
//! `probe_webgpu()` at engine boot; the result populates a
//! [`WebgpuCapabilities`] that the engine's `inspect()`
//! surfaces to the planner. The planner reads
//! [`WebgpuCapabilities::preferred_workgroup_size`] and
//! [`fp16_supported`] when scoring — the model's declared
//! kernel needs decide whether the adopt lane is a fit.
//!
//! No JS or C bindings live here — the probe function is a
//! pure Rust struct + trait a caller wires against the actual
//! `browser:webgpu` bindgen bindings (or a mock, for tests).

use serde::{Deserialize, Serialize};

/// Snapshot of the browser's WebGPU adapter capabilities.
///
/// Populated from `navigator.gpu.requestAdapter().features` +
/// `.limits` on the browser side; the fields are the ones
/// ggml-webgpu's kernels care about + the planner scores.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WebgpuCapabilities {
    /// Adapter name/vendor string (`"Apple M2"`, `"Intel Iris"`).
    /// `None` = adapter didn't expose one.
    pub adapter_name: Option<String>,
    /// Adapter type — `"discrete-gpu"`, `"integrated-gpu"`,
    /// `"cpu"`, `"unknown"`.
    pub adapter_type: String,
    /// True if the adapter reports the `"shader-f16"` feature.
    /// Required for ggml's fp16 tensors on WebGPU.
    pub fp16_supported: bool,
    /// True if the adapter reports `"timestamp-query"`.
    /// Enables per-kernel profiling in bench mode.
    pub timestamp_query_supported: bool,
    /// Preferred workgroup size (2D tile). Populated from the
    /// adapter's `.limits.maxComputeWorkgroupSizeX` clamped to
    /// what ggml kernels support. `(64, 1)` is the ggml
    /// default; other targets may pick `(128, 1)` or `(64, 4)`.
    pub preferred_workgroup_size: (u32, u32),
    /// Max storage-buffer binding size (bytes). Model weight
    /// tensors bigger than this need chunked binding.
    pub max_storage_buffer_binding_size: u64,
    /// Max compute-workgroup-invocations. Limits kernel
    /// dispatch shape.
    pub max_compute_invocations_per_workgroup: u32,
}

impl WebgpuCapabilities {
    /// True if this adapter can run ggml's fp16 path at full
    /// speed. False = ggml must fall back to fp32.
    pub fn is_fp16_fast(&self) -> bool {
        self.fp16_supported
    }

    /// True if the adapter looks like a discrete GPU. Planner
    /// biases toward these when the intent is Throughput.
    pub fn is_discrete_gpu(&self) -> bool {
        self.adapter_type == "discrete-gpu"
    }

    /// True if the adapter looks like an integrated GPU. Planner
    /// prefers these for laptop/battery workloads.
    pub fn is_integrated_gpu(&self) -> bool {
        self.adapter_type == "integrated-gpu"
    }

    /// Rough "watts of headroom" score in [0.0, 1.0] the
    /// planner rolls into device scoring.  Discrete = 1.0,
    /// integrated = 0.6, cpu = 0.2, unknown = 0.4.
    pub fn headroom_score(&self) -> f64 {
        match self.adapter_type.as_str() {
            "discrete-gpu" => 1.0,
            "integrated-gpu" => 0.6,
            "cpu" => 0.2,
            _ => 0.4,
        }
    }
}

/// A caller-supplied probe that reports the browser's live
/// adapter. Real usage wraps `browser:webgpu@0.9.0` bindgen;
/// tests use a struct that returns a stub.
pub trait WebgpuProbe {
    fn probe(&self) -> WebgpuCapabilities;
}

/// Compile-time "no WebGPU" probe — returns an empty adapter.
/// Used when the crate is compiled without the `webgpu` cfg.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullWebgpuProbe;

impl WebgpuProbe for NullWebgpuProbe {
    fn probe(&self) -> WebgpuCapabilities {
        WebgpuCapabilities {
            adapter_type: "unknown".to_string(),
            ..Default::default()
        }
    }
}

/// Test double — hands back the caps a test constructed.
#[derive(Clone, Debug)]
pub struct FixedWebgpuProbe(pub WebgpuCapabilities);

impl WebgpuProbe for FixedWebgpuProbe {
    fn probe(&self) -> WebgpuCapabilities {
        self.0.clone()
    }
}

/// The ggml-webgpu backend's `supports(model)` decision.
///
/// A model advertises what its kernels need
/// (fp16 tensors → `needs_fp16`, big weight tensors →
/// `needs_binding_size`); this function reports whether the
/// adapter can honour those needs.
///
/// The two structs are pure Rust — no bindgen dep here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelKernelNeeds {
    pub needs_fp16: bool,
    pub needs_timestamp_query: bool,
    pub needs_binding_size: u64,
}

/// Verdict of a `supports(model, caps)` call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebgpuSupport {
    /// Adapter can run the model.
    Supported,
    /// Adapter can run but with a downgrade the caller should
    /// see (e.g. fp32 fallback on an fp16 model). String
    /// carries the downgrade description.
    Downgraded(String),
    /// Adapter can NOT run the model. String is the reason.
    Unsupported(String),
}

/// Decide whether the given caps can run the given model needs.
pub fn supports_model(
    caps: &WebgpuCapabilities,
    needs: &ModelKernelNeeds,
) -> WebgpuSupport {
    if needs.needs_binding_size > caps.max_storage_buffer_binding_size
        && caps.max_storage_buffer_binding_size > 0
    {
        return WebgpuSupport::Unsupported(format!(
            "model needs {}-byte binding; adapter caps at {}",
            needs.needs_binding_size, caps.max_storage_buffer_binding_size
        ));
    }
    if needs.needs_fp16 && !caps.fp16_supported {
        return WebgpuSupport::Downgraded(
            "no shader-f16; running fp32 (slower + more memory)".into(),
        );
    }
    if needs.needs_timestamp_query && !caps.timestamp_query_supported {
        return WebgpuSupport::Downgraded(
            "no timestamp-query; per-kernel bench off".into(),
        );
    }
    WebgpuSupport::Supported
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop_caps() -> WebgpuCapabilities {
        WebgpuCapabilities {
            adapter_name: Some("AMD Radeon 7900".into()),
            adapter_type: "discrete-gpu".into(),
            fp16_supported: true,
            timestamp_query_supported: true,
            preferred_workgroup_size: (128, 1),
            max_storage_buffer_binding_size: 4 * 1024 * 1024 * 1024,
            max_compute_invocations_per_workgroup: 1024,
        }
    }

    fn laptop_caps() -> WebgpuCapabilities {
        WebgpuCapabilities {
            adapter_name: Some("Apple M2".into()),
            adapter_type: "integrated-gpu".into(),
            fp16_supported: true,
            timestamp_query_supported: false,
            preferred_workgroup_size: (64, 1),
            max_storage_buffer_binding_size: 2 * 1024 * 1024 * 1024,
            max_compute_invocations_per_workgroup: 1024,
        }
    }

    #[test]
    fn probe_null_returns_unknown_adapter() {
        let caps = NullWebgpuProbe.probe();
        assert_eq!(caps.adapter_type, "unknown");
        assert!(!caps.fp16_supported);
        assert_eq!(caps.headroom_score(), 0.4);
    }

    #[test]
    fn discrete_beats_integrated_headroom() {
        assert!(desktop_caps().headroom_score() > laptop_caps().headroom_score());
    }

    #[test]
    fn is_fp16_fast_reflects_flag() {
        assert!(desktop_caps().is_fp16_fast());
        assert!(!NullWebgpuProbe.probe().is_fp16_fast());
    }

    #[test]
    fn supports_returns_supported_on_compatible() {
        let caps = desktop_caps();
        let needs = ModelKernelNeeds {
            needs_fp16: true,
            needs_timestamp_query: false,
            needs_binding_size: 1_500_000_000,
        };
        assert_eq!(supports_model(&caps, &needs), WebgpuSupport::Supported);
    }

    #[test]
    fn supports_downgrades_when_no_fp16() {
        let mut caps = laptop_caps();
        caps.fp16_supported = false;
        let needs = ModelKernelNeeds {
            needs_fp16: true,
            needs_timestamp_query: false,
            needs_binding_size: 100_000_000,
        };
        assert!(matches!(supports_model(&caps, &needs), WebgpuSupport::Downgraded(_)));
    }

    #[test]
    fn supports_unsupported_when_binding_too_small() {
        let caps = laptop_caps();
        let needs = ModelKernelNeeds {
            needs_fp16: false,
            needs_timestamp_query: false,
            needs_binding_size: 3_000_000_000, // > 2 GiB laptop cap
        };
        assert!(matches!(
            supports_model(&caps, &needs),
            WebgpuSupport::Unsupported(_)
        ));
    }

    #[test]
    fn fixed_probe_returns_caps() {
        let p = FixedWebgpuProbe(desktop_caps());
        assert_eq!(p.probe().adapter_type, "discrete-gpu");
    }

    #[test]
    fn caps_serde_roundtrip() {
        let caps = laptop_caps();
        let s = serde_json::to_string(&caps).unwrap();
        let back: WebgpuCapabilities = serde_json::from_str(&s).unwrap();
        assert_eq!(back, caps);
    }
}
