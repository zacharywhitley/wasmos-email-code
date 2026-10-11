//! Phase 1 HTTP handoff test — end-to-end round-trip through
//! the real `wasm-continuity-transport-http` wire.
//!
//! Bind a destination bridge on `127.0.0.1:0`, freeze a source
//! session, POST the envelope, assert the destination replies
//! `Activated { activated_generation }` and the source
//! actually reached that generation.

#![cfg(feature = "transport-http")]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use cognition_continuity::{
    bridge_component_identity, ContinuityPolicy, DestinationBridge, HttpDestinationServer,
    HttpSourceSender, SemanticState, SourceBridge, StopCheckerSnapshot,
};
use cognition_llm::{
    Content, DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel, ExecutionRequirements,
    Generation, GenerationError, GenerationEvent, GenerationOptions, LlmEngine, LoadOptions,
    MemoryInfo, Message, ModelRef, Role, Session, SessionOptions, SessionStats, SupportDetail,
    SupportResult, Task, TextEvent, TokenizerRef,
};
use cognition_model::Digest;
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_transport::HandoffAck;

// ── Reuse the deterministic mock engine from determinism.rs ───

#[derive(Debug, Default, Clone)]
struct SeededEngine;

impl LlmEngine for SeededEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "seeded-engine".into(),
            version: "0.1.0".into(),
            formats: vec!["application/vnd.seeded".into()],
            architectures: vec!["seeded".into()],
            devices: vec![DeviceKind::Cpu],
            features: vec![EngineFeature::Streaming],
        }
    }
    fn supports(&self, _m: &ModelRef, req: &ExecutionRequirements) -> SupportResult {
        match req.task {
            Task::TextGeneration | Task::Chat => SupportResult::Supported(SupportDetail {
                score: 100,
                device: DeviceKind::Cpu,
                estimated_memory: Some(0),
                features: vec![EngineFeature::Streaming],
            }),
            _ => SupportResult::Unsupported(vec![]),
        }
    }
    fn load(
        &self,
        artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        Ok(Box::new(SeededModel {
            model_seed: u64::from_le_bytes({
                let mut b = [0u8; 8];
                let n = artifact.len().min(8);
                b[..n].copy_from_slice(&artifact[..n]);
                b
            }),
        }))
    }
}

#[derive(Debug)]
struct SeededModel {
    model_seed: u64,
}
impl EngineModel for SeededModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(SeededSession {
            state: Arc::new(Mutex::new(SeededState {
                seed: self.model_seed,
                position: 0,
                prompt_hash: 0,
            })),
            stats: SessionStats::default(),
        }))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "teg:tokenizer/seeded@sha256:0".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct SeededState {
    seed: u64,
    position: u64,
    prompt_hash: u64,
}

#[derive(Debug)]
struct SeededSession {
    state: Arc<Mutex<SeededState>>,
    stats: SessionStats,
}

fn next_tok(seed: u64, pos: u64, ph: u64) -> u32 {
    let mut x = seed
        .wrapping_add(pos.wrapping_mul(0x9E3779B97F4A7C15))
        .wrapping_add(ph.wrapping_mul(0xBF58476D1CE4E5B9));
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    (x & 0xFFFF) as u32
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF29CE484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

impl Session for SeededSession {
    fn generate(
        &mut self,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        let prompt = last_user_text(messages)
            .ok_or_else(|| GenerationError::InvalidInput("no user text".into()))?;
        let n = options.max_output_tokens.unwrap_or(4) as u64;
        let mut st = self.state.lock().unwrap();
        if st.prompt_hash == 0 {
            st.prompt_hash = fnv1a64(prompt.as_bytes());
        }
        let mut ev: Vec<GenerationEvent> = Vec::with_capacity(n as usize + 1);
        for _ in 0..n {
            let tok = next_tok(st.seed, st.position, st.prompt_hash);
            ev.push(GenerationEvent::Text(TextEvent {
                text: format!("t{tok}"),
            }));
            st.position += 1;
        }
        ev.push(GenerationEvent::Finish(cognition_llm::FinishReason::Stop));
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(n);
        Ok(Box::new(SeededGeneration { ev, i: 0 }))
    }
    fn reset(&mut self) {
        let mut st = self.state.lock().unwrap();
        st.position = 0;
        st.prompt_hash = 0;
        self.stats = SessionStats::default();
    }
    fn stats(&self) -> SessionStats {
        self.stats.clone()
    }
    fn snapshot(&self) -> Result<Vec<u8>, EngineError> {
        serde_json::to_vec(&*self.state.lock().unwrap())
            .map_err(|e| EngineError::UnsupportedTask(e.to_string()))
    }
    fn restore(&mut self, bytes: &[u8]) -> Result<(), EngineError> {
        let r: SeededState =
            serde_json::from_slice(bytes).map_err(|e| EngineError::UnsupportedTask(e.to_string()))?;
        *self.state.lock().unwrap() = r;
        Ok(())
    }
}

#[derive(Debug)]
struct SeededGeneration {
    ev: Vec<GenerationEvent>,
    i: usize,
}
impl Generation for SeededGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if self.i >= self.ev.len() {
            return Ok(None);
        }
        let e = self.ev[self.i].clone();
        self.i += 1;
        Ok(Some(e))
    }
    fn cancel(&mut self) {}
}

fn last_user_text(msgs: &[Message]) -> Option<String> {
    for m in msgs.iter().rev() {
        if m.role != Role::User {
            continue;
        }
        for c in m.content.iter().rev() {
            if let Content::Text(t) = c {
                return Some(t.clone());
            }
        }
    }
    None
}

fn drain(gen: &mut Box<dyn Generation>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(e) = gen.next().unwrap() {
        if let GenerationEvent::Text(t) = e {
            out.push(t.text);
        }
    }
    out
}

// ── Test ────────────────────────────────────────────────────────

#[test]
fn http_handoff_end_to_end() {
    // ── Reference: single-shot 8 tokens.
    let engine = SeededEngine::default();
    let artifact = b"same-weights".to_vec();
    let msgs = vec![Message::text(Role::User, "http-prompt")];

    let ref_model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    let mut ref_session = ref_model.create_session(&SessionOptions::default()).unwrap();
    let ref_tokens = drain(&mut ref_session.generate(
        &msgs,
        &GenerationOptions {
            max_output_tokens: Some(8),
            ..Default::default()
        },
    ).unwrap());
    assert_eq!(ref_tokens.len(), 8);

    // ── Source side: generate 4 + freeze.
    let src_model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    let mut src_session = src_model.create_session(&SessionOptions::default()).unwrap();
    let src_tokens = drain(&mut src_session.generate(
        &msgs,
        &GenerationOptions {
            max_output_tokens: Some(4),
            ..Default::default()
        },
    ).unwrap());
    assert_eq!(src_tokens.len(), 4);
    assert_eq!(&src_tokens[..], &ref_tokens[..4]);

    // ── Destination side: bind an HTTP server that runs a
    //    DestinationBridge on receipt. Since the bridge borrows
    //    from Substrate + EngineModel, and the server closure
    //    needs to be Send + 'static, we own those inside the
    //    thread.
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let artifact_dst = artifact.clone();
    let (bound, join) = HttpDestinationServer::serve_one(addr, move |env| {
        let dst_substrate = Substrate::new(ProfileRegistry::new());
        let dst_engine = SeededEngine::default();
        let dst_model = dst_engine.load(&artifact_dst, &LoadOptions::default()).unwrap();

        // The bridge borrows dst_substrate + dst_model; both
        // live for the duration of this closure.
        let bridge = DestinationBridge {
            substrate: &dst_substrate,
            policy: ContinuityPolicy::default(),
            expected_component: bridge_component_identity(),
            model: &*dst_model,
            session_options: SessionOptions::default(),
        };
        let hydrated = bridge.restore(env, wasm_continuity::Generation::new(1))?;
        Ok(hydrated.activated_generation)
    })
    .expect("bind + spawn");

    // ── Source side: freeze the session + POST the envelope.
    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = wasm_continuity::WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));
    let semantic = SemanticState {
        prompt_ids: vec![],
        prompt_text: Some("http-prompt".into()),
        decoded_ids: vec![],
        sampler_stages: vec![],
        stop_checker: StopCheckerSnapshot {
            criteria: vec![],
            n_generated: 4,
            running: String::new(),
        },
        grammar_state: None,
        prefix_hint: None,
        options: GenerationOptions::default(),
    };
    let bridge = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    };
    let envelope = bridge
        .freeze(
            &*src_session,
            ModelRef {
                tri: "teg:model/seeded@sha256:0".into(),
            },
            TokenizerRef {
                tri: "teg:tokenizer/seeded@sha256:0".into(),
            },
            Digest::sha256_of(&artifact),
            semantic,
        )
        .expect("freeze");

    let sender = HttpSourceSender::new(format!("http://{bound}/handoff"))
        // Envelopes with real KV blobs can be MB-sized; bump
        // the cap for the smoke.
        .with_max_body_bytes(4 * 1024 * 1024);
    let ack = sender.send(&envelope).expect("HTTP handoff");
    assert!(
        matches!(
            ack,
            HandoffAck::Activated {
                activated_generation
            } if activated_generation == wasm_continuity::Generation::new(2)
        ),
        "expected Activated at generation 2, got {ack:?}"
    );

    // Server thread returns cleanly.
    let server_ack = join.join().expect("server thread join").expect("server ack");
    assert_eq!(server_ack, ack);
}

#[test]
fn http_handoff_component_mismatch_rejected() {
    let engine = SeededEngine::default();
    let artifact = b"weights".to_vec();
    let model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    // Warm the session.
    let _ = drain(&mut session.generate(
        &[Message::text(Role::User, "x")],
        &GenerationOptions {
            max_output_tokens: Some(2),
            ..Default::default()
        },
    ).unwrap());

    // Destination binds with an intentionally-wrong expected
    // component identity — restore should reject; server
    // returns HandoffAck::Rejected; source sees it as such.
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let artifact_dst = artifact.clone();
    let (bound, join) = HttpDestinationServer::serve_one(addr, move |env| {
        let dst_substrate = Substrate::new(ProfileRegistry::new());
        let dst_engine = SeededEngine::default();
        let dst_model = dst_engine.load(&artifact_dst, &LoadOptions::default()).unwrap();
        let bogus = wasm_continuity::ComponentIdentity {
            name: "stranger".into(),
            version: "9.9.9".into(),
            digest: wasm_continuity::ComponentDigest::blake3_of(b"wrong"),
        };
        let bridge = DestinationBridge {
            substrate: &dst_substrate,
            policy: ContinuityPolicy::default(),
            expected_component: bogus,
            model: &*dst_model,
            session_options: SessionOptions::default(),
        };
        bridge
            .restore(env, wasm_continuity::Generation::new(1))
            .map(|h| h.activated_generation)
    })
    .expect("bind");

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
            tri: "teg:model/seeded@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/seeded@sha256:0".into(),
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

    let sender = HttpSourceSender::new(format!("http://{bound}/handoff"))
        .with_max_body_bytes(4 * 1024 * 1024);
    let ack = sender.send(&envelope).expect("http round-trip");
    assert!(
        matches!(ack, HandoffAck::Rejected { .. }),
        "expected Rejected on mismatched component, got {ack:?}"
    );
    let _ = join.join().unwrap();
}
