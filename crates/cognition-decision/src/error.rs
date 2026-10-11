//! Shared error taxonomy for decision inference (§21).
//!
//! Every backend uses the same variants; adapters map their
//! own errors (WIT trap, HTTP failure, missing weights) into
//! this shape.  Callers can therefore write one match arm
//! per class regardless of which strategy actually ran.

use thiserror::Error;

/// Errors returned by any [`crate::DecisionModel`].
///
/// The variants divide into three tiers, per §21:
///
/// - **Caller mistakes** (`InvalidQuestion`, `InvalidCandidates`,
///   `TooManyCandidates`, `InvalidScale`): the input violated
///   a documented invariant.  Retrying with the same input
///   will fail identically.
/// - **Backend mistakes** (`InvalidDistribution`,
///   `CalibrationFailed`): the backend produced numbers that
///   fail the invariants in §11 (probabilities in `[0, 1]`,
///   sum `≈ 1`, winners in candidate set).  These are bugs
///   in the backend, surfaced eagerly rather than swept up
///   with a normalization step.
/// - **Transient / environmental** (`Backend`, `Timeout`,
///   `Cancelled`): retry may help.  `Backend` carries a
///   free-form message from the underlying strategy.
#[derive(Debug, Error)]
pub enum DecisionError {
    /// Question text or shape is unusable (empty
    /// instructions when the backend requires them, invalid
    /// UTF-8 from a JSON payload, etc.).
    #[error("invalid question: {0}")]
    InvalidQuestion(String),

    /// Candidate list violates a shape rule: empty, contains
    /// duplicates, contains an id the backend cannot render.
    #[error("invalid candidates: {0}")]
    InvalidCandidates(String),

    /// The caller declared more candidates than the backend
    /// can score in one evaluation.  Backends advertise
    /// [`crate::Capabilities::max_candidates`]; callers
    /// should chunk larger sets or reach for a different
    /// strategy.
    #[error("too many candidates: got {got}, max {max}")]
    TooManyCandidates { got: usize, max: usize },

    /// Score scale has fewer than two rungs, or rungs with
    /// duplicate ids.
    #[error("invalid scale: {0}")]
    InvalidScale(String),

    /// Backend returned a distribution that violates one of
    /// the §11 invariants (probabilities out of `[0, 1]`,
    /// mass off by more than
    /// [`crate::distribution::SUM_EPSILON`], winner not in
    /// the candidate set).  Never rewritten silently — the
    /// backend is broken.
    #[error("invalid distribution from backend: {0}")]
    InvalidDistribution(String),

    /// Backend advertised a calibration method it then
    /// couldn't apply (missing lookup table, bad temperature,
    /// isotonic pool out of order, etc.).  Distinct from
    /// `InvalidDistribution` because the raw distribution
    /// may itself be fine.
    #[error("calibration failed: {0}")]
    CalibrationFailed(String),

    /// Free-form error from the underlying strategy.  Carry
    /// the strategy's own message verbatim so it survives
    /// the trip through the WIT boundary.
    #[error("backend: {0}")]
    Backend(String),

    /// The evaluation was still running when the deadline
    /// elapsed.  Retrying with the same input may succeed if
    /// the model is currently loading.
    #[error("timeout")]
    Timeout,

    /// The caller cancelled the request.  Terminal — retry
    /// is up to the caller.
    #[error("cancelled")]
    Cancelled,
}

impl DecisionError {
    /// Wrap an arbitrary error message from a strategy as a
    /// `Backend` variant.  Convenience for `From<&str>`-style
    /// call sites that don't want to allocate manually.
    pub fn backend(msg: impl Into<String>) -> Self {
        Self::Backend(msg.into())
    }
}
