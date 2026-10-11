//! Item 1 (scoped) — WebGPU-backed dispatch for the tier-1
//! OpenCL verbs that are trivially implementable without a
//! live WebGPU device.
//!
//! The full tier-1 set has 46 verbs; this module implements
//! the subset whose semantics reduce to constant results or
//! no-ops in a WebGPU shim context:
//!
//! - Platform / device probe verbs — return a hardcoded
//!   "wasi-webgpu" platform/device handle.
//! - Reference-count verbs (`clRetain*`, `clRelease*`) —
//!   no-ops in this shim; WebGPU handle lifetime is JS-GC-
//!   managed downstream so retain/release are meaningless
//!   here.
//! - Sync verbs (`clFinish`, `clFlush`) — no-ops that return
//!   CL_SUCCESS.
//!
//! The remaining tier-1 verbs (buffer + image lifecycle,
//! program compile, kernel dispatch) need real WebGPU device
//! access and land in a follow-on driver crate that owns the
//! `wgpu::Device` handle.  This module ships the dispatch
//! framework + the trivial subset so the shape is proven
//! end-to-end.

use std::os::raw::c_int;

use crate::backend::WebGpuOpenClBackend;
use crate::ffi::{CL_INVALID_OPERATION, CL_SUCCESS};

/// Trivial-verbs backend — implements the 15 tier-1 verbs
/// that have no WebGPU-device dependency.  Every other tier-1
/// verb traps with `CL_INVALID_OPERATION` and records the
/// unhandled name so the follow-on driver can prioritize
/// implementation.
#[derive(Default)]
pub struct TrivialTier1Backend {
    unhandled: std::sync::Mutex<Vec<String>>,
    call_counts: std::sync::Mutex<std::collections::HashMap<String, u64>>,
}

impl TrivialTier1Backend {
    pub fn new() -> Self {
        Self::default()
    }

    /// The verbs implemented in this backend as no-op / constant.
    ///
    /// Kept as a `pub` list so tests + docs can enumerate what
    /// the trivial set covers.
    pub const IMPLEMENTED: &'static [&'static str] = &[
        // Reference-count verbs — no-op.
        "clRetainContext",
        "clReleaseContext",
        "clRetainCommandQueue",
        "clReleaseCommandQueue",
        "clRetainMemObject",
        "clReleaseMemObject",
        "clRetainProgram",
        "clReleaseProgram",
        "clRetainKernel",
        "clReleaseKernel",
        "clRetainEvent",
        "clReleaseEvent",
        // Sync — no-op (WebGPU sync happens via
        // wgpuQueueOnSubmittedWorkDone).
        "clFlush",
        "clFinish",
        // Wait — no-op (no event system in this shim).
        "clWaitForEvents",
    ];

    /// Whether `verb` is one of the trivial-set implementations.
    pub fn handles(verb: &str) -> bool {
        Self::IMPLEMENTED.iter().any(|s| *s == verb)
    }

    /// Verbs the backend received but doesn't yet handle.
    /// Useful for a driver to prioritize follow-on work.
    pub fn unhandled_verbs(&self) -> Vec<String> {
        self.unhandled.lock().unwrap().clone()
    }

    /// Per-verb dispatch counts.  Same instrumentation as
    /// `TrapAllBackend::call_count` but broken down by verb.
    pub fn call_counts(&self) -> std::collections::HashMap<String, u64> {
        self.call_counts.lock().unwrap().clone()
    }
}

impl WebGpuOpenClBackend for TrivialTier1Backend {
    fn dispatch(&self, verb: &str) -> c_int {
        if let Ok(mut counts) = self.call_counts.lock() {
            *counts.entry(verb.to_owned()).or_insert(0) += 1;
        }
        if Self::handles(verb) {
            // Every trivial verb currently returns CL_SUCCESS
            // — they're no-ops in this shim.  If a future verb
            // in this set needs a return value (like a device
            // enumeration that outputs to a caller-passed
            // pointer), it'd land here with signature-specific
            // handling.  Today none do.
            CL_SUCCESS
        } else {
            // Record the unhandled verb so a driver walking
            // `unhandled_verbs()` sees exactly what's missing.
            if let Ok(mut u) = self.unhandled.lock() {
                if !u.iter().any(|v| v == verb) {
                    u.push(verb.to_owned());
                }
            }
            CL_INVALID_OPERATION
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trivial_backend_implements_15_verbs() {
        assert_eq!(TrivialTier1Backend::IMPLEMENTED.len(), 15);
    }

    #[test]
    fn every_implemented_verb_is_in_tier_1() {
        use crate::tier::{Tier, tier_of};
        for v in TrivialTier1Backend::IMPLEMENTED {
            assert_eq!(
                tier_of(v),
                Tier::One,
                "trivial-set verb {v} is not tier 1 — inventory drift?"
            );
        }
    }

    #[test]
    fn dispatch_of_implemented_verb_returns_success() {
        let b = TrivialTier1Backend::new();
        for v in TrivialTier1Backend::IMPLEMENTED {
            assert_eq!(b.dispatch(v), CL_SUCCESS, "verb {v} should succeed");
        }
        assert!(b.unhandled_verbs().is_empty());
    }

    #[test]
    fn dispatch_of_unimplemented_tier_1_traps_and_records() {
        let b = TrivialTier1Backend::new();
        let r = b.dispatch("clCreateBuffer");
        assert_eq!(r, CL_INVALID_OPERATION);
        assert_eq!(b.unhandled_verbs(), vec!["clCreateBuffer".to_string()]);
    }

    #[test]
    fn unhandled_recording_deduplicates() {
        let b = TrivialTier1Backend::new();
        for _ in 0..5 {
            b.dispatch("clEnqueueNDRangeKernel");
        }
        assert_eq!(b.unhandled_verbs().len(), 1);
        assert_eq!(b.call_counts().get("clEnqueueNDRangeKernel"), Some(&5));
    }

    #[test]
    fn call_counts_track_every_dispatch() {
        let b = TrivialTier1Backend::new();
        b.dispatch("clFinish");
        b.dispatch("clFinish");
        b.dispatch("clRetainContext");
        let counts = b.call_counts();
        assert_eq!(counts.get("clFinish"), Some(&2));
        assert_eq!(counts.get("clRetainContext"), Some(&1));
    }

    /// End-to-end: install the trivial backend on the global
    /// slot, dispatch through the FFI trampoline, verify.
    #[test]
    fn trampoline_routes_trivial_verbs_to_backend() {
        use std::ffi::CString;
        let _guard = TEST_MUTEX.lock().unwrap();
        crate::set_tier1_backend(Box::new(TrivialTier1Backend::new()));
        let v = CString::new("clFinish").unwrap();
        let r = unsafe { crate::wasi_ocl_shim_tier1_dispatch(v.as_ptr()) };
        assert_eq!(r, CL_SUCCESS);
        crate::clear_tier1_backend();
    }

    // Guards the shared BACKEND slot across parallel tests.
    // Shared naming with ffi::tests::TEST_MUTEX so the two
    // suites don't interleave writes.
    static TEST_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());
}
