//! Cognition semantic capability: **typed probabilistic decision
//! inference**.
//!
//! A decision differs from a generation in a fundamental way:
//!
//! ```text
//!     generative:  state → tokens
//!     decision:    state × question × answer-space → distribution
//! ```
//!
//! The caller declares the allowable solution space up front.
//! The model evaluates that space and returns probabilities over
//! it.
//!
//! # Public surface
//!
//! Three ergonomic operations, plus a batch form:
//!
//! - [`DecisionModel::choose`]  — closed unordered alternatives
//! - [`DecisionModel::score`]   — closed ordered alternatives + expected value
//! - [`DecisionModel::judge`]   — probability a proposition is true
//! - [`DecisionModel::decide`]  — multi-question batch over shared state
//!
//! # Canonical primitive
//!
//! All three ergonomic operations are projections over a single
//! underlying primitive:
//!
//! ```text
//!     evaluate(state, question, candidates) → distribution
//! ```
//!
//! [`DecisionModel::evaluate`] is what backends implement.  The
//! projections live in [`projections`] and derive `choose`,
//! `score`, `judge` from that one call — see §5 of the design memo.
//!
//! # Invariants
//!
//! Every returned [`Distribution`] satisfies:
//!
//! - Every probability is in `[0, 1]`
//! - The probabilities sum to `1.0` within a small epsilon
//!   ([`distribution::SUM_EPSILON`])
//! - Every winner is in the caller's candidate set
//! - Score projections stay within the declared ordinal scale
//!
//! Backends that produce output violating these invariants
//! surface an [`error::DecisionError::InvalidDistribution`]
//! rather than silently returning bogus numbers.  See §21 of the
//! design memo.
//!
//! # Calibration
//!
//! A softmax score is **not** automatically a calibrated
//! probability.  Every model advertises its
//! [`calibration::Calibration`] shape in
//! [`Capabilities`]; the generic candidate-logits adapter
//! defaults to `Calibration::None` rather than pretending
//! otherwise.  See §10 of the design memo.

pub mod batch;
pub mod calibration;
pub mod candidate;
pub mod distribution;
pub mod error;
pub mod eval;
pub mod jev;
pub mod model;
pub mod projections;
pub mod strategies;

pub use batch::{DecisionBatch, DecisionBatchResult, DecisionSpec};
pub use calibration::{Calibration, CalibrationMethod, ConfidenceMethod};
pub use candidate::{Candidate, Question, ScoreLevel, State};
pub use distribution::{Distribution, Probability};
pub use error::DecisionError;
pub use eval::{
    CalibrationReport, DifferentialReport, DifferentialSample, EvalSample,
    ReliabilityBin,
};
pub use model::{Capabilities, ChoiceResult, DecisionModel, JudgeResult, ScoreResult};
