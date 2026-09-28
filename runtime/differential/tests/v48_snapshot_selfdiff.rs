//! B2 Slice 6 (2026-09-28) — Path B cross-adapter snapshot
//! infrastructure smoke.
//!
//! Slice 6 is nominally "cross-adapter smoke via a WASI-free
//! consumer through the browser adapter". A real browser-side
//! consumer needs Slice 4b to land (a wasm_bindgen_test in
//! `runtime/browser/tests/` that runs the conformance suite
//! in-browser and diffs against a snapshot). That's
//! workload-triggered per the Path B remaining-work note.
//!
//! What this test lands NOW is the native half of that
//! pipeline: run v48 through the conformance suite, render
//! the report to snapshot text, parse it back, and self-diff.
//! Every step in Slice 4b will call the same code paths — so
//! once the browser-side test lands, the snapshot format is
//! already-round-trip-proven.
//!
//! On CI this test also acts as a canary: if a future edit to
//! `ConformanceReport::Display` breaks the format, the
//! self-diff catches it before Slice 4b's browser tests trip.

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_differential::{DiffMode, diff_against_snapshot};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v48_snapshot_roundtrip_and_selfdiff_agrees() {
    let cfg = RuntimeConfig::default();
    let rt = WasmtimeV48Runtime::new(cfg).expect("v48 constructs");

    // 1. Run conformance → live report.
    let live = run_conformance(&rt).await;

    // 2. Render to snapshot text.
    let snapshot = live.render_snapshot();
    assert!(
        snapshot.starts_with("Conformance report — "),
        "snapshot must start with the header line"
    );
    assert!(
        snapshot.contains("\n  "),
        "snapshot must contain at least one check row"
    );

    // 3. Re-run conformance → second live report (should be
    //    stable across invocations for a same-config adapter).
    let cfg2 = RuntimeConfig::default();
    let rt2 = WasmtimeV48Runtime::new(cfg2).expect("v48 constructs");
    let live2 = run_conformance(&rt2).await;

    // 4. Diff live2 against the snapshot of live1. Strict
    //    mode: every outcome must match exactly. If v48
    //    produces different results across two runs of the
    //    same conformance suite, that's a stability
    //    regression to know about.
    let diff = diff_against_snapshot(live2, &snapshot, DiffMode::Strict)
        .expect("snapshot parses cleanly");
    assert!(
        diff.is_equivalent(),
        "v48 self-diff must be empty; got:\n{diff}"
    );
    assert!(
        diff.agreements > 0,
        "self-diff must have at least one agreement (empty conformance run is suspicious)",
    );
}

#[test]
fn snapshot_text_is_deterministic() {
    // A hand-rolled snapshot: prove that rendering + parsing
    // + rendering yields the same string. Test doesn't need
    // an adapter — just the report + parser.
    use wasmos_runtime_api::RuntimeCapabilities;
    use wasmos_runtime_api::metadata::{
        RuntimeApiVersion, RuntimeChannel, RuntimeMetadata,
    };
    use wasmos_runtime_conformance::{ConformanceReport, Outcome};

    let mut r = ConformanceReport::new(RuntimeMetadata {
        api_version: RuntimeApiVersion::new(1),
        implementation: std::borrow::Cow::Borrowed("wasmtime"),
        implementation_version: std::borrow::Cow::Borrowed("48.0.7"),
        adapter: std::borrow::Cow::Borrowed("v48"),
        channel: RuntimeChannel::Lts,
        capabilities: RuntimeCapabilities::new(),
    });
    r.record("cat.a", Outcome::Passed);
    r.record("cat.b", Outcome::Failed("expected error text".to_string()));
    r.record("cat.c", Outcome::Skipped("no capability".to_string()));
    r.record(
        "cat.d",
        Outcome::SkippedPrerequisite("fixture not built".to_string()),
    );

    let first = r.render_snapshot();
    let parsed = ConformanceReport::parse_snapshot(&first).expect("parse ok");
    let second = parsed.render_snapshot();
    assert_eq!(first, second, "snapshot must be fixed under round-trip");
}
