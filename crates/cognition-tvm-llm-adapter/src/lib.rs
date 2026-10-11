//! `cognition-tvm-llm-adapter` — Phase 5 scaffold for the TVM
//! LLM lane (§23 of docs/spec/cognition-llm-runtime.md).
//!
//! Sibling to `cognition-ggml-adapter` + `cognition-ort-llm-adapter`:
//! same LlmEngine-implements-through-Backend-trait pattern,
//! aimed at Apache TVM compiled LLM artifacts. Real TVM LLM
//! integration bridges to `tvm-rt-wasm`
//! (`~/git/tegmentum/tvm-rt-wasm/`, currently serving VITS
//! inference for Piper) — pinned in
//! `docs/spec/llm-real-bridges-phase-5-6.md`.
//!
//! This crate ships:
//!
//! * `TvmLlmEngine<B>` — implements `cognition_llm::LlmEngine`
//!   by delegating to a `Backend`.
//! * `Backend` — the seam the real TVM-LLM integration will
//!   satisfy. Deliberately narrow: `id / version / load /
//!   memory_usage / tokenizer_ref / open_session / generate`.
//! * `NoopBackend` — accepts any non-empty artifact; generate()
//!   returns EngineFailure with a message pointing at the
//!   deferred wiring task.
//!
//! Distinct from `cognition-tvm-adapter`, which targets
//! tensor-in/tensor-out image inference against TVM's Relax VM
//! (implements `cognition_runtime::Engine`, not
//! `cognition_llm::LlmEngine`). LLM through TVM is a different
//! API surface (chat / generation semantics, KV cache, sampler
//! chain) and lives here.
//!
//! # Wiring
//!
//! ```text
//!   cognition_llm::LlmEngine       ← public trait
//!         ▲
//!         │ impl for
//!   TvmLlmEngine<B>                ← this crate
//!         │  delegates via
//!         ▼
//!   Backend (trait)                ← this crate
//!         ▲
//!         │ impl for              ← swappable
//!   NoopBackend    TvmRtBackend
//!   (in this crate,  (future follow-on
//!    for tests)       via tvm-rt-wasm)
//! ```

pub mod adapter;
pub mod backend;
pub mod noop;

#[cfg(feature = "tvm-rt")]
pub mod tvm_rt;

pub use adapter::TvmLlmEngine;
pub use backend::{Backend, GeneratedBatch, SessionOpenOptions};
pub use noop::{NoopBackend, NoopModelHandle, NoopSessionHandle};

#[cfg(feature = "tvm-rt")]
pub use tvm_rt::{
    MlcKvConfig, TvmConvention, TvmRtBackend, TvmRtModelHandle, TvmRtSessionHandle,
};
