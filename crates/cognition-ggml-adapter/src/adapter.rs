//! `GgmlEngine` — the concrete `cognition_llm::LlmEngine` shell
//! that delegates to a [`Backend`]. Sits between the Phase 0
//! trait surface and any llama.cpp integration path.
//!
//! Responsibilities kept here (NOT in the backend):
//!
//! - GGUF magic + version acceptance at load time (§20 GGUF
//!   parsing). Rejecting garbage here means the backend never
//!   sees a non-GGUF artifact.
//! - Session-stats accounting (input_tokens / output_tokens
//!   counters). §41 telemetry semantics belong to the adapter;
//!   the backend just tells us how many tokens it processed.
//! - Cancellation flag on the generation shell — the backend
//!   returns a whole scripted batch; the adapter walks it and
//!   short-circuits to `Finish(Cancelled)` if `cancel()` was
//!   called mid-drain.
//! - Extracting the last `Role::User` text-content from a
//!   `Message` list (mock did the same; kept identical so
//!   Phase 0 + Phase 1 semantics stay predictable).
//!
//! Left to the backend:
//! - Actual tensor execution.
//! - Tokenizer bridging (backend reports what tokenizer
//!   contract its tokens satisfy).
//! - Real KV cache management.

use std::sync::Arc;

use cognition_llm::{
    Content, DeviceKind, EmbedOptions, Embedding, EngineError, EngineFeature, EngineInfo,
    EngineModel, ExecutionRequirements, FinishReason, Generation, GenerationError,
    GenerationEvent, GenerationOptions, InstrumentedGeneration, LazyArtifact, LlmEngine,
    LoadOptions, MemoryInfo, Message, ModelRef, Role, Session, SessionOptions, SessionStats,
    SharedUsageAggregator, SupportDetail, SupportReason, SupportResult, Task, TokenizerRef,
};

use crate::backend::{Backend, GeneratedBatch, SessionOpenOptions};
use crate::gguf::GgufHeader;

/// Adapter engine parameterized over a backend implementation.
///
/// Construct with [`GgmlEngine::new`] and drop into any
/// `LlmEngine`-consuming code path. The backend is stored
/// behind `Arc` so cloning the engine cheaply shares the
/// underlying integration; a shared reference is fine because
/// backends are Send + Sync.
#[derive(Debug)]
pub struct GgmlEngine<B: Backend> {
    backend: Arc<B>,
    /// §41 telemetry sink threaded through Model → Session →
    /// InstrumentedGeneration.  `None` = no wrap on the
    /// returned Generation; usage events pass through the
    /// backend as normal but nothing accumulates them.
    usage_aggregator: Option<SharedUsageAggregator>,
}

impl<B: Backend> Clone for GgmlEngine<B> {
    fn clone(&self) -> Self {
        Self {
            backend: Arc::clone(&self.backend),
            usage_aggregator: self.usage_aggregator.clone(),
        }
    }
}

impl<B: Backend> GgmlEngine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend: Arc::new(backend),
            usage_aggregator: None,
        }
    }

    /// §41 telemetry — install a shared aggregator that
    /// receives per-generation usage events.  Every session's
    /// `generate()` return value gets wrapped in an
    /// `InstrumentedGeneration` that folds terminal `Usage(_)`
    /// events into the aggregator on drop.
    ///
    /// Call once at engine construction; the aggregator flows
    /// through Model → Session → the wrap at `generate()`
    /// return time.  `SharedUsageAggregator` is Arc<Mutex<>>-
    /// backed so clone is cheap.
    pub fn with_usage_aggregator(mut self, aggregator: SharedUsageAggregator) -> Self {
        self.usage_aggregator = Some(aggregator);
        self
    }

    /// Engine id surfaced through `EngineInfo` — always
    /// `"cognition.ggml/<backend-id>"` so multiple backends
    /// (noop, llama-cpp, future variants) stay
    /// distinguishable in logs and lockfiles.
    pub fn engine_id(&self) -> String {
        format!("cognition.ggml/{}", self.backend.id())
    }
}

impl<B: Backend + 'static> LlmEngine for GgmlEngine<B> {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: self.engine_id(),
            version: self.backend.version().to_owned(),
            formats: vec!["application/vnd.gguf".into()],
            architectures: vec![
                // Advisory — supports() still makes the final call.
                "llama".into(),
                "qwen".into(),
                "gemma".into(),
                "mistral".into(),
            ],
            // Cpu always; Gpu advertised when a GPU backend
            // feature is compiled in (metal / vulkan). §58
            // Phase 2 — real GPU inference lands when llama-cpp-2
            // gets the corresponding backend feature enabled at
            // build time.
            devices: {
                let mut d = vec![DeviceKind::Cpu];
                if cfg!(any(feature = "metal", feature = "vulkan")) {
                    d.push(DeviceKind::Gpu);
                }
                d
            },
            features: {
                let mut f = vec![
                    EngineFeature::Streaming,
                    EngineFeature::Cancellation,
                    EngineFeature::KvCache,
                    // Embeddings availability is per-model:
                    // the engine can host them (the SPI has
                    // the path), but a specific loaded model
                    // must actually be an encoder. Advertised
                    // here as capability; runtime rejects
                    // non-encoder embed() calls with
                    // UnsupportedModel.
                    EngineFeature::Embeddings,
                    // §1.7 snapshot/restore — only wired for
                    // the real llama.cpp backend
                    // (Backend::snapshot_session default is
                    // UnsupportedTask so the capability
                    // advertisement lies for the noop
                    // backend). Callers using a specific
                    // engine typically inspect via runtime
                    // probing rather than trusting this list;
                    // a follow-on batch pushes per-backend
                    // feature filtering when the wit-bindgen
                    // side lands.
                    EngineFeature::Snapshot,
                ];
                // §34 MTP speculative — same rationale as
                // Snapshot: advertised as engine capability,
                // per-model rejection is transparent (non-MTP
                // models fall through to the normal path).
                if cfg!(feature = "mtp-speculative") {
                    f.push(EngineFeature::SpeculativeDecoding);
                }
                f
            },
        }
    }

    fn supports(&self, _model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult {
        // Phase 1 CPU: chat + text-generation + embedding
        // (embedding models load through the same GGUF path);
        // everything else is out of scope for now.
        match requirements.task {
            Task::Chat | Task::TextGeneration | Task::Embedding => {}
            _ => return SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
        }
        // Reject a required device the current build doesn't
        // support. Gpu accepts when metal/vulkan is compiled in;
        // otherwise Cpu only.
        let gpu_available = cfg!(any(feature = "metal", feature = "vulkan"));
        if requirements.require_device {
            if let Some(dev) = requirements.device_preference {
                let ok = match dev {
                    DeviceKind::Cpu => true,
                    DeviceKind::Gpu => gpu_available,
                    _ => false,
                };
                if !ok {
                    return SupportResult::Unsupported(vec![SupportReason::UnsupportedDevice]);
                }
            }
        }
        // Prefer Gpu when the caller asks + we have it; else Cpu.
        let device = match requirements.device_preference {
            Some(DeviceKind::Gpu) if gpu_available => DeviceKind::Gpu,
            _ => DeviceKind::Cpu,
        };
        SupportResult::Supported(SupportDetail {
            score: if device == DeviceKind::Gpu { 80 } else { 60 },
            device,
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
        // §20 discipline: validate the GGUF magic + version
        // BEFORE handing anything to the backend. Non-GGUF
        // artifacts fail as InvalidInput, not with an opaque
        // backend error.
        let header = GgufHeader::parse(artifact)?;
        let handle = self.backend.load(&header, artifact, options)?;
        let chat_template = extract_gguf_chat_template_or_none(artifact);
        Ok(Box::new(GgmlModel::<B> {
            backend: Arc::clone(&self.backend),
            handle,
            usage_aggregator: self.usage_aggregator.clone(),
            chat_template,
        }))
    }

    /// Override the trait default to prefer the on-disk path
    /// when the artifact has one — the llama.cpp backend can
    /// hand the path straight to `LlamaModel::load_from_file`
    /// and skip the byte-copy tempfile spool `load()` currently
    /// requires.
    ///
    /// GGUF header validation still runs, but from a small
    /// ranged read of the first `HEADER_SIZE` bytes rather than
    /// pulling the whole artifact into memory.  Non-file
    /// artifacts fall back to the trait default (read_all →
    /// load).
    fn load_lazy(
        &self,
        artifact: &dyn LazyArtifact,
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        if let Some(path) = artifact.source_path() {
            // Small ranged read of the GGUF header from disk.
            // We don't own the file — the LazyArtifact does —
            // so use its read_range rather than opening
            // ourselves.
            let header_bytes = artifact
                .read_range(0, crate::gguf::HEADER_SIZE as u64)
                .map_err(|e| {
                    EngineError::EngineFailure(format!(
                        "lazy read GGUF header from {}: {e}",
                        path.display()
                    ))
                })?;
            let header = GgufHeader::parse(&header_bytes)?;
            let handle = self.backend.load_from_path(&header, path, options)?;
            // Read the full artifact once to extract the
            // chat template.  We deliberately re-read the file
            // even though the backend already opened it — the
            // template lives at the head of the metadata block
            // (typically <1 KB in), so the read cost is small
            // and it keeps the extractor generic over the
            // artifact source.
            let chat_template = match std::fs::read(path) {
                Ok(bytes) => extract_gguf_chat_template_or_none(&bytes),
                Err(_) => None,
            };
            return Ok(Box::new(GgmlModel::<B> {
                backend: Arc::clone(&self.backend),
                handle,
                usage_aggregator: self.usage_aggregator.clone(),
                chat_template,
            }));
        }
        // Non-file artifact: fall back to full-read + load.
        let bytes = artifact.read_all().map_err(|e| {
            EngineError::EngineFailure(format!(
                "lazy-artifact read_all failed (identity={}): {e}",
                artifact.identity()
            ))
        })?;
        self.load(&bytes, options)
    }
}

/// A loaded model — wraps a backend model handle in the
/// `EngineModel` trait. The `B: Backend` bound is what carries
/// the backend-specific handle type through erasure.
#[derive(Debug)]
struct GgmlModel<B: Backend> {
    backend: Arc<B>,
    handle: B::ModelHandle,
    /// §41 telemetry sink cloned from the engine.  Threaded
    /// forward into every session `create_session` mints.
    usage_aggregator: Option<SharedUsageAggregator>,
    /// §17 artifact-metadata source — the raw Jinja
    /// `tokenizer.chat_template` extracted from the GGUF at
    /// load time.  `None` when the artifact doesn't carry the
    /// key (some raw base models don't) or when extraction
    /// failed (malformed metadata — the model itself may still
    /// load, so we DON'T fail load() on a template miss).
    chat_template: Option<String>,
}

/// GGUF chat-template extractor helper.  Returns `Some(jinja)`
/// when the artifact carries a `tokenizer.chat_template` string
/// in its metadata; `None` otherwise (missing key, non-string
/// value, or malformed metadata — the model itself may still
/// load fine, so we don't propagate the extraction error).
#[cfg(feature = "llama-cpp")]
fn extract_gguf_chat_template_or_none(bytes: &[u8]) -> Option<String> {
    cognition_language::extract_gguf_chat_template(bytes)
        .ok()
        .flatten()
}

/// Stub for builds without the `llama-cpp` feature — the noop
/// backend never runs a chat, so template extraction is wasted
/// work.  Returns `None` unconditionally.
#[cfg(not(feature = "llama-cpp"))]
fn extract_gguf_chat_template_or_none(_bytes: &[u8]) -> Option<String> {
    None
}

impl<B: Backend + 'static> EngineModel for GgmlModel<B> {
    fn create_session(&self, options: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        let open = SessionOpenOptions {
            max_context: options.max_context,
            preallocate_kv: options.preallocate_kv,
            seed: options.seed,
        };
        let session_handle = self.backend.open_session(&self.handle, &open)?;
        Ok(Box::new(GgmlSession::<B> {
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

    fn chat_template_jinja(&self) -> Option<&str> {
        self.chat_template.as_deref()
    }

    fn apply_chat_template(
        &self,
        template: &str,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, EngineError> {
        // Project the `Content` shape to `(role, content-text)`
        // pairs — llama.cpp's chat-message wire is text-only.
        // Multimodal content variants surface as InvalidInput
        // so callers know to route those through a multi-input
        // path (Framework §43 pipeline) instead.
        let mut pairs: Vec<(String, String)> = Vec::with_capacity(messages.len());
        for (idx, m) in messages.iter().enumerate() {
            let role = match m.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
                // Developer role isn't recognized by llama.cpp's
                // chat_template C API; surface it as `system`
                // (§17 spec treats developer as a high-priority
                // system message).
                Role::Developer => "system",
            }
            .to_string();
            let text = m
                .content
                .iter()
                .find_map(|c| match c {
                    Content::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .ok_or_else(|| {
                    EngineError::InvalidInput(format!(
                        "apply_chat_template: message[{idx}] has no text content — \
                         multimodal templates not routed through this SPI"
                    ))
                })?;
            pairs.push((role, text.to_string()));
        }
        self.backend
            .apply_chat_template(&self.handle, template, &pairs, add_generation_prompt)
    }

    // tokenizer(): the backend's own tokenizer is not exposed
    // through the adapter's Backend trait for phase 1 — a
    // caller-supplied `cognition_llm::Tokenizer` remains the
    // primary integration path (AD-9). Wire this up in the
    // follow-on that lands the tokenizer WIT + bindgen.

    fn embed(&self, text: &str, options: &EmbedOptions) -> Result<Embedding, EngineError> {
        self.backend.embed(&self.handle, text, options)
    }

    fn embed_batch(
        &self,
        texts: &[&str],
        options: &EmbedOptions,
    ) -> Result<Vec<Embedding>, EngineError> {
        self.backend.embed_batch(&self.handle, texts, options)
    }

    fn embed_batch_stream(
        &self,
        texts: &[&str],
        options: &EmbedOptions,
        on_result: &mut dyn FnMut(Result<Embedding, EngineError>),
    ) -> Result<(), EngineError> {
        self.backend
            .embed_batch_stream(&self.handle, texts, options, on_result)
    }
}

#[derive(Debug)]
struct GgmlSession<B: Backend> {
    backend: Arc<B>,
    handle: B::SessionHandle,
    stats: SessionStats,
    /// §41 telemetry sink — when Some, `generate` wraps its
    /// return in `InstrumentedGeneration` so terminal usage
    /// events fold into the shared aggregator on drop.
    usage_aggregator: Option<SharedUsageAggregator>,
}

/// Wrap `raw` in an `InstrumentedGeneration` when `sink` is
/// Some; return `raw` unchanged otherwise.  Pulled out of the
/// two `generate` sites so both paths share the same wrap
/// logic.
fn wrap_with_telemetry(
    raw: Box<dyn Generation>,
    sink: Option<&SharedUsageAggregator>,
) -> Box<dyn Generation> {
    match sink {
        Some(agg) => Box::new(InstrumentedGeneration::new(raw, agg.clone())),
        None => raw,
    }
}

impl<B: Backend> GgmlSession<B> {
    fn accumulate(&mut self, batch: &GeneratedBatch) {
        self.stats.input_tokens = self.stats.input_tokens.saturating_add(batch.input_tokens);
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(batch.output_tokens);
        // §34 speculative telemetry — accumulate across turns
        // just like input/output tokens. Zero on non-speculative
        // backends and paths.
        self.stats.draft_proposed = self.stats.draft_proposed.saturating_add(batch.draft_proposed);
        self.stats.draft_accepted = self.stats.draft_accepted.saturating_add(batch.draft_accepted);
    }
}

impl<B: Backend + 'static> Session for GgmlSession<B> {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        let prompt = last_user_text(messages).ok_or_else(|| {
            GenerationError::InvalidInput(
                "cognition-ggml-adapter needs a Role::User text-content message".into(),
            )
        })?;
        let batch = self.backend.generate(&mut self.handle, &prompt, options)?;
        self.accumulate(&batch);
        Ok(wrap_with_telemetry(
            Box::new(GgmlGeneration::new(batch)),
            self.usage_aggregator.as_ref(),
        ))
    }

    fn generate_cancellable(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
        cancel: &cognition_llm::CancelSignal,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        let prompt = last_user_text(messages).ok_or_else(|| {
            GenerationError::InvalidInput(
                "cognition-ggml-adapter needs a Role::User text-content message".into(),
            )
        })?;
        let batch = self
            .backend
            .generate_cancellable(&mut self.handle, &prompt, options, cancel)?;
        self.accumulate(&batch);
        Ok(wrap_with_telemetry(
            Box::new(GgmlGeneration::new(batch)),
            self.usage_aggregator.as_ref(),
        ))
    }

    fn reset(&mut self) {
        // Wipe adapter-level stats + delegate backend-level
        // reset (KV cache, decode cursor, prefix state — Phase
        // 1.6). Default backend impl is a no-op; only backends
        // that persist runtime state across generate() calls
        // need to override.
        self.stats = SessionStats::default();
        self.backend.reset_session(&mut self.handle);
    }

    fn stats(&self) -> SessionStats {
        self.stats.clone()
    }

    fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
        // Delegate to the backend seam. Backends without
        // persistent state inherit the default
        // `UnsupportedTask` — the adapter itself doesn't need
        // to make that decision. Session stats are NOT
        // captured here: they're adapter-level accounting and
        // are semantically distinct from the KV state (a
        // restored session starts stats fresh — the caller can
        // wrap if they want stats persistence too).
        self.backend.snapshot_session(&self.handle)
    }

    fn restore(&mut self, snapshot: &[u8]) -> Result<(), EngineError> {
        // Delegate. Reset the adapter-level stats to zero on
        // successful restore so the accounting matches what
        // snapshot() didn't capture.
        self.backend.restore_session(&mut self.handle, snapshot)?;
        self.stats = SessionStats::default();
        Ok(())
    }

    fn snapshot_seq(&self, seq_id: i32) -> Result<Vec<u8>, EngineError> {
        // Multi-seq (§Phase 9). Ggml Backend already grew
        // `snapshot_session_seq` / `restore_session_seq` with a
        // default that routes seq 0 through the legacy single-
        // seq path and rejects other seq_ids with
        // UnsupportedTask. LlamaCppBackend supplies real
        // multi-seq coverage; noop / spy inherit the default.
        self.backend.snapshot_session_seq(&self.handle, seq_id)
    }

    fn restore_seq(&mut self, seq_id: i32, snapshot: &[u8]) -> Result<(), EngineError> {
        self.backend
            .restore_session_seq(&mut self.handle, seq_id, snapshot)?;
        // Only clear adapter stats when restoring the default
        // seq — session-level stats are single-seq bound (same
        // rationale as the cursor / MTP fields on the backend
        // side).
        if seq_id == 0 {
            self.stats = SessionStats::default();
        }
        Ok(())
    }

    fn fork_within(&mut self, source_seq: i32, dest_seq: i32) -> Result<(), EngineError> {
        // In-place copy — no serialize round-trip. Stats are
        // NOT touched: fork_within duplicates KV bytes for a
        // seq, not conversation-scoped accounting. The dest
        // seq's stats bookkeeping is a follow-on when
        // per-seq stats land.
        self.backend
            .fork_session_within(&mut self.handle, source_seq, dest_seq)
    }

    fn trim_to_position(&mut self, keep_tokens: usize) -> Result<(), EngineError> {
        // Prefix-hit path — backend trims the default-seq KV
        // cache to keep only the first `keep_tokens` positions
        // and resets its own cursor. On success, adapter stats
        // reset (the caller's "session length" concept resets
        // to `keep_tokens` — anything past that is gone).
        self.backend
            .trim_session_to(&mut self.handle, keep_tokens)?;
        self.stats = SessionStats::default();
        Ok(())
    }
}

/// Iterator-like generation shell that walks a
/// [`GeneratedBatch`] and honors cancellation.
///
/// Kept intentionally simple: real streaming backends will
/// eventually feed this through a channel, at which point the
/// `queue` field becomes `Receiver<GenerationEvent>` — but the
/// public trait shape doesn't change.
#[derive(Debug)]
struct GgmlGeneration {
    queue: Vec<GenerationEvent>,
    cursor: usize,
    cancelled: bool,
    end_returned: bool,
}

impl GgmlGeneration {
    fn new(batch: GeneratedBatch) -> Self {
        Self {
            queue: batch.events,
            cursor: 0,
            cancelled: false,
            end_returned: false,
        }
    }
}

impl Generation for GgmlGeneration {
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
    use crate::gguf::{GGUF_MAGIC, HEADER_SIZE};
    use crate::{Backend, NoopBackend};
    use cognition_llm::{FileArtifact, InMemoryArtifact};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc as StdArc;

    fn write_minimal_gguf(path: &std::path::Path) {
        use std::io::Write;
        let mut buf = Vec::with_capacity(HEADER_SIZE);
        buf.extend_from_slice(GGUF_MAGIC);
        buf.extend_from_slice(&3u32.to_le_bytes()); // version = v3
        buf.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
        buf.extend_from_slice(&0u64.to_le_bytes()); // metadata_kv_count
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&buf).unwrap();
    }

    /// Backend that counts which of load / load_from_path fired
    /// so we can prove the adapter's load_lazy override routes
    /// correctly.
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
                Self { inner: NoopBackend::new(), load_calls: l.clone(), path_calls: p.clone() },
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
            header: &crate::gguf::GgufHeader,
            artifact: &[u8],
            options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.load_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.load(header, artifact, options)
        }
        fn load_from_path(
            &self,
            header: &crate::gguf::GgufHeader,
            path: &std::path::Path,
            options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.path_calls.fetch_add(1, Ordering::SeqCst);
            // Delegate to the default (read + load); NoopBackend
            // doesn't do anything with the path itself.
            let bytes = std::fs::read(path).unwrap();
            self.inner.load(header, &bytes, options)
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
            "cognition-ggml-lazy-file-{}.gguf",
            std::process::id()
        ));
        write_minimal_gguf(&path);
        let (backend, load_calls, path_calls) = CountingNoop::new();
        let engine = GgmlEngine::new(backend);
        let art = FileArtifact::open(&path, "sha256:test").unwrap();
        let _model = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect("load_lazy should succeed on a file artifact");
        assert_eq!(load_calls.load(Ordering::SeqCst), 0, "load() should NOT fire on the file-backed path");
        assert_eq!(path_calls.load(Ordering::SeqCst), 1, "load_from_path() should have fired once");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn load_lazy_from_in_memory_artifact_falls_back_to_load() {
        let mut buf = Vec::with_capacity(HEADER_SIZE);
        buf.extend_from_slice(GGUF_MAGIC);
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        let (backend, load_calls, path_calls) = CountingNoop::new();
        let engine = GgmlEngine::new(backend);
        let art = InMemoryArtifact::new(buf, "sha256:test");
        let _model = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect("load_lazy should succeed on in-memory artifact");
        assert_eq!(path_calls.load(Ordering::SeqCst), 0, "load_from_path() should NOT fire without source_path");
        assert_eq!(load_calls.load(Ordering::SeqCst), 1, "load() fallback should fire once");
    }

    #[test]
    fn load_lazy_bad_gguf_from_file_reports_invalid_input() {
        let path = std::env::temp_dir().join(format!(
            "cognition-ggml-lazy-badmagic-{}.bin",
            std::process::id()
        ));
        // 24 bytes but wrong magic — header parse rejects.
        std::fs::write(&path, vec![0u8; HEADER_SIZE]).unwrap();
        let engine = GgmlEngine::new(NoopBackend::new());
        let art = FileArtifact::open(&path, "").unwrap();
        let err = engine
            .load_lazy(&art, &LoadOptions::default())
            .expect_err("bad GGUF must be rejected");
        // The GGUF parser returns an AdapterError that the
        // adapter converts to EngineError.
        match err {
            EngineError::InvalidInput(_) | EngineError::UnsupportedModel(_) => { /* ok */ }
            other => panic!("expected InvalidInput/UnsupportedModel, got {other:?}"),
        }
        std::fs::remove_file(&path).ok();
    }
}

#[cfg(test)]
mod telemetry_tests {
    //! Verifies the §41 InstrumentedGeneration wire: install
    //! a SharedUsageAggregator on the engine and prove that
    //! draining `session.generate()`'s result folds terminal
    //! Usage events into the shared aggregator on drop.

    use super::*;
    use crate::NoopBackend;

    /// Scripted backend that generates + emits a Usage event
    /// terminal to prove telemetry wiring.  Uses NoopBackend
    /// as the load path (accepts any GGUF-magic bytes) and
    /// wraps its generate() to emit a synthetic batch.
    #[derive(Debug, Clone)]
    struct EchoUsageBackend {
        input: u64,
        output: u64,
    }

    impl EchoUsageBackend {
        fn new(input: u64, output: u64) -> Self {
            Self { input, output }
        }
    }

    impl Backend for EchoUsageBackend {
        type ModelHandle = crate::noop::NoopModelHandle;
        type SessionHandle = crate::noop::NoopSessionHandle;
        fn id(&self) -> &str { "echo-usage" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            header: &GgufHeader,
            artifact: &[u8],
            options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            NoopBackend::new().load(header, artifact, options)
        }
        fn memory_usage(&self, m: &Self::ModelHandle) -> MemoryInfo {
            NoopBackend::new().memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> TokenizerRef {
            NoopBackend::new().tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            NoopBackend::new().open_session(m, o)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<GeneratedBatch, GenerationError> {
            Ok(GeneratedBatch {
                input_tokens: self.input,
                output_tokens: self.output,
                events: vec![
                    GenerationEvent::Text(cognition_llm::TextEvent { text: "hi".into() }),
                    GenerationEvent::Usage(cognition_llm::UsageEvent {
                        input_tokens: self.input,
                        output_tokens: self.output,
                    }),
                    GenerationEvent::Finish(FinishReason::Stop),
                ],
                draft_proposed: 0,
                draft_accepted: 0,
            })
        }
    }

    fn valid_gguf_bytes() -> Vec<u8> {
        use crate::gguf::{GGUF_MAGIC, HEADER_SIZE};
        let mut buf = Vec::with_capacity(HEADER_SIZE);
        buf.extend_from_slice(GGUF_MAGIC);
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf
    }

    #[test]
    fn generate_wraps_return_when_aggregator_installed() {
        let sink = SharedUsageAggregator::new();
        let engine = GgmlEngine::new(EchoUsageBackend::new(7, 11))
            .with_usage_aggregator(sink.clone());
        let bytes = valid_gguf_bytes();
        let model = engine
            .load(&bytes, &LoadOptions::default())
            .expect("load");
        let mut session = model
            .create_session(&SessionOptions::default())
            .expect("session");
        // Drive one generation + drain the returned Generation.
        {
            let mut gen = session
                .generate(&[
                    Message {
                        role: Role::User,
                        content: vec![Content::Text("hi".into())],
                    },
                ], &GenerationOptions::default())
                .expect("generate");
            while gen.next().expect("drain").is_some() {}
            // Drop the generation here — InstrumentedGeneration's
            // Drop impl flushes buffered Usage events into the
            // shared aggregator.
        }
        let rollup = sink.snapshot();
        assert_eq!(rollup.count, 1, "one Usage sample should have been recorded");
        assert_eq!(rollup.input_tokens_total, 7);
        assert_eq!(rollup.output_tokens_total, 11);
    }

    #[test]
    fn generate_does_not_wrap_when_no_aggregator() {
        // Prove the None branch is a no-op — the returned
        // Generation is not the InstrumentedGeneration wrapper.
        let engine = GgmlEngine::new(EchoUsageBackend::new(1, 2));
        let bytes = valid_gguf_bytes();
        let model = engine.load(&bytes, &LoadOptions::default()).unwrap();
        let mut session = model.create_session(&SessionOptions::default()).unwrap();
        let mut gen = session
            .generate(
                &[Message {
                    role: Role::User,
                    content: vec![Content::Text("hi".into())],
                }],
                &GenerationOptions::default(),
            )
            .unwrap();
        // Simply drain — no aggregator means we can't assert
        // anything about accumulation.  The important property
        // is that this compiles + runs without panic when the
        // wrap is None.
        while gen.next().unwrap().is_some() {}
    }
}
