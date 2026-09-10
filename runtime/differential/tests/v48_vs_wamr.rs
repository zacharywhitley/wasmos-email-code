//! Differential test: LTS (wasmtime v48) vs WAMR under
//! `DiffMode::IntersectionOnly`.
//!
//! Cross-runtime signal — validates ADR-0029 §7.1's claim that the
//! abstraction serves non-wasmtime runtimes. Where WAMR lacks a
//! capability the wasmtime adapter has (component-model,
//! shared-memory, WASI, etc.), the corresponding checks return
//! `Outcome::Skipped(...)` — intersection-only mode treats those
//! as agreements-by-inapplicability rather than disagreements.
//!
//! Any check where both adapters actually ran (both `Passed` /
//! `Failed`) is compared strictly — a divergence there IS a real
//! disagreement, and it's the signal this test guards.
//!
//! Gated behind the differential crate's `wamr` feature (off by
//! default) so a workspace-default build does not require the
//! WAMR C toolchain.

#![cfg(feature = "wamr")]

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_differential::{DiffMode, run_differential_with};
use wasmos_runtime_wamr::WamrRuntime;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v48_and_wamr_agree_on_the_intersection() {
    let v48 = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct v48");
    let wamr = WamrRuntime::try_new().expect("construct wamr");

    let report = run_differential_with(&v48, &wamr, DiffMode::IntersectionOnly).await;
    println!("{report}");

    assert!(
        report.is_equivalent(),
        "wasmtime v48 and WAMR disagreed on a check both adapters could run. \
         Under DiffMode::IntersectionOnly, disagreements only appear where BOTH \
         adapters actually executed the check (both Passed or both Failed) — a \
         diff here is a real cross-runtime divergence, not a capability \
         mismatch. Investigate below:\n\n{report}"
    );

    // Sanity — at least a handful of checks must have actually
    // compared. If every check gets excluded (all Skipped on the
    // WAMR side, say because WAMR's capability set was empty),
    // the test would spuriously pass. Guards against that.
    let compared = report.agreements.saturating_sub(report.excluded);
    assert!(
        compared >= 1,
        "no checks were actually compared across both adapters; \
         agreements={}, excluded={}. WAMR may have declared a capability \
         set that skips every conformance check.",
        report.agreements,
        report.excluded,
    );
}
