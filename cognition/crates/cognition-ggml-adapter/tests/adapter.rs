//! Adapter-shape tests — validate that GgmlEngine's trait
//! plumbing behaves correctly under the NoopBackend.
//!
//! These tests do NOT run real inference. They verify that the
//! adapter itself:
//! - Accepts/rejects artifacts based on GGUF magic + version.
//! - Reports engine metadata + supports() shape as spec'd.
//! - Threads through create_session / memory_usage /
//!   tokenizer_ref to the backend.
//! - Honours cancellation on the generation shell.
//! - Surfaces backend-inference-not-implemented as
//!   EngineFailure (not a panic).
//!
//! Real inference tests land in a separate file
//! (e.g. `tests/llama_cpp_smoke.rs`) once a real Backend impl
//! ships.

use cognition_ggml_adapter::{GgmlEngine, NoopBackend, GGUF_MAGIC};
use cognition_llm::{
    DeviceKind, EngineFeature, ExecutionRequirements, GenerationError, GenerationOptions,
    LoadOptions, Message, ModelRef, Role, SessionOptions, SupportResult, Task,
    engine::LlmEngine, error::EngineError,
};

/// Build a minimal synthetic GGUF artifact — just the fixed
/// header, no metadata / tensors. Enough to satisfy the
/// adapter's load-time acceptance check.
fn synthetic_gguf() -> Vec<u8> {
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(GGUF_MAGIC);
    buf.extend_from_slice(&3u32.to_le_bytes()); // version
    buf.extend_from_slice(&0u64.to_le_bytes()); // tensor count
    buf.extend_from_slice(&0u64.to_le_bytes()); // metadata kv count
    buf
}

fn engine() -> GgmlEngine<NoopBackend> {
    GgmlEngine::new(NoopBackend::new())
}

// ── Engine-level shape ──────────────────────────────────────

#[test]
fn inspect_reports_ggml_shape() {
    let info = engine().inspect();
    assert!(info.id.starts_with("cognition.ggml/"), "id: {}", info.id);
    assert!(
        info.formats.iter().any(|f| f == "application/vnd.gguf"),
        "must advertise GGUF format"
    );
    assert!(info.features.contains(&EngineFeature::Streaming));
    assert!(info.features.contains(&EngineFeature::Cancellation));
    assert!(info.features.contains(&EngineFeature::KvCache));
    assert!(info.devices.contains(&DeviceKind::Cpu));
    // §34 speculative advertised iff the feature was compiled
    // in. Non-compile builds MUST NOT lie about supporting it.
    let advertises_spec = info.features.contains(&EngineFeature::SpeculativeDecoding);
    assert_eq!(
        advertises_spec,
        cfg!(feature = "mtp-speculative"),
        "SpeculativeDecoding advertisement must track the mtp-speculative feature flag"
    );
}

#[test]
fn supports_chat_generation_and_embedding() {
    for task in [Task::Chat, Task::TextGeneration, Task::Embedding] {
        let req = ExecutionRequirements {
            task,
            device_preference: Some(DeviceKind::Cpu),
            require_device: false,
            max_memory: None,
            need_structured_output: false,
            need_streaming: false,
        };
        matches!(
            engine().supports(&ModelRef { tri: "tg:model/mock/x".into() }, &req),
            SupportResult::Supported(_)
        )
        .then_some(())
        .expect("phase 1 must support chat/text-generation/embedding");
    }
}

#[test]
fn supports_rejects_vision_language() {
    let req = ExecutionRequirements {
        task: Task::VisionLanguage,
        device_preference: None,
        require_device: false,
        max_memory: None,
        need_structured_output: false,
        need_streaming: false,
    };
    match engine().supports(&ModelRef { tri: "tg:model/mock/x".into() }, &req) {
        SupportResult::Unsupported(_) => {}
        SupportResult::Supported(_) => panic!("phase 1 must not claim VisionLanguage"),
    }
}

#[test]
fn supports_rejects_required_non_cpu_device() {
    let req = ExecutionRequirements {
        task: Task::Chat,
        device_preference: Some(DeviceKind::Gpu),
        require_device: true,
        max_memory: None,
        need_structured_output: false,
        need_streaming: false,
    };
    match engine().supports(&ModelRef { tri: "tg:model/mock/x".into() }, &req) {
        SupportResult::Unsupported(_) => {}
        SupportResult::Supported(_) => panic!("phase 1 is CPU-only when require_device is set"),
    }
}

// ── GGUF acceptance ──────────────────────────────────────────

#[test]
fn load_rejects_non_gguf_as_invalid_input() {
    let err = engine()
        .load(b"NOTAGGUF", &LoadOptions::default())
        .unwrap_err();
    match err {
        EngineError::InvalidInput(msg) => assert!(msg.contains("GGUF"), "msg: {msg}"),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

#[test]
fn load_rejects_truncated_artifact_as_invalid_input() {
    let err = engine()
        .load(b"GGUF\x03\x00\x00\x00", &LoadOptions::default())
        .unwrap_err();
    matches!(err, EngineError::InvalidInput(_))
        .then_some(())
        .expect("truncated GGUF must be InvalidInput");
}

#[test]
fn load_rejects_pre_v3_gguf_as_unsupported_model() {
    // v2 magic + valid layout but old version.
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(GGUF_MAGIC);
    buf.extend_from_slice(&2u32.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes());
    let err = engine().load(&buf, &LoadOptions::default()).unwrap_err();
    matches!(err, EngineError::UnsupportedModel(_))
        .then_some(())
        .expect("pre-v3 GGUF must be UnsupportedModel");
}

#[test]
fn load_accepts_valid_gguf_header() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mem = model.memory_usage();
    assert_eq!(mem.weights, Some(24), "noop reports artifact length as weights");
    assert!(!model.tokenizer_ref().tri.is_empty());
}

// ── Session + generation plumbing ────────────────────────────

#[test]
fn session_generate_surfaces_backend_not_implemented_as_engine_failure() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let messages = vec![Message::text(Role::User, "hi")];
    let err = session
        .generate(&messages, &GenerationOptions::default())
        .unwrap_err();
    match err {
        GenerationError::EngineFailure(msg) => {
            // The message names the follow-on ("wiring") so
            // users hit an actionable error rather than "engine
            // crashed" style opacity.
            assert!(msg.contains("wiring"), "msg: {msg}");
        }
        other => panic!("expected EngineFailure, got {other:?}"),
    }
}

#[test]
fn session_generate_rejects_missing_user_text() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let sys_only = vec![Message::text(Role::System, "just a system prompt")];
    let err = session
        .generate(&sys_only, &GenerationOptions::default())
        .unwrap_err();
    matches!(err, GenerationError::InvalidInput(_))
        .then_some(())
        .expect("missing user text must be InvalidInput");
}

// ── §7 embedding path ────────────────────────────────────────

#[test]
fn embed_on_noop_backend_returns_unsupported_task() {
    // The default Backend::embed impl returns UnsupportedTask;
    // NoopBackend inherits it. Delegation shape verified end-
    // to-end (adapter → backend → default).
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let err = model
        .embed("hello", &cognition_llm::EmbedOptions::default())
        .expect_err("noop backend must not embed");
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("embed"), "err must name the task: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

#[test]
fn embed_batch_on_noop_backend_returns_unsupported_task() {
    // Default Backend::embed_batch loops embed(); NoopBackend's
    // embed rejects, so the batch fails on the first text
    // (fail-fast, matching EngineModel::embed_batch semantics).
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let err = model
        .embed_batch(
            &["one", "two"],
            &cognition_llm::EmbedOptions::default(),
        )
        .expect_err("noop batch must reject on first text");
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("embed"), "err must name the task: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

#[test]
fn embed_batch_empty_input_returns_empty_vec() {
    // Empty texts → empty result, not an error. Useful for
    // pipeline stages that pass through an empty batch.
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let out = model
        .embed_batch(&[], &cognition_llm::EmbedOptions::default())
        .expect("empty batch is a no-op");
    assert!(out.is_empty());
}

#[test]
fn embed_batch_stream_empty_input_never_calls_callback() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut count = 0usize;
    model
        .embed_batch_stream(
            &[],
            &cognition_llm::EmbedOptions::default(),
            &mut |_| {
                count += 1;
            },
        )
        .expect("empty batch stream is a no-op");
    assert_eq!(count, 0, "callback must not fire on empty input");
}

#[test]
fn embed_batch_stream_on_noop_backend_propagates_unsupported_task() {
    // Default trait impl calls embed_batch → embed → default
    // UnsupportedTask on NoopBackend. Stream variant must
    // surface that same trait-level error (batch-wide),
    // NOT via the per-result callback.
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut fired = false;
    let err = model
        .embed_batch_stream(
            &["one"],
            &cognition_llm::EmbedOptions::default(),
            &mut |_| {
                fired = true;
            },
        )
        .expect_err("noop embed stream must reject");
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("embed"), "err must name the task: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
    assert!(
        !fired,
        "trait-level batch-wide errors must NOT fire the per-result callback"
    );
}

#[test]
fn inspect_advertises_embeddings_feature() {
    let info = engine().inspect();
    assert!(
        info.features.contains(&EngineFeature::Embeddings),
        "engine advertises Embeddings as a capability (per-model availability): {info:?}"
    );
}

#[test]
fn session_stats_start_zero_and_survive_reset() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let session = model.create_session(&SessionOptions::default()).unwrap();
    let s = session.stats();
    assert_eq!(s.input_tokens, 0);
    assert_eq!(s.output_tokens, 0);
    // Reset on a fresh session is a no-op observable but a
    // useful guard: no panic, still zero.
    let mut session = session; // reset takes &mut
    session.reset();
    let s = session.stats();
    assert_eq!(s.input_tokens, 0);
    assert_eq!(s.output_tokens, 0);
}

// ── §1.6 Backend::reset_session wiring ─────────────────────

/// Spy backend that counts `reset_session` invocations so
/// we can prove Session::reset propagates through the adapter
/// shell to the backend seam. No inference — this is trait-
/// plumbing coverage.
#[derive(Debug, Default)]
struct SpyBackend {
    reset_calls: std::sync::atomic::AtomicUsize,
}

#[derive(Debug, Default)]
struct SpyModelHandle {
    bytes: u64,
}

#[derive(Debug, Default)]
struct SpySessionHandle;

impl cognition_ggml_adapter::backend::Backend for SpyBackend {
    type ModelHandle = SpyModelHandle;
    type SessionHandle = SpySessionHandle;

    fn id(&self) -> &str {
        "spy"
    }
    fn version(&self) -> &str {
        "0.0.0"
    }
    fn load(
        &self,
        _header: &cognition_ggml_adapter::GgufHeader,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        Ok(SpyModelHandle {
            bytes: artifact.len() as u64,
        })
    }
    fn memory_usage(
        &self,
        model: &Self::ModelHandle,
    ) -> cognition_llm::MemoryInfo {
        cognition_llm::MemoryInfo {
            weights: Some(model.bytes),
            ..Default::default()
        }
    }
    fn tokenizer_ref(
        &self,
        _model: &Self::ModelHandle,
    ) -> cognition_llm::TokenizerRef {
        cognition_llm::TokenizerRef {
            tri: "tg:tokenizer/spy@0.0.0".into(),
        }
    }
    fn open_session(
        &self,
        _model: &Self::ModelHandle,
        _options: &cognition_ggml_adapter::backend::SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Ok(SpySessionHandle)
    }
    fn generate(
        &self,
        _session: &mut Self::SessionHandle,
        _prompt: &str,
        _options: &GenerationOptions,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        Err(GenerationError::EngineFailure("spy: no-op".into()))
    }
    fn reset_session(&self, _session: &mut Self::SessionHandle) {
        self.reset_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[test]
fn session_reset_propagates_to_backend_reset_session() {
    let backend = std::sync::Arc::new(SpyBackend::default());
    let engine = GgmlEngine::new(SpyBackendRef {
        inner: backend.clone(),
    });
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    // Every reset() must reach the backend.
    session.reset();
    session.reset();
    session.reset();
    assert_eq!(
        backend
            .reset_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        3,
        "Session::reset must propagate to Backend::reset_session"
    );
}

// ── §1.7 snapshot / restore propagation ─────────────────────

#[test]
fn session_snapshot_inherits_default_unsupported_task_from_noop() {
    // NoopBackend inherits the Backend::snapshot_session
    // default (UnsupportedTask). The adapter shell must
    // propagate that verbatim — not swallow it, not wrap it.
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let session = model.create_session(&SessionOptions::default()).unwrap();
    let err = session.snapshot().unwrap_err();
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("snapshot"), "err must name the seam: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

#[test]
fn session_restore_inherits_default_unsupported_task_from_noop() {
    let model = engine().load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let err = session.restore(b"any bytes").unwrap_err();
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("restore"), "err must name the seam: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

#[test]
fn session_snapshot_restore_propagates_to_backend_seam() {
    // Spy backend implements the snapshot/restore seams so we
    // can verify the adapter shell routes calls through
    // correctly (byte payload flows out + in unmodified).
    #[derive(Debug, Default)]
    struct SnapshotSpyBackend {
        captured: std::sync::Mutex<Option<Vec<u8>>>,
    }
    impl cognition_ggml_adapter::backend::Backend for SnapshotSpyBackend {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;

        fn id(&self) -> &str { "snap-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            artifact: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: artifact.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/snap-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("spy".into()))
        }
        fn snapshot_session(
            &self,
            _s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            Ok(b"SPY-SNAPSHOT-PAYLOAD".to_vec())
        }
        fn restore_session(
            &self,
            _s: &mut Self::SessionHandle,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            *self.captured.lock().unwrap() = Some(snapshot.to_vec());
            Ok(())
        }
    }

    let backend = std::sync::Arc::new(SnapshotSpyBackend::default());
    // Use SpyBackendRef pattern to hold a handle to the inner
    // backend after moving into the engine.
    #[derive(Debug)]
    struct Ref(std::sync::Arc<SnapshotSpyBackend>);
    impl cognition_ggml_adapter::backend::Backend for Ref {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.0.load(h, a, o)
        }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            self.0.open_session(m, o)
        }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn snapshot_session(
            &self,
            s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            self.0.snapshot_session(s)
        }
        fn restore_session(
            &self,
            s: &mut Self::SessionHandle,
            snap: &[u8],
        ) -> Result<(), EngineError> {
            self.0.restore_session(s, snap)
        }
    }

    let engine = GgmlEngine::new(Ref(backend.clone()));
    let model = engine.load(&synthetic_gguf(), &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();

    // Snapshot path: adapter returns exactly what backend gave.
    let snap = session.snapshot().unwrap();
    assert_eq!(snap, b"SPY-SNAPSHOT-PAYLOAD");

    // Restore path: adapter forwards the same bytes back.
    session.restore(b"RESTORE-INPUT").unwrap();
    let captured = backend.captured.lock().unwrap().clone().unwrap();
    assert_eq!(captured, b"RESTORE-INPUT");
}

#[test]
fn session_snapshot_seq_and_restore_seq_route_through_backend_seq_methods() {
    // Spy backend that records the seq_id it was asked to
    // snapshot/restore, so we can prove the adapter's
    // Session::snapshot_seq / restore_seq threads the seq_id
    // through to Backend::snapshot_session_seq /
    // restore_session_seq (not the legacy single-seq methods).
    #[derive(Debug, Default)]
    struct SeqSpyBackend {
        last_snapshot_seq: std::sync::Mutex<Option<i32>>,
        last_restore_seq: std::sync::Mutex<Option<i32>>,
        last_restore_bytes: std::sync::Mutex<Option<Vec<u8>>>,
    }
    impl cognition_ggml_adapter::backend::Backend for SeqSpyBackend {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "seq-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: a.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/seq-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("seq-spy".into()))
        }
        fn snapshot_session_seq(
            &self,
            _s: &Self::SessionHandle,
            seq_id: i32,
        ) -> Result<Vec<u8>, EngineError> {
            *self.last_snapshot_seq.lock().unwrap() = Some(seq_id);
            Ok(format!("SEQ-{seq_id}-SNAPSHOT").into_bytes())
        }
        fn restore_session_seq(
            &self,
            _s: &mut Self::SessionHandle,
            seq_id: i32,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            *self.last_restore_seq.lock().unwrap() = Some(seq_id);
            *self.last_restore_bytes.lock().unwrap() = Some(snapshot.to_vec());
            Ok(())
        }
    }

    #[derive(Debug)]
    struct SeqRef(std::sync::Arc<SeqSpyBackend>);
    impl cognition_ggml_adapter::backend::Backend for SeqRef {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.0.load(h, a, o)
        }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            self.0.open_session(m, o)
        }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn snapshot_session_seq(
            &self,
            s: &Self::SessionHandle,
            seq_id: i32,
        ) -> Result<Vec<u8>, EngineError> {
            self.0.snapshot_session_seq(s, seq_id)
        }
        fn restore_session_seq(
            &self,
            s: &mut Self::SessionHandle,
            seq_id: i32,
            snap: &[u8],
        ) -> Result<(), EngineError> {
            self.0.restore_session_seq(s, seq_id, snap)
        }
    }

    let backend = std::sync::Arc::new(SeqSpyBackend::default());
    let engine = GgmlEngine::new(SeqRef(backend.clone()));
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();

    // Non-default seq should route the seq_id through to the
    // backend's seq-aware method (not the single-seq legacy
    // method, which the spy doesn't implement — its default
    // would reject seq!=0).
    let snap = session.snapshot_seq(3).unwrap();
    assert_eq!(snap, b"SEQ-3-SNAPSHOT");
    assert_eq!(*backend.last_snapshot_seq.lock().unwrap(), Some(3));

    session
        .restore_seq(3, b"RESTORE-SEQ-3-BYTES")
        .unwrap();
    assert_eq!(*backend.last_restore_seq.lock().unwrap(), Some(3));
    assert_eq!(
        backend.last_restore_bytes.lock().unwrap().as_deref(),
        Some(b"RESTORE-SEQ-3-BYTES".as_ref())
    );
}

#[test]
fn session_fork_within_routes_through_backend_seam() {
    // Spy that records the (src, dst) pair fork_session_within
    // is called with. Proves GgmlSession::fork_within threads
    // both seq ids through to the seam unchanged.
    #[derive(Debug, Default)]
    struct ForkSpy {
        last_pair: std::sync::Mutex<Option<(i32, i32)>>,
    }
    impl cognition_ggml_adapter::backend::Backend for ForkSpy {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "fork-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: a.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/fork-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("fork-spy".into()))
        }
        fn fork_session_within(
            &self,
            _s: &mut Self::SessionHandle,
            source_seq: i32,
            dest_seq: i32,
        ) -> Result<(), EngineError> {
            *self.last_pair.lock().unwrap() = Some((source_seq, dest_seq));
            Ok(())
        }
    }

    #[derive(Debug)]
    struct ForkRef(std::sync::Arc<ForkSpy>);
    impl cognition_ggml_adapter::backend::Backend for ForkRef {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            self.0.load(h, a, o)
        }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            self.0.open_session(m, o)
        }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn fork_session_within(
            &self,
            s: &mut Self::SessionHandle,
            src: i32,
            dst: i32,
        ) -> Result<(), EngineError> {
            self.0.fork_session_within(s, src, dst)
        }
    }

    let backend = std::sync::Arc::new(ForkSpy::default());
    let engine = GgmlEngine::new(ForkRef(backend.clone()));
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();

    session.fork_within(3, 7).unwrap();
    assert_eq!(*backend.last_pair.lock().unwrap(), Some((3, 7)));
}

#[test]
fn session_fork_within_default_backend_returns_unsupported_task() {
    // NoopBackend inherits the Backend trait's default
    // fork_session_within (UnsupportedTask). The adapter shell
    // must surface it verbatim to the LLM SPI caller.
    let model = engine()
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let err = session.fork_within(0, 1).unwrap_err();
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("fork_session_within"));
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

/// Wrapper that forwards Backend calls to an `Arc<SpyBackend>`
/// — the adapter takes Backend by value, so this indirection
/// lets the test hold onto the spy after handing it to the
/// engine to read the counter.
#[derive(Debug)]
struct SpyBackendRef {
    inner: std::sync::Arc<SpyBackend>,
}

impl cognition_ggml_adapter::backend::Backend for SpyBackendRef {
    type ModelHandle = SpyModelHandle;
    type SessionHandle = SpySessionHandle;

    fn id(&self) -> &str {
        self.inner.id()
    }
    fn version(&self) -> &str {
        self.inner.version()
    }
    fn load(
        &self,
        header: &cognition_ggml_adapter::GgufHeader,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        self.inner.load(header, artifact, options)
    }
    fn memory_usage(&self, model: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
        self.inner.memory_usage(model)
    }
    fn tokenizer_ref(&self, model: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
        self.inner.tokenizer_ref(model)
    }
    fn open_session(
        &self,
        model: &Self::ModelHandle,
        options: &cognition_ggml_adapter::backend::SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        self.inner.open_session(model, options)
    }
    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        self.inner.generate(session, prompt, options)
    }
    fn reset_session(&self, session: &mut Self::SessionHandle) {
        self.inner.reset_session(session)
    }
}

// ── mid-decode CancelSignal propagation ─────────────────────

/// Backend whose generate_cancellable loops N times, appends
/// a Text event per iteration, and polls the cancel signal
/// before each — the shape the ggml decode loop uses. Records
/// how many iterations ran so a test can assert the cancel
/// short-circuited early.
#[derive(Debug, Default)]
struct CancelObservingBackend {
    steps_taken: std::sync::atomic::AtomicUsize,
    max_steps: usize,
}

impl CancelObservingBackend {
    fn new(max_steps: usize) -> Self {
        Self {
            steps_taken: Default::default(),
            max_steps,
        }
    }
    fn steps(&self) -> usize {
        self.steps_taken
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl cognition_ggml_adapter::backend::Backend for CancelObservingBackend {
    type ModelHandle = SpyModelHandle;
    type SessionHandle = SpySessionHandle;
    fn id(&self) -> &str {
        "cancel-spy"
    }
    fn version(&self) -> &str {
        "0.0.0"
    }
    fn load(
        &self,
        _h: &cognition_ggml_adapter::GgufHeader,
        artifact: &[u8],
        _o: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        Ok(SpyModelHandle {
            bytes: artifact.len() as u64,
        })
    }
    fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
        cognition_llm::MemoryInfo::default()
    }
    fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
        cognition_llm::TokenizerRef {
            tri: "tg:tokenizer/cancel-spy@0".into(),
        }
    }
    fn open_session(
        &self,
        _m: &Self::ModelHandle,
        _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Ok(SpySessionHandle)
    }
    fn generate(
        &self,
        _s: &mut Self::SessionHandle,
        _p: &str,
        _o: &GenerationOptions,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        // Non-cancellable path — legacy generate() ignores
        // cancel entirely.
        Err(GenerationError::EngineFailure(
            "cancel-spy: use generate_cancellable".into(),
        ))
    }
    fn generate_cancellable(
        &self,
        _s: &mut Self::SessionHandle,
        _p: &str,
        _o: &GenerationOptions,
        cancel: &cognition_llm::CancelSignal,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        use cognition_llm::{FinishReason, GenerationEvent, TextEvent, UsageEvent};
        let mut events: Vec<GenerationEvent> = Vec::new();
        let mut finish = FinishReason::Stop;
        for i in 0..self.max_steps {
            if cancel.is_cancelled() {
                finish = FinishReason::Cancelled;
                break;
            }
            self.steps_taken
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            events.push(GenerationEvent::Text(TextEvent {
                text: format!("step{i}"),
            }));
        }
        events.push(GenerationEvent::Usage(UsageEvent {
            input_tokens: 0,
            output_tokens: events.len() as u64,
        }));
        events.push(GenerationEvent::Finish(finish));
        Ok(cognition_ggml_adapter::backend::GeneratedBatch {
            input_tokens: 0,
            output_tokens: events.len() as u64,
            events,
            draft_proposed: 0,
            draft_accepted: 0,
        })
    }
}

/// Ref wrapper so the test can hold an Arc to peek at
/// steps_taken after the engine consumes the backend.
#[derive(Debug, Clone)]
struct CancelObservingRef(std::sync::Arc<CancelObservingBackend>);

impl cognition_ggml_adapter::backend::Backend for CancelObservingRef {
    type ModelHandle = SpyModelHandle;
    type SessionHandle = SpySessionHandle;
    fn id(&self) -> &str {
        self.0.id()
    }
    fn version(&self) -> &str {
        self.0.version()
    }
    fn load(
        &self,
        h: &cognition_ggml_adapter::GgufHeader,
        a: &[u8],
        o: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        self.0.load(h, a, o)
    }
    fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
        self.0.memory_usage(m)
    }
    fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
        self.0.tokenizer_ref(m)
    }
    fn open_session(
        &self,
        m: &Self::ModelHandle,
        o: &cognition_ggml_adapter::backend::SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        self.0.open_session(m, o)
    }
    fn generate(
        &self,
        s: &mut Self::SessionHandle,
        p: &str,
        o: &GenerationOptions,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        self.0.generate(s, p, o)
    }
    fn generate_cancellable(
        &self,
        s: &mut Self::SessionHandle,
        p: &str,
        o: &GenerationOptions,
        cancel: &cognition_llm::CancelSignal,
    ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
        self.0.generate_cancellable(s, p, o, cancel)
    }
}

#[test]
fn session_generate_cancellable_short_circuits_on_pre_cancelled_signal() {
    // Pre-cancel the signal, then call generate_cancellable.
    // The backend's loop checks the flag before every step so
    // it must exit on iteration 0 with 0 output tokens and
    // FinishReason::Cancelled.
    let spy = std::sync::Arc::new(CancelObservingBackend::new(50));
    let engine = GgmlEngine::new(CancelObservingRef(spy.clone()));
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();

    let cancel = cognition_llm::CancelSignal::new();
    cancel.cancel(); // pre-fire
    let msgs = vec![Message::text(Role::User, "anything")];
    let mut gen = session
        .generate_cancellable(&msgs, &GenerationOptions::default(), &cancel)
        .expect("generate_cancellable ok");

    // Drain the returned generation and inspect the terminal
    // Finish. The backend produced 0 Text events + 1 Usage + 1
    // Finish; the adapter's GgmlGeneration walks all three.
    let mut text_events = 0usize;
    let mut terminal = None;
    while let Some(ev) = gen.next().unwrap() {
        match ev {
            cognition_llm::GenerationEvent::Text(_) => text_events += 1,
            cognition_llm::GenerationEvent::Finish(r) => terminal = Some(r),
            _ => {}
        }
    }
    assert_eq!(text_events, 0, "pre-cancelled signal must skip every step");
    assert_eq!(spy.steps(), 0, "backend loop must observe the signal on iter 0");
    assert!(
        matches!(terminal, Some(cognition_llm::FinishReason::Cancelled)),
        "terminal Finish must be Cancelled, got {terminal:?}"
    );
}

#[test]
fn session_generate_cancellable_runs_to_completion_when_never_cancelled() {
    // Companion coverage: with a fresh (never-flipped) signal
    // the same backend runs its full max_steps loop.
    let spy = std::sync::Arc::new(CancelObservingBackend::new(7));
    let engine = GgmlEngine::new(CancelObservingRef(spy.clone()));
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();

    let cancel = cognition_llm::CancelSignal::new();
    let msgs = vec![Message::text(Role::User, "anything")];
    let mut gen = session
        .generate_cancellable(&msgs, &GenerationOptions::default(), &cancel)
        .expect("generate_cancellable ok");
    let mut text_events = 0usize;
    let mut terminal = None;
    while let Some(ev) = gen.next().unwrap() {
        match ev {
            cognition_llm::GenerationEvent::Text(_) => text_events += 1,
            cognition_llm::GenerationEvent::Finish(r) => terminal = Some(r),
            _ => {}
        }
    }
    assert_eq!(text_events, 7);
    assert_eq!(spy.steps(), 7);
    assert!(matches!(terminal, Some(cognition_llm::FinishReason::Stop)));
}

#[test]
fn session_generate_delegates_to_generate_cancellable_via_default() {
    // Session::generate uses a fresh never-flipped CancelSignal
    // via LlamaCppBackend's own delegation, but for a backend
    // that doesn't override generate_cancellable the reverse
    // holds — the trait's DEFAULT generate_cancellable
    // delegates back to generate. Exercise that path via a
    // backend that only implements generate.
    //
    // The CancelObservingBackend above intentionally errors
    // out of generate — that ensures a caller of
    // generate_cancellable really reached the override path
    // and not the default fallback. This assertion covers the
    // complementary direction.
    let backend = std::sync::Arc::new(SpyBackend::default());
    let engine = GgmlEngine::new(SpyBackendRef {
        inner: backend.clone(),
    });
    let model = engine
        .load(&synthetic_gguf(), &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let cancel = cognition_llm::CancelSignal::new();
    // Spy's generate returns EngineFailure("spy: no-op").
    // Default generate_cancellable delegates to generate, so
    // we must observe the same error surface.
    let err = session
        .generate_cancellable(
            &[Message::text(Role::User, "x")],
            &GenerationOptions::default(),
            &cancel,
        )
        .unwrap_err();
    match err {
        GenerationError::EngineFailure(m) => assert!(m.contains("spy: no-op")),
        other => panic!("expected EngineFailure, got {other:?}"),
    }
}

// ── §36 KV persistence — FsPrefixCache + session_cache e2e ────

#[test]
fn fs_prefix_cache_roundtrip_via_adapter_snapshot_restore() {
    // Full stack: GgmlEngine over a spy backend that returns a
    // known snapshot payload → session_cache::persist_to_cache
    // writes it into an FsPrefixCache on a temp dir → drop the
    // cache handle → reopen from the same dir → session_cache::
    // try_warm_from_cache on a FRESH session drives the same
    // bytes back through the adapter shell. Proves the whole
    // save/restore pipeline works without a live GGUF.

    use cognition_llm::kv_key::KvKey;
    use cognition_llm::prefix_cache::{FsPrefixCache, PrefixCache};
    use cognition_llm::session_cache::{persist_to_cache, try_warm_from_cache};
    use std::sync::Arc;
    use tempfile::TempDir;

    #[derive(Debug, Default)]
    struct SnapBackend {
        payload: Vec<u8>,
        restored: std::sync::Mutex<Option<Vec<u8>>>,
    }
    impl cognition_ggml_adapter::backend::Backend for SnapBackend {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "kv-persist-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: a.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/kv-persist-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("not-used-here".into()))
        }
        fn snapshot_session(
            &self,
            _s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            Ok(self.payload.clone())
        }
        fn restore_session(
            &self,
            _s: &mut Self::SessionHandle,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            *self.restored.lock().unwrap() = Some(snapshot.to_vec());
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Ref(Arc<SnapBackend>);
    impl cognition_ggml_adapter::backend::Backend for Ref {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { self.0.load(h, a, o) }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { self.0.open_session(m, o) }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn snapshot_session(
            &self,
            s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> { self.0.snapshot_session(s) }
        fn restore_session(
            &self,
            s: &mut Self::SessionHandle,
            snap: &[u8],
        ) -> Result<(), EngineError> { self.0.restore_session(s, snap) }
    }

    let backend = Arc::new(SnapBackend {
        payload: b"llama-cpp-kv-blob-v1-round-trip".to_vec(),
        restored: Default::default(),
    });
    let engine = GgmlEngine::new(Ref(backend.clone()));
    let model = engine.load(&synthetic_gguf(), &LoadOptions::default()).unwrap();

    let key = KvKey {
        model_digest: "sha256:ggml-e2e".into(),
        tokenizer_digest: "sha256:tok".into(),
        engine_semver: "ggml-adapter/0.1".into(),
        precision: "fp16".into(),
        token_sequence: vec![1, 2, 3, 4, 5],
        model_options: Vec::new(),
    };

    let dir = TempDir::new().unwrap();

    // ── Round 1: session-A snapshots into the cache.
    {
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        let session = model.create_session(&SessionOptions::default()).unwrap();
        // The typed-erased trait object works with the helpers.
        persist_to_cache(session.as_ref(), &cache, key.clone()).unwrap();
        assert_eq!(cache.len(), 1);
    }

    // ── Round 2: session-B (fresh) warms from the cache.
    {
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        assert_eq!(cache.len(), 1, "reopen must recover the persisted entry");
        let mut session = model.create_session(&SessionOptions::default()).unwrap();
        let hit = try_warm_from_cache(session.as_mut(), &cache, &key).unwrap();
        assert!(hit, "exact key match must warm-load");
        // Verify the bytes actually flowed to the spy backend.
        let restored = backend.restored.lock().unwrap().clone().unwrap();
        assert_eq!(restored, b"llama-cpp-kv-blob-v1-round-trip",
            "restore payload must equal the snapshot payload");
    }
}

#[test]
fn prefix_hit_roundtrip_triggers_trim_via_adapter() {
    // Full stack: FsPrefixCache holds an entry for tokens
    // [1,2,3,4,5]; query for [1,2,3,9,9] shares prefix len 3.
    // session_cache::try_warm_longest_prefix restores the len-5
    // snapshot and calls Session::trim_to_position(3), which
    // routes through the adapter into Backend::trim_session_to
    // on our spy. Verifies: restore happened, trim happened, the
    // trim `keep_tokens` matched the shared prefix length.

    use cognition_llm::kv_key::KvKey;
    use cognition_llm::prefix_cache::{FsPrefixCache, PrefixCache, PrefixEntry};
    use cognition_llm::session_cache::try_warm_longest_prefix;
    use std::sync::Arc;
    use tempfile::TempDir;

    #[derive(Debug, Default)]
    struct TrimBackend {
        restored: std::sync::Mutex<Option<Vec<u8>>>,
        trimmed_to: std::sync::Mutex<Option<usize>>,
    }
    impl cognition_ggml_adapter::backend::Backend for TrimBackend {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "trim-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: a.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/trim-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("not-used-here".into()))
        }
        fn snapshot_session(
            &self,
            _s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            Ok(b"len5-snapshot".to_vec())
        }
        fn restore_session(
            &self,
            _s: &mut Self::SessionHandle,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            *self.restored.lock().unwrap() = Some(snapshot.to_vec());
            Ok(())
        }
        fn trim_session_to(
            &self,
            _s: &mut Self::SessionHandle,
            keep_tokens: usize,
        ) -> Result<(), EngineError> {
            *self.trimmed_to.lock().unwrap() = Some(keep_tokens);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Ref(Arc<TrimBackend>);
    impl cognition_ggml_adapter::backend::Backend for Ref {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { self.0.load(h, a, o) }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { self.0.open_session(m, o) }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn snapshot_session(
            &self,
            s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> { self.0.snapshot_session(s) }
        fn restore_session(
            &self,
            s: &mut Self::SessionHandle,
            snap: &[u8],
        ) -> Result<(), EngineError> { self.0.restore_session(s, snap) }
        fn trim_session_to(
            &self,
            s: &mut Self::SessionHandle,
            keep_tokens: usize,
        ) -> Result<(), EngineError> { self.0.trim_session_to(s, keep_tokens) }
    }

    let backend = Arc::new(TrimBackend::default());
    let engine = GgmlEngine::new(Ref(backend.clone()));
    let model = engine.load(&synthetic_gguf(), &LoadOptions::default()).unwrap();

    fn make_key(tokens: Vec<u32>) -> KvKey {
        KvKey {
            model_digest: "sha256:trim-e2e".into(),
            tokenizer_digest: "sha256:tok".into(),
            engine_semver: "ggml-adapter/0.1".into(),
            precision: "fp16".into(),
            token_sequence: tokens,
            model_options: Vec::new(),
        }
    }

    let dir = TempDir::new().unwrap();
    let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
    cache.insert(PrefixEntry {
        key: make_key(vec![1, 2, 3, 4, 5]),
        state: b"len5-snapshot".to_vec(),
    });

    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let matched = try_warm_longest_prefix(
        session.as_mut(),
        &cache,
        &make_key(vec![1, 2, 3, 9, 9]),
    ).unwrap();

    assert_eq!(matched, 3, "shared prefix len");
    assert_eq!(
        backend.restored.lock().unwrap().clone().unwrap(),
        b"len5-snapshot",
        "adapter must forward the entry's full-length snapshot",
    );
    assert_eq!(
        *backend.trimmed_to.lock().unwrap(),
        Some(3),
        "adapter must call trim_session_to(matched_len)",
    );
}

#[test]
fn fs_prefix_cache_miss_on_cold_session_returns_false() {
    // A KvKey with axes that don't match any persisted entry
    // must produce a clean miss — no spurious restore call.
    use cognition_llm::kv_key::KvKey;
    use cognition_llm::prefix_cache::FsPrefixCache;
    use cognition_llm::session_cache::try_warm_from_cache;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
    let mut session = engine()
        .load(&synthetic_gguf(), &LoadOptions::default()).unwrap()
        .create_session(&SessionOptions::default()).unwrap();

    let key = KvKey {
        model_digest: "sha256:absent".into(),
        tokenizer_digest: "sha256:tok".into(),
        engine_semver: "test/0.1".into(),
        precision: "fp16".into(),
        token_sequence: vec![99, 98, 97],
        model_options: Vec::new(),
    };
    let hit = try_warm_from_cache(session.as_mut(), &cache, &key).unwrap();
    assert!(!hit, "empty cache must miss without error");
}

#[test]
fn multi_seq_persist_and_warm_via_adapter_snapshot_seq() {
    // End-to-end multi-seq roundtrip: persist per-seq snapshots
    // via `persist_to_cache_seq` under distinct KvKeys, drop
    // the cache handle, reopen from disk, warm each seq into a
    // fresh session via `try_warm_from_cache_seq`. Proves the
    // adapter's seq_id plumbing (Session::snapshot_seq /
    // restore_seq → Backend::snapshot_session_seq /
    // restore_session_seq) composes with FsPrefixCache +
    // session_cache multi-seq helpers.

    use cognition_llm::kv_key::KvKey;
    use cognition_llm::prefix_cache::{FsPrefixCache, PrefixCache};
    use cognition_llm::session_cache::{persist_to_cache_seq, try_warm_from_cache_seq};
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    // Spy backend that records the seq_id per snapshot_seq /
    // restore_seq call and returns distinct payload bytes per
    // seq so the roundtrip is verifiable.
    #[derive(Debug, Default)]
    struct MultiSeqSpy {
        restored: Mutex<Vec<(i32, Vec<u8>)>>,
    }
    impl cognition_ggml_adapter::backend::Backend for MultiSeqSpy {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "multi-seq-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self,
            _h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> {
            Ok(SpyModelHandle { bytes: a.len() as u64 })
        }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            Default::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            cognition_llm::TokenizerRef { tri: "tg:tokenizer/multi-seq-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> {
            Ok(SpySessionHandle)
        }
        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _p: &str,
            _o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            Err(GenerationError::EngineFailure("not-used-here".into()))
        }
        fn snapshot_session_seq(
            &self,
            _s: &Self::SessionHandle,
            seq_id: i32,
        ) -> Result<Vec<u8>, EngineError> {
            Ok(format!("branch-{seq_id}-snapshot").into_bytes())
        }
        fn restore_session_seq(
            &self,
            _s: &mut Self::SessionHandle,
            seq_id: i32,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            self.restored.lock().unwrap().push((seq_id, snapshot.to_vec()));
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Ref(Arc<MultiSeqSpy>);
    impl cognition_ggml_adapter::backend::Backend for Ref {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self,
            h: &cognition_ggml_adapter::GgufHeader,
            a: &[u8],
            o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { self.0.load(h, a, o) }
        fn memory_usage(&self, m: &Self::ModelHandle) -> cognition_llm::MemoryInfo {
            self.0.memory_usage(m)
        }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> cognition_llm::TokenizerRef {
            self.0.tokenizer_ref(m)
        }
        fn open_session(
            &self,
            m: &Self::ModelHandle,
            o: &cognition_ggml_adapter::backend::SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { self.0.open_session(m, o) }
        fn generate(
            &self,
            s: &mut Self::SessionHandle,
            p: &str,
            o: &GenerationOptions,
        ) -> Result<cognition_ggml_adapter::backend::GeneratedBatch, GenerationError> {
            self.0.generate(s, p, o)
        }
        fn snapshot_session_seq(
            &self,
            s: &Self::SessionHandle,
            seq_id: i32,
        ) -> Result<Vec<u8>, EngineError> { self.0.snapshot_session_seq(s, seq_id) }
        fn restore_session_seq(
            &self,
            s: &mut Self::SessionHandle,
            seq_id: i32,
            snap: &[u8],
        ) -> Result<(), EngineError> { self.0.restore_session_seq(s, seq_id, snap) }
    }

    let backend = Arc::new(MultiSeqSpy::default());
    let engine = GgmlEngine::new(Ref(backend.clone()));
    let model = engine.load(&synthetic_gguf(), &LoadOptions::default()).unwrap();

    fn key(branch: &str, tokens: Vec<u32>) -> KvKey {
        KvKey {
            model_digest: "sha256:multi-seq".into(),
            tokenizer_digest: format!("sha256:{branch}-tok"),
            engine_semver: "ggml-adapter/0.1".into(),
            precision: "fp16".into(),
            token_sequence: tokens,
            model_options: Vec::new(),
        }
    }
    let key_a = key("branch-a", vec![1, 2, 3]);
    let key_b = key("branch-b", vec![1, 2, 4]);

    let dir = TempDir::new().unwrap();

    // Round 1 — persist both branches under distinct seq ids
    // through the adapter's snapshot_seq path.
    {
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        let session = model.create_session(&SessionOptions::default()).unwrap();
        persist_to_cache_seq(session.as_ref(), &cache, key_a.clone(), 0).unwrap();
        persist_to_cache_seq(session.as_ref(), &cache, key_b.clone(), 3).unwrap();
        assert_eq!(cache.len(), 2);
    }

    // Round 2 — fresh session + fresh cache handle (reads
    // entries back from disk). Warm each branch into its own
    // seq id; verify the payload bytes threaded to restore_seq
    // match the snapshot side per branch.
    {
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        assert_eq!(cache.len(), 2, "reopen must recover both branches");
        let mut session = model.create_session(&SessionOptions::default()).unwrap();
        assert!(try_warm_from_cache_seq(session.as_mut(), &cache, &key_a, 0).unwrap());
        assert!(try_warm_from_cache_seq(session.as_mut(), &cache, &key_b, 3).unwrap());
        let restored = backend.restored.lock().unwrap().clone();
        assert_eq!(restored.len(), 2, "one restore per warm-load");
        assert!(restored.contains(&(0, b"branch-0-snapshot".to_vec())),
            "branch-A seq 0 restore payload mismatch: {restored:?}");
        assert!(restored.contains(&(3, b"branch-3-snapshot".to_vec())),
            "branch-B seq 3 restore payload mismatch: {restored:?}");
    }
}
