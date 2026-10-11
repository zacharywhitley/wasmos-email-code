//! `cognition-remote-adapter` — Phase 5 scaffold for §25/§26 of
//! the LLM runtime spec. LlmEngine SPI whose Backend hands
//! generation requests off to a remote endpoint via a
//! swappable Transport trait.
//!
//! # What's here
//!
//! - [`RemoteEngine`] — implements `cognition_llm::LlmEngine`
//!   by delegating to a [`Transport`].
//! - [`Transport`] — the seam. Real transports (OpenAI-compatible
//!   HTTP / vLLM / Cognition-native protocol) implement this
//!   trait and swap in by construction.
//! - [`ScriptedTransport`] — deterministic mock that returns
//!   pre-scripted responses. Lets the adapter be tested end-to-
//!   end without networking, mirroring how
//!   `cognition-ggml-adapter::NoopBackend` proves the ggml
//!   adapter's shape without llama.cpp.
//!
//! # What's next
//!
//! - `crate::openai::OpenAiTransport` — HTTP POST to the
//!   /v1/chat/completions family of endpoints. Behind an
//!   `openai` feature that pulls in reqwest + async.
//! - `crate::vllm::VllmTransport` — vLLM's native OpenAI-
//!   compatible endpoint plus its response-metadata extensions
//!   (usage.completion_tokens_details, prefix cache hit rate).
//! - `crate::cognition_native::NativeTransport` — for the
//!   OpenAI-compat server Cognition itself will expose (§46).
//! - Streaming — the current Transport::generate returns the
//!   full batch synchronously; a `generate_stream` method with
//!   an async channel lands with the OpenAiTransport batch.
//!
//! Real transports are opt-in features so the default build
//! stays fast and this crate's dependency graph stays small.

pub mod adapter;
pub mod conformance;
pub mod scripted;
pub mod transport;
pub mod websocket;

#[cfg(feature = "openai")]
pub mod openai;

pub use adapter::RemoteEngine;
pub use conformance::{
    Outcome as ConformanceOutcome, TestResult as ConformanceTestResult,
    TransportConformanceFixture, TransportConformanceSuite,
};
pub use scripted::{ScriptedEmbedding, ScriptedResponse, ScriptedTransport};
pub use transport::{EmbedInput, EventStream, Transport};
pub use websocket::{WebSocketTransport, DEFAULT_SUBPROTOCOL};

#[cfg(feature = "openai")]
pub use openai::{MediaResolver, OpenAiTransport, DEFAULT_BASE_URL};
