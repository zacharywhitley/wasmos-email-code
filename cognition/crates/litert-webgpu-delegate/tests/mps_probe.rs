//! Perf sequence C probe — verify `mps::probe_raw_device`
//! reaches the underlying `metal::Device` through wgpu's
//! HAL escape hatch.  macOS only, feature-gated.
//!
//! Not a perf test.  This asserts that a future MPS
//! integration has a viable path from the shared wgpu
//! device (post-E.j) to the raw MTLDevice — the load-
//! bearing precondition for routing hot Conv kernels
//! through `MPSCNNConvolution`.

#![cfg(all(target_os = "macos", feature = "mps-probe"))]

use litert_webgpu_delegate::mps::probe_raw_device;
use litert_webgpu_delegate::wgpu_bridge::{
    litert_wgpu_drop_device, litert_wgpu_init,
};

#[test]
fn probe_reaches_raw_metal_device() {
    unsafe {
        let device = litert_wgpu_init();
        if device.is_null() {
            eprintln!("SKIP: no wgpu adapter available on this host");
            return;
        }

        // `&*device` is safe here because litert_wgpu_init
        // returns a Box::into_raw pointer and we haven't
        // dropped it yet.
        let handle = &*device;
        let summary = probe_raw_device(handle);
        assert!(
            summary.is_some(),
            "expected Some(metal-device-summary) — the shared wgpu Device \
             is Metal-backed on macOS; got None"
        );
        let s = summary.unwrap();
        eprintln!("BENCH: mps-probe {s}");
        // Sanity: the summary must mention `metal device:` — a
        // shape check, not a specific-device assertion (Apple
        // Silicon vs Intel Mac produce different names).
        assert!(s.contains("metal device:"), "summary shape: {s}");
        assert!(s.contains("registry_id"), "summary shape: {s}");

        litert_wgpu_drop_device(device);
    }
}
