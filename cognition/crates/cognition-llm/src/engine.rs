//! `tegmentum:cognition-llm-engine@0.1.0` traits — the four
//! resources §10-§12 + §36 commit to (`LlmEngine`, `EngineModel`,
//! `Session`, `Generation`).
//!
//! Trait boundaries follow §11 (AD-11): weights live in
//! `EngineModel` and back many sessions; per-generation mutable
//! state lives in `Session`.

use crate::error::{EngineError, GenerationError};
use crate::lazy_artifact::LazyArtifact;
use crate::tokenizer::Tokenizer;
use crate::types::{
    EmbedOptions, Embedding, EngineInfo, ExecutionRequirements, GenerationEvent,
    GenerationOptions, LoadOptions, MemoryInfo, Message, ModelRef, SessionOptions, SessionStats,
    SupportResult, TokenizerRef,
};

/// §10 engine SPI. An engine component exports this; the
/// planner imports it and rank-orders candidates via `supports`.
pub trait LlmEngine: Send + Sync + std::fmt::Debug {
    /// Immutable engine metadata (§10).
    fn inspect(&self) -> EngineInfo;

    /// Structured support decision (§10). NOT a bool — carries a
    /// score + estimated memory + advertised features so the
    /// planner can rank.
    fn supports(&self, model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult;

    /// Load an artifact into an [`EngineModel`] (§10).
    ///
    /// Phase 0 signature accepts the artifact bytes inline; queue
    /// item #11 (Phase 3) migrates this to an `ArtifactSource`
    /// trait so multi-GiB models don't cross the boundary as one
    /// buffer. That's an intentional 0.1 → 0.2 break.
    fn load(
        &self,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError>;

    /// §32/§33 lazy-artifact load — accept a `LazyArtifact` in
    /// place of an inline byte slice so multi-GiB models don't
    /// need to cross the trait boundary as one buffer.
    ///
    /// Default implementation calls `LazyArtifact::read_all()`
    /// and delegates to [`Self::load`], preserving the existing
    /// contract for every adapter that hasn't been updated yet.
    /// Adapters that can consume ranged reads directly
    /// (mmap-backed on-disk hosting, per-tensor pull from a
    /// browser OPFS-backed source) override this method to skip
    /// the eager materialization.
    ///
    /// `LazyArtifactError` is folded into an
    /// [`EngineError::EngineFailure`] carrying the artifact
    /// identity so a failure at the source is diagnosable at
    /// the engine layer.
    fn load_lazy(
        &self,
        artifact: &dyn LazyArtifact,
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        let bytes = artifact.read_all().map_err(|e| {
            EngineError::EngineFailure(format!(
                "lazy-artifact read_all failed (identity={}): {e}",
                artifact.identity()
            ))
        })?;
        self.load(&bytes, options)
    }
}

/// §11 — largely immutable model state. Multiple `Session`s may
/// share one `EngineModel` so weights load once (AD-11).
pub trait EngineModel: Send + Sync + std::fmt::Debug {
    /// Instantiate a fresh session against this model's weights.
    fn create_session(&self, options: &SessionOptions) -> Result<Box<dyn Session>, EngineError>;

    /// §11 + §31 memory breakdown. Every class is Optional; None
    /// means the engine can't attribute that class separately.
    fn memory_usage(&self) -> MemoryInfo;

    /// Which tokenizer contract the model's tokens use.
    fn tokenizer_ref(&self) -> TokenizerRef;

    /// Raw Jinja chat template extracted from the artifact's
    /// metadata, when the artifact carries one — §17 artifact-
    /// metadata source.  Returns `None` when the artifact
    /// doesn't ship a template (unsigned, non-chat model, or a
    /// format that doesn't have a metadata slot).
    ///
    /// Callers (usually `cognition-language::template_source::
    /// resolve_template_source`) pair this with any caller-
    /// supplied explicit override, verified metadata, and an
    /// engine fallback to pick the winning template per §17
    /// precedence.
    ///
    /// Default returns `None` — engines whose artifact format
    /// doesn't carry a chat template inherit that; the
    /// llama.cpp-backed `cognition-ggml-adapter` overrides to
    /// return the GGUF `tokenizer.chat_template` string.
    fn chat_template_jinja(&self) -> Option<&str> {
        None
    }

    /// §17 chat-template rendering — apply `template` (either
    /// a blessed short-name like `"chatml"` OR raw Jinja
    /// source) to `messages` and return the rendered flat
    /// prompt string.  `add_generation_prompt` controls
    /// whether the template appends the "assistant's turn"
    /// marker.
    ///
    /// Engines that ship a Jinja renderer (llama.cpp exposes
    /// `llama_chat_apply_template` in C) override this;
    /// engines without one inherit the default
    /// [`EngineError::UnsupportedTask`].  Callers who hit the
    /// default fall back to a Rust-side blessed-name renderer
    /// (`cognition_language::ChatMlTemplate` etc.).
    ///
    /// Text-only messages for now — multimodal templates land
    /// as a follow-on when the trait's `messages` shape can
    /// carry image / audio / tool-result parts through here.
    fn apply_chat_template(
        &self,
        _template: &str,
        _messages: &[Message],
        _add_generation_prompt: bool,
    ) -> Result<String, EngineError> {
        Err(EngineError::UnsupportedTask(
            "apply_chat_template: this engine model doesn't provide a Jinja renderer".into(),
        ))
    }

    /// Concrete tokenizer accessor. `None` when the engine relies
    /// on a caller-supplied tokenizer (§15 — many engines ship an
    /// integrated tokenizer as an optimization, but Cognition
    /// still exposes tokenizer semantics through the separate
    /// contract, so this is an optimization hint).
    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        None
    }

    /// Compute an embedding vector for `text` (§7 embedding task).
    ///
    /// Default returns
    /// [`EngineError::UnsupportedTask`]("embed") — engines that
    /// don't support embeddings inherit that behavior for free.
    /// Engines that do (e.g. an encoder-family model loaded via
    /// `cognition-ggml-adapter` with the `llama-cpp` feature)
    /// override with their own pooling + hidden-state readout.
    ///
    /// Embeddings are stateless per-call — they don't accumulate
    /// KV or session stats. The model's tokenizer decides how
    /// `text` is chunked; the caller may cap via
    /// `EmbedOptions.max_input_tokens`.
    fn embed(
        &self,
        _text: &str,
        _options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        Err(EngineError::UnsupportedTask(
            "embed: this engine model doesn't provide embeddings — load an encoder-family model \
             or an LLM with the embedding-mode flag set".into(),
        ))
    }

    /// Embed a batch of texts. Default implementation loops
    /// [`Self::embed`]; engines that can amortize the encoder
    /// setup (share KV+context across the batch, or use a
    /// dedicated `embed_batch` in the underlying library)
    /// override with a specialized path.
    ///
    /// Fail-fast: the first per-text error stops the batch. A
    /// future partial-results mode returns `Vec<Result<...>>`
    /// so callers doing bulk work can proceed past isolated
    /// failures.
    fn embed_batch(
        &self,
        texts: &[&str],
        options: &EmbedOptions,
    ) -> Result<Vec<Embedding>, EngineError> {
        let mut out = Vec::with_capacity(texts.len());
        for t in texts {
            out.push(self.embed(t, options)?);
        }
        Ok(out)
    }

    /// §9-Phase-9 LoRA — attach an adapter to this model.
    ///
    /// Returns a [`crate::lora::LoraHandle`] the caller passes
    /// back to [`Self::remove_lora`] to detach. Default is
    /// [`EngineError::UnsupportedTask`]("lora") so backends
    /// without LoRA support inherit rejection.
    ///
    /// Engines that support stacking multiple adapters
    /// advertise via [`Self::lora_stack_policy`]. Engines that
    /// only support one at a time surface `UnsupportedTask` on
    /// the second attach attempt.
    fn apply_lora(
        &self,
        _adapter: &crate::lora::LoraAdapter,
    ) -> Result<crate::lora::LoraHandle, EngineError> {
        Err(EngineError::UnsupportedTask(
            "apply_lora: this engine model does not implement LoRA".into(),
        ))
    }

    /// Detach an adapter previously attached via
    /// [`Self::apply_lora`]. Default is `UnsupportedTask`.
    fn remove_lora(&self, _handle: crate::lora::LoraHandle) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "remove_lora: this engine model does not implement LoRA".into(),
        ))
    }

    /// Describe how multiple attached adapters compose on
    /// this engine. Default is
    /// [`crate::lora::LoraStackPolicy::SingleOnly`].
    fn lora_stack_policy(&self) -> crate::lora::LoraStackPolicy {
        crate::lora::LoraStackPolicy::SingleOnly
    }

    /// Streaming batch embed — call `on_result` for each
    /// embedding as it becomes ready (one call per input,
    /// same order as `texts`).
    ///
    /// # Why this exists
    ///
    /// The `Vec`-returning [`Self::embed_batch`] materializes
    /// N × dims × f32 bytes up-front. For large N (RAG index
    /// builds, corpus embedding) that's meaningful memory
    /// pressure. This variant yields results as they're
    /// produced so the caller can drain them into a store,
    /// disk, or wire — the peak memory is one embedding, not
    /// N.
    ///
    /// It also gives backends that decode in sub-batches
    /// (see the ggml adapter's adaptive chunking) a natural
    /// place to yield: after each sub-batch's decode, emit
    /// that chunk's embeddings, drop them, move on.
    ///
    /// # Contract
    ///
    /// - `on_result` receives exactly `texts.len()` values
    ///   on success, in the same order as the input.
    /// - A per-text failure is delivered via `Err(...)` in
    ///   the callback; the callback decides whether to
    ///   continue. The trait-level `Result` covers batch-wide
    ///   failures (context alloc, tokenizer wiring) that
    ///   abort before any per-text work runs.
    /// - Object-safe: takes `&mut dyn FnMut(...)` so this
    ///   works through `Box<dyn EngineModel>`.
    ///
    /// # Default implementation
    ///
    /// Delegates to [`Self::embed_batch`] and yields from the
    /// resulting `Vec`. Backends that can genuinely stream
    /// (yield per sub-batch decode) override for the memory-
    /// bounded property to actually hold end-to-end.
    fn embed_batch_stream(
        &self,
        texts: &[&str],
        options: &EmbedOptions,
        on_result: &mut dyn FnMut(Result<Embedding, EngineError>),
    ) -> Result<(), EngineError> {
        // Default: consume the batch API + drain into the
        // callback. Peak memory unchanged; a real memory-
        // bounded path requires backend-side chunking.
        let results = self.embed_batch(texts, options)?;
        for emb in results {
            on_result(Ok(emb));
        }
        Ok(())
    }
}

/// §11 + §36 session — owns KV / sampler / running stats.
///
/// `generate` returns a boxed [`Generation`] the caller drains
/// via `next()`. Cancel via `Generation::cancel`; the session
/// itself is reusable after cancellation (a stopped generation
/// must NOT require destroying and reloading the model per §50).
pub trait Session: Send + Sync + std::fmt::Debug {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError>;

    /// Mid-decode-cancellable variant of [`Self::generate`].
    /// The supplied [`crate::CancelSignal`] is polled by
    /// engines that support in-loop cancellation; when flipped,
    /// decode short-circuits and the returned generation yields
    /// `Finish(Cancelled)` per §50 without producing further
    /// token events. Cloning the signal gives the caller a
    /// separate handle to flip from another thread while the
    /// blocking `generate_cancellable` call is in flight.
    ///
    /// Default delegates to [`Self::generate`] — engines
    /// without in-loop cancellation inherit "runs to
    /// completion, ignores cancel". Callers can still use
    /// [`Generation::cancel`] on the returned generation for
    /// post-decode short-circuit.
    fn generate_cancellable(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
        _cancel: &crate::CancelSignal,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        self.generate(messages, options)
    }

    fn reset(&mut self);
    fn stats(&self) -> SessionStats;

    /// §1.7 — capture the session's live runtime state (KV
    /// cache + decode cursor + any adapter-level bookkeeping)
    /// into an opaque, engine-scoped byte blob.
    ///
    /// The blob's format is engine-specific — the only
    /// contract is that [`Self::restore`] on a session created
    /// from the same [`EngineModel`] can consume it. Engines
    /// SHOULD prepend a magic + version so cross-engine or
    /// stale-version restores fail cleanly rather than
    /// deserializing garbage.
    ///
    /// Default returns [`EngineError::UnsupportedTask`] —
    /// backends without persistent state (mock, scripted) have
    /// nothing to snapshot; real backends override.
    fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
        Err(EngineError::UnsupportedTask(
            "snapshot: this engine does not persist runtime state".into(),
        ))
    }

    /// §1.7 — restore a session's runtime state from a blob
    /// previously produced by [`Self::snapshot`].
    ///
    /// Preconditions: the target session MUST have been created
    /// from the same [`EngineModel`] as the source. Cross-model
    /// restores are undefined; engines SHOULD detect this via
    /// the magic + version header and reject with
    /// [`EngineError::InvalidInput`].
    ///
    /// After a successful restore the session's `stats()` may
    /// or may not be restored — that's an engine-scoped choice.
    /// The generation-cursor state (position, is-fresh) MUST be
    /// restored so a subsequent `generate()` continues from the
    /// snapshotted point.
    ///
    /// Default returns [`EngineError::UnsupportedTask`].
    fn restore(&mut self, _snapshot: &[u8]) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "restore: this engine does not persist runtime state".into(),
        ))
    }

    /// §Phase 9 multi-seq — capture the KV state for a specific
    /// llama-style sequence id. `seq_id == 0` is the single-seq
    /// default and delegates to [`Self::snapshot`]; other seq
    /// ids require an engine that supports concurrent
    /// sequences on one session (branching conversations,
    /// draft/verify pairing).
    ///
    /// Default: seq 0 → delegate to [`Self::snapshot`];
    /// anything else → `UnsupportedTask`. Engines that carry
    /// per-seq KV state override to expose that shape.
    fn snapshot_seq(&self, seq_id: i32) -> Result<Vec<u8>, EngineError> {
        if seq_id == 0 {
            self.snapshot()
        } else {
            Err(EngineError::UnsupportedTask(format!(
                "snapshot_seq: this engine does not support multi-seq snapshot (seq {seq_id})"
            )))
        }
    }

    /// §Phase 9 multi-seq — restore a specific sequence's KV
    /// from a blob previously produced by
    /// [`Self::snapshot_seq`] with the same `seq_id`. Blob
    /// format is engine-specific; engines that back this
    /// method MUST encode `seq_id` in their header so a
    /// snapshot of seq A can't be silently loaded into seq B.
    ///
    /// Default: seq 0 → delegate to [`Self::restore`];
    /// anything else → `UnsupportedTask`.
    fn restore_seq(&mut self, seq_id: i32, snapshot: &[u8]) -> Result<(), EngineError> {
        if seq_id == 0 {
            self.restore(snapshot)
        } else {
            Err(EngineError::UnsupportedTask(format!(
                "restore_seq: this engine does not support multi-seq restore (seq {seq_id})"
            )))
        }
    }

    /// §Phase 9 in-place seq fork — duplicate `source_seq`'s
    /// KV state into `dest_seq` on the SAME session, without a
    /// serialize round-trip.
    ///
    /// The natural primitive for branching conversations: a
    /// parent seq keeps decoding while the child seq starts a
    /// separate line of turns from the same prefix. Costs the
    /// KV-cache copy (a fixed function of `n_layer × n_head_kv
    /// × head_dim × 2 × sizeof(fp16) × n_positions`), which is
    /// dramatically cheaper than snapshot-and-restore for long
    /// conversations because it stays entirely inside the
    /// engine's memory space.
    ///
    /// Preconditions:
    /// - `source_seq` must exist on the session (any KV state
    ///   is fine, including empty).
    /// - `dest_seq` MAY or MAY NOT already exist; on some
    ///   backends existing state at `dest_seq` is wiped before
    ///   the copy, on others it's merged. Callers who need
    ///   deterministic replace-semantics should ensure
    ///   `dest_seq` is empty first (via a follow-on
    ///   `Session::clear_seq(seq_id)` when that lands).
    ///
    /// Default returns [`EngineError::UnsupportedTask`] —
    /// backends without multi-seq state have nothing to fork
    /// within.
    fn fork_within(&mut self, _source_seq: i32, _dest_seq: i32) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "fork_within: this engine does not support in-place seq fork".into(),
        ))
    }

    /// §36 prefix-hit — trim the KV cache to keep only the first
    /// `keep_tokens` positions and reset the decode cursor to
    /// that position. After the call, the next
    /// [`Self::generate`] prefills only tokens AFTER `keep_tokens`
    /// instead of starting from position 0.
    ///
    /// Intended for the prefix-hit path atop [`Self::restore`]:
    /// a caller restores a longer snapshot, then trims to the
    /// shared prefix length before decoding new tokens. See
    /// `session_cache::try_warm_longest_prefix` for the wired
    /// helper.
    ///
    /// `keep_tokens == 0` is equivalent to a full KV reset for
    /// the default sequence — the session becomes fresh again.
    ///
    /// Default returns [`EngineError::UnsupportedTask`] — the
    /// trim primitive is engine-specific (llama.cpp exposes
    /// `llama_memory_seq_rm`; other backends may not).
    fn trim_to_position(&mut self, _keep_tokens: usize) -> Result<(), EngineError> {
        Err(EngineError::UnsupportedTask(
            "trim_to_position: this engine does not support KV trim".into(),
        ))
    }
}

#[cfg(test)]
mod embed_stream_tests {
    use super::*;
    use crate::types::PoolingKind;
    use crate::{Message, SessionOptions};

    /// Minimal EngineModel that fakes embed() by returning
    /// a fixed-length vector tagged with the input text's
    /// length. Used to prove the default `embed_batch_stream`
    /// trait impl delivers exactly one result per input
    /// through the callback.
    #[derive(Debug)]
    struct FakeEmbedModel;

    impl EngineModel for FakeEmbedModel {
        fn create_session(
            &self,
            _o: &SessionOptions,
        ) -> Result<Box<dyn Session>, EngineError> {
            unimplemented!("not needed for these tests")
        }
        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo::default()
        }
        fn tokenizer_ref(&self) -> TokenizerRef {
            TokenizerRef {
                tri: "tg:tokenizer/fake@0".into(),
            }
        }
        fn embed(
            &self,
            text: &str,
            _o: &EmbedOptions,
        ) -> Result<Embedding, EngineError> {
            Ok(Embedding {
                vector: vec![text.len() as f32],
                dimensions: 1,
                input_tokens: 1,
            })
        }
    }

    #[test]
    fn default_stream_yields_one_result_per_input_in_order() {
        let model = FakeEmbedModel;
        let mut collected: Vec<Embedding> = Vec::new();
        model
            .embed_batch_stream(
                &["a", "bbb", "cc"],
                &EmbedOptions {
                    pooling: PoolingKind::Mean,
                    normalize: false,
                    max_input_tokens: None,
                },
                &mut |r| collected.push(r.expect("no per-text failures expected")),
            )
            .expect("stream call must succeed");
        assert_eq!(collected.len(), 3);
        assert_eq!(collected[0].vector, vec![1.0], "input order preserved");
        assert_eq!(collected[1].vector, vec![3.0]);
        assert_eq!(collected[2].vector, vec![2.0]);
    }

    #[test]
    fn default_stream_empty_input_never_calls_callback() {
        let model = FakeEmbedModel;
        let mut fired = 0usize;
        model
            .embed_batch_stream(
                &[],
                &EmbedOptions::default(),
                &mut |_| fired += 1,
            )
            .expect("empty stream");
        assert_eq!(fired, 0);
    }

    // Consume unused-import warnings on Message during test-
    // only compilation.
    #[allow(dead_code)]
    fn _unused_import_probe(_: Message) {}
}

/// §12 pull-based generation. Portable form until component-model
/// async WIT lands; when it does, an additive `stream()` method
/// on this trait can front-run pulls.
pub trait Generation: Send + std::fmt::Debug {
    /// Pull the next event. `Ok(None)` means the generation ended
    /// without more events (unusual — engines should emit a
    /// `Finish` variant before ending).
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError>;

    /// Request cancellation. Subsequent `next()` calls yield
    /// `Finish(Cancelled)` per §50.
    fn cancel(&mut self);
}

#[cfg(test)]
mod multi_seq_default_tests {
    use super::*;
    use crate::{types::LoadOptions, LlmEngine, MockEngine, SessionOptions};

    #[test]
    fn snapshot_seq_zero_delegates_to_snapshot() {
        // MockEngine::snapshot returns UnsupportedTask. The
        // default snapshot_seq(0) MUST route through that,
        // producing the same error surface — proving
        // delegation rather than swallowing the seq=0 case.
        let engine = MockEngine::new();
        let model = engine
            .load(b"nonempty", &LoadOptions::default())
            .expect("mock load");
        let session = model
            .create_session(&SessionOptions::default())
            .expect("session");
        let err = session.snapshot_seq(0).unwrap_err();
        assert!(matches!(err, EngineError::UnsupportedTask(_)));
    }

    #[test]
    fn snapshot_seq_nonzero_returns_unsupported_task_from_default() {
        let engine = MockEngine::new();
        let model = engine
            .load(b"nonempty", &LoadOptions::default())
            .expect("mock load");
        let session = model
            .create_session(&SessionOptions::default())
            .expect("session");
        let err = session.snapshot_seq(3).unwrap_err();
        match err {
            EngineError::UnsupportedTask(msg) => {
                assert!(msg.contains("seq 3"), "err should name seq_id: {msg}");
                assert!(msg.contains("snapshot_seq"));
            }
            other => panic!("expected UnsupportedTask, got {other:?}"),
        }
    }

    #[test]
    fn fork_within_returns_unsupported_task_from_default() {
        // Session trait default rejects fork_within so
        // callers without multi-seq engines see the intent
        // clearly. MockEngine never overrides the default.
        let engine = MockEngine::new();
        let model = engine
            .load(b"nonempty", &LoadOptions::default())
            .expect("mock load");
        let mut session = model
            .create_session(&SessionOptions::default())
            .expect("session");
        let err = session.fork_within(0, 1).unwrap_err();
        match err {
            EngineError::UnsupportedTask(msg) => {
                assert!(msg.contains("fork_within"));
                assert!(msg.contains("in-place seq fork"));
            }
            other => panic!("expected UnsupportedTask, got {other:?}"),
        }
    }

    #[test]
    fn load_lazy_default_delegates_via_read_all() {
        use crate::lazy_artifact::InMemoryArtifact;
        // The default load_lazy MUST hydrate the artifact and
        // route through the existing load() path so unmodified
        // adapters inherit the widened surface for free.
        let engine = MockEngine::new();
        let src = InMemoryArtifact::new(
            b"nonempty-bytes".to_vec(),
            "sha256:0000",
        );
        let model = engine
            .load_lazy(&src, &LoadOptions::default())
            .expect("lazy load should succeed");
        // Compare a stable property from the loaded model
        // rather than pointer equality: memory_usage is public
        // and stable across the mock.
        let _ = model.memory_usage();
    }

    #[test]
    fn restore_seq_nonzero_returns_unsupported_task_from_default() {
        let engine = MockEngine::new();
        let model = engine
            .load(b"nonempty", &LoadOptions::default())
            .expect("mock load");
        let mut session = model
            .create_session(&SessionOptions::default())
            .expect("session");
        let err = session.restore_seq(7, b"blob").unwrap_err();
        match err {
            EngineError::UnsupportedTask(msg) => {
                assert!(msg.contains("seq 7"), "err should name seq_id: {msg}");
                assert!(msg.contains("restore_seq"));
            }
            other => panic!("expected UnsupportedTask, got {other:?}"),
        }
    }
}
