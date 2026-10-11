//! `TvmLlmEngine` — concrete `cognition_llm::LlmEngine` that
//! delegates to a `Backend`. Mirrors `OrtLlmEngine` + `GgmlEngine`.

use std::sync::Arc;

use cognition_llm::{
    Content, DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel,
    ExecutionRequirements, FinishReason, Generation, GenerationError, GenerationEvent,
    GenerationOptions, InstrumentedGeneration, LazyArtifact, LlmEngine, LoadOptions,
    MemoryInfo, Message, ModelRef, Role, Session, SessionOptions, SessionStats,
    SharedUsageAggregator, SupportDetail, SupportReason, SupportResult, Task, TokenizerRef,
};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};

#[derive(Debug)]
pub struct TvmLlmEngine<B: Backend> {
    backend: Arc<B>,
    /// §41 telemetry sink — same wiring as
    /// `cognition-ggml-adapter::GgmlEngine`; see that crate's
    /// docs for the flow.
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<B: Backend> Clone for TvmLlmEngine<B> {
    fn clone(&self) -> Self {
        Self {
            backend: Arc::clone(&self.backend),
            usage_aggregator: self.usage_aggregator.clone(),
        }
    }
}

impl<B: Backend> TvmLlmEngine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: Arc::new(backend),
            usage_aggregator: None,
        }
    }

    /// §41 telemetry — install a shared aggregator that
    /// receives per-generation usage events.  See
    /// `cognition-ggml-adapter::GgmlEngine::with_usage_aggregator`
    /// for full semantics.
    pub fn with_usage_aggregator(mut self, aggregator: SharedUsageAggregator) -> Self {
        self.usage_aggregator = Some(aggregator);
        self
    }

    pub fn engine_id(&self) -> String {
        format!("cognition.tvm-llm/{}", self.backend.id())
    }
}

/// Wrap `raw` in an `InstrumentedGeneration` when `sink` is
/// Some; return `raw` unchanged otherwise.  Same shape as the
/// sibling ggml + ort helpers.
fn wrap_with_telemetry(
    raw: Box<dyn Generation>,
    sink: Option<&SharedUsageAggregator>,
) -> Box<dyn Generation> {
    match sink {
        Some(agg) => Box::new(InstrumentedGeneration::new(raw, agg.clone())),
        None => raw,
    }
}

impl<B: Backend + 'static> LlmEngine for TvmLlmEngine<B> {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: self.engine_id(),
            version: self.backend.version().to_owned(),
            // TVM's compiled `.so` is the on-disk shape;
            // additional artifact types (Relax IR, VM bytecode)
            // may join later.
            formats: vec!["application/vnd.apache.tvm-so".into()],
            // Advisory family list — TVM's flexibility means
            // most decoder-only families compile through.
            architectures: vec![
                "llama".into(),
                "mistral".into(),
                "phi3".into(),
                "gemma".into(),
                "qwen2".into(),
            ],
            devices: vec![DeviceKind::Cpu, DeviceKind::Gpu],
            features: vec![
                EngineFeature::Streaming,
                EngineFeature::Cancellation,
                EngineFeature::KvCache,
            ],
        }
    }

    fn supports(&self, _model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult {
        match requirements.task {
            Task::Chat | Task::TextGeneration | Task::Embedding => {}
            _ => return SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
        }
        SupportResult::Supported(SupportDetail {
            score: 50,
            device: DeviceKind::Cpu,
            estimated_memory: None,
            features: vec![
                EngineFeature::Streaming,
                EngineFeature::Cancellation,
                EngineFeature::KvCache,
            ],
        })
    }

    fn load(
        &self,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        if artifact.is_empty() {
            return Err(EngineError::InvalidInput(
                "tvm LLM adapter rejects empty artifacts".into(),
            ));
        }
        let handle = self.backend.load(artifact, options)?;
        Ok(Box::new(TvmLlmModel::<B> {
            backend: Arc::clone(&self.backend),
            handle,
            usage_aggregator: self.usage_aggregator.clone(),
        }))
    }

    /// Override the trait default to prefer the on-disk path
    /// when the artifact has one — TVM's dlopen consumes the
    /// file directly, so we skip the tempfile spool `load()`
    /// requires.  Non-file artifacts fall back to the trait
    /// default (read_all → load).
    fn load_lazy(
        &self,
        artifact: &dyn LazyArtifact,
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        if artifact.len() == 0 {
            return Err(EngineError::InvalidInput(
                "tvm LLM adapter rejects empty artifacts".into(),
            ));
        }
        if let Some(path) = artifact.source_path() {
            let handle = self.backend.load_from_path(path, options)?;
            return Ok(Box::new(TvmLlmModel::<B> {
                backend: Arc::clone(&self.backend),
                handle,
                usage_aggregator: self.usage_aggregator.clone(),
            }));
        }
        let bytes = artifact.read_all().map_err(|e| {
            EngineError::EngineFailure(format!(
                "lazy-artifact read_all failed (identity={}): {e}",
                artifact.identity()
            ))
        })?;
        self.load(&bytes, options)
    }
}

#[derive(Debug)]
struct TvmLlmModel<B: Backend> {
    backend: Arc<B>,
    handle: B::ModelHandle,
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<B: Backend + 'static> EngineModel for TvmLlmModel<B> {
    fn create_session(&self, options: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        let open = SessionOpenOptions {
            max_context: options.max_context,
            preallocate_kv: options.preallocate_kv,
            seed: options.seed,
        };
        let session_handle = self.backend.open_session(&self.handle, &open)?;
        Ok(Box::new(TvmLlmSession::<B> {
            backend: Arc::clone(&self.backend),
            handle: session_handle,
            stats: SessionStats::default(),
            usage_aggregator: self.usage_aggregator.clone(),
        }))
    }

    fn memory_usage(&self) -> MemoryInfo {
        self.backend.memory_usage(&self.handle)
    }

    fn tokenizer_ref(&self) -> TokenizerRef {
        self.backend.tokenizer_ref(&self.handle)
    }
}

#[derive(Debug)]
struct TvmLlmSession<B: Backend> {
    backend: Arc<B>,
    handle: B::SessionHandle,
    stats: SessionStats,
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<B: Backend + 'static> Session for TvmLlmSession<B> {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        let prompt = last_user_text(messages).ok_or_else(|| {
            GenerationError::InvalidInput(
                "tvm-llm-adapter needs a Role::User text-content message".into(),
            )
        })?;
        let batch = self.backend.generate(&mut self.handle, &prompt, options)?;
        self.stats.input_tokens = self.stats.input_tokens.saturating_add(batch.input_tokens);
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(batch.output_tokens);
        Ok(wrap_with_telemetry(
            Box::new(TvmLlmGeneration::new(batch)),
            self.usage_aggregator.as_ref(),
        ))
    }

    fn reset(&mut self) {
        self.stats = SessionStats::default();
    }

    fn stats(&self) -> SessionStats {
        self.stats.clone()
    }

    // ── §36 KV persistence seams — forward to backend ────────
    //
    // TvmLlmSession forwards each seam to the corresponding
    // backend method. Adapter-level stats reset on restore /
    // trim (matches the "session-length concept rewinds"
    // semantics the ggml adapter shipped in commit 7512de7).

    fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
        self.backend.snapshot_session(&self.handle)
    }

    fn restore(&mut self, snapshot: &[u8]) -> Result<(), EngineError> {
        self.backend.restore_session(&mut self.handle, snapshot)?;
        self.stats = SessionStats::default();
        Ok(())
    }

    fn snapshot_seq(&self, seq_id: i32) -> Result<Vec<u8>, EngineError> {
        self.backend.snapshot_session_seq(&self.handle, seq_id)
    }

    fn restore_seq(&mut self, seq_id: i32, snapshot: &[u8]) -> Result<(), EngineError> {
        self.backend.restore_session_seq(&mut self.handle, seq_id, snapshot)?;
        // Only default-seq restore rewinds session-level stats
        // (matches the ggml adapter's behavior — non-default seq
        // restore leaves single-seq accounting alone).
        if seq_id == 0 {
            self.stats = SessionStats::default();
        }
        Ok(())
    }

    fn fork_within(&mut self, source_seq: i32, dest_seq: i32) -> Result<(), EngineError> {
        self.backend.fork_session_within(&mut self.handle, source_seq, dest_seq)
    }

    fn trim_to_position(&mut self, keep_tokens: usize) -> Result<(), EngineError> {
        self.backend.trim_session_to(&mut self.handle, keep_tokens)?;
        self.stats = SessionStats::default();
        Ok(())
    }
}

/// Iterator-shaped generation shell — mirrors OrtLlmGeneration.
#[derive(Debug)]
struct TvmLlmGeneration {
    queue: Vec<GenerationEvent>,
    cursor: usize,
    cancelled: bool,
    end_returned: bool,
}

impl TvmLlmGeneration {
    fn new(batch: GeneratedBatch) -> Self {
        Self {
            queue: batch.events,
            cursor: 0,
            cancelled: false,
            end_returned: false,
        }
    }
}

impl Generation for TvmLlmGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if self.end_returned {
            return Ok(None);
        }
        if self.cancelled {
            self.end_returned = true;
            return Ok(Some(GenerationEvent::Finish(FinishReason::Cancelled)));
        }
        if self.cursor >= self.queue.len() {
            self.end_returned = true;
            return Ok(None);
        }
        let event = self.queue[self.cursor].clone();
        self.cursor += 1;
        if matches!(event, GenerationEvent::Finish(_)) {
            self.end_returned = true;
        }
        Ok(Some(event))
    }

    fn cancel(&mut self) {
        self.cancelled = true;
    }
}

fn last_user_text(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        if msg.role != Role::User {
            continue;
        }
        for content in msg.content.iter().rev() {
            if let Content::Text(t) = content {
                return Some(t.clone());
            }
        }
    }
    None
}

#[cfg(test)]
mod load_lazy_tests {
    use super::*;
    use crate::{Backend, NoopBackend};
    use cognition_llm::{FileArtifact, InMemoryArtifact};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc as StdArc;

    /// Backend that counts load / load_from_path invocations so
    /// we can prove the adapter's load_lazy override routes
    /// correctly.  Mirrors the ggml + ort test scaffolds.
    #[derive(Debug)]
    struct CountingNoop {
        inner: NoopBackend,
        load_calls: StdArc<AtomicUsize>,
        path_calls: StdArc<AtomicUsize>,
    }

    impl CountingNoop {
        fn new() -> (Self, StdArc<AtomicUsize>, StdArc<AtomicUsize>) {
            let l = StdArc::new(AtomicUsize::new(0));
            let p = StdArc::new(AtomicUsize::new(0));
            (
                Self { inner: NoopBackend, load_calls: l.clone(), path_calls: p.clone() },
                l,
                p,
            )
        }
    }

    impl Backend for CountingNoop {
        type ModelHandle = <NoopBackend as Backend>::ModelHandle;
        type SessionHandle = <NoopBackend as Backend>::SessionHandle;
        fn id(&self) -> &str { self.inner.id() }
        fn version(&self) -> &str { self.inner.version() }
        fn load(
            &self,
            artifact: &[u8],
            options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.load_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.load(artifact, options)
        }
        fn load_from_path(
            &self,
            path: &std::path::Path,
            options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.path_calls.fetch_add(1, Ordering::SeqCst);
            let bytes = std::fs::read(path).unwrap();
            self.inner.load(&bytes, options)
        }
        fn memory_usage(&self, m: &Self::ModelHandle) -> MemoryInfo {
            self.inner.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> TokenizerRef {
            self.inner.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &crate::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            self.inner.open_session(m, o)
        }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<crate::backend::GeneratedBatch, GenerationError> {
            self.inner.generate(s, p, o)
        }
    }

    #[test]
    fn load_lazy_from_file_artifact_routes_to_load_from_path() {
        let path = std::env::temp_dir().join(format!(
            "cognition-tvm-lazy-file-{}.so",
            std::process::id()
        ));
        std::fs::write(&path, b"non-empty tvm module bytes").unwrap();
        let (backend, load_calls, path_calls) = CountingNoop::new();
        let engine = TvmLlmEngine::new(backend);
        let art = FileArtifact::open(&path, "sha256:test").unwrap();
        let _model = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect("load_lazy on file artifact");
        assert_eq!(load_calls.load(Ordering::SeqCst), 0, "load() must NOT fire on file path");
        assert_eq!(path_calls.load(Ordering::SeqCst), 1, "load_from_path() should have fired once");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn load_lazy_from_in_memory_artifact_falls_back_to_load() {
        let (backend, load_calls, path_calls) = CountingNoop::new();
        let engine = TvmLlmEngine::new(backend);
        let art = InMemoryArtifact::new(b"non-empty".to_vec(), "sha256:x");
        let _model = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect("load_lazy on in-memory artifact");
        assert_eq!(path_calls.load(Ordering::SeqCst), 0);
        assert_eq!(load_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn load_lazy_empty_artifact_is_rejected() {
        let (backend, ..) = CountingNoop::new();
        let engine = TvmLlmEngine::new(backend);
        let art = InMemoryArtifact::new(Vec::new(), "");
        let err = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect_err("empty artifact must be rejected");
        assert!(matches!(err, EngineError::InvalidInput(_)));
    }
}
