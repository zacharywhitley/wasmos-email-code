//! Normalized §51 error model. Applications never parse engine-
//! specific strings (AD-1) — every failure funnels through one
//! of these variants; engine-specific diagnostic detail is
//! preserved as the trailing string.

use thiserror::Error;

/// Errors from `LlmEngine` operations (`supports`, `load`,
/// `create_session`). Matches `engine-error` in
/// `wit/spec/llm-engine.wit`.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum EngineError {
    #[error("model not found: {0}")]
    ModelNotFound(String),

    #[error("artifact not found: {0}")]
    ArtifactNotFound(String),

    #[error("integrity failure: {0}")]
    IntegrityFailure(String),

    #[error("unsupported model: {0}")]
    UnsupportedModel(String),

    #[error("unsupported task: {0}")]
    UnsupportedTask(String),

    #[error("unsupported device: {0}")]
    UnsupportedDevice(String),

    #[error("insufficient memory: {0}")]
    InsufficientMemory(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("invalid template: {0}")]
    InvalidTemplate(String),

    #[error("engine failure: {0}")]
    EngineFailure(String),

    #[error("device lost: {0}")]
    DeviceLost(String),

    #[error("network failure: {0}")]
    NetworkFailure(String),

    #[error("resource limit: {0}")]
    ResourceLimit(String),
}

/// Errors from `Session::generate` and `Generation::next`.
/// Matches `generation-error` in `wit/spec/llm-engine.wit`.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum GenerationError {
    #[error("context overflow: {0}")]
    ContextOverflow(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("invalid template: {0}")]
    InvalidTemplate(String),

    #[error("engine failure: {0}")]
    EngineFailure(String),

    #[error("device lost: {0}")]
    DeviceLost(String),

    #[error("cancelled")]
    Cancelled,

    #[error("resource limit: {0}")]
    ResourceLimit(String),
}

/// Tokenizer failure categories — matches `tokenizer-error` in
/// `wit/spec/llm-tokenizer.wit`. Kept in this crate so consumers
/// pull one dep, not two.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TokenizerError {
    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("invalid token: {0}")]
    InvalidToken(String),

    #[error("vocab mismatch: {0}")]
    VocabMismatch(String),

    #[error("runtime failure: {0}")]
    RuntimeFailure(String),
}
