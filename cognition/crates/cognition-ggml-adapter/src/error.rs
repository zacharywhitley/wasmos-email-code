//! Adapter-local errors. `AdapterError` is what the GGUF parser
//! and adapter-internal checks return; the `LlmEngine` trait
//! surface maps them to `cognition_llm::EngineError` variants
//! so callers never leak our internal shape.

use thiserror::Error;

use cognition_llm::EngineError;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum AdapterError {
    #[error("artifact is not a GGUF file (magic bytes do not match \"GGUF\")")]
    NotGguf,

    #[error("artifact truncated before GGUF header ({got} bytes)")]
    TruncatedGguf { got: usize },

    #[error("GGUF version {got} not supported (need >= v{minimum})")]
    UnsupportedGgufVersion { got: u32, minimum: u32 },

    #[error("backend not implemented: {0}")]
    BackendNotImplemented(String),
}

impl From<AdapterError> for EngineError {
    fn from(e: AdapterError) -> Self {
        match e {
            AdapterError::NotGguf | AdapterError::TruncatedGguf { .. } => {
                EngineError::InvalidInput(e.to_string())
            }
            AdapterError::UnsupportedGgufVersion { .. } => {
                EngineError::UnsupportedModel(e.to_string())
            }
            AdapterError::BackendNotImplemented(_) => EngineError::EngineFailure(e.to_string()),
        }
    }
}
