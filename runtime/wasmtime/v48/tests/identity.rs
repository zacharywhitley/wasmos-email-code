//! W2 — `Runtime::identity()` smoke tests on the v48 adapter.
//!
//! Verifies that the adapter's overridden `identity()` returns a
//! populated [`RuntimeIdentity`], distinguishes runtimes built from
//! materially different configs, and returns the same fingerprint
//! for two runtimes built from the same config.

use wasmos_runtime_api::config::OptimizationLevel;
use wasmos_runtime_api::{ExecutionLimits, Runtime, RuntimeConfig, RuntimeIdentity};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test]
async fn identity_populates_all_dimensions() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    let identity = runtime.identity();

    assert_eq!(identity.adapter, "wasmos-runtime-wasmtime-v48");
    assert!(
        !identity.adapter_version.is_empty(),
        "adapter version filled"
    );
    assert_eq!(identity.backend_version, "48.0.1");
    assert_ne!(
        identity.config_hash,
        RuntimeIdentity::UNKNOWN_CONFIG_HASH,
        "v48 adapter must always compute a real hash"
    );
    assert!(!identity.has_unknown_config_hash());
}

#[tokio::test]
async fn identity_stable_across_same_config() {
    let a = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    let b = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    assert_eq!(a.identity().config_hash, b.identity().config_hash);
}

#[tokio::test]
async fn identity_differs_when_config_differs() {
    let base = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    let tuned = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_optimization(OptimizationLevel::Speed),
    )
    .unwrap();
    assert_ne!(
        base.identity().config_hash,
        tuned.identity().config_hash,
        "distinct optimization levels must yield distinct fingerprints"
    );
}

#[tokio::test]
async fn identity_differs_when_default_limits_differ() {
    let base = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    let fueled = WasmtimeV48Runtime::new(RuntimeConfig::default().with_default_limits(
        ExecutionLimits {
            fuel: Some(1_000_000),
            ..Default::default()
        },
    ))
    .unwrap();
    assert_ne!(
        base.identity().config_hash,
        fueled.identity().config_hash,
        "distinct default limits must yield distinct fingerprints"
    );
}
