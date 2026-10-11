//! Jev / System One naming compatibility (§33).
//!
//! Cognition's neutral vocabulary is `judge` / `choose` /
//! `score` (§3, §4).  Jev tradition uses `noul` / `pravda` /
//! `stat` for the same three operations.  Rather than fork
//! the surface in two directions, this module offers a thin
//! naming adapter so callers coming from Jev keep their
//! vocabulary without a semantic change.
//!
//! # What this module IS
//!
//! - [`JevExt`] — extension trait adding `noul` / `pravda` /
//!   `stat` to every [`DecisionModel`] implementer.  Each
//!   delegates directly to the canonical Cognition op.
//! - [`NoulResult`] / [`PravdaResult`] / [`StatResult`] —
//!   Jev-idiomatic wrappers around [`JudgeResult`] /
//!   [`ChoiceResult`] / [`ScoreResult`].  Same underlying
//!   data, Jev-named accessors, no allocation on conversion.
//!
//! # What this module IS NOT
//!
//! - A separate trait hierarchy.  There is one
//!   [`DecisionModel`]; Jev vocabulary is a set of aliases,
//!   not a parallel abstraction.
//! - The `@tegmentum/cognition-jev` JavaScript shim.  That
//!   ships in its own package under `js/` and mirrors this
//!   Rust surface at the WIT / JS boundary.
//!
//! # Design memo (§33)
//!
//! > Compatibility target: Jev / System One semantics.
//! > Open-Jev is the phase-3 reference implementation.
//! > OpenJev + Jevify serve as differential-test oracles.
//!
//! The Rust surface stays generic (`judge` / `choose` /
//! `score` internally); this module is the outer boundary
//! where the mapping lives, so future Cognition-native
//! bindings aren't shackled to Jev naming.
//!
//! # Symmetry
//!
//! Every canonical result type has a Jev-vocabulary sibling
//! wrapper.  Every wrapper exposes accessors for **all** the
//! fields of the wrapped type, not just the headline field:
//!
//! | Canonical         | Jev alias        | Headline accessor       |
//! |-------------------|------------------|-------------------------|
//! | [`JudgeResult`]   | [`NoulResult`]   | [`NoulResult::p`]       |
//! | [`ChoiceResult`]  | [`PravdaResult`] | [`PravdaResult::winner`]|
//! | [`ScoreResult`]   | [`StatResult`]   | [`StatResult::expected`]|
//!
//! All three wrappers additionally expose `confidence()` and
//! `distribution()` so callers who follow the Jev vocabulary
//! don't have to reach into `.0` for the shared fields.

use std::future::Future;

use crate::{
    candidate::State,
    distribution::Distribution,
    model::{ChoiceResult, DecisionModel, JudgeResult, ScoreResult},
    Candidate, DecisionError, Question, ScoreLevel,
};

// ── Result wrappers ──────────────────────────────────────────────────

/// Jev-idiomatic view of a [`JudgeResult`].
///
/// Underlying data is the same; only the field vocabulary
/// differs.  Convert back to the neutral shape with
/// [`Self::into_judge_result`].
#[derive(Debug, Clone, PartialEq)]
pub struct NoulResult(pub JudgeResult);

impl NoulResult {
    /// Jev spelling for `p_true` — the probability the
    /// proposition holds.
    pub fn p(&self) -> f64 {
        self.0.p_true
    }

    /// Confidence scalar the model advertised (see §22
    /// `ConfidenceMethod`); `None` if the model declined to
    /// produce one.  Same value as `judge_result.confidence`.
    pub fn confidence(&self) -> Option<f64> {
        self.0.confidence
    }

    /// Full two-entry distribution over `("false", "true")`.
    /// Callers who want to inspect both probabilities
    /// (rather than trust the projected scalar) read from
    /// here.
    pub fn distribution(&self) -> &Distribution {
        &self.0.distribution
    }

    /// Convert back to the neutral shape.  No allocation —
    /// this is a move.
    pub fn into_judge_result(self) -> JudgeResult {
        self.0
    }
}

impl From<JudgeResult> for NoulResult {
    fn from(r: JudgeResult) -> Self {
        Self(r)
    }
}

/// Jev-idiomatic view of a [`ChoiceResult`] — the winner over
/// an unordered candidate set.
///
/// Convert back to the neutral shape with
/// [`Self::into_choice_result`].
#[derive(Debug, Clone, PartialEq)]
pub struct PravdaResult(pub ChoiceResult);

impl PravdaResult {
    /// Winning candidate's id — same string as
    /// `ChoiceResult::winner`.
    pub fn winner(&self) -> &str {
        &self.0.winner
    }

    /// Confidence scalar the model advertised; `None` if the
    /// model declined to produce one.
    pub fn confidence(&self) -> Option<f64> {
        self.0.confidence
    }

    /// Full distribution over the caller's candidate set.
    pub fn distribution(&self) -> &Distribution {
        &self.0.distribution
    }

    /// Convert back to the neutral shape.  Move, no allocation.
    pub fn into_choice_result(self) -> ChoiceResult {
        self.0
    }
}

impl From<ChoiceResult> for PravdaResult {
    fn from(r: ChoiceResult) -> Self {
        Self(r)
    }
}

/// Jev-idiomatic view of a [`ScoreResult`] — the expected
/// value over an ordered rung set.
///
/// Convert back to the neutral shape with
/// [`Self::into_score_result`].
#[derive(Debug, Clone, PartialEq)]
pub struct StatResult(pub ScoreResult);

impl StatResult {
    /// Jev spelling for `expected_value`.
    pub fn expected(&self) -> f64 {
        self.0.expected_value
    }

    /// Confidence scalar the model advertised.
    pub fn confidence(&self) -> Option<f64> {
        self.0.confidence
    }

    /// Full distribution over the rung set.
    pub fn distribution(&self) -> &Distribution {
        &self.0.distribution
    }

    /// Convert back to the neutral shape.  Move, no allocation.
    pub fn into_score_result(self) -> ScoreResult {
        self.0
    }
}

impl From<ScoreResult> for StatResult {
    fn from(r: ScoreResult) -> Self {
        Self(r)
    }
}

// ── Extension trait ──────────────────────────────────────────────────

/// Jev-vocabulary extension over [`DecisionModel`].
///
/// - `noul` ↔ `judge` (P(true) over a proposition).
/// - `pravda` ↔ `choose` (winner over unordered candidates).
///   Jev historically used `pravda` for the "which one is
///   the case" call.
/// - `stat` ↔ `score` (expected value over ordered rungs).
///
/// All three delegate directly to the canonical op and wrap
/// the neutral result in a Jev-vocabulary type — no
/// re-implementation, no semantic drift.  A caller who wants
/// the neutral shape back calls `into_*_result()` on the
/// wrapper.
pub trait JevExt: DecisionModel {
    /// Jev alias for [`DecisionModel::judge`].
    fn noul<'a>(
        &'a self,
        state: &'a State,
        proposition: &'a str,
    ) -> impl Future<Output = Result<NoulResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move { self.judge(state, proposition).await.map(NoulResult::from) }
    }

    /// Jev alias for [`DecisionModel::choose`].
    fn pravda<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<PravdaResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move { self.choose(state, question).await.map(PravdaResult::from) }
    }

    /// Jev alias for [`DecisionModel::score`].
    fn stat<'a>(
        &'a self,
        state: &'a State,
        instructions: &'a str,
        rungs: &'a [ScoreLevel],
    ) -> impl Future<Output = Result<StatResult, DecisionError>> + Send + 'a
    where
        Self: Sync,
    {
        async move {
            self.score(state, instructions, rungs)
                .await
                .map(StatResult::from)
        }
    }
}

/// Blanket impl — any [`DecisionModel`] gets `noul` /
/// `pravda` / `stat` for free.
impl<T: DecisionModel + ?Sized> JevExt for T {}

// ── Ergonomic builders ───────────────────────────────────────────────

/// Jev-style [`Question`] builder — takes candidates as a
/// simple `&[&str]` list, echoing Jev's ergonomics.
///
/// Purely a convenience wrapper around [`Question::new`];
/// no semantic difference.
pub fn question(
    instructions: impl Into<String>,
    candidates: &[&str],
) -> Result<Question, DecisionError> {
    Question::new(instructions, candidates.iter().copied().map(Candidate::new))
}

/// Jev-style [`ScoreLevel`] list builder — takes a slice of
/// `(id, description)` pairs.  Convenience wrapper; the
/// canonical [`ScoreLevel::new`] is available directly for
/// callers who want per-level control.
pub fn rungs<I, S1, S2>(entries: I) -> Vec<ScoreLevel>
where
    I: IntoIterator<Item = (S1, S2)>,
    S1: Into<String>,
    S2: Into<String>,
{
    entries
        .into_iter()
        .map(|(id, desc)| ScoreLevel::new(id.into(), desc.into()))
        .collect()
}
