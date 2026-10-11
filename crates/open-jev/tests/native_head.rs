//! Reference-implementation smoke: run MockNativeHead
//! through NativeHeadStrategy end-to-end.
//!
//! The strategy under test lives in
//! `cognition_decision::strategies::native_head`; this crate
//! only supplies the source-side implementer.  These tests
//! verify the invariants at the crate boundary that a
//! downstream harness (e.g. tests/eval.rs) relies on.

use cognition_decision::strategies::NativeHeadStrategy;
use cognition_decision::{Candidate, DecisionModel, Question, ScoreLevel, State};
use open_jev::MockNativeHead;

fn choose_question() -> Question {
    Question::new(
        "pick",
        vec![
            Candidate::new("a"),
            Candidate::new("b"),
            Candidate::new("c"),
        ],
    )
    .unwrap()
}

#[tokio::test]
async fn evaluate_returns_softmax_over_scorer_outputs() {
    let head = MockNativeHead::new(|_state, _instr, id, _desc| {
        // Non-uniform scorer — 'b' should win.
        if id == "b" {
            5.0
        } else {
            0.0
        }
    });
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock");
    let dist = strategy
        .evaluate(&State::empty(), &choose_question())
        .await
        .unwrap();
    let (winner, _p) = dist.argmax();
    assert_eq!(winner, "b");
    let sum: f64 = dist.iter().map(|(_, p)| p).sum();
    assert!((sum - 1.0).abs() < 1e-6, "distribution must sum to 1");
}

#[tokio::test]
async fn choose_projection_matches_argmax() {
    let head = MockNativeHead::new(|_s, _i, id, _d| match id {
        "yes" => 3.0,
        _ => 0.0,
    });
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock");
    let q = Question::new(
        "yes or no?",
        vec![Candidate::new("yes"), Candidate::new("no")],
    )
    .unwrap();
    let out = strategy.choose(&State::empty(), &q).await.unwrap();
    assert_eq!(out.winner, "yes");
    // The trait's default `choose` runs through `evaluate`
    // which drops the source's scalar at the trait boundary
    // (see NativeHeadStrategy::evaluate_with_confidence for
    // the escape hatch).  Confidence is None here — matches
    // native_head_choose_returns_winner_no_confidence_from_projection
    // in the sibling test suite.
    assert!(
        out.confidence.is_none(),
        "trait `choose` drops the source's ModelNative scalar; got {:?}",
        out.confidence
    );
}

#[tokio::test]
async fn evaluate_with_confidence_preserves_source_scalar() {
    // The dedicated escape hatch — the trait `evaluate` loses
    // the confidence, this one preserves it.  Confirms the
    // MockNativeHead → NativeHeadStrategy handoff carries the
    // source's own ConfidenceMethod::ModelNative scalar.
    let head = MockNativeHead::new(|_s, _i, id, _d| {
        if id == "b" {
            5.0
        } else {
            0.0
        }
    });
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock");
    let (dist, conf) = strategy
        .evaluate_with_confidence(&State::empty(), &choose_question())
        .await
        .unwrap();
    assert_eq!(dist.argmax().0, "b");
    assert!(conf.is_some(), "expected native scalar from MockNativeHead");
}

#[tokio::test]
async fn judge_native_returns_p_true_over_two_class() {
    let head = MockNativeHead::new(|_s, _i, id, _d| {
        if id == "true" {
            2.0
        } else {
            0.0
        }
    });
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock")
        .with_judge_native();
    let out = strategy
        .judge(&State::empty(), "is 2+2==4?")
        .await
        .unwrap();
    assert!(out.p_true > 0.5, "positive-signal scorer should yield p_true > 0.5");
    assert!(out.p_true <= 1.0);
    // Distribution is the {false, true} pair with monotonic
    // relationship to p_true.
    assert_eq!(out.distribution.len(), 2);
}

#[tokio::test]
async fn score_projection_returns_expected_value_over_rungs() {
    // Scorer favors the middle rung — expected value should
    // sit near the middle of the scale.
    let head = MockNativeHead::new(|_s, _i, id, _d| {
        if id == "r2" {
            3.0
        } else {
            0.0
        }
    });
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock");
    let rungs: Vec<ScoreLevel> = (0..5)
        .map(|i| ScoreLevel::new(format!("r{i}"), format!("rung {i}")))
        .collect();
    let out = strategy
        .score(&State::empty(), "rate", &rungs)
        .await
        .unwrap();
    // Expected value bounded to the scale (0..=4).
    assert!(out.expected_value >= 0.0);
    assert!(out.expected_value <= 4.0);
    // Middle-favored scorer yields expected_value >= 1.5 (
    // even after softmax spreads mass to neighboring rungs).
    assert!(out.expected_value >= 1.5, "got {}", out.expected_value);
}

#[tokio::test]
async fn uniform_head_yields_uniform_distribution() {
    let head = MockNativeHead::uniform();
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/uniform");
    let q = Question::new(
        "coin",
        vec![Candidate::new("h"), Candidate::new("t")],
    )
    .unwrap();
    let dist = strategy.evaluate(&State::empty(), &q).await.unwrap();
    for (_, p) in dist.iter() {
        assert!((p - 0.5).abs() < 1e-6, "uniform should be 0.5/0.5");
    }
}

#[tokio::test]
async fn confidence_override_flows_through_evaluate_with_confidence() {
    let head = MockNativeHead::new(|_s, _i, id, _d| {
        if id == "a" {
            1.0
        } else {
            0.0
        }
    })
    .with_confidence(0.42);
    let strategy = NativeHeadStrategy::new(head, "test-jev", "cognition:open-jev/mock");
    // Only the escape hatch preserves the scalar (see
    // `choose_projection_matches_argmax` for why the trait's
    // choose() returns None).
    let (_, conf) = strategy
        .evaluate_with_confidence(&State::empty(), &choose_question())
        .await
        .unwrap();
    assert_eq!(conf, Some(0.42));
}

#[test]
fn is_reference_ready_reports_false_until_real_weights_land() {
    assert!(!open_jev::is_reference_ready());
    assert!(!MockNativeHead::is_reference_ready());
}
