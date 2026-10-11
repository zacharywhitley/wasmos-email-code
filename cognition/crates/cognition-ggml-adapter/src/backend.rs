//! The backend seam that isolates the LlmEngine adapter shape
//! from any specific llama.cpp integration path.
//!
//! Rationale: real llama.cpp integration involves C/C++ build
//! system work (vendoring, cmake, wasi-sdk toolchain) and threads
//! and quantized kernels — none of which the adapter *shape*
//! depends on. Every LlmEngine trait call routes through this
//! Backend trait, so:
//!
//! 1. This crate compiles + tests without llama.cpp present
//!    (via [`crate::NoopBackend`]).
//! 2. The follow-on batch that wires in `llama-cpp-2` (or a
//!    vendored llama.cpp source build) implements ONE `Backend`
//!    struct and re-uses everything else in this crate.
//! 3. Tests can swap in a `MockBackend` (see `tests/`) that
//!    returns scripted outputs, exercising the adapter's
//!    trait-plumbing surface separately from real inference.
//!
//! Backend contract is intentionally minimal — the adapter
//! layer handles session accounting, cancellation flags, and
//! event queuing. The backend just answers "load these bytes"
//! and "produce tokens from these ids".

use cognition_llm::{
    EmbedOptions, Embedding, EngineError, GenerationError, GenerationOptions, LoadOptions,
    MemoryInfo, TokenizerRef,
};

use crate::gguf::GgufHeader;

/// The seam between the adapter and any specific ggml
/// implementation.
///
/// Implementers materialize opaque `Handle` values the adapter
/// stores on its resource shells. The adapter is responsible for
/// lifecycle + trait plumbing; the backend is responsible for
/// weight bytes + tokens.
pub trait Backend: Send + Sync + std::fmt::Debug {
    /// Concrete handle a backend returns from `load` to
    /// identify a loaded model in later calls.
    type ModelHandle: Send + Sync + std::fmt::Debug;

    /// Concrete handle a backend returns from `open_session` to
    /// identify a live session (KV cache, sampler state).
    ///
    /// `Sync` is required so the shell can implement
    /// `cognition_llm::Session`. Backends whose native handle
    /// isn't inherently `Sync` (mutable KV cursors, threading
    /// state) wrap it in a `Mutex` here.
    type SessionHandle: Send + Sync + std::fmt::Debug;

    /// Human-readable id of this backend (e.g. `"llama-cpp"`,
    /// `"noop"`, `"scripted"`). Surfaced in `engine-info.id`.
    fn id(&self) -> &str;

    /// Backend version string (e.g. `"llama-cpp 0.2.0"`).
    fn version(&self) -> &str;

    /// Load a GGUF artifact and return an opaque model handle.
    /// The adapter has already validated the GGUF magic before
    /// calling here; backends may re-parse for their own needs.
    fn load(
        &self,
        header: &GgufHeader,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError>;

    /// Load from a filesystem path directly, skipping the byte
    /// copy `load()` requires.  Backends whose underlying
    /// runtime prefers a path (llama.cpp
    /// `LlamaModel::load_from_file`) override this to hand the
    /// path straight through — avoids allocating a `Vec<u8>` for
    /// the whole model, which is a real win for multi-GiB GGUFs.
    ///
    /// Default implementation reads the whole file and delegates
    /// to `load()` so backends that don't override still work
    /// through this path.  Called by
    /// [`GgmlEngine::load_lazy`] when a
    /// [`LazyArtifact::source_path`] is available.
    fn load_from_path(
        &self,
        header: &GgufHeader,
        path: &std::path::Path,
        options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        let bytes = std::fs::read(path).map_err(|e| {
            EngineError::EngineFailure(format!(
                "Backend::load_from_path default read {}: {e}",
                path.display()
            ))
        })?;
        self.load(header, &bytes, options)
    }

    /// Report a memory breakdown for a loaded model. Backends
    /// unable to attribute individual classes leave them as
    /// `None`.
    fn memory_usage(&self, model: &Self::ModelHandle) -> MemoryInfo;

    /// Which tokenizer contract the model's tokens satisfy.
    /// A backend that ships an integrated tokenizer still
    /// reports the contract so an external
    /// [`cognition_llm::Tokenizer`] round-trips correctly.
    fn tokenizer_ref(&self, model: &Self::ModelHandle) -> TokenizerRef;

    /// Open a fresh session against a loaded model. Sessions
    /// hold KV cache + sampler state; adapters call this once
    /// per `create_session`.
    fn open_session(
        &self,
        model: &Self::ModelHandle,
        options: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError>;

    /// Reset a session's runtime state to the fresh
    /// (post-`open_session`) shape. Backends that persist KV
    /// cache / decode cursor / prefix state across `generate()`
    /// calls must wipe that state here so a subsequent
    /// `generate()` starts from scratch. The `SessionHandle`
    /// itself stays valid — no reload required.
    ///
    /// Default is a no-op — matches the phase-1 shape (backends
    /// that don't persist state have nothing to reset). Real
    /// backends (Phase 1.6 llama-cpp KV persistence) override.
    fn reset_session(&self, _session: &mut Self::SessionHandle) {}

    /// §1.7 — capture a session's runtime state (KV cache +
    /// decode cursor + adapter bookkeeping) into an opaque
    /// byte blob. Backends that don't persist state inherit
    /// the default: [`EngineError::UnsupportedTask`].
    ///
    /// The blob format is backend-specific and MUST include a
    /// magic + version header so
    /// [`Self::restore_session`] can validate before feeding
    /// bytes into any engine deserializer.
    fn snapshot_session(
        &self,
        _session: &Self::SessionHandle,
    ) -> Result<Vec<u8>, EngineError> {
        Err(EngineError::UnsupportedTask(
            "snapshot_session: backend does not persist runtime state".into(),
        ))
    }

    /// §1.7 — restore a session's runtime state from a blob
    /// previously produced by [`Self::snapshot_session`].
    /// Default returns [`EngineError::UnsupportedTask`].
    fn restore_session(
        &self,
        _session: &mut Self::SessionHandle,
        _snapshot: &[u8],
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "restore_session: backend does not persist runtime state".into(),
        ))
    }

    /// §Phase 9 multi-seq — capture the KV state for a specific
    /// llama-style sequence id. Backends that only support the
    /// single-seq default inherit the default here (delegates to
    /// [`Self::snapshot_session`] for `seq_id == 0`, rejects
    /// anything else with `UnsupportedTask`).
    ///
    /// Blob format is backend-specific and MUST encode `seq_id`
    /// in its header so [`Self::restore_session_seq`] can
    /// validate that a blob captured under seq A isn't silently
    /// loaded into seq B.
    ///
    /// Sessions that hold cross-seq state (a single shared KV
    /// cache with multiple concurrent seqs) can round-trip each
    /// seq independently. Session-level fields (cursor, is_fresh,
    /// MTP bundle) are intrinsically bound to the default seq —
    /// non-default-seq snapshot/restore leaves those untouched.
    fn snapshot_session_seq(
        &self,
        session: &Self::SessionHandle,
        seq_id: i32,
    ) -> Result<Vec<u8>, EngineError> {
        if seq_id == 0 {
            self.snapshot_session(session)
        } else {
            Err(EngineError::UnsupportedTask(format!(
                "snapshot_session_seq: backend does not support multi-seq snapshot (seq {seq_id})"
            )))
        }
    }

    /// §Phase 9 multi-seq — restore a specific sequence's KV
    /// from a blob previously produced by
    /// [`Self::snapshot_session_seq`] with the same `seq_id`.
    /// Default delegates to [`Self::restore_session`] when
    /// `seq_id == 0`, rejects anything else.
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
                "restore_session_seq: backend does not support multi-seq restore (seq {seq_id})"
            )))
        }
    }

    /// §Phase 9 in-place seq fork — duplicate `source_seq`'s
    /// KV state into `dest_seq` on the same session handle
    /// without a serialize round-trip. Backends that expose a
    /// native seq-copy primitive (llama.cpp's
    /// `llama_memory_seq_cp`) override; others inherit
    /// `UnsupportedTask`. Callers who need engine-independent
    /// fork within one session can build on top of
    /// snapshot_session_seq / restore_session_seq — that path
    /// pays the serialize cost but works everywhere.
    fn fork_session_within(
        &self,
        _session: &mut Self::SessionHandle,
        _source_seq: i32,
        _dest_seq: i32,
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "fork_session_within: backend does not support in-place seq fork".into(),
        ))
    }

    /// §36 prefix-hit — trim the default sequence's KV cache to
    /// keep only the first `keep_tokens` positions and reset the
    /// backend's decode cursor to that position.
    ///
    /// Called by [`crate::adapter::GgmlSession::trim_to_position`],
    /// which fronts `Session::trim_to_position` on the LLM SPI.
    /// See `cognition_llm::session_cache::try_warm_longest_prefix`
    /// for the wiring on top.
    ///
    /// Default returns [`EngineError::UnsupportedTask`] — the
    /// llama.cpp backend overrides via `llama_memory_seq_rm`.
    fn trim_session_to(
        &self,
        _session: &mut Self::SessionHandle,
        _keep_tokens: usize,
    ) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "trim_session_to: backend does not support KV trim".into(),
        ))
    }

    /// §17 chat-template rendering — apply `template` (either a
    /// blessed short-name like `"chatml"` OR raw Jinja source)
    /// to `messages` and return the rendered flat prompt string.
    /// `add_generation_prompt` controls whether the template
    /// appends the "assistant's turn" marker.
    ///
    /// Backends that ship a Jinja engine (llama.cpp exposes
    /// `llama_chat_apply_template` in C) override this;
    /// backends without one inherit the default
    /// [`EngineError::UnsupportedTask`] — callers then fall
    /// back to a Rust-side blessed-name renderer
    /// (`cognition_language::ChatMlTemplate` etc.).
    ///
    /// Messages are `(role, content)` pairs.  Text-only for
    /// now; multimodal chat templates land as a follow-on when
    /// we ship an `image_url` / `input_audio` shape through
    /// this seam.
    fn apply_chat_template(
        &self,
        _model: &Self::ModelHandle,
        _template: &str,
        _messages: &[(String, String)],
        _add_generation_prompt: bool,
    ) -> Result<String, EngineError> {
        Err(EngineError::UnsupportedTask(
            "apply_chat_template: backend does not provide a Jinja renderer".into(),
        ))
    }

    /// Produce a scripted event stream for the given prompt.
    /// Returns the concrete events the adapter yields via
    /// `Generation::next()`. Backends may block during
    /// generation; asynchronous streaming lands as a follow-on
    /// once the runtime's async story stabilizes.
    ///
    /// `input_tokens` is the count the backend actually
    /// tokenized (may differ from `prompt.split_whitespace()`
    /// depending on the tokenizer). The adapter uses it for
    /// session stats + usage events.
    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError>;

    /// Mid-decode-cancellable generate. Backends override to
    /// poll `cancel` inside their decode loop and break early
    /// with `FinishReason::Cancelled` when the signal flips.
    ///
    /// Default delegates to [`Self::generate`] — cancel is
    /// ignored. Backends that materialize the whole batch
    /// eagerly (noop / scripted) don't benefit from the
    /// signal; only backends with a per-step decode loop
    /// (llama.cpp) need to override.
    fn generate_cancellable(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
        _cancel: &cognition_llm::CancelSignal,
    ) -> Result<GeneratedBatch, GenerationError> {
        self.generate(session, prompt, options)
    }

    /// Compute an embedding vector for `text` against a loaded
    /// model (§7 embedding task).
    ///
    /// Default returns [`EngineError::UnsupportedTask`] so
    /// backends that don't provide embeddings inherit rejection
    /// without needing to implement anything. Real backends (real
    /// llama.cpp with an encoder-family model) override to
    /// materialize a per-call context with embeddings + pooling
    /// enabled and read the pooled vector out.
    fn embed(
        &self,
        _model: &Self::ModelHandle,
        _text: &str,
        _options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        Err(EngineError::UnsupportedTask(
            "embed: backend does not implement embeddings".into(),
        ))
    }

    /// Embed a batch of texts. Default loops [`Self::embed`] —
    /// backends that can amortize the encoder-context setup
    /// across the batch (share one `LlamaContext`, use native
    /// multi-sequence batching) override with a specialized
    /// implementation.
    ///
    /// Fail-fast: the first per-text error stops the batch,
    /// mirroring [`cognition_llm::EngineModel::embed_batch`].
    fn embed_batch(
        &self,
        model: &Self::ModelHandle,
        texts: &[&str],
        options: &EmbedOptions,
    ) -> Result<Vec<Embedding>, EngineError> {
        let mut out = Vec::with_capacity(texts.len());
        for t in texts {
            out.push(self.embed(model, t, options)?);
        }
        Ok(out)
    }

    /// Streaming batch embed — see
    /// [`cognition_llm::EngineModel::embed_batch_stream`] for
    /// the semantic contract.
    ///
    /// Default delegates to [`Self::embed_batch`] + drains
    /// into the callback (peak memory unchanged). Backends
    /// that decode in sub-batches (llama.cpp adaptive
    /// chunking) override so the callback fires after each
    /// sub-batch decode, letting the caller drop results
    /// between chunks and hold peak memory to one sub-batch.
    fn embed_batch_stream(
        &self,
        model: &Self::ModelHandle,
        texts: &[&str],
        options: &EmbedOptions,
        on_result: &mut dyn FnMut(Result<Embedding, EngineError>),
    ) -> Result<(), EngineError> {
        let results = self.embed_batch(model, texts, options)?;
        for emb in results {
            on_result(Ok(emb));
        }
        Ok(())
    }
}

/// Adapter-supplied hints when opening a session.
#[derive(Clone, Debug, Default)]
pub struct SessionOpenOptions {
    pub max_context: Option<u32>,
    pub preallocate_kv: Option<bool>,
    pub seed: Option<u64>,
}

/// A batch of already-generated events the backend returns
/// from `generate`. The adapter wraps this in the
/// [`cognition_llm::Generation`] resource and drains it
/// via `next()`, so a backend that can't stream still slots
/// into the SPI cleanly (it just materializes the full batch
/// synchronously).
///
/// A streaming backend would use a channel-shaped
/// intermediate; that's a Backend-trait extension (add a
/// `generate_stream` method) once we need it.
#[derive(Clone, Debug, Default)]
pub struct GeneratedBatch {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub events: Vec<cognition_llm::GenerationEvent>,
    /// §34 telemetry: number of speculative draft tokens the
    /// drafter proposed during this generation. Zero on any
    /// non-speculative path. Adapters accumulate into
    /// [`cognition_llm::SessionStats::draft_proposed`].
    pub draft_proposed: u64,
    /// §34 telemetry: number of speculative draft tokens the
    /// target model accepted. Zero on any non-speculative path.
    /// Adapters accumulate into
    /// [`cognition_llm::SessionStats::draft_accepted`].
    pub draft_accepted: u64,
}
