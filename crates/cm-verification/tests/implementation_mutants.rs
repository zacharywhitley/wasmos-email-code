//! Implementation-mutation detection.
//!
//! For every deliberately broken `MutationMode` on `wasmcm-resources`,
//! replay a hand-authored trace whose expectations assume the correct
//! Rust implementation.  The trace MUST produce a
//! `ReplayFailure::Mismatch` on a mutant table, and MUST pass on the
//! `MutationMode::None` table.
//!
//! This is the counterpart to the model-mutation suite under
//! `verification/component-model/tla/ResourceLifecycle_*`:
//!
//! - Model mutants prove the invariant set catches bugs at the spec
//!   level.
//! - Implementation mutants prove the Rust impl surface actually
//!   surfaces the bug when it exists.
//!
//! Both halves have to hold for FV-1 to mean anything.

use std::{collections::BTreeMap, path::PathBuf};

use cm_verification::{
    replay::{ReplayFailure, ReplayWorld},
    trace::{CanonicalTrace, ExpectedOutcome, TraceResult, TraceStep},
};
use wasmcm_resources::MutationMode;

fn verification_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("verification")
        .join("component-model")
}

fn step(
    index: u32,
    op: &str,
    args: &[(&str, &str)],
    expected: Option<ExpectedOutcome>,
) -> TraceStep {
    let mut m = BTreeMap::new();
    for (k, v) in args {
        m.insert((*k).to_string(), serde_json::json!(v));
    }
    TraceStep {
        index,
        operation: op.to_string(),
        arguments: m,
        expected,
    }
}

fn trace(steps: Vec<TraceStep>) -> CanonicalTrace {
    CanonicalTrace {
        schema_version: 1,
        model: "cm.resource-lifecycle".into(),
        model_version: 1,
        configuration: "ad-hoc".into(),
        result: TraceResult::Scenario,
        violated_property: None,
        steps,
    }
}

#[test]
fn skip_generation_bump_is_detected() {
    // The SkipGenerationBump bug only manifests on slot RECYCLE —
    // a dropped-then-used handle returns StaleHandle regardless of
    // mutation because the slot is `Free` at the time of lookup.
    // To force the collision we drop h0, then create h1 which
    // recycles the same slot. Under the correct impl the new slot
    // has generation=1 so h0's `(slot=0, gen=0)` encoding fails the
    // generation check. Under the mutant the generation stayed at
    // 0, so h0 silently resolves to h1's entry — the Rust impl
    // returns Ok where the trace expected StaleHandle.
    let t = trace(vec![
        step(
            0,
            "CreateResource",
            &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            1,
            "DropOwnedHandle",
            &[("handle", "h0"), ("caller", "c0")],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            2,
            "CreateResource",
            &[("resource", "r1"), ("component", "c0"), ("handle", "h1")],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            3,
            "UseResource",
            &[("handle", "h0"), ("caller", "c0")],
            Some(ExpectedOutcome::Rejected {
                trap: "StaleHandle".to_string(),
            }),
        ),
    ]);

    // Baseline — correct impl must pass.
    let mut baseline = ReplayWorld::new();
    baseline.replay(&t).expect("baseline passes");

    // Mutant — the SAME trace must fail at the use step.
    let mut mutant = ReplayWorld::with_mutation(MutationMode::SkipGenerationBump);
    let err = mutant.replay(&t).unwrap_err();
    assert!(
        matches!(err, ReplayFailure::Mismatch { step_index: 3, .. }),
        "expected Mismatch at step 3, got {err:?}"
    );
}

#[test]
fn skip_owner_check_is_detected() {
    // c0 creates r0; c1 (not the owner) tries to drop. Correct impl
    // rejects with WrongOwner. SkipOwnerCheck impl incorrectly
    // succeeds.
    let t = trace(vec![
        step(
            0,
            "CreateResource",
            &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            1,
            "DropOwnedHandle",
            &[("handle", "h0"), ("caller", "c1")],
            Some(ExpectedOutcome::Rejected {
                trap: "WrongOwner".to_string(),
            }),
        ),
    ]);
    let mut baseline = ReplayWorld::new();
    baseline.replay(&t).expect("baseline passes");

    let mut mutant = ReplayWorld::with_mutation(MutationMode::SkipOwnerCheck);
    let err = mutant.replay(&t).unwrap_err();
    assert!(
        matches!(err, ReplayFailure::Mismatch { step_index: 1, .. }),
        "expected Mismatch at step 1, got {err:?}"
    );
}

#[test]
fn allow_drop_with_borrows_is_detected() {
    // Create → begin_lend → drop. Correct impl rejects the drop with
    // OutstandingBorrows. Mutant lets it through.
    let t = trace(vec![
        step(
            0,
            "CreateResource",
            &[("resource", "r0"), ("component", "c0"), ("handle", "h0")],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            1,
            "BorrowResource",
            &[
                ("h_own", "h0"),
                ("h_bor", "b0"),
                ("caller", "c0"),
                ("resource", "r0"),
                ("s", "s0"),
            ],
            Some(ExpectedOutcome::Succeeded),
        ),
        step(
            2,
            "DropOwnedHandle",
            &[("handle", "h0"), ("caller", "c0")],
            Some(ExpectedOutcome::Rejected {
                trap: "OutstandingBorrows".to_string(),
            }),
        ),
    ]);
    let mut baseline = ReplayWorld::new();
    baseline.replay(&t).expect("baseline passes");

    let mut mutant = ReplayWorld::with_mutation(MutationMode::AllowDropWithBorrows);
    let err = mutant.replay(&t).unwrap_err();
    assert!(
        matches!(err, ReplayFailure::Mismatch { step_index: 2, .. }),
        "expected Mismatch at step 2, got {err:?}"
    );
}

#[test]
fn every_hand_authored_fixture_passes_on_correct_impl() {
    // A sanity net: the baseline (no mutation) must replay every
    // real on-disk fixture cleanly.  This is the counterpart to
    // every_hand_authored_fixture_fails_on_matching_mutant below —
    // if the baseline cannot pass, the mutant results don't tell us
    // anything.
    let root = verification_root();
    for rel in [
        "fixtures/hand-authored/resource-create-transfer-drop.json",
        "fixtures/hand-authored/use-after-drop.json",
        "fixtures/hand-authored/wrong-owner-drop.json",
        "fixtures/hand-authored/borrow-outlives-nothing.json",
        "fixtures/hand-authored/stale-handle-after-recycle.json",
    ] {
        let p = root.join(rel);
        let t = cm_verification::trace::load(&p).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let mut world = ReplayWorld::new();
        world.replay(&t).unwrap_or_else(|e| panic!("{rel}: {e}"));
    }
}

#[test]
fn stale_handle_after_recycle_fixture_fails_against_skip_generation_bump() {
    // The hand-authored stale-handle-after-recycle.json fixture
    // forces a slot recycle between drop and use — the ONLY shape
    // that distinguishes SkipGenerationBump from the correct impl
    // (see skip_generation_bump_is_detected above for the detailed
    // trace-through).
    let root = verification_root();
    let p = root.join("fixtures/hand-authored/stale-handle-after-recycle.json");
    let t = cm_verification::trace::load(&p).expect("fixture loads");

    // Baseline must pass.
    let mut baseline = ReplayWorld::new();
    baseline.replay(&t).expect("baseline passes");

    // Mutant must diverge.
    let mut mutant = ReplayWorld::with_mutation(MutationMode::SkipGenerationBump);
    let err = mutant.replay(&t).expect_err("mutant produces a mismatch");
    assert!(matches!(err, ReplayFailure::Mismatch { .. }), "{err:?}");
}

#[test]
fn wrong_owner_fixture_fails_against_skip_owner_check() {
    let root = verification_root();
    let p = root.join("fixtures/hand-authored/wrong-owner-drop.json");
    let t = cm_verification::trace::load(&p).expect("fixture loads");
    let mut mutant = ReplayWorld::with_mutation(MutationMode::SkipOwnerCheck);
    let err = mutant.replay(&t).expect_err("mutant produces a mismatch");
    assert!(matches!(err, ReplayFailure::Mismatch { .. }), "{err:?}");
}

#[test]
fn borrow_outlives_fixture_fails_against_allow_drop_with_borrows() {
    let root = verification_root();
    let p = root.join("fixtures/hand-authored/borrow-outlives-nothing.json");
    let t = cm_verification::trace::load(&p).expect("fixture loads");
    let mut mutant = ReplayWorld::with_mutation(MutationMode::AllowDropWithBorrows);
    let err = mutant.replay(&t).expect_err("mutant produces a mismatch");
    assert!(matches!(err, ReplayFailure::Mismatch { .. }), "{err:?}");
}
