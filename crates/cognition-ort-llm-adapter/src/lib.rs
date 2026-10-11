//! `cognition-ort-llm-adapter` — Phase 5 scaffold for the
//! ORT LLM lane (§24 of docs/spec/cognition-llm-runtime.md).
//!
//! Sibling to `cognition-ggml-adapter`: same
//! LlmEngine-implements-through-Backend-trait pattern, aimed at
//! ONNX models. Real ORT LLM integration needs `ort-genai`
//! (ONNX Runtime GenAI extensions) — a separate follow-on
//! batch. This scaffold ships:
//!
//! - `OrtLlmEngine<B>` — implements `cognition_llm::LlmEngine`
//!   by delegating to a `Backend`.
//! - `Backend` — the seam the real ORT-LLM integration will
//!   satisfy. Deliberately narrow: `id / version / load /
//!   memory_usage / tokenizer_ref / open_session / generate`.
//! - `NoopBackend` — mirror of cognition-ggml-adapter's Noop.
//!   Accepts any non-empty artifact; generate() returns
//!   EngineFailure with a message pointing at the deferred
//!   wiring task.
//!
//! Distinct from the existing `cognition-ort-adapter` crate,
//! which targets tensor-in/tensor-out image inference against
//! ORT's tensor API. LLM through ORT is a different API
//! surface (chat/generation semantics, KV cache, sampler
//! chain) and lives here.
//!
//! # Wiring
//!
//! ```text
//!   cognition_llm::LlmEngine       ← public trait
//!         ▲
//!         │ impl for
//!   OrtLlmEngine<B>                ← this crate
//!         │  delegates via
//!         ▼
//!   Backend (trait)                ← this crate
//!         ▲
//!         │ impl for              ← swappable
//!   NoopBackend    OrtGenAiBackend
//!   (in this crate,  (future follow-on
//!    for tests)       via ort-genai)
//! ```

pub mod adapter;
pub mod backend;
pub mod error;
pub mod noop;

#[cfg(feature = "ort-rt")]
pub mod ort_rt;

#[cfg(feature = "ort-genai")]
pub mod ort_genai;

pub use adapter::OrtLlmEngine;
pub use backend::{Backend, GeneratedBatch, SessionOpenOptions};
pub use error::AdapterError;
pub use noop::{NoopBackend, NoopModelHandle, NoopSessionHandle};

#[cfg(feature = "ort-rt")]
pub use ort_rt::{
    KvLayer, OrtConvention, OrtRtBackend, OrtRtModelHandle, OrtRtSessionHandle, PastKvNaming,
};

#[cfg(feature = "ort-genai")]
pub use ort_genai::{
    GenAiSearchConfig, OrtGenAiBackend, OrtGenAiModelHandle, OrtGenAiSessionHandle,
};
