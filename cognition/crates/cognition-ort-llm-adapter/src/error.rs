//! Adapter-local errors. Mapped through
//! `cognition_llm::EngineError` at the trait surface so
//! callers never see this crate's internal shape.

use thiserror::Error;

use cognition_llm::EngineError;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum AdapterError {
    #[error("artifact is not an ONNX model (missing 'ONNX' or valid header signature)")]
    NotOnnx,

    #[error("artifact truncated ({got} bytes)")]
    Truncated { got: usize },

    #[error("ORT LLM backend not implemented: {0}")]
    BackendNotImplemented(String),
}

impl From<AdapterError> for EngineError {
    fn from(e: AdapterError) -> Self {
        match e {
            AdapterError::NotOnnx | AdapterError::Truncated { .. } => {
                EngineError::InvalidInput(e.to_string())
            }
            AdapterError::BackendNotImplemented(_) => {
                EngineError::EngineFailure(e.to_string())
            }
        }
    }
}
