//! Deterministic mock backend for the semantic core.
//!
//! `MockDecisionModel` returns a distribution built from a
//! caller-supplied score function.  Two shapes cover every
//! Phase-0 test:
//!
//! - [`MockDecisionModel::uniform`]: every candidate gets
//!   equal mass.  Useful for testing projections when the
//!   input is trivially symmetric — argmax ties, entropy
//!   equals `ln n`, score expectation lands at the middle
//!   rung.
//! - [`MockDecisionModel::with_scorer`]: caller supplies a
//!   closure `Fn(&State, &Question, &Candidate) -> f64` that
//!   the mock softmaxes into a distribution.  This is the
//!   default building block for writing scenario tests.
//!
//! The mock is `Sync + Send` and works under any async
//! runtime.

use std::future::Future;
use std::sync::Arc;

use crate::{
    calibration::{Calibration, CalibrationMethod, ConfidenceMethod},
    candidate::{Candidate, Question, State},
    distribution::Distribution,
    model::{Capabilities, DecisionModel},
    DecisionError,
};

type ScoreFn = Arc<dyn Fn(&State, &Question, &Candidate) -> f64 + Send + Sync + 'static>;

/// Test-only [`DecisionModel`] backend.  See module docs.
pub struct MockDecisionModel {
    caps: Capabilities,
    scorer: ScoreFn,
}

impl std::fmt::Debug for MockDecisionModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockDecisionModel")
            .field("caps", &self.caps)
            .field("scorer", &"<fn>")
            .finish()
    }
}

impl MockDecisionModel {
    /// Mock that assigns uniform probability to every
    /// candidate.  Advertises `ConfidenceMethod::Entropy` so
    /// projections can compute a scalar confidence — entropy
    /// is meaningful under a uniform distribution
    /// (`ln n`), unlike top-probability which is trivially
    /// `1/n`.
    pub fn uniform() -> Self {
        let mut caps = Capabilities::uncalibrated(
            "mock-uniform",
            "cognition:mock/uniform",
        );
        caps.confidence_method = Some(ConfidenceMethod::Entropy);
        Self {
            caps,
            scorer: Arc::new(|_, _, _| 0.0),
        }
    }

    /// Mock parameterized by a per-candidate score function.
    /// The scorer's outputs are stable-softmaxed into
    /// probabilities, so returning e.g. `1.0` for one
    /// candidate and `0.0` for the rest gives a peaked
    /// distribution without the caller doing the arithmetic.
    pub fn with_scorer<F>(scorer: F) -> Self
    where
        F: Fn(&State, &Question, &Candidate) -> f64 + Send + Sync + 'static,
    {
        let mut caps = Capabilities::uncalibrated(
            "mock-scored",
            "cognition:mock/scored",
        );
        caps.confidence_method = Some(ConfidenceMethod::TopProbability);
        Self {
            caps,
            scorer: Arc::new(scorer),
        }
    }

    /// Override the advertised confidence method.  Used by
    /// tests that want to verify the projection layer
    /// respects every method variant, including `None` and
    /// `ModelNative`.
    pub fn with_confidence_method(mut self, m: Option<ConfidenceMethod>) -> Self {
        self.caps.confidence_method = m;
        self
    }

    /// Override the advertised calibration shape.  Used by
    /// tests that verify [`Capabilities::calibration`] flows
    /// through the projection surface.
    pub fn with_calibration(
        mut self,
        cal: Calibration,
        method: CalibrationMethod,
    ) -> Self {
        self.caps.calibration = cal;
        self.caps.calibration_method = method;
        self
    }
}

impl DecisionModel for MockDecisionModel {
    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn evaluate<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<Distribution, DecisionError>> + Send + 'a {
        async move {
            // Stable softmax over caller-declared candidate
            // order so the argmax and the caller-facing
            // distribution stay in lockstep.
            let scores: Vec<f64> = question
                .candidates
                .iter()
                .map(|c| (self.scorer)(state, question, c))
                .collect();
            let max = scores
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let exps: Vec<f64> = scores.iter().map(|s| (s - max).exp()).collect();
            let denom: f64 = exps.iter().sum();
            if !denom.is_finite() || denom <= 0.0 {
                return Err(DecisionError::backend(
                    "mock softmax denominator is not finite",
                ));
            }
            let entries: Vec<(String, f64)> = question
                .candidates
                .iter()
                .zip(exps)
                .map(|(c, e)| (c.id.clone(), e / denom))
                .collect();
            let candidate_ids: Vec<String> =
                question.candidates.iter().map(|c| c.id.clone()).collect();
            Distribution::from_candidates(entries, &candidate_ids)
        }
    }
}
