//! Determinism conformance test — §12.1 of
//! `docs/spec/cognition-inference-continuity.md`.
//!
//! Builds a `SeededDeterministicEngine` whose `Session::snapshot`
//! + `Session::restore` seams are exercised by the bridge. The
//! engine is intentionally trivial — hash-based token derivation
//! from `(seed, position)` — so the test is hermetic and the
//! bit-identical guarantee is auditable.
//!
//! The test proves the load-bearing continuity claim: tokens
//! generated across a mid-flight freeze/restore boundary match
//! tokens generated in one shot with the same seed. Any engine
//! adapter that ships a `Session::snapshot` + `Session::restore`
//! pair and passes this test is conformant to Phase 0 continuity.

use std::sync::{Arc, Mutex};

use cognition_continuity::{
    bridge_component_identity, ContinuityPolicy, DestinationBridge, SemanticState, SourceBridge,
    StopCheckerSnapshot,
};
use cognition_llm::{
    Content, DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel, ExecutionRequirements,
    Generation, GenerationError, GenerationEvent, GenerationOptions, LlmEngine, LoadOptions,
    MemoryInfo, Message, ModelRef, Role, Session, SessionOptions, SessionStats,
    SupportDetail, SupportResult, Task, TextEvent, TokenizerRef,
};
use cognition_model::Digest;
use wasm_continuity::{ContinuityEnvelope, EnvelopeBody, WorkloadId};
use wasm_continuity::ProfileRegistry;
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;

// ── Deterministic engine ────────────────────────────────────────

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

    fn supports(&self, _model: &ModelRef, req: &ExecutionRequirements) -> SupportResult {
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
        // Artifact bytes seed the engine — production adapters
        // hash weight bytes to a digest; this mock uses the raw
        // bytes as the model identity so a source and destination
        // that load the same bytes agree.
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
    fn create_session(&self, options: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        // Session seed = model seed XOR options.seed.
        // Options.seed field doesn't exist on SessionOptions
        // itself; that's a GenerationOptions field. Session
        // seed for us is just the model seed — determinism
        // hangs on `SeededState { seed, position, prompt_hash }`.
        let _ = options;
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
    /// Number of tokens generated so far in this session's
    /// lifetime. Advances on every produced token; drives the
    /// deterministic hash.
    position: u64,
    /// FNV-1a hash of the current prompt text. Snapshotted so
    /// restore can validate the destination re-loaded the same
    /// prompt.
    prompt_hash: u64,
}

#[derive(Debug)]
struct SeededSession {
    state: Arc<Mutex<SeededState>>,
    stats: SessionStats,
}

/// Produce the next token id deterministically from (seed,
/// position, prompt_hash). splitmix64 — simple, fast, no
/// external PRNG.
fn next_token(seed: u64, position: u64, prompt_hash: u64) -> u32 {
    let mut x = seed
        .wrapping_add(position.wrapping_mul(0x9E3779B97F4A7C15))
        .wrapping_add(prompt_hash.wrapping_mul(0xBF58476D1CE4E5B9));
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    (x & 0xFFFF) as u32
}

/// FNV-1a — 64-bit.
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
        // Only stamp prompt_hash on the FIRST generate against
        // a fresh session; on continuation calls (post-restore),
        // the prompt hash is authoritative and we keep it.
        if st.prompt_hash == 0 {
            st.prompt_hash = fnv1a64(prompt.as_bytes());
        }

        let mut events: Vec<GenerationEvent> = Vec::with_capacity(n as usize + 1);
        for _ in 0..n {
            let tok = next_token(st.seed, st.position, st.prompt_hash);
            events.push(GenerationEvent::Text(TextEvent {
                text: format!("t{tok}"),
            }));
            st.position += 1;
        }
        events.push(GenerationEvent::Finish(cognition_llm::FinishReason::Stop));
        self.stats.output_tokens = self.stats.output_tokens.saturating_add(n);

        Ok(Box::new(SeededGeneration { events, cursor: 0 }))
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
        let st = self.state.lock().unwrap();
        serde_json::to_vec(&*st).map_err(|e| EngineError::UnsupportedTask(e.to_string()))
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), EngineError> {
        let restored: SeededState =
            serde_json::from_slice(bytes).map_err(|e| EngineError::UnsupportedTask(e.to_string()))?;
        *self.state.lock().unwrap() = restored;
        // Restore does NOT restore stats — those are session-
        // observable metrics, per §1.7.
        Ok(())
    }
}

#[derive(Debug)]
struct SeededGeneration {
    events: Vec<GenerationEvent>,
    cursor: usize,
}

impl Generation for SeededGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        if self.cursor >= self.events.len() {
            return Ok(None);
        }
        let e = self.events[self.cursor].clone();
        self.cursor += 1;
        Ok(Some(e))
    }

    fn cancel(&mut self) {}
}

fn last_user_text(messages: &[Message]) -> Option<String> {
    for m in messages.iter().rev() {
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

// ── Helpers ─────────────────────────────────────────────────────

fn drain_tokens(gen: &mut Box<dyn Generation>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(ev) = gen.next().unwrap() {
        if let GenerationEvent::Text(t) = ev {
            out.push(t.text);
        }
    }
    out
}

fn fresh_session(engine: &SeededEngine, artifact: &[u8]) -> (Box<dyn EngineModel>, Box<dyn Session>) {
    let model = engine.load(artifact, &LoadOptions::default()).unwrap();
    let session = model.create_session(&SessionOptions::default()).unwrap();
    (model, session)
}

// ── Determinism tests ───────────────────────────────────────────

#[test]
fn seeded_engine_is_deterministic_end_to_end() {
    // Sanity — the engine itself is deterministic. If this
    // fails, the continuity test's baseline is bogus.
    let engine = SeededEngine::default();
    let artifact = b"same-weights-both-sides".to_vec();
    let (_m1, mut s1) = fresh_session(&engine, &artifact);
    let mut s2 = engine
        .load(&artifact, &LoadOptions::default())
        .unwrap()
        .create_session(&SessionOptions::default())
        .unwrap();

    let msgs = vec![Message::text(Role::User, "hi")];
    let opts = GenerationOptions {
        max_output_tokens: Some(8),
        ..Default::default()
    };
    let a = drain_tokens(&mut s1.generate(&msgs, &opts).unwrap());
    let b = drain_tokens(&mut s2.generate(&msgs, &opts).unwrap());
    assert_eq!(a, b, "engine determinism baseline");
    assert_eq!(a.len(), 8);
}

/// §12.1 — the load-bearing test.
#[test]
fn cross_freeze_resume_matches_single_shot() {
    let engine = SeededEngine::default();
    let artifact = b"same-weights-both-sides".to_vec();
    let msgs = vec![Message::text(Role::User, "the-prompt")];

    // ── Reference: single-shot 8 tokens.
    let (_m_ref, mut s_ref) = fresh_session(&engine, &artifact);
    let ref_tokens = drain_tokens(
        &mut s_ref
            .generate(
                &msgs,
                &GenerationOptions {
                    max_output_tokens: Some(8),
                    ..Default::default()
                },
            )
            .unwrap(),
    );
    assert_eq!(ref_tokens.len(), 8);

    // ── Handoff: 4 tokens on source, freeze, restore on
    //    destination, 4 more tokens. Result MUST match ref.
    let (_m_src, mut s_src) = fresh_session(&engine, &artifact);
    let src_tokens = drain_tokens(
        &mut s_src
            .generate(
                &msgs,
                &GenerationOptions {
                    max_output_tokens: Some(4),
                    ..Default::default()
                },
            )
            .unwrap(),
    );
    assert_eq!(src_tokens.len(), 4);
    assert_eq!(&src_tokens[..], &ref_tokens[..4]);

    // Freeze on the source.
    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = WorkloadId::new();
    let fence =
        FenceGuard::new(workload, wasm_continuity::Generation::new(1));

    let semantic = SemanticState {
        prompt_ids: vec![], // Not used by the seeded engine.
        prompt_text: Some("the-prompt".into()),
        decoded_ids: (0..4).map(|i| next_token(mock_seed(&artifact), i, fnv1a64(b"the-prompt"))).collect(),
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
    let envelope: ContinuityEnvelope = bridge
        .freeze(
            &*s_src,
            ModelRef {
                tri: "teg:model/seeded@sha256:0".into(),
            },
            TokenizerRef {
                tri: "teg:tokenizer/seeded@sha256:0".into(),
            },
            Digest::sha256_of(&artifact),
            semantic,
        )
        .unwrap();

    // Ship envelope (in-process — same bytes over the wire).
    let wire = serde_json::to_vec(&envelope).unwrap();
    let received: ContinuityEnvelope = serde_json::from_slice(&wire).unwrap();

    // Restore on the destination.
    let dst_engine = SeededEngine::default();
    let dst_model = dst_engine
        .load(&artifact, &LoadOptions::default())
        .unwrap();
    let dst_substrate = Substrate::new(ProfileRegistry::new());

    let dst_bridge = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: bridge_component_identity(),
        model: &*dst_model,
        session_options: SessionOptions::default(),
    };
    let mut hydrated = dst_bridge
        .restore(&received, wasm_continuity::Generation::new(1))
        .expect("destination restore");
    assert_eq!(
        hydrated.activated_generation,
        wasm_continuity::Generation::new(2)
    );

    // Continue on the destination for 4 more tokens.
    let dst_tokens = drain_tokens(
        &mut hydrated
            .session
            .generate(
                &msgs,
                &GenerationOptions {
                    max_output_tokens: Some(4),
                    ..Default::default()
                },
            )
            .unwrap(),
    );
    assert_eq!(dst_tokens.len(), 4);

    let combined: Vec<String> = src_tokens.iter().chain(dst_tokens.iter()).cloned().collect();
    assert_eq!(
        combined, ref_tokens,
        "handoff must produce byte-identical tokens vs a single-shot reference"
    );
}

fn mock_seed(artifact: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    let n = artifact.len().min(8);
    b[..n].copy_from_slice(&artifact[..n]);
    u64::from_le_bytes(b)
}

#[test]
fn component_mismatch_rejected_on_destination() {
    let engine = SeededEngine::default();
    let artifact = b"weights".to_vec();
    let src_substrate = Substrate::new(ProfileRegistry::new());
    let workload = WorkloadId::new();
    let fence = FenceGuard::new(workload, wasm_continuity::Generation::new(1));

    let (_m, mut s) = fresh_session(&engine, &artifact);
    // Warm the session so snapshot() has real state.
    let _ = drain_tokens(
        &mut s
            .generate(
                &[Message::text(Role::User, "hi")],
                &GenerationOptions {
                    max_output_tokens: Some(2),
                    ..Default::default()
                },
            )
            .unwrap(),
    );

    let semantic = SemanticState {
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
    };
    let envelope = SourceBridge {
        substrate: &src_substrate,
        fence: &fence,
        policy: ContinuityPolicy::default(),
    }
    .freeze(
        &*s,
        ModelRef {
            tri: "teg:model/seeded@sha256:0".into(),
        },
        TokenizerRef {
            tri: "teg:tokenizer/seeded@sha256:0".into(),
        },
        Digest::sha256_of(&artifact),
        semantic,
    )
    .unwrap();

    let dst_substrate = Substrate::new(ProfileRegistry::new());
    let dst_model = engine.load(&artifact, &LoadOptions::default()).unwrap();
    // Deliberately-wrong expected identity.
    let mismatched = wasm_continuity::ComponentIdentity {
        name: "stranger".into(),
        version: "9.9.9".into(),
        digest: wasm_continuity::ComponentDigest::blake3_of(b"wrong"),
    };
    let dst_bridge = DestinationBridge {
        substrate: &dst_substrate,
        policy: ContinuityPolicy::default(),
        expected_component: mismatched,
        model: &*dst_model,
        session_options: SessionOptions::default(),
    };
    let err = dst_bridge
        .restore(&envelope, wasm_continuity::Generation::new(1))
        .unwrap_err();
    assert!(matches!(
        err,
        cognition_continuity::RestoreError::Preflight(
            cognition_continuity::PreflightError::ComponentMismatch { .. }
        )
    ));
}

// Unused now — silences the unused-import warning for `EnvelopeBody`
// (it's re-exported by wasm-continuity but our tests don't
// construct one manually).
#[allow(dead_code)]
fn _unused(_body: EnvelopeBody) {}
