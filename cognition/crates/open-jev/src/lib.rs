//! Open-Jev — Cognition's reference implementation of the
//! Phase-3 **native decision head** (see
//! docs/spec/cognition-decision.md §8, §30).
//!
//! A native head is an inference path where the model has a
//! dedicated `(state, question, candidates) → distribution`
//! output — trained under calibration loss — rather than
//! coaxing a generative LLM into scoring candidates via
//! per-candidate forward passes.  The strategy is defined in
//! `cognition_decision::strategies::native_head`; this crate
//! ships an implementer of its
//! [`NativeHeadSource`] trait.
//!
//! # Two lanes
//!
//! The crate is deliberately split into a **reference mock**
//! that ships today and a **real-weights** slot the follow-on
//! drop will fill:
//!
//!   * [`MockNativeHead`]  — deterministic scorer, no ML.
//!     Every §11 distribution invariant honored; a caller-
//!     supplied `Calibration` + `ConfidenceMethod` flow
//!     through unchanged.  Used by test suites, wasmos-compose
//!     smoke plumbing, and any pipeline that wants to exercise
//!     the NativeHead lane before a real head has been
//!     trained.
//!   * `RealNativeHead` (planned) — Qwen base + LoRA + a
//!     dedicated decision head trained under calibration
//!     loss.  Lands as its own module once weights are
//!     exported and a wasm-friendly forward-pass path is
//!     wired.  The interface stays [`NativeHeadSource`]; the
//!     switch is a build-time swap, not an API break.
//!
//! Both lanes surface via the same shape so a downstream
//! `NativeHeadStrategy` doesn't care which is behind it.
//!
//! # Determinism (mock)
//!
//! [`MockNativeHead`] takes a
//! [`Scorer`] closure the caller supplies to produce raw
//! per-candidate scores.  Softmax over those scores yields the
//! output distribution; a small entropy-derived confidence
//! scalar is attached so the ModelNative pipeline sees a
//! non-`None` value.  With the same closure the head is
//! byte-stable across runs — useful for differential tests
//! against Jevify / OpenJev fixtures.
//!
//! # Aspirational marker
//!
//! Until the real-weights lane lands the crate advertises via
//! [`is_reference_ready`] (returns `true`); the real lane
//! flips it once weights exist.  Callers can gate a "must be
//! real" test on this flag.

use std::future::Future;

use cognition_decision::strategies::{NativeHeadResponse, NativeHeadSource};
use cognition_decision::{DecisionError, Question, State};

/// Deterministic per-candidate scorer.  Takes `(state,
/// instructions, candidate-id, candidate-description)` and
/// returns a raw scalar.  Softmax over the scalars yields the
/// output distribution.
pub type Scorer = std::sync::Arc<
    dyn Fn(&State, &str, &str, Option<&str>) -> f64 + Send + Sync + 'static,
>;

/// Mock [`NativeHeadSource`] that exercises the entire native-
/// head plumbing without a real neural network.
///
/// See the module docs for the two-lane split — this is the
/// today-lane; the real-weights lane replaces the internals
/// while keeping the same trait impl.
pub struct MockNativeHead {
    scorer: Scorer,
    /// Attached confidence scalar the head reports through
    /// [`NativeHeadResponse::confidence`].  Defaults to
    /// `Some(1.0 - top_prob_gap)` at evaluate time; callers
    /// override with [`Self::with_confidence`] for
    /// determinism.
    confidence_override: Option<f64>,
}

impl std::fmt::Debug for MockNativeHead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockNativeHead")
            .field("confidence_override", &self.confidence_override)
            .finish_non_exhaustive()
    }
}

impl MockNativeHead {
    /// Build a head with a caller-supplied scorer closure.
    pub fn new<F>(scorer: F) -> Self
    where
        F: Fn(&State, &str, &str, Option<&str>) -> f64
            + Send
            + Sync
            + 'static,
    {
        Self {
            scorer: std::sync::Arc::new(scorer),
            confidence_override: None,
        }
    }

    /// A head that scores every candidate equally.  Useful
    /// as a fallback and for the "no signal available"
    /// baseline reliability diagrams need.
    pub fn uniform() -> Self {
        Self::new(|_state, _instr, _id, _desc| 0.0)
    }

    /// Fix the reported confidence to `c` regardless of the
    /// softmax margin.  Handy for round-trip tests where the
    /// caller wants deterministic confidence output.
    pub fn with_confidence(mut self, c: f64) -> Self {
        self.confidence_override = Some(c);
        self
    }

    /// Report `None` confidence — matches the
    /// no-calibration-scalar shape.
    pub fn without_confidence(mut self) -> Self {
        self.confidence_override = None;
        self
    }

    /// True once the real-weights lane exists in tree.  Today
    /// this is `false` — the reference implementation is a
    /// mock.  Callers that want to gate "run only when a real
    /// head is present" branch on this.
    pub fn is_reference_ready() -> bool {
        // Flipped in the follow-on drop that lands the real
        // Qwen + LoRA + head under its own module here.
        false
    }
}

impl NativeHeadSource for MockNativeHead {
    fn evaluate<'a>(
        &'a self,
        state: &'a State,
        question: &'a Question,
    ) -> impl Future<Output = Result<NativeHeadResponse, DecisionError>> + Send + 'a
    {
        // The scorer is sync; wrap the softmax + response
        // synthesis in a ready future to satisfy the trait.
        async move {
            if question.candidates.is_empty() {
                return Err(DecisionError::InvalidCandidates(
                    "MockNativeHead: empty candidate set".into(),
                ));
            }
            let mut raw: Vec<f64> = Vec::with_capacity(question.candidates.len());
            for c in &question.candidates {
                let score = (self.scorer)(
                    state,
                    question.instructions.as_str(),
                    c.id.as_str(),
                    c.description.as_deref(),
                );
                if !score.is_finite() {
                    return Err(DecisionError::Backend(format!(
                        "MockNativeHead scorer returned non-finite value \
                         for candidate {:?}",
                        c.id
                    )));
                }
                raw.push(score);
            }
            let probs = softmax(&raw);
            // Attach a confidence scalar derived from the
            // top-two margin so callers that don't override
            // still see a meaningful ModelNative value.
            let confidence = self
                .confidence_override
                .or_else(|| Some(top_margin_confidence(&probs)));
            let entries: Vec<(String, f64)> = question
                .candidates
                .iter()
                .zip(probs.into_iter())
                .map(|(c, p)| (c.id.clone(), p))
                .collect();
            Ok(NativeHeadResponse {
                entries,
                confidence,
            })
        }
    }
}

/// True until the real-weights lane lands.  Delegates to
/// [`MockNativeHead::is_reference_ready`] so callers can gate
/// without pinning a specific type.
pub fn is_reference_ready() -> bool {
    MockNativeHead::is_reference_ready()
}

/// Numerically-stable softmax over `raw`.  Assumes `raw`
/// non-empty; callers guarantee this before invoking (checked
/// in [`MockNativeHead::evaluate`]).
fn softmax(raw: &[f64]) -> Vec<f64> {
    let max = raw
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let mut exps: Vec<f64> = raw.iter().map(|x| (x - max).exp()).collect();
    let sum: f64 = exps.iter().sum();
    if sum == 0.0 || !sum.is_finite() {
        // Fall back to uniform if the scorer produced only
        // -infinity entries.  Preserves the §11 invariant
        // that mass sums to 1.
        let n = exps.len() as f64;
        for p in &mut exps {
            *p = 1.0 / n;
        }
    } else {
        for p in &mut exps {
            *p /= sum;
        }
    }
    exps
}

/// Confidence scalar = 1 - entropy / max_entropy.  Yields
/// `1.0` for a delta-function distribution and `0.0` for a
/// uniform distribution over the candidate set — a shape
/// [`cognition_decision::projections::project_choose`]
/// consumes cleanly.
fn top_margin_confidence(probs: &[f64]) -> f64 {
    if probs.len() < 2 {
        return 1.0;
    }
    let n = probs.len() as f64;
    let max_entropy = n.ln();
    let entropy: f64 = probs
        .iter()
        .copied()
        .filter(|p| *p > 0.0)
        .map(|p| -p * p.ln())
        .sum();
    let ratio = (entropy / max_entropy).clamp(0.0, 1.0);
    1.0 - ratio
}
