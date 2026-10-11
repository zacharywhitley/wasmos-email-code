//! [`DecisionModel`] trait, [`Capabilities`] shape, and the
//! three projection result types.
//!
//! `evaluate()` is the canonical primitive backends
//! implement (§5); `choose` / `score` / `judge` / `decide`
//! are default methods that project from it.  A backend that
//! natively supports one operation more efficiently (e.g.
//! a dedicated `judge` head) overrides the projection.
//!
//! # Rust and `async fn` in traits
//!
//! `async fn` in traits works on stable Rust 1.75+.  We use
//! the plain form here rather than `#[async_trait]` — object
//! safety is not required for the semantic core (Phase 0),
//! and the plain form composes better with the WIT
//! boundary in Phase 4 (§32 lists this crate as the
//! `no_std`-adjacent surface).

use std::future::Future;

use crate::{
    calibration::{Calibration, CalibrationMethod, ConfidenceMethod},
    candidate::{Candidate, Question, ScoreLevel, State},
    distribution::{Distribution, Probability},
    projections,
    DecisionError,
};

/// Everything a caller needs to know before dispatching
/// against a decision model (§9).
///
/// Advertised statically — a backend that changes shape at
/// runtime (e.g. after a hot-swap) rebuilds its `Capabilities`.
/// Never inferred; the model is expected to know its own
/// shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Capabilities {
    /// Human-readable id for logs and dashboards.  Not a
    /// stable protocol identifier; use `name` for that.
    pub id: String,

    /// Stable protocol name (e.g.
    /// `"open-jev:qwen-1.7b-instruct+lora+head"`).
    pub name: String,

    /// Maximum size of the candidate set a single
    /// [`DecisionModel::evaluate`] call accepts.  Callers
    /// that exceed it get [`DecisionError::TooManyCandidates`].
    pub max_candidates: usize,

    /// Whether the model can also produce a bare probability
    /// for `judge` (P(true)); backends that can't say so via
    /// this flag, forcing them through the
    /// choose-of-{false,true} projection.
    pub supports_judge_native: bool,

    /// Calibration shape of the model's output — either the
    /// method its `evaluate` output has been post-processed
    /// through, or `Calibration::None` for raw softmax.
    pub calibration: Calibration,

    /// Which calibration method the model was trained /
    /// fitted with — recorded separately from the parameters
    /// in [`Self::calibration`] so a downstream harness can
    /// aggregate results by method (§10).
    pub calibration_method: CalibrationMethod,

    /// How the model derives the scalar
    /// [`ChoiceResult::confidence`] (etc.) fields.  When the
    /// model does not report a confidence, the field on
    /// results is `None`; this crate never manufactures one
    /// silently (§22).
    pub confidence_method: Option<ConfidenceMethod>,
}

impl Capabilities {
    /// Baseline for a mock or bring-your-own backend that
    /// makes no calibration claims.
    pub fn uncalibrated(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            max_candidates: usize::MAX,
            supports_judge_native: false,
            calibration: Calibration::None,
            calibration_method: CalibrationMethod::None,
            confidence_method: None,
        }
    }
}

/// Result of [`DecisionModel::choose`] — the winner over an
/// **unordered** candidate set.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceResult {
    pub winner: String,
    pub distribution: Distribution,
    /// Filled iff the model advertises a
    /// [`ConfidenceMethod`].  We deliberately do NOT default
    /// this to the top probability — that would silently
    /// misuse a raw softmax as a calibrated confidence.
    pub confidence: Option<f64>,
}

/// Result of [`DecisionModel::score`] — the expected value
/// over an **ordered** rung set (§4).
///
/// `expected_value = Σ i · P(rung_i)`, where `i` is the
/// rung's index in the caller-supplied list.  A five-rung
/// scale scored equally across `[0, 1, 2, 3, 4]` gives 2.0.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreResult {
    pub expected_value: f64,
    pub distribution: Distribution,
    pub confidence: Option<f64>,
}

/// Result of [`DecisionModel::judge`] — a single-scalar
/// P(true) over the proposition (§4).
///
/// The internal representation is a two-entry distribution
/// (`"false"`, `"true"`) so the invariants in §11 apply
/// unchanged and the JS-side `judge` API can inspect both
/// probabilities.  The `p_true` field is a convenience.
#[derive(Debug, Clone, PartialEq)]
pub struct JudgeResult {
    pub p_true: Probability,
    pub distribution: Distribution,
    pub confidence: Option<f64>,
}

/// Cognition's decision inference primitive (§5).
///
/// Implementers provide [`Self::evaluate`]; the ergonomic
/// wrappers below are default methods that project from it.
/// A backend that natively supports one operation
/// (e.g. a dedicated judge head) overrides the default.
pub trait DecisionModel {
    /// Static description of this model's capabilities.
    /// Should be inexpensive to call — callers may consult
    /// it at every dispatch to check
    /// [`Capabilities::max_candidates`].
    fn capabilities(&self) -> Capabilities;

    /// Evaluate a question over its candidate set and return
    /// a distribution.  This is the one primitive backends
    /// must implement; everything else derives from it.
    fn evaluate<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<Distribution, DecisionError>> + Send + 'a;

    /// Ergonomic wrapper: pick one candidate from an
    /// **unordered** set (§3, §4).  Default: call
    /// [`Self::evaluate`], take the argmax.
    fn choose<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<ChoiceResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move {
            let dist = self.evaluate(state, question).await?;
            Ok(projections::project_choose(dist, self.capabilities().confidence_method))
        }
    }

    /// Ergonomic wrapper: score over an **ordered** rung set
    /// (§4).  Default: build a Question whose candidates are
    /// the rungs, evaluate it, project to expected value.
    ///
    /// Rung index in the input list is the score value —
    /// caller decides whether that's 0..N-1, 1..5, or a
    /// custom scheme by choosing which rungs to pass in.
    fn score<'a>(
        &'a self,
        state: &'a State,
        instructions: &'a str,
        rungs: &'a [ScoreLevel],
    ) -> impl Future<Output = Result<ScoreResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move {
            if rungs.len() < 2 {
                return Err(DecisionError::InvalidScale(format!(
                    "score requires ≥2 rungs, got {}",
                    rungs.len(),
                )));
            }
            let candidates: Vec<Candidate> = rungs
                .iter()
                .map(|r| Candidate::with_description(&r.id, &r.description))
                .collect();
            let question = Question::new(instructions.to_owned(), candidates)?;
            let dist = self.evaluate(state, &question).await?;
            Ok(projections::project_score(dist, self.capabilities().confidence_method))
        }
    }

    /// Ergonomic wrapper: P(true) over a proposition (§4).
    /// Default: build a `{false, true}` question, evaluate
    /// it, extract the `true` probability.  A backend with
    /// [`Capabilities::supports_judge_native`] should
    /// override this to skip the two-candidate round-trip.
    fn judge<'a>(
        &'a self,
        state: &'a State,
        proposition: &'a str,
    ) -> impl Future<Output = Result<JudgeResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move {
            let question = Question::new(
                proposition.to_owned(),
                vec![
                    Candidate::with_description("false", "The proposition is false."),
                    Candidate::with_description("true", "The proposition is true."),
                ],
            )?;
            let dist = self.evaluate(state, &question).await?;
            projections::project_judge(dist, self.capabilities().confidence_method)
        }
    }
}
