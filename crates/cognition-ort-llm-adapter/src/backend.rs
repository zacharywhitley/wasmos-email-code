//! The Backend seam that isolates the OrtLlmEngine adapter
//! shape from any specific ORT-LLM integration path
//! (ort-genai, custom ORT session driver, ...).

use cognition_llm::{
    EngineError, GenerationError, GenerationOptions, LoadOptions, MemoryInfo, TokenizerRef,
};

pub trait Backend: Send + Sync + std::fmt::Debug {
    type ModelHandle: Send + Sync + std::fmt::Debug;
    type SessionHandle: Send + Sync + std::fmt::Debug;

    fn id(&self) -> &str;
    fn version(&self) -> &str;

    fn load(
        &self,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError>;

    /// Load from a filesystem path directly, skipping the byte
    /// copy `load()` requires.  Backends whose underlying ORT
    /// integration prefers a path (`SessionBuilder::commit_from_file`)
    /// override this to hand the path straight through — avoids
    /// pulling the whole .onnx into memory before ORT mmaps it
    /// itself.
    ///
    /// Default implementation reads the whole file and delegates
    /// to `load()`.  Called by `OrtLlmEngine::load_lazy` when a
    /// `LazyArtifact::source_path` is available.
    fn load_from_path(
        &self,
        path: &std::path::Path,
        options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        let bytes = std::fs::read(path).map_err(|e| {
            EngineError::EngineFailure(format!(
                "Backend::load_from_path default read {}: {e}",
                path.display()
            ))
        })?;
        self.load(&bytes, options)
    }

    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo;

    fn tokenizer_ref(&self, model: &Self::ModelHandle) -> TokenizerRef;

    fn open_session(
        &self,
        model: &Self::ModelHandle,
        options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError>;

    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError>;

    // ── §1.7 / §36 KV persistence seams ──────────────────────
    //
    // All default to `UnsupportedTask`. NoopBackend inherits;
    // a real OrtGenAiBackend / OrtKvBackend (see
    // docs/spec/llm-real-bridges-phase-5-6.md §Phase 6)
    // overrides these once its decode loop produces genuine
    // KV state. Semantics + defaults match cognition-ggml-
    // adapter's Backend trait; identical shape lets swap
    // tests translate one-for-one across the three adapters.

    fn snapshot_session(
        &self,
        _session: &Self::SessionHandle,
    ) -> Result<Vec<u8>, EngineError> {
        Err(EngineError::UnsupportedTask(
            "snapshot_session: ort-llm backend does not persist runtime state".into(),
        ))
    }

    fn restore_session(
        &self,
        _session: &mut Self::SessionHandle,
        _snapshot: &[u8],
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "restore_session: ort-llm backend does not persist runtime state".into(),
        ))
    }

    fn snapshot_session_seq(
        &self,
        session: &Self::SessionHandle,
        seq_id: i32,
    ) -> Result<Vec<u8>, EngineError> {
        if seq_id == 0 {
            self.snapshot_session(session)
        } else {
            Err(EngineError::UnsupportedTask(format!(
                "snapshot_session_seq: ort-llm backend does not support multi-seq snapshot (seq {seq_id})"
            )))
        }
    }

    fn restore_session_seq(
        &self,
        session: &mut Self::SessionHandle,
        seq_id: i32,
        snapshot: &[u8],
    ) -> Result<(), EngineError> {
        if seq_id == 0 {
            self.restore_session(session, snapshot)
        } else {
            Err(EngineError::UnsupportedTask(format!(
                "restore_session_seq: ort-llm backend does not support multi-seq restore (seq {seq_id})"
            )))
        }
    }

    fn fork_session_within(
        &self,
        _session: &mut Self::SessionHandle,
        _source_seq: i32,
        _dest_seq: i32,
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "fork_session_within: ort-llm backend does not support in-place seq fork".into(),
        ))
    }

    fn trim_session_to(
        &self,
        _session: &mut Self::SessionHandle,
        _keep_tokens: usize,
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "trim_session_to: ort-llm backend does not support KV trim".into(),
        ))
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionOpenOptions {
    pub max_context: Option<u32>,
    pub preallocate_kv: Option<bool>,
    pub seed: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct GeneratedBatch {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub events: Vec<cognition_llm::GenerationEvent>,
}
