//! **Native-head** strategy (§8) — the adapter shape for
//! Open-Jev-style models with a dedicated decision head
//! trained under calibration loss.
//!
//! Unlike [`super::CandidateLogitsStrategy`], which coaxes a
//! generative model into scoring candidates via one forward
//! pass per candidate, a native-head model
//!
//! - accepts `(state, question, candidates)` directly,
//! - runs one forward pass total, and
//! - emits a distribution the head was **trained** to
//!   produce — so `Calibration::ModelNative` is honest here.
//!
//! # Phase-3 landing
//!
//! The real weights (Qwen base + LoRA + head) plug in via
//! [`NativeHeadSource`].  This crate lands the shape and
//! tests; the reference implementation ships as a separate
//! crate under `crates/open-jev/`.
//!
//! # Contract for [`NativeHeadSource`]
//!
//! The source returns a raw `(id, probability)` list.  The
//! strategy validates §11 invariants at the boundary and
//! wraps the source's confidence claim into
//! [`crate::model::ChoiceResult::confidence`] via
//! [`ConfidenceMethod::ModelNative`].

use std::future::Future;

use crate::{
    calibration::{Calibration, CalibrationMethod, ConfidenceMethod},
    candidate::{Question, State},
    distribution::Distribution,
    model::{Capabilities, DecisionModel},
    DecisionError,
};

/// One evaluation from a native decision head.  The
/// probability list is the head's already-calibrated
/// output; `confidence` is the head's own scalar (see §22
/// `ModelNative`).
pub struct NativeHeadResponse {
    pub entries: Vec<(String, f64)>,
    pub confidence: Option<f64>,
}

/// The abstraction over an Open-Jev-style native decision
/// head.  Backends implement this; the strategy consumes it.
///
/// # Determinism
///
/// The head is expected to run one forward pass per call —
/// the whole point of a native head is amortizing the state
/// encoding across candidates.  Batching across specs
/// (§7) is up to the source; the strategy layer is
/// spec-at-a-time here.
pub trait NativeHeadSource {
    /// Evaluate one question against the head.
    fn evaluate<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<NativeHeadResponse, DecisionError>> + Send + 'a;
}

/// [`DecisionModel`] adapter over a [`NativeHeadSource`].
///
/// Advertises `Calibration::ModelNative`, since the whole
/// premise of this strategy is that the head was trained
/// with calibration loss.  The projection layer treats
/// `ConfidenceMethod::ModelNative` as "the backend attached
/// its own scalar or none" — so we must attach the source's
/// confidence to results outside the projection pipeline.
pub struct NativeHeadStrategy<S: NativeHeadSource> {
    source: S,
    id: String,
    name: String,
    max_candidates: usize,
    supports_judge_native: bool,
}

impl<S: NativeHeadSource> std::fmt::Debug for NativeHeadStrategy<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeHeadStrategy")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("max_candidates", &self.max_candidates)
            .field("supports_judge_native", &self.supports_judge_native)
            .finish_non_exhaustive()
    }
}

impl<S: NativeHeadSource> NativeHeadStrategy<S> {
    pub fn new(source: S, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            source,
            id: id.into(),
            name: name.into(),
            max_candidates: usize::MAX,
            supports_judge_native: false,
        }
    }

    /// Advertise that the source can answer `judge` in one
    /// call (bypasses the `{false, true}` synthetic
    /// two-candidate projection).
    pub fn with_judge_native(mut self) -> Self {
        self.supports_judge_native = true;
        self
    }

    pub fn with_max_candidates(mut self, n: usize) -> Self {
        self.max_candidates = n;
        self
    }
}

impl<S: NativeHeadSource + Send + Sync> DecisionModel for NativeHeadStrategy<S> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            id: self.id.clone(),
            name: self.name.clone(),
            max_candidates: self.max_candidates,
            supports_judge_native: self.supports_judge_native,
            calibration: Calibration::ModelNative,
            calibration_method: CalibrationMethod::ModelNative,
            confidence_method: Some(ConfidenceMethod::ModelNative),
        }
    }

    fn evaluate<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<Distribution, DecisionError>> + Send + 'a {
        async move {
            if question.candidates.len() > self.max_candidates {
                return Err(DecisionError::TooManyCandidates {
                    got: question.candidates.len(),
                    max: self.max_candidates,
                });
            }
            let resp = self.source.evaluate(state, question).await?;
            let ids: Vec<String> =
                question.candidates.iter().map(|c| c.id.clone()).collect();
            // §11 invariants enforced at the boundary — a
            // broken head cannot slip through.  The head's
            // `confidence` is dropped at this seam because
            // the trait's `evaluate` returns only a
            // Distribution; the projection layer's
            // ConfidenceMethod::ModelNative branch will
            // return None.  A caller who needs the head's
            // native confidence reaches for
            // [`NativeHeadStrategy::evaluate_with_confidence`].
            Distribution::from_candidates(resp.entries, &ids)
        }
    }
}

impl<S: NativeHeadSource + Send + Sync> NativeHeadStrategy<S> {
    /// Escape hatch for callers that need the head's own
    /// scalar confidence alongside the distribution — the
    /// canonical `evaluate` on the [`DecisionModel`] trait
    /// drops it because the trait signature is
    /// distribution-only.  This method preserves both.
    pub async fn evaluate_with_confidence(
        &self,
        state: &State,
        question: &Question,
    ) -> Result<(Distribution, Option<f64>), DecisionError> {
        if question.candidates.len() > self.max_candidates {
            return Err(DecisionError::TooManyCandidates {
                got: question.candidates.len(),
                max: self.max_candidates,
            });
        }
        let resp = self.source.evaluate(state, question).await?;
        let ids: Vec<String> =
            question.candidates.iter().map(|c| c.id.clone()).collect();
        let dist = Distribution::from_candidates(resp.entries, &ids)?;
        Ok((dist, resp.confidence))
    }
}
