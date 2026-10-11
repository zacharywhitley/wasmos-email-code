//! Cross-crate wiring test: cognition-ort-llm-adapter's
//! OrtLlmEngine<NoopBackend> plugged into the cognition-llm
//! `Cognition` facade + `ChatBuilder::with_cache` seam.
//!
//! Proves the facade + adapter compose without any real backend:
//!
//! 1. `Cognition::from_registry(Registry::new(OrtLlmEngine<Noop>,
//!    StaticResolver))` — the registry accepts the ORT LLM adapter.
//! 2. `.model(...).load()` — noop's Load accepts non-empty bytes.
//! 3. `.chat().with_cache(cache, key).user(...).generate()` — hits
//!    Session::generate which forwards to Backend::generate which
//!    (NoopBackend) returns EngineFailure with the "requires wiring
//!    ort-genai" message.
//! 4. The cache stays empty — no persist happened because generate
//!    errored before any Finish event.
//!
//! When the real ort-genai bridge lands, this test becomes the
//! entry point for the "real generate() streams tokens + persist
//! captures post-decode KV" acceptance case; the noop-error branch
//! swaps for a real assertion.

use std::sync::Arc;

use cognition_llm::{
    facade::Cognition,
    kv_key::KvKey,
    prefix_cache::{InMemoryPrefixCache, PrefixCache},
    resolver::Registry,
    GenerationError, StaticResolver,
};
use cognition_ort_llm_adapter::{NoopBackend, OrtLlmEngine};

fn cognition() -> Cognition {
    Cognition::from_registry(Registry::new(
        Arc::new(OrtLlmEngine::new(NoopBackend::new())),
        Arc::new(StaticResolver::new(b"NONEMPTY-ORT-LLM-BYTES".to_vec())),
    ))
}

#[test]
fn facade_over_ort_llm_noop_surfaces_engine_failure_from_backend() {
    let c = cognition();
    let model = c.model("tg:model/ort-llm/x@sha256:0").load().unwrap();
    let cache: Arc<dyn PrefixCache> = Arc::new(InMemoryPrefixCache::new(4));
    let key = KvKey {
        model_digest: "sha256:ort-llm".into(),
        tokenizer_digest: "sha256:ort-llm-tok".into(),
        engine_semver: "cognition.ort-llm/0.1".into(),
        precision: "fp16".into(),
        token_sequence: vec![1, 2, 3],
        model_options: Vec::new(),
    };
    let err = model
        .chat()
        .with_cache(cache.clone(), key.clone())
        .user("prompt")
        .generate()
        .unwrap_err();
    match err {
        GenerationError::EngineFailure(msg) => {
            assert!(
                msg.contains("ort-genai") || msg.contains("real inference") || msg.contains("cognition-ort-llm-adapter"),
                "err must name the deferred wiring: {msg}"
            );
        }
        other => panic!("expected EngineFailure, got {other:?}"),
    }
    // No Finish event ever reached the caching wrapper, so
    // persist did not run — cache remains empty.
    assert!(
        cache.exact(&key).is_none(),
        "generate error must NOT populate the cache",
    );
}

#[test]
fn facade_over_ort_llm_noop_load_succeeds_registry_wiring() {
    // Load-only smoke — proves the Registry's resolve → engine
    // load path is compatible with cognition-ort-llm-adapter's
    // NoopBackend without needing generate to succeed.
    let c = cognition();
    let model = c.model("tg:model/ort-llm/y@sha256:0").load().unwrap();
    // Load succeeded — LoadedModel is a valid handle; the fact
    // that .chat() below would work (before hitting the noop's
    // generate error) proves the wiring is compatible.
    let _ = model.chat();
}

#[test]
fn ort_llm_session_forwards_snapshot_restore_trim_to_backend() {
    // Sister to the TVM adapter's equivalent test — spy Backend
    // overrides §36 seams, adapter forwards, spy records the
    // (payload, count) values that flow.

    use cognition_llm::{
        EngineError, GenerationOptions, LoadOptions, MemoryInfo, SessionOptions, TokenizerRef,
    };
    use cognition_ort_llm_adapter::{
        backend::{Backend, GeneratedBatch, SessionOpenOptions},
    };
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct SnapSpy {
        last_snapshot: Mutex<Option<()>>,
        last_restore: Mutex<Option<Vec<u8>>>,
        last_trim: Mutex<Option<usize>>,
    }

    #[derive(Debug, Clone)]
    struct SpyModelHandle;
    #[derive(Debug, Default)]
    struct SpySessionHandle;

    impl Backend for SnapSpy {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { "snap-spy" }
        fn version(&self) -> &str { "0.0.0" }
        fn load(
            &self, _a: &[u8], _o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { Ok(SpyModelHandle) }
        fn memory_usage(&self, _m: &Self::ModelHandle) -> MemoryInfo { MemoryInfo::default() }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> TokenizerRef {
            TokenizerRef { tri: "tg:tokenizer/snap-spy".into() }
        }
        fn open_session(
            &self, _m: &Self::ModelHandle, _o: &SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { Ok(SpySessionHandle) }
        fn generate(
            &self, _s: &mut Self::SessionHandle, _p: &str, _o: &GenerationOptions,
        ) -> Result<GeneratedBatch, cognition_llm::GenerationError> {
            Err(cognition_llm::GenerationError::EngineFailure("not-used".into()))
        }
        fn snapshot_session(
            &self, _s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            *self.last_snapshot.lock().unwrap() = Some(());
            Ok(b"SPY-ORT-SNAPSHOT".to_vec())
        }
        fn restore_session(
            &self, _s: &mut Self::SessionHandle, snap: &[u8],
        ) -> Result<(), EngineError> {
            *self.last_restore.lock().unwrap() = Some(snap.to_vec());
            Ok(())
        }
        fn trim_session_to(
            &self, _s: &mut Self::SessionHandle, keep: usize,
        ) -> Result<(), EngineError> {
            *self.last_trim.lock().unwrap() = Some(keep);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Ref(std::sync::Arc<SnapSpy>);
    impl Backend for Ref {
        type ModelHandle = SpyModelHandle;
        type SessionHandle = SpySessionHandle;
        fn id(&self) -> &str { self.0.id() }
        fn version(&self) -> &str { self.0.version() }
        fn load(
            &self, a: &[u8], o: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { self.0.load(a, o) }
        fn memory_usage(&self, m: &Self::ModelHandle) -> MemoryInfo { self.0.memory_usage(m) }
        fn tokenizer_ref(&self, m: &Self::ModelHandle) -> TokenizerRef { self.0.tokenizer_ref(m) }
        fn open_session(
            &self, m: &Self::ModelHandle, o: &SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { self.0.open_session(m, o) }
        fn generate(
            &self, s: &mut Self::SessionHandle, p: &str, o: &GenerationOptions,
        ) -> Result<GeneratedBatch, cognition_llm::GenerationError> { self.0.generate(s, p, o) }
        fn snapshot_session(
            &self, s: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> { self.0.snapshot_session(s) }
        fn restore_session(
            &self, s: &mut Self::SessionHandle, snap: &[u8],
        ) -> Result<(), EngineError> { self.0.restore_session(s, snap) }
        fn trim_session_to(
            &self, s: &mut Self::SessionHandle, keep: usize,
        ) -> Result<(), EngineError> { self.0.trim_session_to(s, keep) }
    }

    let spy = std::sync::Arc::new(SnapSpy::default());
    let engine = OrtLlmEngine::new(Ref(spy.clone()));
    let c = Cognition::from_registry(Registry::new(
        Arc::new(engine),
        Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
    ));
    let model = c.model("tg:model/ort-llm/snap@sha256:0").load().unwrap();
    let engine_model = model.engine_model();
    let mut session = engine_model
        .create_session(&SessionOptions::default())
        .unwrap();

    let snap = session.snapshot().unwrap();
    assert_eq!(snap, b"SPY-ORT-SNAPSHOT");
    assert!(spy.last_snapshot.lock().unwrap().is_some());
    session.restore(b"RESTORE-INPUT").unwrap();
    assert_eq!(spy.last_restore.lock().unwrap().clone().unwrap(), b"RESTORE-INPUT");
    session.trim_to_position(42).unwrap();
    assert_eq!(*spy.last_trim.lock().unwrap(), Some(42));
}
