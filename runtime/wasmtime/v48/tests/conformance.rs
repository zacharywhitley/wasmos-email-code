//! Runs the ADR-0029 §29 conformance suite against this adapter.
//!
//! This is the primary gate for accepting the wasmtime 48 LTS
//! adapter as a valid [`wasmos_runtime_api::Runtime`] implementation.
//! A failure here means either (a) the adapter regressed, or (b) the
//! contract itself changed — in both cases, the CI signal is the
//! same: this test file is the executable specification.
//!
//! When the edge adapter (`wasmos-runtime-wasmtime-edge`) lands at
//! Phase 6, it grows an identical test that also passes this suite
//! — that's the ADR §30 differential-testing gate.

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// The wasmtime 48 LTS adapter satisfies every conformance
/// check for capabilities it declares. Assertion is
/// `failed_count() == 0` — the ADR §29 partial-capability
/// model expects checks that require an undeclared capability
/// to SKIP cleanly rather than fail. As the suite grows with
/// checks for capabilities the LTS adapter hasn't yet lit up
/// (e.g. Phase 6.10 D1's `wasmos:cooperative-preemption`
/// pre-Session-2), those Skipped outcomes are legitimate
/// signals — not failures.
///
/// A sanity assertion below guards against a regression where
/// too many checks skip (would spuriously pass otherwise).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v48_passes_the_conformance_suite() {
    let runtime =
        WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct default LTS runtime");
    let report = run_conformance(&runtime).await;

    // Print the report so a failure surfaces the specific
    // check(s) that regressed, not just a bare assert.
    println!("{report}");

    assert_eq!(
        report.failed_count(),
        0,
        "conformance failures — {} of {} checks failed (skipped: {}):\n{}",
        report.failed_count(),
        report.checks.len(),
        report.skipped_count(),
        report
    );

    // Sanity — skips must remain a small fraction of the suite.
    // If a regression accidentally makes half the suite skip
    // (e.g. a capability declaration got dropped), the
    // failed_count assertion above would spuriously pass. Cap
    // skips at 10% of the suite; the wasmtime adapter should
    // skip almost nothing.
    let skip_ratio = report.skipped_count() as f64 / report.checks.len() as f64;
    assert!(
        skip_ratio < 0.10,
        "too many checks skipped ({}/{} = {:.1}%) — capability declarations may have regressed",
        report.skipped_count(),
        report.checks.len(),
        skip_ratio * 100.0,
    );
}

/// The report structure surfaces the adapter identity — differential
/// testing between LTS + edge needs this to attribute rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v48_conformance_report_carries_adapter_identity() {
    let runtime =
        WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct default LTS runtime");
    let report = run_conformance(&runtime).await;

    assert!(
        report
            .runtime
            .adapter
            .starts_with("wasmos-runtime-wasmtime-v48 ")
    );
    assert_eq!(&*report.runtime.implementation, "wasmtime");
    assert_eq!(&*report.runtime.implementation_version, "48.0.1");
}
