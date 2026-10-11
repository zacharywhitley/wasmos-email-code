//! Tests for the native-head strategy skeleton (§8, Phase 3).
//!
//! The real weights (Qwen base + LoRA + head) land in a
//! separate `open-jev` crate later; here we verify the
//! adapter shape end-to-end via a hand-rolled source.

use std::future::Future;

use cognition_decision::strategies::{
    NativeHeadResponse, NativeHeadSource, NativeHeadStrategy,
};
use cognition_decision::{
    Calibration, CalibrationMethod, Candidate, ConfidenceMethod, DecisionError,
    DecisionModel, Question, State,
};

/// A native head that returns a fixed distribution + a
/// fixed native confidence.  Fine for surface-level tests.
struct FixedHead {
    entries: Vec<(String, f64)>,
    confidence: Option<f64>,
}

impl NativeHeadSource for FixedHead {
    fn evaluate<'a>(
        &'a self,
        _state: &'a State,
        _question: &'a Question,
    ) -> impl Future<Output = Result<NativeHeadResponse, DecisionError>> + Send + 'a {
        async move {
            Ok(NativeHeadResponse {
                entries: self.entries.clone(),
                confidence: self.confidence,
            })
        }
    }
}

fn qs(instructions: &str, ids: &[&str]) -> Question {
    Question::new(instructions, ids.iter().copied().map(Candidate::new))
        .expect("non-empty")
}

#[tokio::test]
async fn native_head_advertises_model_native_calibration() {
    let head = FixedHead {
        entries: vec![("a".into(), 0.6), ("b".into(), 0.4)],
        confidence: Some(0.9),
    };
    let model = NativeHeadStrategy::new(head, "jev-mock", "cognition:jev/mock");
    let caps = model.capabilities();
    assert!(matches!(caps.calibration, Calibration::ModelNative));
    assert_eq!(caps.calibration_method, CalibrationMethod::ModelNative);
    assert_eq!(caps.confidence_method, Some(ConfidenceMethod::ModelNative));
}

#[tokio::test]
async fn native_head_evaluate_enforces_invariants() {
    // Head that returns an invalid distribution (sums to 0.9).
    let head = FixedHead {
        entries: vec![("a".into(), 0.5), ("b".into(), 0.4)],
        confidence: None,
    };
    let model = NativeHeadStrategy::new(head, "jev-broken", "cognition:jev/broken");
    let q = qs("pick", &["a", "b"]);
    let err = model.evaluate(&State::empty(), &q).await.unwrap_err();
    assert!(matches!(err, DecisionError::InvalidDistribution(_)));
}

#[tokio::test]
async fn native_head_choose_returns_winner_no_confidence_from_projection() {
    let head = FixedHead {
        entries: vec![("a".into(), 0.7), ("b".into(), 0.3)],
        confidence: Some(0.42),
    };
    let model = NativeHeadStrategy::new(head, "jev", "cognition:jev/mock");
    let q = qs("pick", &["a", "b"]);
    let out = model.choose(&State::empty(), &q).await.unwrap();
    assert_eq!(out.winner, "a");
    // Projection layer with ConfidenceMethod::ModelNative
    // returns None — §22 says the backend must attach its
    // own via `evaluate_with_confidence`.
    assert!(out.confidence.is_none());
}

#[tokio::test]
async fn native_head_evaluate_with_confidence_preserves_native_scalar() {
    let head = FixedHead {
        entries: vec![("a".into(), 0.7), ("b".into(), 0.3)],
        confidence: Some(0.42),
    };
    let model = NativeHeadStrategy::new(head, "jev", "cognition:jev/mock");
    let q = qs("pick", &["a", "b"]);
    let (dist, conf) = model
        .evaluate_with_confidence(&State::empty(), &q)
        .await
        .unwrap();
    assert!((dist.get("a").unwrap() - 0.7).abs() < 1e-9);
    assert_eq!(conf, Some(0.42));
}

#[tokio::test]
async fn native_head_rejects_too_many_candidates() {
    let head = FixedHead {
        entries: vec![("a".into(), 1.0)],
        confidence: None,
    };
    let model = NativeHeadStrategy::new(head, "cap", "cognition:jev/mock")
        .with_max_candidates(1);
    let q = qs("pick", &["a", "b"]);
    let err = model.evaluate(&State::empty(), &q).await.unwrap_err();
    assert!(matches!(
        err,
        DecisionError::TooManyCandidates { got: 2, max: 1 }
    ));
}

#[tokio::test]
async fn judge_native_flag_reflects_in_capabilities() {
    let head = FixedHead {
        entries: vec![("false".into(), 0.1), ("true".into(), 0.9)],
        confidence: None,
    };
    let model = NativeHeadStrategy::new(head, "jev-judge", "cognition:jev/mock")
        .with_judge_native();
    let caps = model.capabilities();
    assert!(caps.supports_judge_native);
}
