//! NoopBackend — the placeholder `Backend` implementation that
//! lets the adapter compile + test end-to-end without a real
//! llama.cpp integration.
//!
//! Behavior:
//! - `id()` / `version()` report "noop" / "0.0.0".
//! - `load()` accepts any GGUF-magic-valid artifact, returns
//!   a handle carrying the artifact length.
//! - `memory_usage()` reports the artifact length under
//!   `weights` so introspection is non-zero.
//! - `open_session()` returns an empty session handle.
//! - `generate()` returns an [`AdapterError::BackendNotImplemented`]
//!   converted to `GenerationError::EngineFailure` — real
//!   inference needs a real backend.
//!
//! Real llama.cpp integration ships as a sibling module (say,
//! `crate::llama_cpp::LlamaCppBackend`) with the same `Backend`
//! contract; every downstream file swaps by construction, not
//! by trait acrobatics.

use cognition_llm::{
    EngineError, GenerationError, GenerationOptions, LoadOptions, MemoryInfo, TokenizerRef,
};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};
use crate::gguf::GgufHeader;

#[derive(Debug, Default, Clone)]
pub struct NoopBackend;

impl NoopBackend {
    pub fn new() -> Self {
        Self
    }
}

/// Handle returned from `NoopBackend::load` — records the
/// header + artifact length so `memory_usage` has something
/// meaningful to report.
#[derive(Debug, Clone)]
pub struct NoopModelHandle {
    pub header: GgufHeader,
    pub artifact_bytes: u64,
}

/// Handle returned from `NoopBackend::open_session` — no state.
#[derive(Debug, Default)]
pub struct NoopSessionHandle;

impl Backend for NoopBackend {
    type ModelHandle = NoopModelHandle;
    type SessionHandle = NoopSessionHandle;

    fn id(&self) -> &str {
        "noop"
    }

    fn version(&self) -> &str {
        "0.0.0"
    }

    fn load(
        &self,
        header: &GgufHeader,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        Ok(NoopModelHandle {
            header: *header,
            artifact_bytes: artifact.len() as u64,
        })
    }

    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo {
        MemoryInfo {
            weights: Some(model.artifact_bytes),
            ..MemoryInfo::default()
        }
    }

    fn tokenizer_ref(&self, _model: &Self::ModelHandle) -> TokenizerRef {
        // A real backend reads this out of the GGUF metadata
        // (`tokenizer.ggml.model`). Noop can't, so we return a
        // sentinel TRI that says exactly that.
        TokenizerRef {
            tri: "tg:tokenizer/cognition/noop@0.0.0".into(),
        }
    }

    fn open_session(
        &self,
        _model: &Self::ModelHandle,
        _options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Ok(NoopSessionHandle)
    }

    fn generate(
        &self,
        _session: &mut Self::SessionHandle,
        _prompt: &str,
        _options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError> {
        // Explicit "wiring pending" surface. The adapter shape is
        // proven; real inference lives in a sibling backend
        // (queue #10 of the LLM runtime spec).
        Err(GenerationError::EngineFailure(
            "cognition-ggml-adapter NoopBackend: real inference requires wiring llama-cpp-2 \
             (or a vendored llama.cpp build) into the Backend trait — see crate docs"
                .into(),
        ))
    }
}
