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
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default())
        .expect("construct default edge runtime");
    let report = run_conformance(&runtime).await;

    // Print the report so a failure surfaces the specific
    // check(s) that regressed, not just a bare assert.
    println!("{report}");

    assert!(
        report.all_passed(),
        "conformance failures — {} of {} checks did not pass:\n{}",
        report.failed_count() + report.skipped_count(),
        report.checks.len(),
        report
    );
}

/// The report structure surfaces the adapter identity — differential
/// testing between LTS + edge needs this to attribute rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_conformance_report_carries_adapter_identity() {
    let runtime =
        WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("construct default edge runtime");
    let report = run_conformance(&runtime).await;

    assert!(report.runtime.adapter.starts_with("wasmos-runtime-wasmtime-edge "));
    assert_eq!(&*report.runtime.implementation, "wasmtime");
    assert_eq!(&*report.runtime.implementation_version, "48.0.1");
    assert_eq!(report.runtime.channel, wasmos_runtime_api::RuntimeChannel::Edge);
}
