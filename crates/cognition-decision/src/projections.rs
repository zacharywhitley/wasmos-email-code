//! Projections from a raw [`Distribution`] to the three
//! ergonomic result types (§5, §6).
//!
//! The design memo is explicit that these are derived, not
//! re-implemented: a backend produces one distribution and
//! `choose` / `score` / `judge` all come out of it.  Keeping
//! the projections in one file makes it obvious that the
//! three surface operations share a single semantic core.

use crate::{
    calibration::ConfidenceMethod,
    distribution::Distribution,
    model::{ChoiceResult, JudgeResult, ScoreResult},
    DecisionError,
};

/// Argmax projection: winner + optional confidence.
pub fn project_choose(
    dist: Distribution,
    method: Option<ConfidenceMethod>,
) -> ChoiceResult {
    let winner = dist.argmax().0.to_owned();
    let confidence = confidence_from(&dist, method);
    ChoiceResult { winner, distribution: dist, confidence }
}

/// Expected-value projection over an ordered rung list.
///
/// Rung index is the score value; the caller controls the
/// numeric scheme by choosing what to feed in.  `Σ i · P(cᵢ)`
/// with the caller-declared iteration order.
pub fn project_score(
    dist: Distribution,
    method: Option<ConfidenceMethod>,
) -> ScoreResult {
    let expected_value: f64 = dist
        .iter()
        .enumerate()
        .map(|(i, (_, p))| i as f64 * p)
        .sum();
    let confidence = confidence_from(&dist, method);
    ScoreResult { expected_value, distribution: dist, confidence }
}

/// P(true) projection over a `{false, true}` distribution.
///
/// Rejects a distribution whose ids aren't the expected
/// two.  A backend that wants to short-circuit judge (e.g.
/// via a native binary head) overrides
/// [`crate::DecisionModel::judge`] directly rather than
/// going through this helper.
pub fn project_judge(
    dist: Distribution,
    method: Option<ConfidenceMethod>,
) -> Result<JudgeResult, DecisionError> {
    let p_true = dist.get("true").ok_or_else(|| {
        DecisionError::InvalidDistribution(
            "judge distribution missing `true` entry".into(),
        )
    })?;
    if dist.get("false").is_none() {
        return Err(DecisionError::InvalidDistribution(
            "judge distribution missing `false` entry".into(),
        ));
    }
    let confidence = confidence_from(&dist, method);
    Ok(JudgeResult { p_true, distribution: dist, confidence })
}

/// Derive a scalar confidence per the model's declared
/// method (§22).  Returns `None` when the model declares no
/// method — this crate never manufactures confidence
/// silently.
///
/// `ModelNative` also returns `None` here: the native
/// confidence must come from the backend itself, so if the
/// projection layer sees `ModelNative` it means the backend
/// didn't attach one and we honestly report absence.
fn confidence_from(dist: &Distribution, method: Option<ConfidenceMethod>) -> Option<f64> {
    match method? {
        ConfidenceMethod::TopProbability => Some(dist.argmax().1),
        ConfidenceMethod::Margin => Some(dist.margin()),
        ConfidenceMethod::Entropy => Some(dist.entropy_nats()),
        ConfidenceMethod::ModelNative => None,
    }
}
