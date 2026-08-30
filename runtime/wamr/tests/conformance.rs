//! Runs the ADR-0029 §29 conformance suite against the WAMR
//! adapter — SDK-on variant only.
//!
//! Mirrors `runtime/wasmtime/v48/tests/conformance.rs` and
//! `runtime/wasmtime/edge/tests/conformance.rs`. Unlike those two,
//! WAMR is a partial-capability adapter (Path A of the Phase 6.11
//! recon — no component-model, no wasi:p2, no
//! shared-memory-imports), so the assertion is `failed_count() ==
//! 0` rather than `all_passed()` (which would additionally require
//! zero skipped, and WAMR legitimately skips the CM + wasi:p2 +
//! shared-memory-imports checks per the ADR §13 capability-
//! negotiation contract).
//!
//! Gated behind the crate's `wamr-sdk` feature — feature-off
//! consumers get the skeleton (`WamrRuntime::new()` returns a
//! stub that only satisfies the `wasmos:async` capability), and
//! the conformance suite doesn't apply to a stub. When
//! `--features wamr-sdk` is passed, this test compiles + runs
//! and asserts the real WAMR adapter behaviour.

#![cfg(feature = "wamr-sdk")]

use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_wamr::WamrRuntime;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wamr_passes_the_conformance_suite_on_its_intersection() {
    let runtime = WamrRuntime::try_new().expect("construct WAMR runtime");
    let report = run_conformance(&runtime).await;
    println!("{report}");

    // FAILURES are always bugs. SKIPS are expected — the WAMR
    // adapter declares only a subset of capabilities and every
    // check that requires an undeclared capability skips
    // cleanly per the ADR §13 capability-negotiation contract.
    assert_eq!(
        report.failed_count(),
        0,
        "WAMR conformance suite has {} failure(s) (skipped: {}):\n{}",
        report.failed_count(),
        report.skipped_count(),
        report,
    );

    // Sanity: at least a handful of checks must have actually
    // passed on WAMR. If EVERY check skipped, WAMR's capability
    // set is empty and the test would spuriously pass. This
    // catches a regression where a capability declaration got
    // accidentally removed.
    assert!(
        report.passed_count() >= 5,
        "WAMR passed only {} checks — capability declaration may have regressed",
        report.passed_count(),
    );
}
