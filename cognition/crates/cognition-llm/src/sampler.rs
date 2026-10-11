//! §14 sampler pipeline — engine-independent semantic
//! representation.
//!
//! # What this module IS
//!
//! A canonical, engine-agnostic description of a sampler chain
//! that engines translate into their own native pipeline. The
//! spec's §14 pipeline:
//!
//! ```text
//! logits → penalties → temperature → top-k → top-p → min-p
//!        → grammar mask → sample
//! ```
//!
//! [`SamplerPipeline`] is that pipeline as data: an ordered
//! list of [`SamplerStage`] steps. `GenerationOptions` already
//! carries the individual knobs; this module builds the
//! canonical ordering + surface engines opt into when they
//! need the full pipeline shape (e.g., for logging, planner
//! ranking, or a future componentized sampler component).
//!
//! # What this module IS NOT (yet)
//!
//! A full componentized sampler — the spec's aspirational
//! shape where the sampler is a separate WIT component sitting
//! between the engine and the token consumer:
//!
//! ```text
//! engine logits → sampler component → selected token
//! ```
//!
//! That requires transferring full logit arrays across the
//! component boundary, which the spec itself flags as
//! "prohibitively expensive" for phase one. The semantic
//! representation here is the prerequisite — a component
//! sampler consumes exactly this pipeline description.
//!
//! # Engine translation
//!
//! Adapter crates like `cognition-ggml-adapter` map this
//! pipeline onto their native sampler API (llama.cpp's
//! `llama_sampler_chain_add`). The mapping is 1:1 for the
//! common stages; engines that lack a particular stage should
//! [`SamplerPipeline::filter_unsupported`] before applying.

use serde::{Deserialize, Serialize};

use crate::types::{GenerationOptions, Grammar};

/// One step in the sampler pipeline. Each variant carries the
/// parameters relevant to that stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum SamplerStage {
    /// Repetition penalty (or frequency / presence penalty
    /// composite). Applied first — before temperature — so the
    /// scale doesn't fight the penalty.
    Penalties {
        repetition: f32,
    },
    /// Grammar / structured-output mask. Sits at the FRONT of
    /// the numerical part of the chain so downstream samplers
    /// (top_k, top_p) see a constrained distribution — mixing
    /// grammar with top_k / top_p would otherwise reject
    /// already-narrowed candidates and starve the sampler.
    ///
    /// Note the ordering discrepancy vs the spec's textual
    /// example (which shows grammar AFTER min-p): the spec is
    /// a summary; llama.cpp's canonical order puts grammar
    /// first. `PipelineOrder::LlamaCppCanonical` follows that.
    Grammar { grammar: Grammar },
    /// Temperature scaling.
    Temperature { value: f32 },
    /// Top-k truncation.
    TopK { k: u32 },
    /// Top-p (nucleus) truncation.
    TopP { p: f32 },
    /// Min-p truncation.
    MinP { p: f32 },
    /// Final terminal sampler — deterministic argmax vs
    /// distribution-based sampling. `Dist` carries the seed
    /// for reproducibility.
    Dist { seed: Option<u64> },
    /// Greedy (argmax) terminal sampler — for temperature=0
    /// or explicit greedy paths.
    Greedy,
}

/// Which canonical ordering to use when materializing an
/// options→pipeline conversion.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum PipelineOrder {
    /// llama.cpp's canonical ordering — grammar FIRST, then
    /// penalties → top_k → top_p → min_p → temperature →
    /// terminal. Match the actual llama.cpp
    /// `build_sampler_chain` this crate's ggml adapter uses.
    #[default]
    LlamaCppCanonical,
    /// The spec §14 textual ordering (penalties → temp → top_k
    /// → top_p → min_p → grammar → sample). Preserved as an
    /// enum variant so callers rendering the spec's ordering
    /// for docs / diagrams can opt in.
    SpecTextual,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SamplerPipeline {
    pub stages: Vec<SamplerStage>,
}

impl SamplerPipeline {
    pub fn new(stages: Vec<SamplerStage>) -> Self {
        Self { stages }
    }

    /// Build a pipeline from a caller's [`GenerationOptions`]
    /// under the given ordering.
    ///
    /// Stages the caller didn't specify (e.g., no temperature
    /// set) are omitted from the pipeline. The terminal
    /// sampler is `Dist(seed)` when any sampling knob is set,
    /// otherwise `Greedy` — the same discipline the ggml
    /// adapter's `build_sampler_chain` uses.
    pub fn from_options(options: &GenerationOptions, order: PipelineOrder) -> Self {
        let mut penalties = None;
        if let Some(r) = options.repetition_penalty {
            if (r - 1.0).abs() > f32::EPSILON {
                penalties = Some(SamplerStage::Penalties { repetition: r });
            }
        }
        let grammar = options
            .grammar
            .clone()
            .map(|g| SamplerStage::Grammar { grammar: g });
        let temp = options
            .temperature
            .map(|value| SamplerStage::Temperature { value });
        let top_k = options.top_k.map(|k| SamplerStage::TopK { k });
        let top_p = options.top_p.map(|p| SamplerStage::TopP { p });
        let min_p = options.min_p.map(|p| SamplerStage::MinP { p });

        // Terminal — greedy iff temperature=0 with no other
        // stochastic knobs; otherwise Dist(seed).
        let is_greedy = matches!(options.temperature, Some(t) if t <= 0.0)
            && options.top_k.is_none()
            && options.top_p.is_none()
            && options.min_p.is_none();
        let terminal = if is_greedy {
            SamplerStage::Greedy
        } else if temp.is_some()
            || top_k.is_some()
            || top_p.is_some()
            || min_p.is_some()
            || penalties.is_some()
        {
            SamplerStage::Dist { seed: options.seed }
        } else {
            SamplerStage::Greedy
        };

        let ordered: Vec<Option<SamplerStage>> = match order {
            PipelineOrder::LlamaCppCanonical => {
                vec![grammar, penalties, top_k, top_p, min_p, temp, Some(terminal)]
            }
            PipelineOrder::SpecTextual => {
                vec![penalties, temp, top_k, top_p, min_p, grammar, Some(terminal)]
            }
        };

        Self {
            stages: ordered.into_iter().flatten().collect(),
        }
    }

    /// Drop stages the backend can't implement. Callers hand
    /// in a predicate that says "this backend supports this
    /// stage variant." Useful when an engine wants to run
    /// this pipeline representation through its own translator
    /// without erroring on unsupported knobs.
    pub fn filter_unsupported(
        &self,
        supported: impl Fn(&SamplerStage) -> bool,
    ) -> SamplerPipeline {
        SamplerPipeline {
            stages: self.stages.iter().filter(|s| supported(s)).cloned().collect(),
        }
    }

    /// Whether the pipeline ends with a stochastic terminal
    /// (Dist) rather than Greedy. Callers pushing determinism
    /// invariants (golden tests, speculative decoding verify
    /// path) branch on this.
    pub fn is_stochastic(&self) -> bool {
        matches!(self.stages.last(), Some(SamplerStage::Dist { .. }))
    }

    pub fn describe(&self) -> String {
        self.stages
            .iter()
            .map(|s| match s {
                SamplerStage::Penalties { repetition } => {
                    format!("penalties(rep={repetition})")
                }
                SamplerStage::Grammar { .. } => "grammar".into(),
                SamplerStage::Temperature { value } => format!("temp({value})"),
                SamplerStage::TopK { k } => format!("top_k({k})"),
                SamplerStage::TopP { p } => format!("top_p({p})"),
                SamplerStage::MinP { p } => format!("min_p({p})"),
                SamplerStage::Dist { seed } => {
                    format!("dist(seed={})", seed.map_or("none".into(), |s| s.to_string()))
                }
                SamplerStage::Greedy => "greedy".into(),
            })
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_options_produce_greedy_terminal() {
        let opts = GenerationOptions::default();
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        assert_eq!(p.stages, vec![SamplerStage::Greedy]);
        assert!(!p.is_stochastic());
    }

    #[test]
    fn temperature_only_produces_dist_terminal() {
        let opts = GenerationOptions {
            temperature: Some(0.7),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        assert!(p.is_stochastic());
        assert!(p
            .stages
            .iter()
            .any(|s| matches!(s, SamplerStage::Temperature { value } if (*value - 0.7).abs() < 1e-6)));
    }

    #[test]
    fn temperature_zero_alone_is_greedy() {
        let opts = GenerationOptions {
            temperature: Some(0.0),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        assert!(matches!(p.stages.last(), Some(SamplerStage::Greedy)));
    }

    #[test]
    fn llama_cpp_order_puts_grammar_before_penalties() {
        let opts = GenerationOptions {
            temperature: Some(0.7),
            repetition_penalty: Some(1.1),
            grammar: Some(Grammar { dialect: "gbnf".into(), bytes: vec![1] }),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        let idx_grammar = p
            .stages
            .iter()
            .position(|s| matches!(s, SamplerStage::Grammar { .. }))
            .expect("grammar present");
        let idx_penalties = p
            .stages
            .iter()
            .position(|s| matches!(s, SamplerStage::Penalties { .. }))
            .expect("penalties present");
        assert!(
            idx_grammar < idx_penalties,
            "llama.cpp canonical order puts grammar before penalties"
        );
    }

    #[test]
    fn spec_textual_order_puts_grammar_late() {
        let opts = GenerationOptions {
            temperature: Some(0.7),
            grammar: Some(Grammar { dialect: "gbnf".into(), bytes: vec![1] }),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::SpecTextual);
        let idx_grammar = p
            .stages
            .iter()
            .position(|s| matches!(s, SamplerStage::Grammar { .. }))
            .expect("grammar present");
        let idx_temp = p
            .stages
            .iter()
            .position(|s| matches!(s, SamplerStage::Temperature { .. }))
            .expect("temp present");
        assert!(idx_temp < idx_grammar);
    }

    #[test]
    fn filter_unsupported_drops_stages() {
        let opts = GenerationOptions {
            temperature: Some(0.7),
            top_k: Some(40),
            top_p: Some(0.9),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        // Simulate a backend that lacks top_k.
        let filtered = p.filter_unsupported(|s| !matches!(s, SamplerStage::TopK { .. }));
        assert!(!filtered.stages.iter().any(|s| matches!(s, SamplerStage::TopK { .. })));
        assert!(filtered
            .stages
            .iter()
            .any(|s| matches!(s, SamplerStage::TopP { .. })));
    }

    #[test]
    fn describe_produces_readable_diagram() {
        let opts = GenerationOptions {
            temperature: Some(0.7),
            top_p: Some(0.9),
            seed: Some(42),
            ..GenerationOptions::default()
        };
        let p = SamplerPipeline::from_options(&opts, PipelineOrder::LlamaCppCanonical);
        let s = p.describe();
        assert!(s.contains("top_p"));
        assert!(s.contains("temp"));
        assert!(s.contains("dist(seed=42)"));
        assert!(s.contains("→"));
    }

    #[test]
    fn stochastic_reflects_terminal_kind() {
        let greedy = SamplerPipeline::from_options(
            &GenerationOptions::default(),
            PipelineOrder::LlamaCppCanonical,
        );
        assert!(!greedy.is_stochastic());
        let dist = SamplerPipeline::from_options(
            &GenerationOptions {
                temperature: Some(0.7),
                ..GenerationOptions::default()
            },
            PipelineOrder::LlamaCppCanonical,
        );
        assert!(dist.is_stochastic());
    }
}
