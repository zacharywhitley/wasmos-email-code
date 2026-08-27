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

/// The wasmtime 48 LTS adapter satisfies every conformance check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v48_passes_the_conformance_suite() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("construct default LTS runtime");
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
async fn v48_conformance_report_carries_adapter_identity() {
    let runtime =
        WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct default LTS runtime");
    let report = run_conformance(&runtime).await;

    assert!(report.runtime.adapter.starts_with("wasmos-runtime-wasmtime-v48 "));
    assert_eq!(&*report.runtime.implementation, "wasmtime");
    assert_eq!(&*report.runtime.implementation_version, "48.0.1");
}
