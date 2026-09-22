//! W5 — `RuntimeConfig::consume_fuel` smoke tests on the v48 adapter.
//!
//! Verifies:
//! - Default is `true` (backward-compatible with pre-W5 callers).
//! - Flipping to `false` participates in `Runtime::identity`'s
//!   `config_hash` (a trusted-tier engine and a fueled engine seal
//!   distinct artefacts).
//! - Both flipped and default runtimes construct cleanly.
//!
//! End-to-end verification that a `false` runtime rejects
//! `ExecutionLimits.fuel = Some(_)` with a CapabilityError lives
//! in the conformance suite — this file is a compile/construct-level
//! sanity check.

use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test]
async fn consume_fuel_defaults_to_true() {
    let cfg = RuntimeConfig::default();
    assert!(cfg.consume_fuel, "default must preserve pre-W5 behaviour");
}

#[tokio::test]
async fn fueled_runtime_constructs() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).unwrap();
    let _ = runtime.metadata();
}

#[tokio::test]
async fn trusted_tier_runtime_constructs() {
    let runtime = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_consume_fuel(false),
    )
    .unwrap();
    let _ = runtime.metadata();
}

#[tokio::test]
async fn consume_fuel_flip_changes_identity() {
    let fueled = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .unwrap()
        .identity()
        .config_hash;
    let trusted = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_consume_fuel(false),
    )
    .unwrap()
    .identity()
    .config_hash;
    assert_ne!(
        fueled, trusted,
        "flipping consume_fuel must produce a distinct identity — a \
         trusted-tier engine's codegen differs materially from a fueled \
         one and cached artefacts MUST NOT cross that line"
    );
}
