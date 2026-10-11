#![cfg(feature = "ort-conformance")]
//! ORT-LLM continuity conformance — hermetic, no native ORT dylib.
//!
//! Backs the Follow-up 1 claim that `cognition-ort-adapter@0.4`
//! supports mid-flight handoff for whisper / bert / roberta by
//! wiring a stateful in-memory backend into
//! `cognition-ort-llm-adapter::OrtLlmEngine` and driving it
//! through `SourceBridge` / `DestinationBridge`.
//!
//! This is the substrate-side companion to
//! cognition-ort-llm-adapter's own snapshot-forwarding tests
//! (facade_wiring.rs), which prove the Session→Backend
//! delegation works. Here we prove the FULL continuity round-
//! trip: envelope seal + integrity verify + hydrate +
//! Session::restore all compose correctly for the ORT adapter's
//! shape.
//!
//! # Test backend
//!
//! `InMemoryBackend` stores an atomic counter per SessionHandle.
//! `snapshot` serializes the counter to a fixed-shape 8-byte
//! blob; `restore` reads it back. `generate` bumps the counter
//! and emits one text event with the counter's current value —
//! so a downstream test can prove that a hydrated session's
//! next generate produces the same token the source's next
//! generate would have.

use std::sync::{Arc, Mutex};

use cognition_continuity::{
    bridge_component_identity, ContinuityPolicy, DestinationBridge, SemanticState, SourceBridge,
    StopCheckerSnapshot,
};
use cognition_llm::{
    EngineError, Generation, GenerationError, GenerationEvent, GenerationOptions, LlmEngine,
    LoadOptions, MemoryInfo, Message, ModelRef, Role, SessionOptions, TextEvent, TokenizerRef,
};
use cognition_model::Digest;
use cognition_ort_llm_adapter::{
    backend::{Backend, GeneratedBatch, SessionOpenOptions},
    OrtLlmEngine,
};
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;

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
        "in-mem-ort-conformance"
    }
    fn version(&self) -> &str {
        "0.0.0"
    }
    fn load(
        &self,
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
            tri: "teg:tokenizer/in-mem@sha256:0".into(),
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
        // Bump the counter and emit one token whose value IS
        // the counter's post-increment value. Deterministic per
        // session across the freeze/hydrate boundary iff the
        // counter round-trips.
        let mut c = session.counter.lock().unwrap();
        *c += 1;
        let token_value = *c;
        Ok(GeneratedBatch {
            input_tokens: 1,
            output_tokens: 1,
            events: vec![GenerationEvent::Text(TextEvent {
                text: format!("t{token_value}"),
            })],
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
fn ort_freeze_restore_through_bridge_preserves_backend_counter() {
    // Load + open a source session, warm it with two generate
    // calls so the counter climbs to 2.
    let engine = OrtLlmEngine::new(InMemoryBackend);
    let model = engine.load(b"nonempty-artifact", &LoadOptions::default()).unwrap();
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

    // The source's NEXT generate would emit `t3` (counter → 3).
    // We freeze BEFORE that call, ship, hydrate, and prove the
    // destination's next generate ALSO emits `t3`.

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
            tri: "teg:model/in-mem@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/in-mem@sha256:0".into(),
        },
        Digest::sha256_of(b"nonempty-artifact"),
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
    .expect("freeze through OrtLlmEngine");

    // Ship via serde.
    let wire = serde_json::to_vec(&envelope).unwrap();
    let received: wasm_continuity::ContinuityEnvelope =
        serde_json::from_slice(&wire).unwrap();

    // Destination: fresh engine + model, same InMemoryBackend
    // shape (deployment analogue of "same weights on both
    // sides").
    let dst_engine = OrtLlmEngine::new(InMemoryBackend);
    let dst_model = dst_engine.load(b"nonempty-artifact", &LoadOptions::default()).unwrap();
    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let mut hydrated = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bridge_component_identity(),
        model: &*dst_model,
        session_options: SessionOptions::default(),
    }
    .restore(&received, wasm_continuity::Generation::new(1))
    .expect("destination hydrate through OrtLlmEngine");
    assert_eq!(
        hydrated.activated_generation,
        wasm_continuity::Generation::new(2)
    );

    // Next generate on the destination → t3. If freeze/hydrate
    // through the substrate broke the counter round-trip, the
    // destination's counter would be 0 and this would emit t1.
    let dst_tokens = drain(
        &mut hydrated
            .session
            .generate(&[Message::text(Role::User, "resume")], &opts)
            .unwrap(),
    );
    assert_eq!(dst_tokens, vec!["t3".to_string()]);

    // Sanity: the source's untouched counter is still 2 (we
    // never invoked generate on it post-freeze), so its next
    // generate would ALSO emit t3 — same-shape check.
    let src_next = drain(
        &mut src_session
            .generate(&[Message::text(Role::User, "resume")], &opts)
            .unwrap(),
    );
    assert_eq!(src_next, vec!["t3".to_string()]);
}

#[test]
fn ort_component_mismatch_rejects_before_engine_touch() {
    let engine = OrtLlmEngine::new(InMemoryBackend);
    let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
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
            tri: "teg:model/in-mem@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/in-mem@sha256:0".into(),
        },
        Digest::sha256_of(b"nonempty"),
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
    let dst_engine = OrtLlmEngine::new(InMemoryBackend);
    let dst_model = dst_engine.load(b"nonempty", &LoadOptions::default()).unwrap();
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
