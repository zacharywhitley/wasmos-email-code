//! §39 stop-criteria composer.
//!
//! Cognition-LLM already carries [`GenerationOptions::stop`] +
//! [`GenerationOptions::max_output_tokens`], but engines each
//! implement their own ad-hoc stop-checking. §39 calls out
//! "stop-token processing" and "minimum length" as first-class
//! reusable generation components; this module gives them an
//! engine-independent semantic representation matching the
//! `SamplerPipeline` pattern:
//!
//! - Data (`StopCriterion` variants) — an ordered list of typed
//!   criteria the caller composes.
//! - Evaluator (`StopChecker`) — accumulates decoded tokens /
//!   strings and reports which criterion tripped.
//! - Adapter shim (`from_options`) — turns the flat
//!   `GenerationOptions` fields into a canonical criteria list.
//!
//! Engines that want to keep their own checker can still consult
//! [`StopChecker::describe`] for logging or use the module
//! purely for planner ranking. The `types::FinishReason` enum
//! carries the reason each criterion maps to.

use serde::{Deserialize, Serialize};

use crate::types::{FinishReason, GenerationOptions};

/// One stop criterion in the composed chain.
///
/// The variants intentionally cover §39's initial list:
/// stop-token processing (via [`Self::StopString`] +
/// [`Self::EosToken`]) and minimum length (implicit via
/// [`Self::MaxTokens`] + [`Self::MinTokens`] guard).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum StopCriterion {
    /// Terminate when the running decoded text ends with any
    /// of `strings`. Matches Transformers.js's `stop`
    /// parameter and OpenAI's `stop: [...]`.
    StopString { strings: Vec<String> },
    /// Terminate when a specific EOS token id is produced.
    /// Kept separate from `StopString` because engines can
    /// short-circuit at the token level without decoding.
    EosToken { token: u32 },
    /// Terminate after `n` tokens have been generated
    /// (`GenerationOptions::max_output_tokens`).
    MaxTokens { n: u32 },
    /// Suppress ALL other terminating criteria until at least
    /// `n` tokens have been generated. Implements §39's
    /// "minimum length" as a guard on the composed chain.
    MinTokens { n: u32 },
    /// Terminate when the caller-supplied
    /// [`crate::cancel::CancelSignal`] fires. Not something a
    /// pipeline builds itself — the runtime injects it. Present
    /// here so `describe()` covers the full stop surface.
    Cancel,
}

impl StopCriterion {
    /// Which [`FinishReason`] this criterion maps to. Used by
    /// engines when they report the finish reason on the last
    /// TokenEvent.
    pub fn finish_reason(&self) -> FinishReason {
        match self {
            Self::StopString { .. } => FinishReason::Stop,
            Self::EosToken { .. } => FinishReason::Stop,
            Self::MaxTokens { .. } => FinishReason::Length,
            Self::MinTokens { .. } => FinishReason::Length,
            Self::Cancel => FinishReason::Cancelled,
        }
    }
}

/// The composed criteria + a running accumulator.
///
/// Feed each newly produced (token, decoded_delta) pair through
/// [`Self::step`]; on the first tripping criterion, the checker
/// returns `Some(FinishReason)` and the engine stops.
#[derive(Clone, Debug, Default)]
pub struct StopChecker {
    criteria: Vec<StopCriterion>,
    n_generated: u32,
    running: String,
}

impl StopChecker {
    /// Build a checker with no criteria — every step returns
    /// `None`. Convenience for engines that layer their own
    /// checks on top.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build a checker with the supplied criteria in the order
    /// given. `MinTokens` still guards regardless of position;
    /// otherwise the first tripping criterion wins.
    pub fn new(criteria: Vec<StopCriterion>) -> Self {
        Self {
            criteria,
            n_generated: 0,
            running: String::new(),
        }
    }

    /// Build from a canonical [`GenerationOptions`].
    ///
    /// Ordering: MaxTokens → StopString → EosToken (if any).
    /// [`GenerationOptions::stop`] is a single StopString
    /// criterion carrying every string.
    pub fn from_options(options: &GenerationOptions, eos_token: Option<u32>) -> Self {
        let mut criteria = Vec::new();
        if let Some(n) = options.max_output_tokens {
            criteria.push(StopCriterion::MaxTokens { n });
        }
        if !options.stop.is_empty() {
            criteria.push(StopCriterion::StopString {
                strings: options.stop.clone(),
            });
        }
        if let Some(token) = eos_token {
            criteria.push(StopCriterion::EosToken { token });
        }
        Self::new(criteria)
    }

    /// One step: record that `token` was generated and
    /// `decoded` is the accumulated text delta for it. Returns
    /// `Some(reason)` if a criterion tripped.
    pub fn step(&mut self, token: u32, decoded: &str) -> Option<FinishReason> {
        self.n_generated = self.n_generated.saturating_add(1);
        self.running.push_str(decoded);

        // MinTokens guard: no criterion trips until we're past
        // the floor.
        let floor = self
            .criteria
            .iter()
            .filter_map(|c| match c {
                StopCriterion::MinTokens { n } => Some(*n),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        if self.n_generated <= floor {
            return None;
        }

        for c in &self.criteria {
            match c {
                StopCriterion::MinTokens { .. } => continue,
                StopCriterion::Cancel => continue,
                StopCriterion::MaxTokens { n } => {
                    if self.n_generated >= *n {
                        return Some(FinishReason::Length);
                    }
                }
                StopCriterion::StopString { strings } => {
                    for s in strings {
                        if !s.is_empty() && self.running.ends_with(s) {
                            return Some(FinishReason::Stop);
                        }
                    }
                }
                StopCriterion::EosToken { token: t } => {
                    if token == *t {
                        return Some(FinishReason::Stop);
                    }
                }
            }
        }
        None
    }

    /// How many tokens have been observed by `step` so far.
    pub fn n_generated(&self) -> u32 {
        self.n_generated
    }

    /// Reset the checker's running state without touching the
    /// criteria list. Callers use this between multi-turn
    /// generations that share stop config.
    pub fn reset(&mut self) {
        self.n_generated = 0;
        self.running.clear();
    }

    /// The composed criteria list, verbatim. Adapter crates
    /// consume this to build engine-native stop chains.
    pub fn criteria(&self) -> &[StopCriterion] {
        &self.criteria
    }

    /// Human-readable summary for logging.
    pub fn describe(&self) -> String {
        let mut s = String::from("stop:");
        for c in &self.criteria {
            s.push(' ');
            s.push_str(&match c {
                StopCriterion::MaxTokens { n } => format!("max({n})"),
                StopCriterion::MinTokens { n } => format!("min({n})"),
                StopCriterion::StopString { strings } => format!("stop({})", strings.len()),
                StopCriterion::EosToken { token } => format!("eos({token})"),
                StopCriterion::Cancel => "cancel".to_string(),
            });
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_tokens_trips_on_nth_call() {
        let mut c = StopChecker::new(vec![StopCriterion::MaxTokens { n: 3 }]);
        assert!(c.step(1, "a").is_none());
        assert!(c.step(2, "b").is_none());
        assert_eq!(c.step(3, "c"), Some(FinishReason::Length));
    }

    #[test]
    fn stop_string_matches_suffix() {
        let mut c = StopChecker::new(vec![StopCriterion::StopString {
            strings: vec!["<end>".into()],
        }]);
        assert!(c.step(1, "hi ").is_none());
        assert!(c.step(2, "there").is_none());
        assert_eq!(c.step(3, "<end>"), Some(FinishReason::Stop));
    }

    #[test]
    fn stop_string_matches_across_tokens() {
        let mut c = StopChecker::new(vec![StopCriterion::StopString {
            strings: vec!["<eos>".into()],
        }]);
        assert!(c.step(1, "<").is_none());
        assert!(c.step(2, "eo").is_none());
        assert_eq!(c.step(3, "s>"), Some(FinishReason::Stop));
    }

    #[test]
    fn stop_string_skips_empty() {
        let mut c = StopChecker::new(vec![StopCriterion::StopString {
            strings: vec!["".into(), "!".into()],
        }]);
        assert!(c.step(1, "hello").is_none());
        assert_eq!(c.step(2, "!"), Some(FinishReason::Stop));
    }

    #[test]
    fn eos_token_trips_on_id() {
        let mut c = StopChecker::new(vec![StopCriterion::EosToken { token: 2 }]);
        assert!(c.step(1, "hi").is_none());
        assert_eq!(c.step(2, ""), Some(FinishReason::Stop));
    }

    #[test]
    fn min_tokens_gates_all_stop_criteria() {
        let mut c = StopChecker::new(vec![
            StopCriterion::MinTokens { n: 5 },
            StopCriterion::StopString {
                strings: vec!["end".into()],
            },
            StopCriterion::EosToken { token: 42 },
        ]);
        // Without MinTokens this would trip on step 1.
        for i in 1..=5 {
            assert!(
                c.step(42, "end").is_none(),
                "should not trip yet at step {i}"
            );
        }
        // Once we're past the floor, EITHER pending criterion
        // trips on the next input.
        assert_eq!(c.step(42, "end"), Some(FinishReason::Stop));
    }

    #[test]
    fn from_options_composes_max_tokens_and_stop() {
        let opts = GenerationOptions {
            max_output_tokens: Some(50),
            stop: vec!["</s>".into()],
            ..Default::default()
        };
        let checker = StopChecker::from_options(&opts, Some(2));
        assert_eq!(
            checker.criteria(),
            &[
                StopCriterion::MaxTokens { n: 50 },
                StopCriterion::StopString {
                    strings: vec!["</s>".into()]
                },
                StopCriterion::EosToken { token: 2 },
            ]
        );
    }

    #[test]
    fn describe_shows_composed_chain() {
        let checker = StopChecker::new(vec![
            StopCriterion::MinTokens { n: 4 },
            StopCriterion::MaxTokens { n: 100 },
            StopCriterion::StopString {
                strings: vec!["a".into(), "b".into()],
            },
        ]);
        assert_eq!(checker.describe(), "stop: min(4) max(100) stop(2)");
    }

    #[test]
    fn reset_clears_running_state() {
        let mut c = StopChecker::new(vec![StopCriterion::MaxTokens { n: 2 }]);
        assert!(c.step(1, "a").is_none());
        c.reset();
        assert_eq!(c.n_generated(), 0);
        // After reset, we're back at zero — takes 2 more steps to trip.
        assert!(c.step(1, "a").is_none());
        assert_eq!(c.step(2, "b"), Some(FinishReason::Length));
    }

    #[test]
    fn empty_checker_never_trips() {
        let mut c = StopChecker::empty();
        for i in 0..100 {
            assert!(c.step(i, "x").is_none());
        }
    }

    #[test]
    fn criterion_finish_reason_map() {
        assert_eq!(
            StopCriterion::MaxTokens { n: 1 }.finish_reason(),
            FinishReason::Length
        );
        assert_eq!(
            StopCriterion::StopString { strings: vec![] }.finish_reason(),
            FinishReason::Stop
        );
        assert_eq!(
            StopCriterion::EosToken { token: 0 }.finish_reason(),
            FinishReason::Stop
        );
        assert_eq!(StopCriterion::Cancel.finish_reason(), FinishReason::Cancelled);
    }
}
