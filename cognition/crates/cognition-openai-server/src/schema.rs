//! OpenAI-compatible wire schema — the exact JSON shapes the
//! OpenAI SDKs and clones expect.
//!
//! Kept intentionally narrow. The full OpenAI request has ~30
//! fields; this module carries the subset Cognition's engine
//! SPI meaningfully translates. Extra client-side fields (like
//! `logprobs`, `n > 1`, `logit_bias`) are silently ignored by
//! `serde(default)` on the request struct.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    /// OpenAI accepts a string or a list; we take only the list
    /// form for schema simplicity. A single-string client
    /// invocation is rare in practice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    /// `content: null` is legal for a tool-call assistant turn;
    /// we keep the Option so the wire shape round-trips
    /// byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Tool calls the assistant is asking the caller to run.
    /// Populated when a `GenerationEvent::ToolCall` fires
    /// during the buffered path. When emitted by the assistant,
    /// `content` is typically `null` and `tool_calls` carries
    /// the requested calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
}

/// A single tool-call in the assistant message or in a
/// streaming delta. Matches OpenAI's schema shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatToolCall {
    /// Position in the assistant's tool_calls array — carried
    /// on streaming deltas so the client can associate chunks
    /// with the same call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Opaque call id (`call_...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Always `"function"` today. OpenAI reserves the field
    /// for future call kinds.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "type")]
    pub ty: Option<String>,
    /// The function being called + its arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<ChatToolCallFunction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatToolCallFunction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Arguments as a JSON-encoded string. In streaming deltas
    /// this is a partial fragment; the client concatenates all
    /// fragments for the same (call index) to reconstruct the
    /// full JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub object: String,
    pub created: u64,
    pub model: String,
    pub choices: Vec<ChatChoice>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatChoice {
    pub index: usize,
    pub message: ChatMessage,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionStreamChunk {
    pub id: String,
    pub object: String,
    pub created: u64,
    pub model: String,
    pub choices: Vec<ChatStreamChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatStreamChoice {
    pub index: usize,
    pub delta: ChatStreamDelta,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatStreamDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Streaming tool-call fragments per OpenAI's schema.
    /// Populated when a `GenerationEvent::ToolCall` fires.
    /// Each chunk carries the call's `index` so the client
    /// can concatenate `function.arguments` fragments across
    /// deltas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelListResponse {
    pub object: String,
    pub data: Vec<ModelDescriptor>,
}

// ── /v1/completions (legacy) ─────────────────────────────────

/// The `prompt` field accepts the same four shapes as
/// `/v1/embeddings`' `input`. Token-ID shapes get rejected at
/// the server layer until Cognition grows a tokenized-input
/// generation path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CompletionPrompt {
    Text(String),
    Batch(Vec<String>),
    Tokens(Vec<u32>),
    TokenBatch(Vec<Vec<u32>>),
}

/// The `stop` field is polymorphic: string, array, or absent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CompletionStop {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub prompt: CompletionPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<CompletionStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub id: String,
    /// Always `"text_completion"` — distinct from chat's
    /// `"chat.completion"`.
    pub object: String,
    pub created: u64,
    pub model: String,
    pub choices: Vec<CompletionChoice>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionChoice {
    pub text: String,
    pub index: usize,
    pub finish_reason: Option<String>,
    /// `logprobs: null` in the wire — OpenAI has a
    /// separate flag; not implemented here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logprobs: Option<serde_json::Value>,
}

/// Streaming chunk shape for /v1/completions. Differs from
/// chat's chunk: `object: "text_completion"`, choice has
/// `text` (not `delta.content`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionStreamChunk {
    pub id: String,
    pub object: String,
    pub created: u64,
    pub model: String,
    pub choices: Vec<CompletionStreamChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionStreamChoice {
    pub text: String,
    pub index: usize,
    pub finish_reason: Option<String>,
}

// ── /v1/embeddings ───────────────────────────────────────────

/// The `input` field accepts four shapes per OpenAI's schema:
///
/// 1. `"string"` — one text prompt.
/// 2. `["string", "string"]` — batch of text prompts.
/// 3. `[123, 456, ...]` — one prompt as token IDs.
/// 4. `[[123, ...], [789, ...]]` — batch of token-ID prompts.
///
/// Cognition's `EngineModel::embed_batch` takes text; the
/// token-ID shapes get rejected at the server layer with
/// `invalid_request_error` until Cognition grows a tokenized-
/// input embed path. Untagged serde so all four shapes
/// deserialize from the same field.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EmbeddingInput {
    Text(String),
    Batch(Vec<String>),
    Tokens(Vec<u32>),
    TokenBatch(Vec<Vec<u32>>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingRequest {
    pub model: String,
    pub input: EmbeddingInput,
    /// `"float"` (default) or `"base64"`. Cognition emits
    /// `"float"` verbatim; `"base64"` support is a follow-on
    /// (would let clients transfer embeddings as compact
    /// base64-encoded f32 blocks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding_format: Option<String>,
    /// Some models (OpenAI text-embedding-3) support
    /// dimension reduction via a Matryoshka projection. Not
    /// wired here yet; forwarded to the engine when a
    /// Cognition backend advertises the capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingResponse {
    /// Always `"list"` per OpenAI.
    pub object: String,
    pub data: Vec<EmbeddingObject>,
    pub model: String,
    pub usage: EmbeddingUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingObject {
    /// Always `"embedding"`.
    pub object: String,
    pub embedding: Vec<f32>,
    pub index: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddingUsage {
    pub prompt_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDescriptor {
    pub id: String,
    pub object: String,
    pub owned_by: String,
    pub created: u64,
}
