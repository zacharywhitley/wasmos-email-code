//! NoopBackend — placeholder Backend that lets the adapter
//! compile + test end-to-end without a real Apache TVM runtime
//! integration. Same role NoopBackend plays for
//! cognition-ggml-adapter + cognition-ort-llm-adapter.

use cognition_llm::{
    EngineError, GenerationError, GenerationOptions, LoadOptions, MemoryInfo, TokenizerRef,
};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};

#[derive(Debug, Default, Clone)]
pub struct NoopBackend;

impl NoopBackend {
    pub fn new() -> Self { Self }
}

#[derive(Debug, Clone)]
pub struct NoopModelHandle {
    pub artifact_bytes: u64,
}

#[derive(Debug, Default)]
pub struct NoopSessionHandle;

impl Backend for NoopBackend {
    type ModelHandle = NoopModelHandle;
    type SessionHandle = NoopSessionHandle;

    fn id(&self) -> &str { "noop" }
    fn version(&self) -> &str { "0.0.0" }

    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        if artifact.is_empty() {
            return Err(EngineError::InvalidInput(
                "tvm LLM adapter rejects empty artifacts".into(),
            ));
        }
        Ok(NoopModelHandle { artifact_bytes: artifact.len() as u64 })
    }

    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo {
        MemoryInfo { weights: Some(model.artifact_bytes), ..MemoryInfo::default() }
    }

    fn tokenizer_ref(&self, _model: &Self::ModelHandle) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/cognition/tvm-llm-noop@0.0.0".into(),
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
        Err(GenerationError::EngineFailure(
            "cognition-tvm-llm-adapter NoopBackend: real inference requires wiring \
             tvm-rt-wasm (or equivalent) into the Backend trait — see crate docs + \
             docs/spec/llm-real-bridges-phase-5-6.md"
                .into(),
        ))
    }
}
