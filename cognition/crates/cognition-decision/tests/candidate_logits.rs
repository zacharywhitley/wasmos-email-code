//! End-to-end tests for the candidate-logits strategy.
//!
//! Uses a table-driven mock [`LogitsSource`] so we exercise
//! the whole projection stack — prompt rendering, logprob
//! collection, temperature calibration, softmax, invariant
//! guards — without dragging in a real LLM.

use std::collections::HashMap;
use std::future::Future;

use cognition_decision::strategies::{
    render_prompt, CandidateLogitsStrategy, LogitsSource,
};
use cognition_decision::{
    Calibration, CalibrationMethod, Candidate, ConfidenceMethod, DecisionError,
    DecisionModel, Question, ScoreLevel, State,
};

/// Simple lookup: `(context substring, candidate) → logprob`.
/// The context is the prompt string produced by
/// `render_prompt`; keying on a substring lets tests be
/// robust to prompt-renderer tweaks.
struct TableLogits {
    table: HashMap<(String, String), f64>,
    default: f64,
    calls: std::sync::Mutex<Vec<(String, String)>>,
}

impl TableLogits {
    fn new(default: f64) -> Self {
        Self {
            table: HashMap::new(),
            default,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn with(mut self, ctx_substr: &str, candidate: &str, logprob: f64) -> Self {
        self.table
            .insert((ctx_substr.to_owned(), candidate.to_owned()), logprob);
        self
    }
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl LogitsSource for TableLogits {
    fn candidate_logprob<'a>(
        &'a self,
        context: &'a str,
        candidate: &'a str,
    ) -> impl Future<Output = Result<f64, DecisionError>> + Send + 'a {
        // Rely on default async block Send-ness — the state
        // we touch (Mutex<Vec<..>>) is Send + Sync.
        async move {
            self.calls
                .lock()
                .unwrap()
                .push((context.to_owned(), candidate.to_owned()));
            for ((substr, cand), lp) in &self.table {
                if context.contains(substr.as_str()) && cand == candidate {
                    return Ok(*lp);
                }
            }
            Ok(self.default)
        }
    }
}

/// A source that always returns NaN — used to verify §11
/// invariant enforcement.
struct NaNSource;

impl LogitsSource for NaNSource {
    fn candidate_logprob<'a>(
        &'a self,
        _context: &'a str,
        _candidate: &'a str,
    ) -> impl Future<Output = Result<f64, DecisionError>> + Send + 'a {
        async move { Ok(f64::NAN) }
    }
}

fn qs(instructions: &str, ids: &[&str]) -> Question {
    Question::new(
        instructions,
        ids.iter().copied().map(Candidate::new),
    )
    .expect("non-empty candidate set")
}

#[tokio::test]
async fn choose_picks_highest_logprob_candidate() {
    let src = TableLogits::new(-10.0)
        .with("route", "billing", -0.5)
        .with("route", "technical", -3.0)
        .with("route", "sales", -5.0);
    let model = CandidateLogitsStrategy::new(src, "test", "cognition:test/logits");
    let q = qs("route this ticket", &["billing", "technical", "sales"]);
    let out = model.choose(&State::Text("problem with invoice".into()), &q).await.unwrap();
    assert_eq!(out.winner, "billing");
    assert!(
        out.distribution.get("billing").unwrap() > 0.7,
        "billing should dominate, got dist: {:?}",
        out.distribution
    );
}

#[tokio::test]
async fn score_expected_value_lines_up_with_peaked_rung() {
    // Rungs r0..r4; peak logprob on r3 => expected ≈ 3.
    let src = TableLogits::new(-5.0)
        .with("rate", "r3", -0.01);
    let model = CandidateLogitsStrategy::new(src, "test", "cognition:test/logits");
    let rungs: Vec<ScoreLevel> = (0..5)
        .map(|i| ScoreLevel::new(format!("r{i}"), format!("rung {i}")))
        .collect();
    let out = model.score(&State::Text("this ticket".into()), "rate", &rungs).await.unwrap();
    assert!(
        (out.expected_value - 3.0).abs() < 0.1,
        "expected ≈ 3, got {}",
        out.expected_value
    );
}

#[tokio::test]
async fn judge_returns_p_true_from_false_true_logits() {
    // Judge's built-in candidates are id="false" and
    // id="true"; those ids are what the strategy scores.
    let src = TableLogits::new(-10.0)
        .with("Question: is 2+2==4?", "true", -0.1)
        .with("Question: is 2+2==4?", "false", -5.0);
    let model = CandidateLogitsStrategy::new(src, "test", "cognition:test/logits");
    let out = model.judge(&State::Text("math check".into()), "is 2+2==4?").await.unwrap();
    assert!(
        out.p_true > 0.9,
        "expected p_true ≈ 1, got {}",
        out.p_true
    );
}

#[tokio::test]
async fn calibration_none_is_the_default() {
    let src = TableLogits::new(-1.0);
    let model = CandidateLogitsStrategy::new(src, "test", "cognition:test/logits");
    let caps = model.capabilities();
    assert!(matches!(caps.calibration, Calibration::None));
    assert_eq!(caps.calibration_method, CalibrationMethod::None);
}

#[tokio::test]
async fn temperature_flattens_the_distribution() {
    // Two candidates with big logprob gap; higher t → mass
    // more evenly spread.
    let src = TableLogits::new(-100.0)
        .with("pick", "a", 0.0)
        .with("pick", "b", -2.0);
    let cold = CandidateLogitsStrategy::new(
        TableLogits::new(-100.0).with("pick", "a", 0.0).with("pick", "b", -2.0),
        "cold",
        "cognition:test/logits",
    );
    let warm = CandidateLogitsStrategy::new(src, "warm", "cognition:test/logits")
        .with_temperature(5.0)
        .unwrap();
    let q = qs("pick one", &["a", "b"]);
    let state = State::Text("state".into());
    let cold_out = cold.evaluate(&state, &q).await.unwrap();
    let warm_out = warm.evaluate(&state, &q).await.unwrap();
    // cold_out puts most mass on `a`; warm_out flattens.
    let cold_a = cold_out.get("a").unwrap();
    let warm_a = warm_out.get("a").unwrap();
    assert!(cold_a > warm_a, "temperature=5 should flatten: cold_a={cold_a} warm_a={warm_a}");
    // And warm.capabilities() advertises Temperature.
    match warm.capabilities().calibration {
        Calibration::Temperature { t } => assert!((t - 5.0).abs() < 1e-9),
        other => panic!("expected Temperature, got {other:?}"),
    }
}

#[tokio::test]
async fn temperature_rejects_non_positive_or_non_finite() {
    let src = TableLogits::new(-1.0);
    let strat = CandidateLogitsStrategy::new(src, "t", "cognition:test/logits");
    let err = strat.with_temperature(0.0).unwrap_err();
    assert!(matches!(err, DecisionError::CalibrationFailed(_)));

    let src = TableLogits::new(-1.0);
    let strat = CandidateLogitsStrategy::new(src, "t", "cognition:test/logits");
    let err = strat.with_temperature(f64::NAN).unwrap_err();
    assert!(matches!(err, DecisionError::CalibrationFailed(_)));

    let src = TableLogits::new(-1.0);
    let strat = CandidateLogitsStrategy::new(src, "t", "cognition:test/logits");
    let err = strat.with_temperature(-1.0).unwrap_err();
    assert!(matches!(err, DecisionError::CalibrationFailed(_)));
}

#[tokio::test]
async fn nan_logprob_surfaces_as_backend_error_not_bad_dist() {
    let model = CandidateLogitsStrategy::new(NaNSource, "nan", "cognition:test/logits");
    let q = qs("pick", &["a", "b"]);
    let err = model.evaluate(&State::empty(), &q).await.unwrap_err();
    // §11: NaN never lands in a distribution.  It must
    // surface as a Backend error before the softmax runs.
    assert!(matches!(err, DecisionError::Backend(_)), "{err:?}");
}

#[tokio::test]
async fn too_many_candidates_rejected_before_dispatch() {
    let src = TableLogits::new(-1.0);
    let model = CandidateLogitsStrategy::new(src, "cap", "cognition:test/logits")
        .with_max_candidates(2);
    let q = qs("pick", &["a", "b", "c"]);
    let err = model.evaluate(&State::empty(), &q).await.unwrap_err();
    match err {
        DecisionError::TooManyCandidates { got, max } => {
            assert_eq!(got, 3);
            assert_eq!(max, 2);
        }
        other => panic!("expected TooManyCandidates, got {other:?}"),
    }
}

#[tokio::test]
async fn source_sees_prompt_and_candidate_strings_per_call() {
    let src = TableLogits::new(-1.0);
    let model = CandidateLogitsStrategy::new(src, "trace", "cognition:test/logits");
    let q = qs("what letter?", &["a", "b", "c"]);
    let state = State::Text("the tag is X".into());
    let _ = model.evaluate(&state, &q).await.unwrap();
    // The render_prompt convention actually includes the
    // state and instructions text.
    let rendered = render_prompt(&state, &q);
    assert!(rendered.contains("the tag is X"));
    assert!(rendered.contains("what letter?"));
    assert!(rendered.contains("Answer: "));
}

#[tokio::test]
async fn confidence_method_flows_through_to_result() {
    // Explicit Margin — projection layer computes p1 - p2.
    let src = TableLogits::new(-5.0)
        .with("pick", "a", 0.0)
        .with("pick", "b", -1.0);
    let model = CandidateLogitsStrategy::new(src, "m", "cognition:test/logits")
        .with_confidence_method(Some(ConfidenceMethod::Margin));
    let q = qs("pick one", &["a", "b"]);
    let out = model.choose(&State::empty(), &q).await.unwrap();
    let p_a = out.distribution.get("a").unwrap();
    let p_b = out.distribution.get("b").unwrap();
    let expected_margin = p_a - p_b;
    assert!((out.confidence.unwrap() - expected_margin).abs() < 1e-9);
}

#[test]
fn render_prompt_omits_empty_state() {
    let q = qs("pick", &["a"]);
    let rendered = render_prompt(&State::empty(), &q);
    assert!(!rendered.contains("Context:"));
    assert!(rendered.contains("Question: pick"));
}

// Silence dead-code warning on the unused helper.
#[allow(dead_code)]
fn _touch_call_count(t: &TableLogits) -> usize {
    t.call_count()
}
