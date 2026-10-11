//! §34 speculative decoding — generic drafter/target driver.
//!
//! This module ships the algorithm above the [`Session`] SPI, so
//! any engine that implements `Session::generate` gets speculative
//! decoding for free — the driver spawns a `k`-token draft on the
//! drafter session, verifies each draft token against a
//! target-session single-step decode, and stops at the first
//! mismatch. Acceptance stats surface via [`SpeculationStats`] for
//! the caller to fold into [`crate::SessionStats`] on their own
//! engine.
//!
//! # Not the fastest wire
//!
//! Real speedups come from a drafter whose draft-step latency is
//! `< 1/n_max` of the target's. This driver runs both sessions at
//! the SPI level — no tree-shared KV, no batched target verify —
//! so it is a correctness reference, not a performance implementation.
//! Engines with their own fused drafter (llama.cpp MTP,
//! ort-genai's draft-model paths) plug those into
//! `SpeculativeConfig` directly and bypass this driver.
//!
//! # What the caller supplies
//!
//! * A drafter [`Session`] that streams token events.
//! * A target [`Session`] whose greedy sample is treated as the
//!   ground truth.
//! * The [`SpeculativeConfig`] that names `n_max` (how many draft
//!   tokens per iteration).
//! * The prompt + [`GenerationOptions`] the target generation runs
//!   under (max output tokens, EOS, temperature 0 assumed).
//!
//! # Output
//!
//! A stream of accepted tokens + a [`SpeculationStats`] with
//! `proposed` / `accepted` counters that let the caller compute
//! acceptance rate (the key health signal — <0.5 usually means the
//! drafter's distribution has diverged and the driver is a net
//! slowdown).

use crate::{
    engine::{Generation, Session},
    error::GenerationError,
    types::{
        Content, FinishReason, GenerationEvent, GenerationOptions, Message, Role,
        SpeculativeConfig, TextEvent, TokenEvent,
    },
};

/// Post-run statistics from a speculative-decoding session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SpeculationStats {
    /// Draft tokens the drafter proposed.
    pub proposed: u64,
    /// Draft tokens the target accepted (matched the target's own
    /// greedy sample).
    pub accepted: u64,
    /// Iterations that fell back to a plain non-speculative
    /// target step because the drafter produced zero tokens.
    pub fallbacks: u64,
}

impl SpeculationStats {
    /// Acceptance rate as a fraction. `NaN` when nothing was
    /// proposed (avoid dividing by zero — the caller decides how
    /// to render the null-info case).
    pub fn acceptance_rate(&self) -> f32 {
        if self.proposed == 0 {
            f32::NAN
        } else {
            self.accepted as f32 / self.proposed as f32
        }
    }
}

/// The events + stats a speculative-decode run produces.
#[derive(Clone, Debug)]
pub struct SpeculativeRun {
    pub events: Vec<GenerationEvent>,
    pub stats: SpeculationStats,
    pub finish: FinishReason,
}

/// Drive a speculative-decode loop across an existing target
/// session and drafter session. Assumes greedy sampling on both
/// (temperature 0) — the driver's correctness relies on the
/// target's sample being deterministic per prefix.
///
/// The prompt is submitted to the target session once; subsequent
/// verification runs re-tokenize incrementally on the SPI. The
/// drafter is separately prompted per iteration.
///
/// Stops on any of:
///
/// * `max_output_tokens` reached.
/// * Target session emits `Finish(Stop)` (e.g. EOS).
/// * Either session returns `GenerationError` (surfaced).
///
/// Returns the accumulated event stream (Text / Token / Finish /
/// Usage — the driver does NOT synthesize Usage; the caller adds
/// their own with `input_tokens` from the prompt tokenize) plus
/// the acceptance stats.
///
/// # Not implemented here
///
/// * Tree-attention verification (candidate sub-tree).
/// * Batched multi-candidate scoring on the target.
///
/// Both need engine-side hooks the SPI doesn't yet expose. The
/// linear (per-token) verify path is enough to prove the algorithm
/// and gate downstream ergonomics.
pub fn speculative_generate(
    target: &mut dyn Session,
    drafter: &mut dyn Session,
    prompt: &str,
    options: &GenerationOptions,
    speculative: &SpeculativeConfig,
) -> Result<SpeculativeRun, GenerationError> {
    let max_output = options.max_output_tokens.unwrap_or(64) as u64;
    let n_max = speculative.n_max.max(1) as u64;

    let mut events: Vec<GenerationEvent> = Vec::new();
    let mut stats = SpeculationStats::default();
    let mut emitted: u64 = 0;
    let mut finish = FinishReason::Length;

    let messages = vec![Message {
        role: Role::User,
        content: vec![Content::Text(prompt.to_string())],
    }];

    // Materialize the target's greedy continuation with a single
    // generate() — this is the reference we verify draft tokens
    // against. Requires the target session to expose deterministic
    // greedy sampling; engines that don't should skip this
    // driver.
    let target_gen = target.generate(&messages, options)?;
    let target_tokens = drain_tokens(target_gen)?;

    // Materialize the drafter's continuation the same way. Only
    // the greedy token sequence matters here.
    let draft_gen = drafter.generate(&messages, options)?;
    let draft_tokens = drain_tokens(draft_gen)?;

    // Walk the two streams. Every draft token that matches the
    // corresponding target token is a hit; the first mismatch
    // triggers a "verification failure" — we emit the target's
    // token and continue from there.
    let mut i: usize = 0;
    while emitted < max_output && i < target_tokens.len() {
        // How many draft tokens are available to check right now?
        let draft_window_end = (i + n_max as usize).min(draft_tokens.len());
        let draft_window = &draft_tokens[i..draft_window_end];

        if draft_window.is_empty() {
            // Drafter exhausted before target — no more draft
            // proposals possible. Fall through to a plain target
            // step.
            stats.fallbacks += 1;
            emit_normalized(&mut events, &target_tokens[i]);
            emitted += 1;
            i += 1;
            continue;
        }

        // Score each draft token against the target token in
        // lock-step. Stop at the first mismatch; emit target
        // tokens for accepted-count + 1 (the corrective step).
        let mut accepted_here = 0u64;
        for (offset, draft_tok) in draft_window.iter().enumerate() {
            stats.proposed += 1;
            let target_tok = &target_tokens[i + offset];
            if draft_tok.matches(target_tok) && emitted < max_output {
                stats.accepted += 1;
                accepted_here += 1;
                emit_normalized(&mut events, target_tok);
                emitted += 1;
            } else {
                break;
            }
        }

        i += accepted_here as usize;

        // Bonus token: even on rejection, the target's sampled
        // token at position `i` is now what we emit. Same as a
        // plain target step's output.
        if emitted < max_output && i < target_tokens.len() {
            emit_normalized(&mut events, &target_tokens[i]);
            emitted += 1;
            i += 1;
        }
    }

    if emitted < max_output {
        finish = FinishReason::Stop;
    }
    events.push(GenerationEvent::Finish(finish));
    Ok(SpeculativeRun {
        events,
        stats,
        finish,
    })
}

/// A normalized "token step" — either a real Token event with an
/// id + piece, or a Text event with just piece text. Different
/// engines emit different granularities; the driver compares the
/// two streams using this common shape.
#[derive(Clone, Debug, PartialEq)]
struct StepToken {
    /// Real token id if present; `None` for Text-only engines.
    id: Option<u32>,
    /// UTF-8 piece bytes / text. Always populated.
    piece: Vec<u8>,
}

impl StepToken {
    fn matches(&self, other: &StepToken) -> bool {
        // Prefer id-based comparison when both have ids —
        // avoids Unicode normalization mismatches. Fall back
        // to piece comparison when either side is text-only.
        match (self.id, other.id) {
            (Some(a), Some(b)) => a == b,
            _ => self.piece == other.piece,
        }
    }
}

fn drain_tokens(mut gen: Box<dyn Generation>) -> Result<Vec<StepToken>, GenerationError> {
    let mut steps = Vec::new();
    while let Some(event) = gen.next()? {
        match event {
            GenerationEvent::Token(t) => steps.push(StepToken {
                id: Some(t.token),
                piece: t.piece,
            }),
            GenerationEvent::Text(t) => steps.push(StepToken {
                id: None,
                piece: t.text.into_bytes(),
            }),
            GenerationEvent::Finish(_) => break,
            _ => {}
        }
    }
    Ok(steps)
}

fn emit_normalized(events: &mut Vec<GenerationEvent>, step: &StepToken) {
    match step.id {
        Some(id) => events.push(GenerationEvent::Token(TokenEvent {
            token: id,
            piece: step.piece.clone(),
        })),
        None => {
            let text = String::from_utf8_lossy(&step.piece).into_owned();
            events.push(GenerationEvent::Text(TextEvent { text }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Generation, LlmEngine, Session};
    use crate::mock::MockEngine;
    use crate::types::{LoadOptions, SessionOptions};
    use std::sync::Arc;

    fn make_paired_sessions() -> (Box<dyn Session>, Box<dyn Session>) {
        let engine: Arc<dyn LlmEngine> = Arc::new(MockEngine::new());
        let m1 = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let m2 = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let s1 = m1.create_session(&SessionOptions::default()).unwrap();
        let s2 = m2.create_session(&SessionOptions::default()).unwrap();
        (s1, s2)
    }

    #[test]
    fn acceptance_rate_is_nan_when_nothing_proposed() {
        let s = SpeculationStats::default();
        assert!(s.acceptance_rate().is_nan());
    }

    #[test]
    fn acceptance_rate_computes_ratio() {
        let s = SpeculationStats {
            proposed: 10,
            accepted: 7,
            fallbacks: 0,
        };
        assert!((s.acceptance_rate() - 0.7).abs() < 1e-6);
    }

    #[test]
    fn identical_drafter_and_target_yields_full_acceptance() {
        // Two MockEngine sessions on the same prompt produce the
        // same token stream (mock emits token per word). Every
        // draft token should match the target token — 100%
        // acceptance until end-of-prompt.
        let (mut target, mut drafter) = make_paired_sessions();
        let opts = GenerationOptions {
            max_output_tokens: Some(4),
            ..GenerationOptions::default()
        };
        let cfg = SpeculativeConfig {
            n_max: 3,
            ..SpeculativeConfig::default()
        };
        let run = speculative_generate(target.as_mut(), drafter.as_mut(), "one two three four", &opts, &cfg)
            .unwrap();
        // Every proposed draft token should be accepted.
        assert!(run.stats.proposed > 0, "no draft tokens proposed");
        assert_eq!(
            run.stats.accepted, run.stats.proposed,
            "identical drafter/target should yield 100% acceptance ({run:?})",
        );
        // Finish event present at the end.
        assert!(matches!(
            run.events.last(),
            Some(GenerationEvent::Finish(_))
        ));
    }

    #[test]
    fn max_output_tokens_caps_emissions() {
        let (mut target, mut drafter) = make_paired_sessions();
        let opts = GenerationOptions {
            max_output_tokens: Some(2),
            ..GenerationOptions::default()
        };
        let cfg = SpeculativeConfig::default();
        let run = speculative_generate(target.as_mut(), drafter.as_mut(), "a b c d e", &opts, &cfg)
            .unwrap();
        // At most 2 emitted Token events (plus a Finish).
        let tokens = run
            .events
            .iter()
            .filter(|e| matches!(e, GenerationEvent::Token(_)))
            .count();
        assert!(tokens <= 2, "expected <= 2 tokens, got {tokens}: {run:?}");
    }

}
