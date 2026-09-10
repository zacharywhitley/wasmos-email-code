//! Runs the ADR-0029 §29 conformance suite against the edge adapter.
//!
//! Sibling of `runtime/wasmtime/v48/tests/conformance.rs` — both
//! adapters pass the same suite. Passing this test is the ADR §29
//! primary gate for accepting the edge adapter as a valid
//! [`wasmos_runtime_api::Runtime`] implementation, AND is one half
//! of the ADR §30 differential-testing gate (the other half is the
//! LTS adapter's version).

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

/// The wasmtime edge adapter satisfies every conformance check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_passes_the_conformance_suite() {
    let runtime =
        WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("construct default edge runtime");
    let report = run_conformance(&runtime).await;

    // Print the report so a failure surfaces the specific
    // check(s) that regressed, not just a bare assert.
    println!("{report}");

    // Same assertion shape as `v48_passes_the_conformance_suite`
    // — see that file for the rationale (failed_count == 0
    // per the ADR §29 partial-capability model + a skip-ratio
    // sanity to catch regressions in capability declarations).
    assert_eq!(
        report.failed_count(),
        0,
        "conformance failures — {} of {} checks failed (skipped: {}):\n{}",
        report.failed_count(),
        report.checks.len(),
        report.skipped_count(),
        report
    );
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
async fn edge_conformance_report_carries_adapter_identity() {
    let runtime =
        WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("construct default edge runtime");
    let report = run_conformance(&runtime).await;

    assert!(
        report
            .runtime
            .adapter
            .starts_with("wasmos-runtime-wasmtime-edge ")
    );
    assert_eq!(&*report.runtime.implementation, "wasmtime");
    assert_eq!(&*report.runtime.implementation_version, "48.0.1");
    assert_eq!(
        report.runtime.channel,
        wasmos_runtime_api::RuntimeChannel::Edge
    );
}
