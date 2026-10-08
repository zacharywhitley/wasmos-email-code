//! Phase 2.4 — differential oracle smoke test.
//!
//! Runs the conformance suite against the LTS wasmtime adapter
//! twice and asserts the oracle lifts the result to
//! `PassedBounded` (self-diff always agrees).
//!
//! This test proves the oracle wiring — the actual value lands
//! when a second adapter (edge wasmtime, WAMR-CM) is passed as
//! the right-hand side.

use cm_verification::{oracle, VerificationStatus};
use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn self_diff_against_v48_lifts_to_passed_bounded() {
    let left = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 left");
    let right = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("v48 right");
    let status = oracle::run_against(&left, &right).await;
    match status {
        VerificationStatus::PassedBounded { states_explored } => {
            assert!(
                states_explored > 0,
                "conformance suite must have at least one check"
            );
        }
        other => panic!("expected PassedBounded, got {other:?}"),
    }
}
