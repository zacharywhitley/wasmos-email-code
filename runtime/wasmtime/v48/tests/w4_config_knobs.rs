//! W4 — smoke tests for the newly-portable WASM proposal toggles on
//! `RuntimeConfig` and the adapter-native `WasmtimeV48Tuning` knobs.
//!
//! Each toggle/knob is verified to participate in
//! `Runtime::identity()`'s `config_hash` — the load-bearing property
//! HMAC-seal consumers rely on to reject stale artefacts across a
//! config change.

use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::{WasmtimeV48Runtime, WasmtimeV48Tuning};

fn baseline_hash() -> [u8; 32] {
    WasmtimeV48Runtime::new(RuntimeConfig::default())
        .unwrap()
        .identity()
        .config_hash
}

#[tokio::test]
async fn wasm_exceptions_flip_changes_identity() {
    let base = baseline_hash();
    let with_eh = WasmtimeV48Runtime::new(RuntimeConfig::default().with_wasm_exceptions(true))
        .unwrap()
        .identity()
        .config_hash;
    assert_ne!(base, with_eh);
}

#[tokio::test]
async fn wasm_memory64_flip_changes_identity() {
    let base = baseline_hash();
    let with_m64 = WasmtimeV48Runtime::new(RuntimeConfig::default().with_wasm_memory64(true))
        .unwrap()
        .identity()
        .config_hash;
    assert_ne!(base, with_m64);
}

#[tokio::test]
async fn wasm_multi_memory_flip_changes_identity() {
    let base = baseline_hash();
    let with_mm = WasmtimeV48Runtime::new(RuntimeConfig::default().with_wasm_multi_memory(true))
        .unwrap()
        .identity()
        .config_hash;
    assert_ne!(base, with_mm);
}

#[tokio::test]
async fn tuning_participates_in_identity() {
    let base = baseline_hash();
    let tuned = WasmtimeV48Runtime::new_with_tuning(
        RuntimeConfig::default(),
        WasmtimeV48Tuning::default()
            .with_memory_reservation(4 * 1024 * 1024 * 1024)
            .with_memory_guard_size(2 * 1024 * 1024 * 1024)
            .with_cranelift_nan_canonicalization(false),
    )
    .unwrap()
    .identity()
    .config_hash;
    assert_ne!(base, tuned);
}

#[tokio::test]
async fn tuning_defaults_match_new_without_tuning() {
    let via_new = baseline_hash();
    let via_new_with_default_tuning =
        WasmtimeV48Runtime::new_with_tuning(RuntimeConfig::default(), WasmtimeV48Tuning::default())
            .unwrap()
            .identity()
            .config_hash;
    assert_eq!(
        via_new, via_new_with_default_tuning,
        "new(config) and new_with_tuning(config, default) must yield the same identity"
    );
}

#[tokio::test]
async fn tuning_knobs_differentiate_by_field() {
    let a = WasmtimeV48Runtime::new_with_tuning(
        RuntimeConfig::default(),
        WasmtimeV48Tuning::default().with_memory_reservation(1024),
    )
    .unwrap()
    .identity()
    .config_hash;
    let b = WasmtimeV48Runtime::new_with_tuning(
        RuntimeConfig::default(),
        WasmtimeV48Tuning::default().with_memory_reservation(2048),
    )
    .unwrap()
    .identity()
    .config_hash;
    assert_ne!(a, b);
}

#[tokio::test]
async fn sqlink_shaped_config_constructs_cleanly() {
    // Sanity: the union of every knob sqlink flips at
    // host/src/lib.rs:5217-5320 (Q1 audit) must produce a working
    // runtime. This is the load-bearing shape for the S1 migration.
    let runtime = WasmtimeV48Runtime::new_with_tuning(
        RuntimeConfig::default()
            .with_optimization(wasmos_runtime_api::config::OptimizationLevel::Speed)
            .with_wasm_exceptions(true)
            .with_wasm_memory64(true)
            .with_wasm_multi_memory(true),
        WasmtimeV48Tuning::default()
            .with_memory_reservation(4 * 1024 * 1024 * 1024)
            .with_memory_guard_size(2 * 1024 * 1024 * 1024)
            .with_cranelift_nan_canonicalization(false),
    )
    .unwrap();
    let identity = runtime.identity();
    assert!(!identity.has_unknown_config_hash());
}
