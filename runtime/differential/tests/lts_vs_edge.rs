//! Differential test: LTS + edge adapters MUST produce identical
//! conformance reports (ADR-0029 §30).
//!
//! Today (2026-08-27) the two adapters ship the same wasmtime pin
//! (48.0.1), so this test asserts perfect equivalence. When wasmtime
//! 49+ ships and edge bumps first, this test becomes the load-bearing
//! check that the upgrade did not silently change guest-observable
//! behaviour.

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_differential::run_differential;
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lts_and_edge_agree_on_every_conformance_check() {
    let lts = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct LTS");
    let edge = WasmtimeEdgeRuntime::new(RuntimeConfig::default()).expect("construct edge");

    let report = run_differential(&lts, &edge).await;
    println!("{report}");

    assert!(
        report.is_equivalent(),
        "LTS and edge disagree on the conformance suite. Either the edge \
         adapter regressed against LTS, or the wasmtime major behind edge \
         changed guest-observable behaviour vs the LTS pin. Investigate the \
         specific check(s) below:\n\n{report}"
    );
    // Sanity — at least the number of checks the suite currently
    // has. Guards against a silently-empty run.
    assert!(
        report.agreements >= 20,
        "too few agreements: {}",
        report.agreements
    );
}
