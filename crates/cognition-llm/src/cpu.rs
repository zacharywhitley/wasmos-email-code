//! §22 CPU backend — capability detection.
//!
//! Runtime probe of the CPU features backends want to know
//! about before deciding whether to advertise CPU as a device
//! option or what specialized kernels to enable.
//!
//! # What this module owns
//!
//! - [`CpuCapabilities`] — the detected feature set: thread
//!   count, SIMD family, hardware concurrency, host memory
//!   estimate.
//! - [`CpuCapabilities::detect`] — best-effort runtime probe,
//!   fallible fields degrade to `None`.
//!
//! # Cross-target scope
//!
//! Native targets read from `std::thread::available_parallelism`
//! + compile-time CFG. Wasm targets (browser CPU backend) get
//! the reduced detection the spec calls out: SharedArrayBuffer
//! + cross-origin-isolated headers gate multithreading; a
//! browser-hosted probe reports `has_shared_memory = false`
//! when either is missing. The pure-Rust probe here can't tell
//! the browser side — that's a WasmOS-host concern; wire that
//! detection through as a caller-supplied override via
//! [`CpuCapabilities::override_shared_memory`].
//!
//! # Not: a CPU-only engine adapter
//!
//! The spec's §22 talks about CPU as a *backend*. Cognition's
//! current architecture already treats CPU as the default
//! device for every backend (cognition-ggml-adapter with
//! `--features llama-cpp` runs on CPU without metal/vulkan
//! opt-in). §22's "separate componentized CPU adapter" would
//! be a follow-on refactor that moves the CPU code path into
//! its own crate — not required for correctness today. What
//! IS required is telling engines what the CPU can do, which
//! this module handles.

use serde::{Deserialize, Serialize};

/// Runtime-detected CPU capabilities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CpuCapabilities {
    /// Hardware concurrency (physical + logical). Reads from
    /// `std::thread::available_parallelism` on native; `None`
    /// when the platform refuses to report.
    pub hardware_concurrency: Option<usize>,
    /// Threads the backend should actually use. Typically
    /// == hardware_concurrency, but engines may cap for
    /// battery / thermal / QoS reasons.
    pub threads: Option<usize>,
    /// Which SIMD family the compile target advertises.
    pub simd: SimdSupport,
    /// Whether shared memory is available. Meaningful for wasm
    /// (SharedArrayBuffer + cross-origin isolation); on native
    /// always true.
    pub has_shared_memory: bool,
    /// Optional host-memory ceiling in bytes. Backends use this
    /// to pre-check `SessionResourceLimits::max_model_memory` /
    /// `max_kv_memory` before load.
    pub host_memory_bytes: Option<u64>,
}

/// Which SIMD ISA the compile target advertises.
///
/// `Unknown` = we couldn't detect (unrecognized target). The
/// spec's §22 CPU capabilities list mentions SIMD explicitly;
/// backends use this to select vectorized kernels.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SimdSupport {
    /// x86_64: SSE2 baseline. Almost every modern x86_64 has it.
    Sse2,
    /// x86_64: AVX-family. Includes AVX, AVX2, AVX-512 when
    /// compiler feature flags surface them.
    Avx,
    /// aarch64 (Apple Silicon, most modern ARM): NEON.
    Neon,
    /// wasm32 with SIMD proposal enabled.
    WasmSimd128,
    /// wasm32 without SIMD.
    None,
    /// Everything else — target unrecognized.
    Unknown,
}

impl CpuCapabilities {
    /// Best-effort detection. Fields that can't be answered
    /// on this build target default to `None` or
    /// `SimdSupport::Unknown`.
    pub fn detect() -> Self {
        let hardware_concurrency = std::thread::available_parallelism().ok().map(|n| n.get());
        Self {
            hardware_concurrency,
            threads: hardware_concurrency,
            simd: detect_simd(),
            has_shared_memory: detect_has_shared_memory(),
            host_memory_bytes: None,
        }
    }

    /// Override the shared-memory flag. Used by WasmOS hosts
    /// that know whether the browser environment has
    /// cross-origin isolation + SharedArrayBuffer.
    pub fn override_shared_memory(mut self, has_shared: bool) -> Self {
        self.has_shared_memory = has_shared;
        self
    }

    /// Override the host memory ceiling. WasmOS hosts pass in
    /// the sandbox's memory quota; native hosts can wire this
    /// from cgroup / rlimit / ulimit.
    pub fn with_host_memory(mut self, bytes: u64) -> Self {
        self.host_memory_bytes = Some(bytes);
        self
    }

    /// Cap the thread count. Used by engines to respect
    /// battery / QoS policies.
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = Some(threads);
        self
    }
}

impl Default for CpuCapabilities {
    fn default() -> Self {
        Self::detect()
    }
}

fn detect_simd() -> SimdSupport {
    #[cfg(target_arch = "aarch64")]
    {
        return SimdSupport::Neon;
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "avx"))]
    {
        return SimdSupport::Avx;
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        return SimdSupport::Sse2;
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        return SimdSupport::WasmSimd128;
    }
    #[cfg(target_arch = "wasm32")]
    {
        return SimdSupport::None;
    }
    #[allow(unreachable_code)]
    SimdSupport::Unknown
}

fn detect_has_shared_memory() -> bool {
    // Native: always true (threads share address space).
    // Wasm: false at pure-Rust probe level; WasmOS host
    // overrides via `override_shared_memory` when it knows
    // SharedArrayBuffer + COI are wired.
    !cfg!(target_arch = "wasm32")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_returns_some_concurrency_on_native() {
        let caps = CpuCapabilities::detect();
        assert!(
            caps.hardware_concurrency.is_some(),
            "native probe must report concurrency"
        );
    }

    #[test]
    fn threads_default_equals_hardware_concurrency() {
        let caps = CpuCapabilities::detect();
        assert_eq!(caps.threads, caps.hardware_concurrency);
    }

    #[test]
    fn with_threads_caps_the_count() {
        let caps = CpuCapabilities::detect().with_threads(2);
        assert_eq!(caps.threads, Some(2));
    }

    #[test]
    fn with_host_memory_sets_ceiling() {
        let caps = CpuCapabilities::detect().with_host_memory(1024 * 1024 * 1024);
        assert_eq!(caps.host_memory_bytes, Some(1024 * 1024 * 1024));
    }

    #[test]
    fn override_shared_memory_wins() {
        let caps = CpuCapabilities::detect().override_shared_memory(false);
        assert!(!caps.has_shared_memory);
        let caps = CpuCapabilities::detect().override_shared_memory(true);
        assert!(caps.has_shared_memory);
    }

    #[test]
    fn simd_detection_matches_target_arch() {
        let caps = CpuCapabilities::detect();
        // On any real dev machine (aarch64 mac or x86_64
        // linux/windows), we should get something concrete.
        // wasm32 hosts see None / WasmSimd128 depending on
        // build flags — assert something specific on the
        // exact host we know we're compiling on:
        #[cfg(target_arch = "aarch64")]
        assert_eq!(caps.simd, SimdSupport::Neon);
        #[cfg(all(target_arch = "x86_64", target_feature = "avx"))]
        assert_eq!(caps.simd, SimdSupport::Avx);
        // Otherwise: whatever the probe returned is fine, but
        // it must NOT be Unknown on a native build.
        #[cfg(not(target_arch = "wasm32"))]
        assert_ne!(caps.simd, SimdSupport::Unknown);
    }

    #[test]
    fn json_roundtrip_preserves_fields() {
        let caps = CpuCapabilities::detect()
            .with_threads(4)
            .with_host_memory(8 * 1024 * 1024 * 1024);
        let s = serde_json::to_string(&caps).unwrap();
        let back: CpuCapabilities = serde_json::from_str(&s).unwrap();
        assert_eq!(back.threads, Some(4));
        assert_eq!(back.host_memory_bytes, Some(8 * 1024 * 1024 * 1024));
        assert_eq!(back.simd, caps.simd);
    }
}
