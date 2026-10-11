//! §42 Pipeline run dispatch — the missing piece that routes
//! blessed `llm-chat` / `llm-complete` / `llm-embed` /
//! `llm-rerank` StageSpecs to concrete
//! `cognition-{ggml,tvm,ort,remote}-llm-adapter` engines at
//! runtime.
//!
//! # Wire shape
//!
//! ```text
//!   PipelineRunner
//!       ↓  Stage(kind=Model, spec.id=teg:implementation/cognition/llm-chat)
//!   DispatchRegistry.route(...)
//!       ↓  DispatchTarget { runtime="cognition:ggml", verb=Chat }
//!   concrete adapter's ModelVerbs::chat(...)
//! ```
//!
//! [`DispatchRegistry`] is a lookup table keyed by StageSpec
//! id → routing rule. A pipeline runner constructs the
//! registry once at startup, then consults `route()` on every
//! Model stage. The rule tells the runner which
//! runtime-requirement to pass to `cognition-resolver` and
//! which [`ModelVerbs`] verb to invoke.
//!
//! No engine impl lives here — the registry is a pure
//! description; the runner does the actual invoke.

use crate::llm_manifest::LlmTask;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Which [`crate::ModelVerbs`] verb the runner should call.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DispatchVerb {
    Chat,
    Complete,
    Embed,
    Rerank,
}

impl DispatchVerb {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Complete => "complete",
            Self::Embed => "embed",
            Self::Rerank => "rerank",
        }
    }

    /// The [`LlmTask`] this verb requires the resolved model to
    /// advertise. Used by the runner's post-resolve check.
    pub fn required_task(self) -> LlmTask {
        match self {
            Self::Chat => LlmTask::Chat,
            Self::Complete => LlmTask::Complete,
            Self::Embed => LlmTask::Embed,
            Self::Rerank => LlmTask::Rerank,
        }
    }
}

/// Where the runner should route this stage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DispatchTarget {
    /// Runtime short-name (`"cognition:ggml"` / `"cognition:remote"`)
    /// the runner passes to the resolver. `None` = accept any
    /// runtime that satisfies the verb's task.
    pub runtime_requirement: Option<String>,
    /// Which verb to call on the resolved model.
    pub verb: DispatchVerb,
}

/// One rule mapping a stage-spec identifier to a
/// [`DispatchTarget`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DispatchRule {
    /// StageSpec id — e.g. `"teg:implementation/cognition/llm-chat"`.
    pub spec_id: String,
    pub target: DispatchTarget,
}

/// Lookup registry keyed by spec id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DispatchRegistry {
    rules: BTreeMap<String, DispatchTarget>,
}

impl DispatchRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one rule. Later `register` calls for the same
    /// spec_id replace the earlier target.
    pub fn register(&mut self, rule: DispatchRule) {
        self.rules.insert(rule.spec_id, rule.target);
    }

    /// Ergonomic overload.
    pub fn register_target(&mut self, spec_id: impl Into<String>, target: DispatchTarget) {
        self.rules.insert(spec_id.into(), target);
    }

    /// Look up the target for a stage spec.
    pub fn route(&self, spec_id: &str) -> Option<&DispatchTarget> {
        self.rules.get(spec_id)
    }

    /// True if the registry has a rule for `spec_id`.
    pub fn has(&self, spec_id: &str) -> bool {
        self.rules.contains_key(spec_id)
    }

    /// Enumerate every registered `(spec_id, target)` in
    /// deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &DispatchTarget)> {
        self.rules.iter()
    }

    /// Build the four blessed rules the LLM `cognition_pipeline::blessed`
    /// specs correspond to. Callers construct their runtime
    /// registry off this default, then add engine-specific
    /// runtime pins.
    pub fn with_cognition_llm_defaults() -> Self {
        let mut r = Self::new();
        r.register_target(
            "teg:implementation/cognition/llm-chat",
            DispatchTarget {
                runtime_requirement: None,
                verb: DispatchVerb::Chat,
            },
        );
        r.register_target(
            "teg:implementation/cognition/llm-complete",
            DispatchTarget {
                runtime_requirement: None,
                verb: DispatchVerb::Complete,
            },
        );
        r.register_target(
            "teg:implementation/cognition/llm-embed",
            DispatchTarget {
                runtime_requirement: None,
                verb: DispatchVerb::Embed,
            },
        );
        r.register_target(
            "teg:implementation/cognition/llm-rerank",
            DispatchTarget {
                runtime_requirement: None,
                verb: DispatchVerb::Rerank,
            },
        );
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_registry_routes_nothing() {
        let r = DispatchRegistry::new();
        assert!(r.route("anything").is_none());
    }

    #[test]
    fn register_and_lookup_roundtrip() {
        let mut r = DispatchRegistry::new();
        r.register_target(
            "teg:implementation/cognition/llm-chat",
            DispatchTarget {
                runtime_requirement: Some("cognition:ggml".into()),
                verb: DispatchVerb::Chat,
            },
        );
        let t = r.route("teg:implementation/cognition/llm-chat").unwrap();
        assert_eq!(t.verb, DispatchVerb::Chat);
        assert_eq!(t.runtime_requirement.as_deref(), Some("cognition:ggml"));
    }

    #[test]
    fn register_replaces() {
        let mut r = DispatchRegistry::new();
        r.register_target(
            "spec",
            DispatchTarget {
                runtime_requirement: Some("a".into()),
                verb: DispatchVerb::Chat,
            },
        );
        r.register_target(
            "spec",
            DispatchTarget {
                runtime_requirement: Some("b".into()),
                verb: DispatchVerb::Chat,
            },
        );
        assert_eq!(r.route("spec").unwrap().runtime_requirement.as_deref(), Some("b"));
    }

    #[test]
    fn defaults_carry_four_verbs() {
        let r = DispatchRegistry::with_cognition_llm_defaults();
        assert!(r.has("teg:implementation/cognition/llm-chat"));
        assert!(r.has("teg:implementation/cognition/llm-complete"));
        assert!(r.has("teg:implementation/cognition/llm-embed"));
        assert!(r.has("teg:implementation/cognition/llm-rerank"));
        // Verbs match up.
        assert_eq!(
            r.route("teg:implementation/cognition/llm-embed").unwrap().verb,
            DispatchVerb::Embed
        );
    }

    #[test]
    fn iter_is_deterministic() {
        let r = DispatchRegistry::with_cognition_llm_defaults();
        let names: Vec<&str> = r.iter().map(|(k, _)| k.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn dispatch_verb_required_task_maps() {
        assert_eq!(DispatchVerb::Chat.required_task(), LlmTask::Chat);
        assert_eq!(DispatchVerb::Complete.required_task(), LlmTask::Complete);
        assert_eq!(DispatchVerb::Embed.required_task(), LlmTask::Embed);
        assert_eq!(DispatchVerb::Rerank.required_task(), LlmTask::Rerank);
    }

    #[test]
    fn dispatch_target_serde_roundtrip() {
        let t = DispatchTarget {
            runtime_requirement: Some("cognition:remote".into()),
            verb: DispatchVerb::Chat,
        };
        let s = serde_json::to_string(&t).unwrap();
        let back: DispatchTarget = serde_json::from_str(&s).unwrap();
        assert_eq!(back, t);
    }
}
