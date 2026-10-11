//! §7 Core model interface — LLM-specific `chat / complete /
//! embed / rerank` verbs.
//!
//! The base `cognition-model` crate ships the *non-LLM* model
//! resource; this module lifts that shape into the four verbs
//! §7 specifies for LLMs. Every verb is a pure Rust builder
//! that a caller feeds a loaded model to; the model runs it
//! through its underlying [`crate::LlmEngine`] session.
//!
//! # Wire shape
//!
//! ```text
//!   model.chat(messages, opts) -> ChatOutcome
//!   model.complete(prompt, opts) -> CompleteOutcome
//!   model.embed(inputs, opts) -> EmbedOutcome
//!   model.rerank(query, docs, opts) -> RerankOutcome
//! ```
//!
//! `chat` and `complete` return a token stream that the caller
//! folds into a final string. `embed` and `rerank` return
//! deterministic vectors + scores.
//!
//! No engine impl lives here — the module ships the request /
//! response records + a small [`ModelVerbs`] trait Backend
//! adapters implement. Concrete backends
//! (`cognition-ggml-adapter`, `cognition-remote-adapter`, ...)
//! attach the trait on top of their existing `LlmEngine` impl.

use crate::types::{GenerationOptions, Message};
use serde::{Deserialize, Serialize};

/// One completed chat turn — the finished assistant message
/// plus a rollup of the streaming events that produced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatOutcome {
    /// The assembled assistant response — every emitted text
    /// token concatenated in emit order.
    pub text: String,
    /// Terminal `finish-reason` from the underlying generation
    /// event stream (`"stop"` / `"length"` / `"cancelled"` /
    /// engine-specific).
    pub finish_reason: String,
    /// Optional structured usage record when the backend
    /// emitted a `UsageEvent`.
    pub usage: Option<UsageRecord>,
}

/// Same shape as [`ChatOutcome`] — completion returns raw text
/// against a raw prompt, no chat template involved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompleteOutcome {
    pub text: String,
    pub finish_reason: String,
    pub usage: Option<UsageRecord>,
}

/// One embedding vector per input, in caller order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbedOutcome {
    pub vectors: Vec<Vec<f32>>,
    /// Dimensionality — every vector shares this length.
    pub dim: u32,
    /// Optional model-declared embedding kind
    /// (`"sentence"` / `"token"` / `"passage"` / `"query"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// One rerank score per document, in caller order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RerankOutcome {
    /// Score per document — higher = more relevant.
    pub scores: Vec<f32>,
    /// Optional pre-sorted permutation of the input docs from
    /// most- to least-relevant. `None` when the backend didn't
    /// pre-sort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranking: Option<Vec<u32>>,
}

/// Usage record for a completed generation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_ms: Option<f64>,
}

/// Deterministic embedding options.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EmbedOptions {
    /// Optional embedding kind for backends that expose more
    /// than one (`"passage"` vs `"query"` in dense-retrieval).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// L2-normalize the returned vectors when the backend
    /// supports it. Default: `None` (backend picks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalize: Option<bool>,
    /// Optional dimensionality override — used by Matryoshka
    /// embeddings that support prefix truncation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dim: Option<u32>,
}

/// Rerank options.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RerankOptions {
    /// If set, only score the top-N documents (the backend may
    /// apply an early-exit heuristic below N).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    /// If true, return `ranking` in [`RerankOutcome`] pre-sorted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_ranking: Option<bool>,
}

/// The four §7 verbs a Backend implements on top of its
/// existing [`crate::LlmEngine`] surface.
///
/// Default impls exist for `embed` and `rerank` — chat-only
/// backends that don't know the ONNX-embedding path leave those
/// as `Err(EngineError::UnsupportedFeature)` shape via
/// `unsupported`. `chat` and `complete` are required because
/// every LLM backend already has the underlying decode path.
pub trait ModelVerbs {
    /// Model identifier the verbs run against (typically the
    /// `RuntimeRequirement` string the engine registered under).
    fn model_id(&self) -> &str;

    /// Kick off a chat generation. Returns a completed
    /// [`ChatOutcome`] — streaming callers should use the lower
    /// [`crate::LlmEngine`] surface directly.
    fn chat(
        &self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<ChatOutcome, VerbError>;

    /// Kick off a text completion (no chat template applied).
    fn complete(
        &self,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<CompleteOutcome, VerbError>;

    /// Produce dense embedding vectors — one per input.
    /// Default: `Err(VerbError::Unsupported("embed"))`.
    fn embed(
        &self,
        _inputs: &[String],
        _options: &EmbedOptions,
    ) -> Result<EmbedOutcome, VerbError> {
        Err(VerbError::Unsupported("embed".to_string()))
    }

    /// Score a set of documents against a query — one score per
    /// document. Default: `Err(VerbError::Unsupported("rerank"))`.
    fn rerank(
        &self,
        _query: &str,
        _documents: &[String],
        _options: &RerankOptions,
    ) -> Result<RerankOutcome, VerbError> {
        Err(VerbError::Unsupported("rerank".to_string()))
    }
}

/// Failure modes for [`ModelVerbs`] callers. Backends map their
/// engine-specific errors into these categories.
#[derive(Clone, Debug, thiserror::Error)]
pub enum VerbError {
    #[error("verb not supported by this backend: {0}")]
    Unsupported(String),
    #[error("verb rejected: {0}")]
    Rejected(String),
    #[error("verb failed at runtime: {0}")]
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubEngine;
    impl ModelVerbs for StubEngine {
        fn model_id(&self) -> &str {
            "stub"
        }
        fn chat(
            &self,
            messages: &[Message],
            _options: &GenerationOptions,
        ) -> Result<ChatOutcome, VerbError> {
            let last = messages
                .last()
                .and_then(|m| m.content.first().map(|c| c.clone()));
            let text = match last {
                Some(crate::types::Content::Text(t)) => format!("echo:{t}"),
                _ => "echo:".to_string(),
            };
            Ok(ChatOutcome {
                text,
                finish_reason: "stop".into(),
                usage: Some(UsageRecord {
                    input_tokens: 1,
                    output_tokens: 1,
                    wall_ms: Some(0.5),
                }),
            })
        }
        fn complete(
            &self,
            prompt: &str,
            _options: &GenerationOptions,
        ) -> Result<CompleteOutcome, VerbError> {
            Ok(CompleteOutcome {
                text: format!("cont:{prompt}"),
                finish_reason: "stop".into(),
                usage: None,
            })
        }
        fn embed(
            &self,
            inputs: &[String],
            _options: &EmbedOptions,
        ) -> Result<EmbedOutcome, VerbError> {
            let vectors: Vec<Vec<f32>> = inputs
                .iter()
                .map(|s| vec![s.len() as f32, 0.0, 0.0, 0.0])
                .collect();
            Ok(EmbedOutcome {
                dim: 4,
                vectors,
                kind: Some("sentence".into()),
            })
        }
    }

    #[test]
    fn chat_verb_returns_echo() {
        let e = StubEngine;
        let msgs = vec![Message::text(
            crate::types::Role::User,
            "hello",
        )];
        let out = e.chat(&msgs, &GenerationOptions::default()).unwrap();
        assert_eq!(out.text, "echo:hello");
        assert_eq!(out.finish_reason, "stop");
        assert_eq!(out.usage.unwrap().output_tokens, 1);
    }

    #[test]
    fn complete_verb_returns_cont() {
        let e = StubEngine;
        let out = e
            .complete("prompt", &GenerationOptions::default())
            .unwrap();
        assert_eq!(out.text, "cont:prompt");
    }

    #[test]
    fn embed_verb_ships_vectors() {
        let e = StubEngine;
        let out = e
            .embed(
                &["a".to_string(), "abcd".to_string()],
                &EmbedOptions::default(),
            )
            .unwrap();
        assert_eq!(out.vectors.len(), 2);
        assert_eq!(out.vectors[0][0], 1.0);
        assert_eq!(out.vectors[1][0], 4.0);
        assert_eq!(out.dim, 4);
    }

    #[test]
    fn rerank_default_returns_unsupported() {
        let e = StubEngine;
        assert!(matches!(
            e.rerank("q", &["a".into()], &RerankOptions::default()),
            Err(VerbError::Unsupported(_))
        ));
    }

    #[test]
    fn verb_error_variants_are_error() {
        let e = VerbError::Unsupported("embed".into());
        let _: &dyn std::error::Error = &e;
    }

    #[test]
    fn chat_outcome_serde_roundtrip() {
        let out = ChatOutcome {
            text: "hi".into(),
            finish_reason: "stop".into(),
            usage: Some(UsageRecord {
                input_tokens: 3,
                output_tokens: 5,
                wall_ms: Some(10.5),
            }),
        };
        let s = serde_json::to_string(&out).unwrap();
        let back: ChatOutcome = serde_json::from_str(&s).unwrap();
        assert_eq!(back, out);
    }

    #[test]
    fn embed_options_default_all_none() {
        let o = EmbedOptions::default();
        assert!(o.kind.is_none() && o.normalize.is_none() && o.dim.is_none());
    }
}
