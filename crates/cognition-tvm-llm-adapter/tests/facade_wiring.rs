//! Cross-crate wiring test: cognition-tvm-llm-adapter's
//! TvmLlmEngine<NoopBackend> plugged into the cognition-llm
//! `Cognition` facade + `ChatBuilder::with_cache` seam.
//!
//! Sister to `cognition-ort-llm-adapter/tests/facade_wiring.rs`.
//! Proves the same compose story on the TVM side without needing
//! a real tvm-rt-wasm bridge.

use std::sync::Arc;

use cognition_llm::{
    facade::Cognition,
    kv_key::KvKey,
    prefix_cache::{InMemoryPrefixCache, PrefixCache},
    resolver::Registry,
    GenerationError, StaticResolver,
};
use cognition_tvm_llm_adapter::{NoopBackend, TvmLlmEngine};

fn cognition() -> Cognition {
    Cognition::from_registry(Registry::new(
        Arc::new(TvmLlmEngine::new(NoopBackend::new())),
        Arc::new(StaticResolver::new(b"NONEMPTY-TVM-LLM-BYTES".to_vec())),
    ))
}

#[test]
fn facade_over_tvm_llm_noop_surfaces_engine_failure_from_backend() {
    let c = cognition();
    let model = c.model("tg:model/tvm-llm/x@sha256:0").load().unwrap();
    let cache: Arc<dyn PrefixCache> = Arc::new(InMemoryPrefixCache::new(4));
    let key = KvKey {
        model_digest: "sha256:tvm-llm".into(),
        tokenizer_digest: "sha256:tvm-llm-tok".into(),
        engine_semver: "cognition.tvm-llm/noop".into(),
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
                msg.contains("tvm-rt-wasm") || msg.contains("real inference") || msg.contains("cognition-tvm-llm-adapter"),
                "err must name the deferred wiring: {msg}",
            );
        }
        other => panic!("expected EngineFailure, got {other:?}"),
    }
    // Generate errored before any Finish → persist did not run.
    assert!(
        cache.exact(&key).is_none(),
        "generate error must NOT populate the cache",
    );
}

#[test]
fn facade_over_tvm_llm_noop_load_succeeds_registry_wiring() {
    let c = cognition();
    let model = c.model("tg:model/tvm-llm/y@sha256:0").load().unwrap();
    let _ = model.chat();
}

#[test]
fn tvm_llm_session_forwards_snapshot_restore_trim_to_backend() {
    // Spy backend overrides the §36 KV persistence seams so we
    // can prove the adapter's Session -> Backend forwarding is
    // in place. Doesn't need generate() to succeed — this is
    // pure shape coverage for snapshot / restore / trim.

    use cognition_llm::{
        EngineError, GenerationOptions, LoadOptions, MemoryInfo, TokenizerRef,
    };
    use cognition_tvm_llm_adapter::backend::{Backend, GeneratedBatch, SessionOpenOptions};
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
            &self,
            _artifact: &[u8],
            _options: &LoadOptions,
        ) -> Result<Self::ModelHandle, EngineError> { Ok(SpyModelHandle) }

        fn memory_usage(&self, _m: &Self::ModelHandle) -> MemoryInfo {
            MemoryInfo::default()
        }
        fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> TokenizerRef {
            TokenizerRef { tri: "tg:tokenizer/snap-spy".into() }
        }
        fn open_session(
            &self,
            _m: &Self::ModelHandle,
            _o: &SessionOpenOptions,
        ) -> Result<Self::SessionHandle, EngineError> { Ok(SpySessionHandle) }

        fn generate(
            &self,
            _s: &mut Self::SessionHandle,
            _prompt: &str,
            _options: &GenerationOptions,
        ) -> Result<GeneratedBatch, cognition_llm::GenerationError> {
            Err(cognition_llm::GenerationError::EngineFailure("not-used".into()))
        }

        fn snapshot_session(
            &self,
            _session: &Self::SessionHandle,
        ) -> Result<Vec<u8>, EngineError> {
            *self.last_snapshot.lock().unwrap() = Some(());
            Ok(b"SPY-TVM-SNAPSHOT".to_vec())
        }

        fn restore_session(
            &self,
            _session: &mut Self::SessionHandle,
            snapshot: &[u8],
        ) -> Result<(), EngineError> {
            *self.last_restore.lock().unwrap() = Some(snapshot.to_vec());
            Ok(())
        }

        fn trim_session_to(
            &self,
            _session: &mut Self::SessionHandle,
            keep_tokens: usize,
        ) -> Result<(), EngineError> {
            *self.last_trim.lock().unwrap() = Some(keep_tokens);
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

    use cognition_llm::{
        engine::LlmEngine, resolver::StaticResolver, SessionOptions,
    };
    let spy = std::sync::Arc::new(SnapSpy::default());
    let engine = TvmLlmEngine::new(Ref(spy.clone()));
    let c = Cognition::from_registry(Registry::new(
        Arc::new(engine),
        Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
    ));
    let model = c.model("tg:model/tvm-llm/snap@sha256:0").load().unwrap();
    // Reach the raw session via create_session on the engine model.
    let engine_model = model.engine_model();
    let mut session = engine_model
        .create_session(&SessionOptions::default())
        .unwrap();

    // snapshot → forwarded
    let snap = session.snapshot().unwrap();
    assert_eq!(snap, b"SPY-TVM-SNAPSHOT");
    assert!(spy.last_snapshot.lock().unwrap().is_some());

    // restore → forwarded with the exact bytes
    session.restore(b"RESTORE-INPUT").unwrap();
    assert_eq!(
        spy.last_restore.lock().unwrap().clone().unwrap(),
        b"RESTORE-INPUT",
    );

    // trim_to_position → forwarded with the exact count
    session.trim_to_position(42).unwrap();
    assert_eq!(*spy.last_trim.lock().unwrap(), Some(42));
}
