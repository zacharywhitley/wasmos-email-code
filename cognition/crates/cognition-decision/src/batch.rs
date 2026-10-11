//! Multi-question batching over a shared state (§7).
//!
//! One state, many questions — e.g. classify a support
//! ticket's department AND urgency AND requires-human in one
//! model pass.  Backends that share KV cache across
//! questions benefit; the semantic-core shape here is
//! agnostic to that optimization.
//!
//! Each spec is answered independently — no cross-question
//! constraints (§7).  A future extension can add
//! `chained-choice` or `dependent-scoring`; keeping the
//! Phase-0 surface flat leaves room without shipping
//! semantics we can't yet honor.

use crate::{
    candidate::{Candidate, ScoreLevel},
    model::{ChoiceResult, JudgeResult, ScoreResult},
    Question,
};

/// One question in a batch, tagged with a caller-chosen
/// operation.  The tag decides which of choose / score /
/// judge the backend performs — a batch may mix all three.
#[derive(Debug, Clone)]
pub struct DecisionSpec {
    /// Caller-supplied name for the spec, echoed back in
    /// [`DecisionBatchResult::results`] so the caller can
    /// route without positional bookkeeping.
    pub key: String,
    pub op: DecisionOp,
}

/// Which projection to run for one spec.
#[derive(Debug, Clone)]
pub enum DecisionOp {
    /// Argmax over an unordered candidate set.
    Choose(Question),
    /// Expected value over an ordered rung list.
    Score {
        instructions: String,
        rungs: Vec<ScoreLevel>,
    },
    /// P(true) over a proposition.
    Judge { proposition: String },
    /// Escape hatch: caller wants the raw distribution back.
    /// Useful for building higher-order primitives (e.g.
    /// a downstream calibrator or an ensemble).
    Evaluate(Question),
}

impl DecisionOp {
    /// Question the backend actually runs.  Score gets
    /// projected into rungs-as-candidates; judge into a
    /// `{false, true}` two-candidate set.  Kept as a helper
    /// so a backend that dispatches uniformly over
    /// [`crate::DecisionModel::evaluate`] doesn't reinvent
    /// the projection rules.
    pub fn to_question(&self) -> Result<Question, crate::DecisionError> {
        match self {
            Self::Choose(q) | Self::Evaluate(q) => Ok(q.clone()),
            Self::Score { instructions, rungs } => {
                let candidates: Vec<Candidate> = rungs
                    .iter()
                    .map(|r| Candidate::with_description(&r.id, &r.description))
                    .collect();
                Question::new(instructions.clone(), candidates)
            }
            Self::Judge { proposition } => Question::new(
                proposition.clone(),
                vec![
                    Candidate::with_description("false", "The proposition is false."),
                    Candidate::with_description("true", "The proposition is true."),
                ],
            ),
        }
    }
}

/// A batch of independent questions over one shared state.
/// The state is passed to
/// [`crate::DecisionModel::evaluate`] once per spec by
/// default; backends may internally share KV cache across
/// specs when the underlying strategy supports it (§7).
#[derive(Debug, Clone)]
pub struct DecisionBatch {
    pub specs: Vec<DecisionSpec>,
}

/// One entry per spec, in the same order as [`DecisionBatch::specs`].
#[derive(Debug, Clone)]
pub struct DecisionBatchResult {
    pub results: Vec<DecisionBatchEntry>,
}

/// One decoded result, matched to a caller-supplied
/// [`DecisionSpec::key`] and the shape of its operation.
#[derive(Debug, Clone)]
pub struct DecisionBatchEntry {
    pub key: String,
    pub outcome: DecisionOutcome,
}

/// Per-spec output.  Choose returns [`ChoiceResult`], score
/// returns [`ScoreResult`], judge returns [`JudgeResult`],
/// evaluate returns the raw distribution.
#[derive(Debug, Clone)]
pub enum DecisionOutcome {
    Choose(ChoiceResult),
    Score(ScoreResult),
    Judge(JudgeResult),
    Evaluate(crate::Distribution),
}
