#![cfg(feature = "ggml-conformance")]
//! Hermetic ggml-adapter continuity conformance — no llama.cpp.
//!
//! Symmetric with tests/ort_conformance.rs and
//! tests/tvm_conformance.rs. Closes the three-adapter
//! conformance set with a substrate-level round-trip through
//! `cognition_ggml_adapter::GgmlEngine`.
//!
//! The real-engine ggml test lives in
//! tests/ggml_conformance.rs and needs both a GGUF fixture
//! (`COGNITION_GGML_TEST_MODEL`) and the `real-engine-conformance`
//! feature. This file needs neither — it wires an in-memory
//! Backend into the same GgmlEngine shell and gates the same
//! bridge invariants against a synthetic GGUF header.
//!
//! # Test backend
//!
//! Same shape as the ORT/TVM InMemoryBackend: an atomic
//! counter per SessionHandle; `snapshot` serializes it to
//! 8 bytes; `restore` reads it back; `generate` bumps the
//! counter and emits one token equal to the post-increment
//! value. If the substrate round-trip preserves the counter,
//! the destination's next generate produces the same token
//! the source's next generate would have.

use std::sync::{Arc, Mutex};

use cognition_continuity::{
    bridge_component_identity, ContinuityPolicy, DestinationBridge, SemanticState, SourceBridge,
    StopCheckerSnapshot,
};
use cognition_ggml_adapter::{
    backend::{Backend, GeneratedBatch, SessionOpenOptions},
    gguf::{GgufHeader, GGUF_MAGIC, HEADER_SIZE, MIN_ACCEPTED_VERSION},
    GgmlEngine,
};
use cognition_llm::{
    EngineError, Generation, GenerationError, GenerationEvent, GenerationOptions, LlmEngine,
    LoadOptions, MemoryInfo, Message, ModelRef, Role, SessionOptions, TextEvent, TokenizerRef,
};
use cognition_model::Digest;
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;

// ── Synthetic GGUF header ────────────────────────────────────────
//
// The adapter parses this off the front of the artifact before
// invoking Backend::load, so any hermetic test needs 24 bytes
// that pass GgufHeader::parse.
fn synthetic_gguf() -> Vec<u8> {
    let mut buf = Vec::with_capacity(HEADER_SIZE);
    buf.extend_from_slice(GGUF_MAGIC);
    buf.extend_from_slice(&MIN_ACCEPTED_VERSION.to_le_bytes());
    buf.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
    buf.extend_from_slice(&0u64.to_le_bytes()); // metadata_kv_count
    buf
}

// ── In-memory backend with real persistence ──────────────────────

#[derive(Debug, Default)]
struct InMemoryBackend;

#[derive(Debug, Clone)]
struct InMemModel;
#[derive(Debug, Default)]
struct InMemSession {
    counter: Arc<Mutex<u64>>,
}

impl Backend for InMemoryBackend {
    type ModelHandle = InMemModel;
    type SessionHandle = InMemSession;

    fn id(&self) -> &str {
        "in-mem-ggml-conformance"
    }
    fn version(&self) -> &str {
        "0.0.0"
    }
    fn load(
        &self,
        _header: &GgufHeader,
        _artifact: &[u8],
        _o: &LoadOptions,
    ) -> Result<Self::ModelHandle, EngineError> {
        Ok(InMemModel)
    }
    fn memory_usage(&self, _m: &Self::ModelHandle) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self, _m: &Self::ModelHandle) -> TokenizerRef {
        TokenizerRef {
            tri: "teg:tokenizer/in-mem-ggml@sha256:0".into(),
        }
    }
    fn open_session(
        &self,
        _m: &Self::ModelHandle,
        _o: &SessionOpenOptions,
    ) -> Result<Self::SessionHandle, EngineError> {
        Ok(InMemSession::default())
    }
    fn generate(
        &self,
        session: &mut Self::SessionHandle,
        _prompt: &str,
        _o: &GenerationOptions,
    ) -> Result<GeneratedBatch, GenerationError> {
        let mut c = session.counter.lock().unwrap();
        *c += 1;
        let token_value = *c;
        Ok(GeneratedBatch {
            input_tokens: 1,
            output_tokens: 1,
            events: vec![GenerationEvent::Text(TextEvent {
                text: format!("t{token_value}"),
            })],
            draft_proposed: 0,
            draft_accepted: 0,
        })
    }
    fn snapshot_session(
        &self,
        session: &Self::SessionHandle,
    ) -> Result<Vec<u8>, EngineError> {
        Ok(session.counter.lock().unwrap().to_le_bytes().to_vec())
    }
    fn restore_session(
        &self,
        session: &mut Self::SessionHandle,
        snapshot: &[u8],
    ) -> Result<(), EngineError> {
        if snapshot.len() != 8 {
            return Err(EngineError::InvalidInput(format!(
                "expected 8 bytes, got {}",
                snapshot.len()
            )));
        }
        let mut buf = [0u8; 8];
        buf.copy_from_slice(snapshot);
        *session.counter.lock().unwrap() = u64::from_le_bytes(buf);
        Ok(())
    }
}

fn drain(gen: &mut Box<dyn Generation>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(ev) = gen.next().unwrap() {
        if let GenerationEvent::Text(t) = ev {
            out.push(t.text);
        }
    }
    out
}

#[test]
fn ggml_freeze_restore_through_bridge_preserves_backend_counter() {
    let artifact = synthetic_gguf();
    let engine = GgmlEngine::new(InMemoryBackend);
    let model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    let mut src_session = model.create_session(&SessionOptions::default()).unwrap();

    let opts = GenerationOptions::default();
    let _ = drain(
        &mut src_session
            .generate(&[Message::text(Role::User, "warm-1")], &opts)
            .unwrap(),
    );
    let _ = drain(
        &mut src_session
            .generate(&[Message::text(Role::User, "warm-2")], &opts)
            .unwrap(),
    );

    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = wasm_continuity::WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));
    let envelope = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    }
    .freeze(
        &*src_session,
        ModelRef {
            tri: "teg:model/in-mem-ggml@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/in-mem-ggml@sha256:0".into(),
        },
        Digest::sha256_of(&artifact),
        SemanticState {
            prompt_ids: vec![],
            prompt_text: None,
            decoded_ids: vec![],
            sampler_stages: vec![],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![],
                n_generated: 2,
                running: String::new(),
            },
            grammar_state: None,
            prefix_hint: None,
            options: GenerationOptions::default(),
        },
    )
    .expect("freeze through GgmlEngine");

    let wire = serde_json::to_vec(&envelope).unwrap();
    let received: wasm_continuity::ContinuityEnvelope =
        serde_json::from_slice(&wire).unwrap();

    let dst_engine = GgmlEngine::new(InMemoryBackend);
    let dst_model = dst_engine.load(&artifact, &LoadOptions::default()).unwrap();
    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let mut hydrated = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bridge_component_identity(),
        model: &*dst_model,
        session_options: SessionOptions::default(),
    }
    .restore(&received, wasm_continuity::Generation::new(1))
    .expect("destination hydrate through GgmlEngine");
    assert_eq!(
        hydrated.activated_generation,
        wasm_continuity::Generation::new(2)
    );

    let dst_tokens = drain(
        &mut hydrated
            .session
            .generate(&[Message::text(Role::User, "resume")], &opts)
            .unwrap(),
    );
    assert_eq!(dst_tokens, vec!["t3".to_string()]);

    // Source's counter still 2 → next generate also emits t3.
    let src_next = drain(
        &mut src_session
            .generate(&[Message::text(Role::User, "resume")], &opts)
            .unwrap(),
    );
    assert_eq!(src_next, vec!["t3".to_string()]);
}

#[test]
fn ggml_component_mismatch_rejects_before_engine_touch() {
    let artifact = synthetic_gguf();
    let engine = GgmlEngine::new(InMemoryBackend);
    let model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let _ = drain(
        &mut session
            .generate(
                &[Message::text(Role::User, "warm")],
                &GenerationOptions::default(),
            )
            .unwrap(),
    );

    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = wasm_continuity::WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));
    let envelope = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    }
    .freeze(
        &*session,
        ModelRef {
            tri: "teg:model/in-mem-ggml@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/in-mem-ggml@sha256:0".into(),
        },
        Digest::sha256_of(&artifact),
        SemanticState {
            prompt_ids: vec![],
            prompt_text: None,
            decoded_ids: vec![],
            sampler_stages: vec![],
            stop_checker: StopCheckerSnapshot {
                criteria: vec![],
                n_generated: 0,
                running: String::new(),
            },
            grammar_state: None,
            prefix_hint: None,
            options: GenerationOptions::default(),
        },
    )
    .expect("freeze");

    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let dst_engine = GgmlEngine::new(InMemoryBackend);
    let dst_model = dst_engine.load(&artifact, &LoadOptions::default()).unwrap();
    let bogus = wasm_continuity::ComponentIdentity {
        name: "stranger".into(),
        version: "9.9.9".into(),
        digest: wasm_continuity::ComponentDigest::blake3_of(b"wrong"),
    };
    let err = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bogus,
        model: &*dst_model,
        session_options: SessionOptions::default(),
    }
    .restore(&envelope, wasm_continuity::Generation::new(1))
    .expect_err("component mismatch must reject");
    assert!(matches!(
        err,
        cognition_continuity::RestoreError::Preflight(
            cognition_continuity::PreflightError::ComponentMismatch { .. }
        )
    ));
}
