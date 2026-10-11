//! Phase 0 conformance suite — the minimum every
//! `LlmEngine` implementation MUST pass (§54 of the LLM runtime
//! spec, subset relevant to Phase 0 contracts).
//!
//! Every test is generic over `impl LlmEngine`; the mock engine
//! is the current victim. Real engines add a mirror test file
//! that re-runs the same suite with their own engine value.
//!
//! Coverage (§54 categories that are meaningful for a mock):
//!   Model lifecycle — load / create session / multiple sessions
//!   Generation      — greedy determinism / max-token cap
//!   Streaming       — event ordering / finish reasons
//!   Session         — reset / stats accumulation
//!   Error behavior  — empty artifact / non-text prompt

use cognition_llm::{
    DeviceKind, EngineFeature, ExecutionRequirements, FinishReason, GenerationError,
    GenerationEvent, GenerationOptions, LoadOptions, MockEngine, Message, ModelRef, Role,
    SessionOptions, SupportResult, Task,
    engine::{Generation, LlmEngine},
    error::EngineError,
    mock::{MOCK_ARTIFACT_MEDIA_TYPE, MOCK_ENGINE_ID},
};

// ── Test-suite harness ─────────────────────────────────────────

/// Drain a generation into a vec of events. Panics if any pull
/// errors — conformance tests want engines to reach a terminal
/// event, not error mid-stream.
fn drain(mut gen: Box<dyn Generation>) -> Vec<GenerationEvent> {
    let mut events = Vec::new();
    loop {
        match gen.next() {
            Ok(Some(e)) => events.push(e),
            Ok(None) => break,
            Err(err) => panic!("generation errored mid-stream: {err}"),
        }
    }
    events
}

fn sample_user(prompt: &str) -> Vec<Message> {
    vec![Message::text(Role::User, prompt)]
}

fn load_default(engine: &impl LlmEngine) -> Box<dyn cognition_llm::EngineModel> {
    engine
        .load(b"mock-artifact-bytes", &LoadOptions::default())
        .expect("mock accepts non-empty artifact")
}

// ── §54 Model lifecycle ────────────────────────────────────────

#[test]
fn inspect_reports_expected_shape() {
    let engine = MockEngine::new();
    let info = engine.inspect();
    assert_eq!(info.id, MOCK_ENGINE_ID);
    assert!(!info.version.is_empty(), "engine version must be non-empty");
    assert!(
        info.formats.iter().any(|f| f == MOCK_ARTIFACT_MEDIA_TYPE),
        "engine must advertise a supported artifact format"
    );
    assert!(
        info.features.contains(&EngineFeature::Streaming),
        "phase-0 engines must support streaming"
    );
    assert!(!info.devices.is_empty(), "engine must advertise at least one device");
}

#[test]
fn supports_returns_structured_result_for_chat() {
    let engine = MockEngine::new();
    let req = ExecutionRequirements {
        task: Task::Chat,
        device_preference: Some(DeviceKind::Cpu),
        require_device: false,
        max_memory: None,
        need_structured_output: false,
        need_streaming: true,
    };
    let res = engine.supports(&ModelRef { tri: "tg:model/mock/x".into() }, &req);
    match res {
        SupportResult::Supported(detail) => {
            assert!(detail.score > 0, "supported result must carry a positive score");
            assert!(
                detail.features.contains(&EngineFeature::Streaming),
                "supported result must advertise features it can honour"
            );
        }
        SupportResult::Unsupported(_) => panic!("mock must support chat"),
    }
}

#[test]
fn supports_rejects_unsupported_task_with_reasons() {
    let engine = MockEngine::new();
    let req = ExecutionRequirements {
        task: Task::VisionLanguage,
        device_preference: None,
        require_device: false,
        max_memory: None,
        need_structured_output: false,
        need_streaming: false,
    };
    let res = engine.supports(&ModelRef { tri: "tg:model/mock/x".into() }, &req);
    match res {
        SupportResult::Unsupported(reasons) => {
            assert!(!reasons.is_empty(), "unsupported result must carry ≥1 reason");
        }
        SupportResult::Supported(_) => panic!("mock must not claim VisionLanguage"),
    }
}

#[test]
fn load_rejects_empty_artifact() {
    let engine = MockEngine::new();
    let err = engine
        .load(&[], &LoadOptions::default())
        .expect_err("empty artifact must be rejected");
    matches!(err, EngineError::InvalidInput(_))
        .then_some(())
        .expect("empty artifact should surface as InvalidInput");
}

#[test]
fn engine_model_reports_memory_and_tokenizer_ref() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mem = model.memory_usage();
    assert!(mem.weights.unwrap_or(0) > 0, "engine-model must report weight memory");
    let tokref = model.tokenizer_ref();
    assert!(!tokref.tri.is_empty(), "tokenizer_ref must carry a non-empty TRI");
}

#[test]
fn multiple_sessions_share_one_engine_model() {
    // AD-11: weights load once, back many sessions. We can't
    // directly probe weight sharing on the mock, but we can
    // verify multiple sessions materialize + generate
    // independently without corrupting each other.
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut a = model.create_session(&SessionOptions::default()).unwrap();
    let mut b = model.create_session(&SessionOptions::default()).unwrap();
    let events_a = drain(a.generate(&sample_user("hello world"), &GenerationOptions::default()).unwrap());
    let events_b = drain(b.generate(&sample_user("foo bar baz"), &GenerationOptions::default()).unwrap());
    assert_ne!(events_a, events_b);
    // Independent stats.
    assert_eq!(a.stats().input_tokens, 2);
    assert_eq!(b.stats().input_tokens, 3);
}

// ── §54 Generation ─────────────────────────────────────────────

#[test]
fn generation_is_deterministic_for_greedy_config() {
    // Same prompt + no sampling knobs → identical event stream.
    // §55 golden-shape: compare token/text piece IDs, not
    // rendered strings.
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut a = model.create_session(&SessionOptions::default()).unwrap();
    let mut b = model.create_session(&SessionOptions::default()).unwrap();
    let ea = drain(a.generate(&sample_user("one two three"), &GenerationOptions::default()).unwrap());
    let eb = drain(b.generate(&sample_user("one two three"), &GenerationOptions::default()).unwrap());
    assert_eq!(ea, eb);
}

#[test]
fn max_output_tokens_is_honored() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    let opts = GenerationOptions {
        max_output_tokens: Some(2),
        ..GenerationOptions::default()
    };
    let events = drain(s.generate(&sample_user("one two three four five"), &opts).unwrap());
    let text_count = events
        .iter()
        .filter(|e| matches!(e, GenerationEvent::Text(_)))
        .count();
    assert_eq!(text_count, 2, "engine must cap output at max_output_tokens");
}

// ── §54 Streaming ──────────────────────────────────────────────

#[test]
fn stream_ends_with_usage_then_finish() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    let events = drain(s.generate(&sample_user("hello"), &GenerationOptions::default()).unwrap());
    // Last two events MUST be Usage then Finish; a stream that
    // ends without a Finish is a protocol violation (§54).
    assert!(events.len() >= 2, "stream too short");
    let n = events.len();
    matches!(events[n - 2], GenerationEvent::Usage(_))
        .then_some(())
        .expect("penultimate event must be Usage");
    matches!(events[n - 1], GenerationEvent::Finish(FinishReason::Stop))
        .then_some(())
        .expect("final event must be Finish(Stop)");
}

#[test]
fn cancel_yields_finish_cancelled_then_none() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    let mut gen = s
        .generate(&sample_user("one two three four five"), &GenerationOptions::default())
        .unwrap();
    // Consume one event, then cancel.
    let first = gen.next().unwrap();
    assert!(matches!(first, Some(GenerationEvent::Text(_))));
    gen.cancel();
    match gen.next() {
        Ok(Some(GenerationEvent::Finish(FinishReason::Cancelled))) => {}
        other => panic!("cancel must next() to Finish(Cancelled), got {other:?}"),
    }
    // After the cancellation-finish, further pulls yield None.
    assert!(matches!(gen.next(), Ok(None)));
}

// ── §54 Session ────────────────────────────────────────────────

#[test]
fn stats_accumulate_across_generations() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    let _ = drain(s.generate(&sample_user("aa bb"), &GenerationOptions::default()).unwrap());
    let _ = drain(s.generate(&sample_user("cc dd ee"), &GenerationOptions::default()).unwrap());
    let stats = s.stats();
    assert_eq!(stats.input_tokens, 5, "input tokens must accumulate");
    assert_eq!(stats.output_tokens, 5, "output tokens must accumulate");
}

#[test]
fn reset_zeroes_stats() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    let _ = drain(s.generate(&sample_user("a b c"), &GenerationOptions::default()).unwrap());
    assert!(s.stats().input_tokens > 0);
    s.reset();
    let stats = s.stats();
    assert_eq!(stats.input_tokens, 0);
    assert_eq!(stats.output_tokens, 0);
}

// ── §54 Error behavior ─────────────────────────────────────────

#[test]
fn generate_without_user_text_errors_invalid_input() {
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let mut s = model.create_session(&SessionOptions::default()).unwrap();
    // Only a system message — no user text.
    let sys = vec![Message::text(Role::System, "just a system prompt")];
    let err = s.generate(&sys, &GenerationOptions::default()).unwrap_err();
    matches!(err, GenerationError::InvalidInput(_))
        .then_some(())
        .expect("missing user text must surface as InvalidInput");
}

// ── §7 embedding task ──────────────────────────────────────────

#[test]
fn embed_default_returns_unsupported_task() {
    // MockEngine doesn't override embed(), so it inherits the
    // default trait impl that returns UnsupportedTask. Engines
    // that DO provide embeddings (llama.cpp encoder models)
    // override with real pooling — see the ggml-adapter's
    // llama_cpp_load integration test.
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let err = model
        .embed("hello world", &cognition_llm::EmbedOptions::default())
        .expect_err("mock doesn't implement embed — default must reject");
    match err {
        EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("embed"), "err msg must name the task: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

#[test]
fn embed_batch_default_loops_embed_and_propagates_error() {
    // Default embed_batch calls embed() per text; since Mock's
    // embed returns UnsupportedTask, batch fails on the first
    // text — fail-fast semantics.
    let engine = MockEngine::new();
    let model = load_default(&engine);
    let err = model
        .embed_batch(
            &["one", "two"],
            &cognition_llm::EmbedOptions::default(),
        )
        .expect_err("mock rejects → batch fails on first");
    matches!(err, EngineError::UnsupportedTask(_))
        .then_some(())
        .expect("expected UnsupportedTask propagated from first embed");
}

#[test]
fn embed_options_roundtrip_json() {
    use cognition_llm::{EmbedOptions, PoolingKind};
    let opts = EmbedOptions {
        pooling: PoolingKind::Cls,
        normalize: true,
        max_input_tokens: Some(512),
    };
    let json = serde_json::to_string(&opts).unwrap();
    let back: EmbedOptions = serde_json::from_str(&json).unwrap();
    assert_eq!(opts, back);
    // Kebab-case wire form for the enum.
    assert!(json.contains("\"cls\""), "expected kebab-case pooling: {json}");
}

#[test]
fn embedding_roundtrip_json() {
    use cognition_llm::Embedding;
    let e = Embedding {
        vector: vec![0.1, -0.2, 0.5],
        dimensions: 3,
        input_tokens: 4,
    };
    let json = serde_json::to_string(&e).unwrap();
    let back: Embedding = serde_json::from_str(&json).unwrap();
    assert_eq!(e, back);
}

#[test]
fn types_roundtrip_json() {
    // §54 wire-shape sanity: the public records serialize to
    // JSON and back without loss. Blocks accidental field
    // renames on 0.1 → 0.2 additive bumps.
    use serde_json;
    let opts = GenerationOptions {
        max_output_tokens: Some(64),
        temperature: Some(0.7),
        stop: vec!["</s>".into()],
        ..GenerationOptions::default()
    };
    let json = serde_json::to_string(&opts).unwrap();
    let back: GenerationOptions = serde_json::from_str(&json).unwrap();
    assert_eq!(opts, back);

    let msg = Message::text(Role::User, "hi");
    let back: Message = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
    assert_eq!(msg, back);
}
