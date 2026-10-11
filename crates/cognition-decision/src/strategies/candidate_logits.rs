//! Generic **candidate-logits** strategy (§8).
//!
//! Any base LLM that can answer *"given this context, what
//! is the log-probability of this candidate string?"*
//! becomes a [`crate::DecisionModel`] via this adapter.  No
//! fine-tuning, no dedicated decision head, no
//! restructuring — the base model does one forward pass per
//! candidate (or one KV-shared pass if the source supports
//! it) and the strategy softmaxes the logprobs into a
//! [`Distribution`].
//!
//! # Why a separate strategy
//!
//! Sitting alongside `NativeHeadStrategy` (Phase 3), this
//! backend is what most callers reach for first: it works
//! today against any llama.cpp / ORT / OpenAI / vLLM-backed
//! model without new artifacts.  Its downside is
//! [`Calibration::None`] by default — a raw softmax over
//! candidate logprobs is not calibrated.  A caller who
//! needs calibrated numbers stacks a [`Calibration::Temperature`]
//! post-hoc, or uses NativeHead.

use std::future::Future;

use crate::{
    calibration::{Calibration, CalibrationMethod, ConfidenceMethod},
    candidate::{Question, State},
    distribution::Distribution,
    model::{Capabilities, DecisionModel},
    DecisionError,
};

/// Minimal interface a base LLM exposes to score candidates.
///
/// Implementers return `ln P(candidate | context)` — the
/// log-probability of the candidate string appended to the
/// context.  For a single-token candidate this is one logit
/// read; for multi-token candidates it is the sum of the
/// per-token conditional logprobs.
///
/// # Determinism
///
/// Backends may cache the context's forward pass; a caller
/// that runs many candidates against one prompt gets one KV
/// compute plus one embedding read per candidate.  The trait
/// stays context-free here so both cached and naive
/// implementations plug in identically.
pub trait LogitsSource {
    /// `ln P(candidate | context)`.  Returning a non-finite
    /// value surfaces as
    /// [`DecisionError::Backend`] at the strategy layer —
    /// the semantic core never propagates NaN into a
    /// distribution (§11).
    fn candidate_logprob<'a>(
        &'a self,
        context: &'a str,
        candidate: &'a str,
    ) -> impl Future<Output = Result<f64, DecisionError>> + Send + 'a;
}

/// [`DecisionModel`] adapter over a [`LogitsSource`] (§8).
///
/// - Renders `(state, question)` into one prompt string via
///   the built-in [`render_prompt`] convention.  Callers who
///   need a bespoke template will get a
///   `with_prompt_renderer` override in Phase 3; for now the
///   convention is documented in one place so tests and
///   real backends agree.
/// - Fetches per-candidate logprobs from the source.
/// - Applies calibration temperature (default `t = 1.0`,
///   i.e. no rescaling).
/// - Softmaxes into a [`Distribution`] using the caller's
///   candidate order — the argmax lines up with the
///   caller-declared order for tie-breaking.
///
/// Advertises `Calibration::None` unless
/// [`Self::with_temperature`] has been called.  That is the
/// honest default: raw candidate-logits softmax is a
/// probability distribution mathematically but not
/// calibrated empirically.
pub struct CandidateLogitsStrategy<S: LogitsSource> {
    source: S,
    id: String,
    name: String,
    max_candidates: usize,
    temperature: f64,
    calibration_method: CalibrationMethod,
    confidence_method: Option<ConfidenceMethod>,
}

impl<S: LogitsSource> std::fmt::Debug for CandidateLogitsStrategy<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CandidateLogitsStrategy")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("max_candidates", &self.max_candidates)
            .field("temperature", &self.temperature)
            .field("calibration_method", &self.calibration_method)
            .field("confidence_method", &self.confidence_method)
            .finish_non_exhaustive()
    }
}

impl<S: LogitsSource> CandidateLogitsStrategy<S> {
    /// Wrap a [`LogitsSource`] with default capabilities:
    /// `Calibration::None`, `TopProbability` confidence,
    /// unlimited candidate count.
    pub fn new(source: S, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            source,
            id: id.into(),
            name: name.into(),
            max_candidates: usize::MAX,
            temperature: 1.0,
            calibration_method: CalibrationMethod::None,
            confidence_method: Some(ConfidenceMethod::TopProbability),
        }
    }

    /// Apply a post-hoc temperature scaling.  `t > 1`
    /// flattens; `t < 1` sharpens.  Non-finite or
    /// non-positive `t` is refused (softmax denominator
    /// would blow up).
    pub fn with_temperature(mut self, t: f64) -> Result<Self, DecisionError> {
        if !t.is_finite() || t <= 0.0 {
            return Err(DecisionError::CalibrationFailed(format!(
                "temperature must be finite and > 0, got {t}"
            )));
        }
        self.temperature = t;
        self.calibration_method = CalibrationMethod::Temperature;
        Ok(self)
    }

    /// Cap the accepted candidate-set size.  Callers who
    /// know their source struggles above N chunk their sets
    /// against this.
    pub fn with_max_candidates(mut self, n: usize) -> Self {
        self.max_candidates = n;
        self
    }

    /// Override the advertised confidence method.
    pub fn with_confidence_method(mut self, m: Option<ConfidenceMethod>) -> Self {
        self.confidence_method = m;
        self
    }

    fn calibration(&self) -> Calibration {
        match self.calibration_method {
            CalibrationMethod::None => Calibration::None,
            CalibrationMethod::Temperature => Calibration::Temperature { t: self.temperature },
            CalibrationMethod::Platt => Calibration::Platt { a: 0.0, b: 0.0 },
            CalibrationMethod::Isotonic => Calibration::Isotonic,
            CalibrationMethod::ModelNative => Calibration::ModelNative,
        }
    }
}

impl<S: LogitsSource + Send + Sync> DecisionModel for CandidateLogitsStrategy<S> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            id: self.id.clone(),
            name: self.name.clone(),
            max_candidates: self.max_candidates,
            supports_judge_native: false,
            calibration: self.calibration(),
            calibration_method: self.calibration_method,
            confidence_method: self.confidence_method,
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
            let prompt = render_prompt(state, question);

            // Collect per-candidate logprobs, scaled by 1/t
            // for temperature calibration.  We never emit
            // NaN into a Distribution — §11 disallows it.
            // The candidate id is the target string scored
            // against the prompt: descriptions are for the
            // prompt template (so the model knows what each
            // label means), while the id is what the model
            // is expected to *emit* — and thus what we
            // measure the logprob of.  For a choose task
            // the label is typically the id itself; for
            // judge, "false" / "true".
            let mut logprobs = Vec::with_capacity(question.candidates.len());
            for cand in &question.candidates {
                let raw = self.source.candidate_logprob(&prompt, &cand.id).await?;
                if !raw.is_finite() {
                    return Err(DecisionError::backend(format!(
                        "candidate {:?} logprob is not finite ({raw})",
                        cand.id
                    )));
                }
                logprobs.push(raw / self.temperature);
            }

            // Stable softmax.
            let max = logprobs
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let exps: Vec<f64> = logprobs.iter().map(|lp| (lp - max).exp()).collect();
            let denom: f64 = exps.iter().sum();
            if !denom.is_finite() || denom <= 0.0 {
                return Err(DecisionError::backend(
                    "candidate-logits softmax denominator is not finite",
                ));
            }
            let entries: Vec<(String, f64)> = question
                .candidates
                .iter()
                .zip(exps)
                .map(|(c, e)| (c.id.clone(), e / denom))
                .collect();
            let ids: Vec<String> =
                question.candidates.iter().map(|c| c.id.clone()).collect();
            Distribution::from_candidates(entries, &ids)
        }
    }
}

/// Default prompt rendering: state → header, question →
/// footer, candidates listed inline.  The rendered string is
/// what a [`LogitsSource`] scores each candidate against.
///
/// The template is intentionally simple; Phase 3 will add a
/// pluggable renderer for models that expect a specific
/// system-prompt format (Qwen chat template, Llama INST,
/// etc.).
pub fn render_prompt(state: &State, question: &Question) -> String {
    use std::fmt::Write;
    let mut buf = String::new();
    match state {
        State::Text(t) => {
            if !t.is_empty() {
                let _ = writeln!(buf, "Context:\n{t}\n");
            }
        }
        State::Texts(ts) => {
            if !ts.is_empty() {
                buf.push_str("Context:\n");
                for t in ts {
                    let _ = writeln!(buf, "- {t}");
                }
                buf.push('\n');
            }
        }
        State::Json(j) => {
            if !j.is_empty() {
                let _ = writeln!(buf, "Context (JSON):\n{j}\n");
            }
        }
        State::Bytes(_) => {
            // Bytes states are opaque to the default
            // renderer — a real backend for a multi-modal
            // model overrides this.
            buf.push_str("Context: <binary>\n\n");
        }
    }
    let _ = writeln!(buf, "Question: {}", question.instructions);
    buf.push_str("Options:\n");
    for (i, cand) in question.candidates.iter().enumerate() {
        let desc = cand.description.as_deref().unwrap_or(&cand.id);
        let _ = writeln!(buf, "  {}. {desc}", i + 1);
    }
    buf.push_str("Answer: ");
    buf
}
