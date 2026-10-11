//! End-to-end tests for the semantic core: projections,
//! invariants, batching, calibration wiring, error taxonomy.
//!
//! Every test drives real code paths through
//! [`MockDecisionModel`] — no reaching into internals.  If a
//! test fails, the semantic surface is wrong.

use cognition_decision::batch::{DecisionOp, DecisionOutcome, DecisionSpec};
use cognition_decision::{
    strategies::MockDecisionModel,
    Calibration, CalibrationMethod, Candidate, ConfidenceMethod, DecisionError,
    DecisionModel, Distribution, Probability, Question, ScoreLevel, State,
};

fn qs(instructions: &str, ids: &[&str]) -> Question {
    Question::new(
        instructions,
        ids.iter().copied().map(Candidate::new),
    )
    .expect("non-empty candidate set")
}

#[tokio::test]
async fn uniform_evaluate_returns_equal_mass() {
    let model = MockDecisionModel::uniform();
    let q = qs("does not matter", &["a", "b", "c", "d"]);
    let dist = model.evaluate(&State::empty(), &q).await.unwrap();
    assert_eq!(dist.len(), 4);
    for (_, p) in dist.iter() {
        assert!((p - 0.25).abs() < 1e-9, "uniform expected 0.25 got {p}");
    }
    // Sum invariant.
    let s: f64 = dist.iter().map(|(_, p)| p).sum();
    assert!((s - 1.0).abs() < 1e-9);
}

#[tokio::test]
async fn choose_returns_argmax_with_confidence() {
    // Peaked scorer: b wins.
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "b" {
            10.0
        } else {
            0.0
        }
    });
    let q = qs("pick one", &["a", "b", "c"]);
    let out = model.choose(&State::empty(), &q).await.unwrap();
    assert_eq!(out.winner, "b");
    let top_p = out.distribution.get("b").unwrap();
    assert!(top_p > 0.99, "peak collapsed: {top_p}");
    // TopProbability confidence method for scored mock.
    assert!(out.confidence.unwrap() > 0.99);
}

#[tokio::test]
async fn score_returns_expected_value_in_rung_units() {
    // Rungs 0..4; scorer picks rung index 3 heavily.
    let rungs: Vec<ScoreLevel> = (0..5)
        .map(|i| ScoreLevel::new(format!("r{i}"), format!("rung {i}")))
        .collect();
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "r3" {
            10.0
        } else {
            0.0
        }
    });
    let out = model
        .score(&State::empty(), "rate this", &rungs)
        .await
        .unwrap();
    // With mass concentrated on index 3, expected value ≈ 3.
    assert!(
        (out.expected_value - 3.0).abs() < 0.05,
        "expected ≈ 3, got {}",
        out.expected_value
    );
    // Preserves order.
    let ids: Vec<&str> = out.distribution.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["r0", "r1", "r2", "r3", "r4"]);
}

#[tokio::test]
async fn judge_returns_p_true_over_binary_dist() {
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "true" {
            5.0
        } else {
            0.0
        }
    });
    let out = model
        .judge(&State::empty(), "is 2+2==4?")
        .await
        .unwrap();
    assert!(out.p_true > 0.99, "expected p_true≈1, got {}", out.p_true);
    // Two-entry distribution with both sides present.
    assert_eq!(out.distribution.len(), 2);
    assert!(out.distribution.get("true").is_some());
    assert!(out.distribution.get("false").is_some());
}

#[tokio::test]
async fn score_rejects_scale_smaller_than_two_rungs() {
    let rungs = [ScoreLevel::new("only", "the only rung")];
    let model = MockDecisionModel::uniform();
    let err = model
        .score(&State::empty(), "rate", &rungs)
        .await
        .unwrap_err();
    assert!(matches!(err, DecisionError::InvalidScale(_)), "{err:?}");
}

#[test]
fn question_rejects_empty_candidate_set() {
    let err = Question::new("hi", std::iter::empty::<Candidate>()).unwrap_err();
    assert!(matches!(err, DecisionError::InvalidCandidates(_)), "{err:?}");
}

#[test]
fn distribution_rejects_out_of_range() {
    let bad = Distribution::new(vec![("a".into(), 1.5_f64)]).unwrap_err();
    assert!(matches!(bad, DecisionError::InvalidDistribution(_)), "{bad:?}");
}

#[test]
fn distribution_rejects_mass_not_summing_to_one() {
    let bad = Distribution::new(vec![
        ("a".into(), 0.2_f64),
        ("b".into(), 0.2_f64),
    ])
    .unwrap_err();
    assert!(matches!(bad, DecisionError::InvalidDistribution(_)), "{bad:?}");
}

#[test]
fn distribution_rejects_duplicate_ids() {
    let bad = Distribution::new(vec![
        ("a".into(), 0.5_f64),
        ("a".into(), 0.5_f64),
    ])
    .unwrap_err();
    assert!(matches!(bad, DecisionError::InvalidDistribution(_)), "{bad:?}");
}

#[test]
fn distribution_from_candidates_rejects_extraneous_ids() {
    let entries: Vec<(String, Probability)> = vec![
        ("a".into(), 0.5),
        ("z".into(), 0.5),
    ];
    let ids = vec!["a".to_owned(), "b".to_owned()];
    let bad = Distribution::from_candidates(entries, &ids).unwrap_err();
    assert!(matches!(bad, DecisionError::InvalidDistribution(_)), "{bad:?}");
}

#[test]
fn entropy_and_margin_are_meaningful() {
    let uniform = Distribution::new(vec![
        ("a".into(), 0.25),
        ("b".into(), 0.25),
        ("c".into(), 0.25),
        ("d".into(), 0.25),
    ])
    .unwrap();
    // Entropy of uniform 4-way = ln 4 ≈ 1.3863.
    assert!((uniform.entropy_nats() - std::f64::consts::LN_2 * 2.0).abs() < 1e-9);
    // Margin over uniform is 0.
    assert!(uniform.margin().abs() < 1e-9);

    let peaked = Distribution::new(vec![
        ("a".into(), 0.9),
        ("b".into(), 0.1),
    ])
    .unwrap();
    // Margin = 0.9 - 0.1 = 0.8.
    assert!((peaked.margin() - 0.8).abs() < 1e-9);
}

#[tokio::test]
async fn confidence_method_none_yields_no_confidence() {
    let model = MockDecisionModel::uniform().with_confidence_method(None);
    let q = qs("pick", &["a", "b"]);
    let out = model.choose(&State::empty(), &q).await.unwrap();
    assert!(out.confidence.is_none());
}

#[tokio::test]
async fn confidence_method_model_native_yields_none_from_projection() {
    // §22: ModelNative means the backend attaches its own
    // confidence.  The projection layer does not
    // manufacture one.
    let model = MockDecisionModel::uniform()
        .with_confidence_method(Some(ConfidenceMethod::ModelNative));
    let q = qs("pick", &["a", "b"]);
    let out = model.choose(&State::empty(), &q).await.unwrap();
    assert!(out.confidence.is_none());
}

#[test]
fn calibration_wired_through_capabilities() {
    let model = MockDecisionModel::uniform().with_calibration(
        Calibration::Temperature { t: 1.5 },
        CalibrationMethod::Temperature,
    );
    let caps = model.capabilities();
    assert!(caps.calibration.is_calibrated());
    assert_eq!(caps.calibration_method, CalibrationMethod::Temperature);
}

#[tokio::test]
async fn decision_op_choose_maps_to_question() {
    let q = qs("hi", &["yes", "no"]);
    let op = DecisionOp::Choose(q.clone());
    let rebuilt = op.to_question().unwrap();
    assert_eq!(rebuilt.instructions, "hi");
    assert_eq!(rebuilt.candidates.len(), 2);
}

#[tokio::test]
async fn decision_op_judge_synthesizes_false_true() {
    let op = DecisionOp::Judge { proposition: "is x true?".into() };
    let q = op.to_question().unwrap();
    let ids: Vec<&str> = q.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["false", "true"]);
}

#[tokio::test]
async fn batch_shape_round_trips_over_evaluate() {
    // Exercise the full batch surface end-to-end: three
    // ops (choose, score, judge) over a shared state,
    // dispatched through evaluate().
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| match c.id.as_str() {
        "true" => 3.0,
        "b" => 3.0,
        "r2" => 3.0,
        _ => 0.0,
    });

    let batch = cognition_decision::batch::DecisionBatch {
        specs: vec![
            DecisionSpec {
                key: "dept".into(),
                op: DecisionOp::Choose(qs("route", &["a", "b", "c"])),
            },
            DecisionSpec {
                key: "urgency".into(),
                op: DecisionOp::Score {
                    instructions: "urgency".into(),
                    rungs: (0..5)
                        .map(|i| ScoreLevel::new(format!("r{i}"), format!("rung {i}")))
                        .collect(),
                },
            },
            DecisionSpec {
                key: "needs-human".into(),
                op: DecisionOp::Judge { proposition: "escalate?".into() },
            },
        ],
    };

    let mut out = Vec::with_capacity(batch.specs.len());
    for spec in &batch.specs {
        let q = spec.op.to_question().unwrap();
        let dist = model.evaluate(&State::empty(), &q).await.unwrap();
        let outcome = match &spec.op {
            DecisionOp::Choose(_) => DecisionOutcome::Choose(
                cognition_decision::projections::project_choose(
                    dist,
                    model.capabilities().confidence_method,
                ),
            ),
            DecisionOp::Score { .. } => DecisionOutcome::Score(
                cognition_decision::projections::project_score(
                    dist,
                    model.capabilities().confidence_method,
                ),
            ),
            DecisionOp::Judge { .. } => DecisionOutcome::Judge(
                cognition_decision::projections::project_judge(
                    dist,
                    model.capabilities().confidence_method,
                )
                .unwrap(),
            ),
            DecisionOp::Evaluate(_) => DecisionOutcome::Evaluate(dist),
        };
        out.push((spec.key.clone(), outcome));
    }

    assert_eq!(out.len(), 3);
    match &out[0].1 {
        DecisionOutcome::Choose(c) => assert_eq!(c.winner, "b"),
        _ => panic!("expected choose"),
    }
    match &out[1].1 {
        DecisionOutcome::Score(s) => assert!(
            (s.expected_value - 2.0).abs() < 0.05,
            "peak on r2 → expected ≈ 2, got {}",
            s.expected_value
        ),
        _ => panic!("expected score"),
    }
    match &out[2].1 {
        DecisionOutcome::Judge(j) => assert!(j.p_true > 0.9, "p_true={}", j.p_true),
        _ => panic!("expected judge"),
    }
}
