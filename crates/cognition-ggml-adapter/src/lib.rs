//! `cognition-ggml-adapter` — Phase 1 llama.cpp/ggml adapter scaffold
//! for the LLM runtime SPI (docs/spec/cognition-llm-runtime.md
//! §20-§22).
//!
//! # What this crate is
//!
//! The `LlmEngine` trait shell for the GGUF-format lane, with
//! every trait method wired through a swappable [`Backend`]. The
//! adapter owns:
//!
//! - GGUF magic + version acceptance at load time (via [`gguf`]).
//! - Session-stats accounting.
//! - Cancellation-flag plumbing on the generation shell.
//! - `last-user-text` extraction from a `Message` list.
//!
//! Everything else — real tensor execution, quantization
//! kernels, KV cache — lives behind [`Backend`]. Ship a
//! sibling module that implements `Backend` and construct
//! [`GgmlEngine::new`] with it.
//!
//! # What this crate is NOT (yet)
//!
//! - A componentized llama.cpp build. Vendoring llama.cpp
//!   (either `llama-cpp-2` from crates.io or a git submodule +
//!   cmake) is a follow-on batch — see queue #10 of the
//!   LLM runtime spec.
//! - A wasm32-wasip2 build target. The scaffold is native-only
//!   for now; wasm-tools componentization lands with the real
//!   backend.
//! - A GGUF metadata parser. [`gguf::GgufHeader`] parses the
//!   fixed 24-byte header (enough to reject non-GGUF at load);
//!   walking metadata KVs + tensor descriptors is the backend's
//!   business.
//!
//! # Wiring
//!
//! ```text
//!   cognition_llm::LlmEngine                    ← public trait
//!         ▲
//!         │ impl for
//!   GgmlEngine<B>                               ← this crate
//!         │  delegates via
//!         ▼
//!   Backend (trait)                             ← this crate
//!         ▲
//!         │ impl for                            ← swappable
//!   NoopBackend    LlamaCppBackend    ...
//!   (in this        (queue #10,
//!    crate,         separate batch)
//!    for tests)
//! ```
//!
//! The conformance suite in `cognition-llm/tests/conformance.rs`
//! is generic over `impl LlmEngine`; wiring `GgmlEngine::new(NoopBackend)`
//! into that suite validates the adapter shape without touching
//! real inference.

pub mod adapter;
pub mod backend;
pub mod batch_step;
pub mod error;
pub mod gguf;
pub mod noop;

#[cfg(feature = "llama-cpp")]
pub mod llama_cpp;

#[cfg(feature = "mtp-speculative")]
mod mtp;

pub use adapter::GgmlEngine;
pub use backend::{Backend, GeneratedBatch, SessionOpenOptions};
pub use error::AdapterError;
pub use gguf::{GgufHeader, GGUF_MAGIC, HEADER_SIZE, MIN_ACCEPTED_VERSION};
pub use noop::{NoopBackend, NoopModelHandle, NoopSessionHandle};

#[cfg(feature = "llama-cpp")]
pub use llama_cpp::{LlamaCppBackend, LlamaCppModelHandle, LlamaCppSessionHandle};
