//! Tests for the Jev / System One naming compatibility
//! layer (§33).

use cognition_decision::jev::{
    question, rungs, JevExt, NoulResult, PravdaResult, StatResult,
};
use cognition_decision::strategies::MockDecisionModel;
use cognition_decision::{Candidate, DecisionModel, ScoreLevel, State};

// ── noul ↔ judge ────────────────────────────────────────────────────

#[tokio::test]
async fn noul_returns_p_and_delegates_to_judge() {
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "true" {
            5.0
        } else {
            0.0
        }
    });
    let jr = model.judge(&State::empty(), "is 2+2==4?").await.unwrap();
    let nr: NoulResult = model.noul(&State::empty(), "is 2+2==4?").await.unwrap();
    // Same P(true).
    assert!((nr.p() - jr.p_true).abs() < 1e-9);
    // Round-trip.
    let recovered = nr.into_judge_result();
    assert!((recovered.p_true - jr.p_true).abs() < 1e-9);
}

#[tokio::test]
async fn noul_result_exposes_confidence_and_distribution() {
    let model = MockDecisionModel::uniform();
    let nr = model.noul(&State::empty(), "coin flip").await.unwrap();
    let jr = model.judge(&State::empty(), "coin flip").await.unwrap();
    // Whatever confidence the model produces, NoulResult
    // must forward exactly.
    assert_eq!(nr.confidence(), jr.confidence);
    // Distribution round-trip: same two-entry ("false", "true")
    // shape judge produces.
    let dist = nr.distribution();
    assert_eq!(dist.len(), 2);
    let sum: f64 = dist.iter().map(|(_, p)| p).sum();
    assert!((sum - 1.0).abs() < 1e-6);
}

// ── pravda ↔ choose ─────────────────────────────────────────────────

#[tokio::test]
async fn pravda_returns_winner_and_delegates_to_choose() {
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "b" { 5.0 } else { 0.0 }
    });
    let q = question("pick", &["a", "b", "c"]).unwrap();

    let choose = model.choose(&State::empty(), &q).await.unwrap();
    let pravda: PravdaResult = model.pravda(&State::empty(), &q).await.unwrap();

    assert_eq!(choose.winner, pravda.winner());
    assert_eq!(choose.distribution, *pravda.distribution());
    // Round-trip.
    let recovered = pravda.into_choice_result();
    assert_eq!(recovered.winner, choose.winner);
}

#[tokio::test]
async fn pravda_result_exposes_confidence() {
    let model = MockDecisionModel::uniform();
    let q = question("pick", &["a", "b"]).unwrap();
    let pravda = model.pravda(&State::empty(), &q).await.unwrap();
    let choose = model.choose(&State::empty(), &q).await.unwrap();
    // Whatever the model reports, PravdaResult forwards.
    assert_eq!(pravda.confidence(), choose.confidence);
}

// ── stat ↔ score ────────────────────────────────────────────────────

#[tokio::test]
async fn stat_returns_expected_and_delegates_to_score() {
    let model = MockDecisionModel::with_scorer(|_, _, c: &Candidate| {
        if c.id == "r3" { 5.0 } else { 0.0 }
    });
    let scale: Vec<ScoreLevel> = (0..5)
        .map(|i| ScoreLevel::new(format!("r{i}"), format!("rung {i}")))
        .collect();

    let score = model.score(&State::empty(), "rate", &scale).await.unwrap();
    let stat: StatResult = model.stat(&State::empty(), "rate", &scale).await.unwrap();

    assert!((stat.expected() - score.expected_value).abs() < 1e-9);
    assert_eq!(stat.distribution(), &score.distribution);
    // Round-trip.
    let recovered = stat.into_score_result();
    assert!((recovered.expected_value - score.expected_value).abs() < 1e-9);
}

#[tokio::test]
async fn stat_result_exposes_confidence_and_distribution() {
    let model = MockDecisionModel::uniform();
    let scale = rungs([("low", "low"), ("mid", "mid"), ("high", "high")]);
    let stat = model.stat(&State::empty(), "rate", &scale).await.unwrap();
    let score = model.score(&State::empty(), "rate", &scale).await.unwrap();
    assert_eq!(stat.confidence(), score.confidence);
    assert_eq!(stat.distribution().len(), 3);
}

// ── builders ────────────────────────────────────────────────────────

#[test]
fn question_builder_produces_correct_shape() {
    let q = question("pick one", &["a", "b", "c"]).unwrap();
    assert_eq!(q.instructions, "pick one");
    let ids: Vec<&str> = q.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
}

#[test]
fn rungs_builder_produces_correct_shape() {
    let r = rungs([("low", "the low rung"), ("high", "the high rung")]);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].id, "low");
    assert_eq!(r[0].description, "the low rung");
    assert_eq!(r[1].id, "high");
    assert_eq!(r[1].description, "the high rung");
}

// ── Wrapper From-impls ──────────────────────────────────────────────

#[test]
fn wrappers_are_transparent_via_pub_tuple_access() {
    use cognition_decision::{ChoiceResult, JudgeResult, ScoreResult};
    use cognition_decision::distribution::Distribution;

    let judge = JudgeResult {
        p_true: 0.8,
        distribution: Distribution::new(vec![
            ("false".to_string(), 0.2),
            ("true".to_string(), 0.8),
        ])
        .unwrap(),
        confidence: Some(0.75),
    };
    let noul = NoulResult::from(judge.clone());
    assert_eq!(noul.p(), judge.p_true);
    // Tuple-field access still works (an intentional escape
    // hatch for callers that already hold a JudgeResult).
    assert_eq!(noul.0.p_true, judge.p_true);

    let choice = ChoiceResult {
        winner: "a".to_string(),
        distribution: Distribution::new(vec![("a".to_string(), 1.0)]).unwrap(),
        confidence: None,
    };
    let pravda = PravdaResult::from(choice.clone());
    assert_eq!(pravda.winner(), choice.winner);

    let score = ScoreResult {
        expected_value: 2.5,
        distribution: Distribution::new(vec![
            ("r0".to_string(), 0.5),
            ("r1".to_string(), 0.5),
        ])
        .unwrap(),
        confidence: Some(0.5),
    };
    let stat = StatResult::from(score.clone());
    assert!((stat.expected() - score.expected_value).abs() < 1e-9);
    assert_eq!(stat.confidence(), Some(0.5));
}
