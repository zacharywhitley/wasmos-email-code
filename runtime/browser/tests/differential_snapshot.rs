//! Path B Slice 4b (2026-09-28) — browser-side cross-adapter
//! differential smoke via snapshot diff.
//!
//! Runs the wasmos-runtime-conformance suite through
//! `BrowserRuntime` in-browser (via wasm-bindgen-test) and
//! diffs the resulting live `ConformanceReport` against a
//! pre-generated v48 snapshot bundled via `include_str!`.
//!
//! **Diff mode:** `IntersectionOnly`. The browser adapter has
//! a genuinely smaller capability surface than v48 (no WASI,
//! no shared memory, no cooperative preemption, no fuel), so
//! most conformance checks are expected to `Skipped`. In
//! IntersectionOnly mode a `Skipped` on either side is
//! treated as agreement-by-inapplicability — only checks
//! where BOTH adapters actually ran are strict-compared.
//!
//! **What this test proves.** For the intersection of checks
//! v48 and BrowserRuntime both run (metadata + capability
//! declaration + import-free component compile), they agree.
//! A regression on either side surfaces here.
//!
//! **Regenerating the baseline.** The snapshot at
//! `tests/fixtures/v48-conformance.snapshot` is produced by
//! `gen_v48_snapshot.rs` (native-only, opt-in via env var).
//! Re-run whenever the conformance suite grows a new check
//! or v48's outcome shape shifts.

#![cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]

use bytes::Bytes;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use wasmos_runtime_api::Runtime;
use wasmos_runtime_browser::BrowserRuntime;
use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_differential::{DiffMode, diff_against_snapshot};

wasm_bindgen_test_configure!(run_in_browser);

const RUNTIME_GUEST_BYTES: &[u8] = include_bytes!(
    "../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/\
     wasmcm_runtime_guest.wasm"
);

const V48_BASELINE_SNAPSHOT: &str =
    include_str!("fixtures/v48-conformance.snapshot");

/// The core Slice 4b assertion: BrowserRuntime and
/// wasmtime-v48 agree on every check they both actually run.
///
/// Ignored by default because running the full conformance
/// suite in-browser is slow (per-check compile + instantiate
/// through the wasmcm-runtime-guest, ~seconds). Opt in for a
/// real regression signal via:
///
/// ```sh
/// wasm-pack test --headless --firefox runtime/browser \
///     --features browser-sdk -- --ignored
/// ```
///
/// The smaller `smoke_snapshot_pipeline_runs_in_browser` test
/// below runs unconditionally and proves the include_str! +
/// parse + diff path works end-to-end without needing the
/// full suite.
#[wasm_bindgen_test]
#[ignore = "full conformance suite is slow in-browser; opt in with --ignored"]
async fn browser_intersects_v48_conformance_suite() {
    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");

    let live = run_conformance(&rt).await;

    // IntersectionOnly: checks the browser skips (no WASI, no
    // fuel, no shared memory) don't count as disagreements.
    // Real disagreements — both adapters ran but produced
    // different outcomes — are what this asserts against.
    let diff = diff_against_snapshot(live, V48_BASELINE_SNAPSHOT, DiffMode::IntersectionOnly)
        .expect("v48 baseline snapshot parses cleanly");
    assert!(
        diff.is_equivalent(),
        "browser vs v48 disagreements on shared conformance surface:\n{diff}",
    );
    assert!(
        diff.agreements > 0,
        "diff must have at least one agreement; got zero (empty runs are suspicious)",
    );
}

/// Slice 4b smoke — proves the include_str! + snapshot-parse +
/// diff pipeline runs end-to-end in-browser. Uses a small
/// hand-built live report so it's fast + doesn't depend on
/// the full conformance suite completing.
#[wasm_bindgen_test]
async fn smoke_snapshot_pipeline_runs_in_browser() {
    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");

    // Build a minimal live report that mirrors two rows in
    // the v48 baseline — the same two we control the shape of.
    use wasmos_runtime_conformance::{ConformanceReport, Outcome};

    let mut live = ConformanceReport::new(rt.metadata().clone());
    // These two check names exist in the v48 baseline as
    // PASS. If BrowserRuntime meets the same bar for those
    // rows, the intersection-only diff agrees.
    live.record(
        "metadata.reports_nonzero_api_version",
        if rt.metadata().api_version.get() > 0 {
            Outcome::Passed
        } else {
            Outcome::Failed("api_version was zero".to_string())
        },
    );
    live.record(
        "metadata.reports_component_model_capability",
        if rt
            .metadata()
            .capabilities
            .contains(&wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL)
        {
            Outcome::Passed
        } else {
            Outcome::Failed("wasm:component-model not declared".to_string())
        },
    );

    let diff =
        diff_against_snapshot(live, V48_BASELINE_SNAPSHOT, DiffMode::IntersectionOnly)
            .expect("v48 baseline parses");

    // The IntersectionOnly diff treats every check the
    // browser DIDN'T run as agreement-by-inapplicability, so
    // total disagreements should be zero.
    assert!(
        diff.is_equivalent(),
        "pipeline smoke found disagreements:\n{diff}",
    );
    // At least our two rows should agree.
    assert!(
        diff.agreements >= 2,
        "expected at least 2 agreements (the two rows we recorded); got {}",
        diff.agreements,
    );
}
