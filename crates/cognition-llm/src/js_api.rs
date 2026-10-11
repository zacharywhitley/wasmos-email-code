//! §44 JavaScript API — Rust-side bridge that the LLM JS
//! wrapper (`web/src/llm-wrapper.js`, future) round-trips
//! against.
//!
//! The JS wrapper isn't in this crate — it lives in the
//! `web/` tree. What ships here is the *serializable request
//! and response shape* the JS side deserializes on the way in
//! and serializes on the way out. Keeping both sides read from
//! the same Rust types (via serde-json) means the JS wrapper
//! can be a thin adapter with no separate DTO drift.
//!
//! # Shape
//!
//! ```json
//!   { "verb": "chat", "model": "tg:model/…",
//!     "messages": [...], "options": {...} }
//! ```
//!
//! The wrapper parses this into a [`JsRequest`] on the browser
//! side (via `wasm-bindgen` bindgen'd from a shared TS type),
//! hands to the LLM runtime, then serializes [`JsResponse`]
//! back.

use crate::model_verbs::{
    ChatOutcome, CompleteOutcome, EmbedOptions, EmbedOutcome, RerankOptions, RerankOutcome,
};
use crate::types::{GenerationOptions, Message};
use serde::{Deserialize, Serialize};

/// One inbound JS-side request. Every field is optional except
/// `verb` + `model` — callers pin only what they need.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsRequest {
    /// Which verb to invoke.
    pub verb: JsVerb,
    /// TRI of the model to run against.
    pub model: String,
    /// Chat messages (chat verb only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<Message>,
    /// Raw prompt (complete verb only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Inputs to embed (embed verb only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Query text (rerank verb only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Documents to score (rerank verb only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<String>,
    /// Generation options — chat + complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<GenerationOptions>,
    /// Embedding options — embed verb.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_options: Option<EmbedOptions>,
    /// Rerank options — rerank verb.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_options: Option<RerankOptions>,
}

/// JS-side verb — same shape as [`crate::dispatch::DispatchVerb`]
/// but with a `camelCase` serde tag friendly to JSON.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JsVerb {
    Chat,
    Complete,
    Embed,
    Rerank,
}

impl JsVerb {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Complete => "complete",
            Self::Embed => "embed",
            Self::Rerank => "rerank",
        }
    }
}

/// One outbound JS-side response — the verb-specific outcome
/// or an error record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum JsResponse {
    Chat(ChatOutcome),
    Complete(CompleteOutcome),
    Embed(EmbedOutcome),
    Rerank(RerankOutcome),
    Error(JsError),
}

/// Serializable error the JS side rethrows as a JS Error.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsError {
    /// Stable short category — `"unsupported"` / `"rejected"` /
    /// `"failed"` / `"resolver-empty"` / `"unknown"`.
    pub category: String,
    /// Human-readable message.
    pub message: String,
}

impl JsError {
    pub fn new(category: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            category: category.into(),
            message: message.into(),
        }
    }
}

/// Convenience: wrap a [`crate::VerbError`] into a
/// [`JsResponse::Error`].
pub fn error_response(err: &crate::VerbError) -> JsResponse {
    let (cat, msg) = match err {
        crate::VerbError::Unsupported(m) => ("unsupported", m.as_str()),
        crate::VerbError::Rejected(m) => ("rejected", m.as_str()),
        crate::VerbError::Failed(m) => ("failed", m.as_str()),
    };
    JsResponse::Error(JsError::new(cat, msg))
}

/// Convert a [`JsRequest`] into the plain fields a
/// [`crate::ModelVerbs`] implementation expects. Returns the
/// verb + a struct with the resolved fields per verb (empty
/// where not relevant).
pub fn destructure(req: &JsRequest) -> Destructured<'_> {
    Destructured {
        verb: req.verb,
        model: &req.model,
        messages: &req.messages,
        prompt: req.prompt.as_deref().unwrap_or(""),
        inputs: &req.inputs,
        query: req.query.as_deref().unwrap_or(""),
        documents: &req.documents,
        options: req.options.as_ref().unwrap_or(&DEFAULT_GENERATION),
        embed_options: req.embed_options.as_ref(),
        rerank_options: req.rerank_options.as_ref(),
    }
}

static DEFAULT_GENERATION: GenerationOptions = GenerationOptions {
    max_output_tokens: None,
    temperature: None,
    top_p: None,
    top_k: None,
    min_p: None,
    seed: None,
    stop: Vec::new(),
    repetition_penalty: None,
    grammar: None,
    response_format: None,
    tools: Vec::new(),
    speculative: None,
};

/// Read-only view of a [`JsRequest`]'s fields.
pub struct Destructured<'a> {
    pub verb: JsVerb,
    pub model: &'a str,
    pub messages: &'a [Message],
    pub prompt: &'a str,
    pub inputs: &'a [String],
    pub query: &'a str,
    pub documents: &'a [String],
    pub options: &'a GenerationOptions,
    pub embed_options: Option<&'a EmbedOptions>,
    pub rerank_options: Option<&'a RerankOptions>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_verbs::UsageRecord;
    use crate::types::{Content, Role};

    #[test]
    fn js_verb_names_stable() {
        assert_eq!(JsVerb::Chat.as_str(), "chat");
        assert_eq!(JsVerb::Complete.as_str(), "complete");
        assert_eq!(JsVerb::Embed.as_str(), "embed");
        assert_eq!(JsVerb::Rerank.as_str(), "rerank");
    }

    #[test]
    fn chat_request_roundtrips_camelcase() {
        let req = JsRequest {
            verb: JsVerb::Chat,
            model: "tg:model/x@sha256:0".into(),
            messages: vec![Message::text(Role::User, "hi")],
            prompt: None,
            inputs: vec![],
            query: None,
            documents: vec![],
            options: None,
            embed_options: None,
            rerank_options: None,
        };
        let s = serde_json::to_string(&req).unwrap();
        assert!(s.contains("\"verb\":\"chat\""));
        assert!(s.contains("\"model\":"));
        let back: JsRequest = serde_json::from_str(&s).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn embed_request_carries_options() {
        let req = JsRequest {
            verb: JsVerb::Embed,
            model: "tg:model/e@sha256:0".into(),
            messages: vec![],
            prompt: None,
            inputs: vec!["a".into(), "b".into()],
            query: None,
            documents: vec![],
            options: None,
            embed_options: Some(EmbedOptions {
                dim: Some(512),
                normalize: Some(true),
                kind: Some("passage".into()),
            }),
            rerank_options: None,
        };
        let s = serde_json::to_string(&req).unwrap();
        assert!(s.contains("\"embedOptions\":"));
        let back: JsRequest = serde_json::from_str(&s).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn response_serde_roundtrip_chat() {
        let r = JsResponse::Chat(ChatOutcome {
            text: "hi".into(),
            finish_reason: "stop".into(),
            usage: Some(UsageRecord::default()),
        });
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"kind\":\"chat\""));
        let back: JsResponse = serde_json::from_str(&s).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn response_error_carries_category() {
        let e = crate::VerbError::Unsupported("embed".into());
        let r = error_response(&e);
        match r {
            JsResponse::Error(je) => {
                assert_eq!(je.category, "unsupported");
                assert_eq!(je.message, "embed");
            }
            _ => panic!("expected Error variant"),
        }
    }

    #[test]
    fn destructure_pins_defaults() {
        let req = JsRequest {
            verb: JsVerb::Complete,
            model: "m".into(),
            messages: vec![],
            prompt: Some("hi".into()),
            inputs: vec![],
            query: None,
            documents: vec![],
            options: None,
            embed_options: None,
            rerank_options: None,
        };
        let d = destructure(&req);
        assert_eq!(d.prompt, "hi");
        assert_eq!(d.query, "");
        assert_eq!(d.options.max_output_tokens, None);
    }

    #[test]
    fn error_serde_roundtrip() {
        let e = JsError::new("failed", "boom");
        let s = serde_json::to_string(&e).unwrap();
        let back: JsError = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn destructure_reads_content_of_last_message() {
        let req = JsRequest {
            verb: JsVerb::Chat,
            model: "m".into(),
            messages: vec![Message::text(Role::User, "hello")],
            prompt: None,
            inputs: vec![],
            query: None,
            documents: vec![],
            options: None,
            embed_options: None,
            rerank_options: None,
        };
        let d = destructure(&req);
        assert_eq!(d.messages.len(), 1);
        assert!(matches!(&d.messages[0].content[0], Content::Text(s) if s == "hello"));
    }
}
