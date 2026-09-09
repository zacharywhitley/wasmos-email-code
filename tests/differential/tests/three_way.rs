//! Phase 6.8.c Session 1 — three-way parity smoke test.
//!
//! Exercises `execute_parity_three_way` on the shipped `scalar-add`
//! fixture against all three providers:
//!   1. wasmtime-native (via `oracle::execute_export`)
//!   2. wasmcm-portable (via `run_wasmcm_call`)
//!   3. wasmos-backed (via `run_wasmos_call` — Phase 6.8.c addition)
//!
//! The test is feature-gated on `wasmos-backed` — which is on by
//! default, so `cargo test -p wasmcm-differential` runs it. A
//! consumer that specifically opts out via `--no-default-features`
//! sees the test disabled with a clear message rather than a link
//! failure.
//!
//! The assertion policy is intentionally strict: three-way
//! `AgreedResults` is the only pass; anything else fails with the
//! full verdict shape to aid triage.
//!
//! Session 1 covers `scalar-add`; later sessions can widen to the
//! full `M4_EXECUTION_FIXTURES` sweep once triage patterns settle
//! for expected-disagreements (documented modeling gaps).

use std::path::PathBuf;

#[cfg(feature = "wasmos-backed")]
use wasmcm_differential::{execute_parity_three_way, oracle::WitValue, TripleParityVerdict};

fn scalar_add_bytes() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/scalar-add.component.wasm");
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[cfg(feature = "wasmos-backed")]
#[test]
fn scalar_add_agrees_across_all_three_providers() {
    let bytes = scalar_add_bytes();
    let args = vec![WitValue::U32(5), WitValue::U32(7)];
    let verdict = execute_parity_three_way(&bytes, "add", &args);
    match verdict {
        TripleParityVerdict::AgreedResults { values } => {
            // WitValue doesn't derive PartialEq — hand-compare the
            // single-scalar shape we expect.
            assert_eq!(values.len(), 1, "expected 1 result, got {values:?}");
            match &values[0] {
                WitValue::U32(12) => {} // pass
                other => panic!("expected U32(12), got {other:?}"),
            }
        }
        TripleParityVerdict::AgreedError {
            oracle_msg,
            wasmcm_msg,
            wasmos_msg,
        } => {
            panic!(
                "expected AgreedResults, got AgreedError:\n  oracle: {oracle_msg}\n  \
                 wasmcm:  {wasmcm_msg}\n  wasmos:  {wasmos_msg}"
            );
        }
        TripleParityVerdict::Disagreed {
            oracle,
            wasmcm,
            wasmos,
        } => {
            panic!(
                "three-way DISAGREEMENT — one or more providers diverged:\n  \
                 oracle: {oracle:?}\n  wasmcm: {wasmcm:?}\n  wasmos: {wasmos:?}"
            );
        }
    }
}

#[cfg(feature = "wasmos-backed")]
#[test]
fn scalar_add_missing_export_error_agrees_across_all_three() {
    // Calling a non-existent export must error on all three sides;
    // AgreedError is the pass verdict here.
    let bytes = scalar_add_bytes();
    let args: Vec<WitValue> = vec![];
    let verdict = execute_parity_three_way(&bytes, "definitely-not-an-export", &args);
    match verdict {
        TripleParityVerdict::AgreedError { .. } => {} // pass
        other => panic!("expected AgreedError, got {other:?}"),
    }
}

#[cfg(not(feature = "wasmos-backed"))]
#[test]
fn three_way_parity_requires_wasmos_backed_feature() {
    // Presence-check when the feature is off; keeps the test file
    // visible in `--list` output regardless of feature set.
    eprintln!(
        "three-way parity tests skipped: wasmos-backed feature is off. \
         Rebuild with default features to exercise the wasmos oracle."
    );
}
