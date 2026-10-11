//! Adapter-shape tests for RemoteEngine against ScriptedTransport.
//! Same pattern cognition-ggml-adapter uses with NoopBackend —
//! prove the trait plumbing without networking.

use cognition_llm::{
    engine::LlmEngine, DeviceKind, EngineFeature, ExecutionRequirements, FinishReason,
    GenerationEvent, GenerationOptions, LoadOptions, Message, ModelRef, Role, SessionOptions,
    SupportResult, Task,
};
use cognition_remote_adapter::{
    RemoteEngine, ScriptedResponse, ScriptedTransport, Transport, WebSocketTransport,
    DEFAULT_SUBPROTOCOL,
};

fn engine() -> RemoteEngine<ScriptedTransport> {
    RemoteEngine::new(ScriptedTransport::default())
        .with_default_model("tg:model/scripted/test")
}

// ── Engine-level surface ────────────────────────────────────

#[test]
fn inspect_reports_remote_shape() {
    let info = engine().inspect();
    assert!(info.id.starts_with("cognition.remote/"), "id: {}", info.id);
    assert!(info.devices.contains(&DeviceKind::Remote));
    assert!(info.features.contains(&EngineFeature::Streaming));
    assert!(info.features.contains(&EngineFeature::Cancellation));
}

#[test]
fn supports_chat_generation_and_embedding() {
    for task in [Task::Chat, Task::TextGeneration, Task::Embedding] {
        let req = ExecutionRequirements {
            task,
            device_preference: None,
            require_device: false,
            max_memory: None,
            need_structured_output: false,
            need_streaming: false,
        };
        matches!(
            engine().supports(&ModelRef { tri: "tg:model/scripted/test".into() }, &req),
            SupportResult::Supported(_)
        )
        .then_some(())
        .expect("remote engine must support chat/text-generation/embedding");
    }
}

#[test]
fn supports_rejects_required_non_remote_device() {
    // A caller who insists on local CPU can't use a remote
    // engine — reject up front.
    let req = ExecutionRequirements {
        task: Task::Chat,
        device_preference: Some(DeviceKind::Cpu),
        require_device: true,
        max_memory: None,
        need_structured_output: false,
        need_streaming: false,
    };
    match engine().supports(&ModelRef { tri: "tg:model/x/y".into() }, &req) {
        SupportResult::Unsupported(_) => {}
        SupportResult::Supported(_) => panic!("required Cpu must reject on remote engine"),
    }
}

// ── Load semantics ──────────────────────────────────────────

#[test]
fn load_uses_default_model_when_artifact_empty() {
    let model = engine()
        .load(&[], &LoadOptions::default())
        .expect("empty artifact + default_model set is fine on remote");
    // Model materialized; tokenizer_ref reflects the default.
    let tokref = model.tokenizer_ref();
    assert!(tokref.tri.contains("scripted/test"), "tokref: {}", tokref.tri);
}

#[test]
fn load_treats_utf8_artifact_as_model_id() {
    let model = engine()
        .load(b"tg:model/qwen/qwen3-4b", &LoadOptions::default())
        .expect("UTF-8 bytes route to the transport as a model id");
    let tokref = model.tokenizer_ref();
    assert!(tokref.tri.contains("qwen3-4b"), "tokref: {}", tokref.tri);
}

#[test]
fn load_rejects_non_utf8_artifact() {
    // Non-UTF-8 bytes are neither weights (remote has weights)
    // nor a model name — clear rejection.
    let err = engine()
        .load(&[0xff, 0xfe], &LoadOptions::default())
        .unwrap_err();
    matches!(err, cognition_llm::error::EngineError::InvalidInput(_))
        .then_some(())
        .expect("non-UTF-8 artifact must be InvalidInput");
}

#[test]
fn load_rejects_empty_when_no_default_model() {
    // Engine without a default model + empty artifact → error.
    let bare = RemoteEngine::new(ScriptedTransport::default());
    let err = bare.load(&[], &LoadOptions::default()).unwrap_err();
    matches!(err, cognition_llm::error::EngineError::InvalidInput(_))
        .then_some(())
        .expect("no default + empty artifact must be InvalidInput");
}

// ── Session + generation plumbing ────────────────────────────

fn drain(mut gen: Box<dyn cognition_llm::Generation>) -> Vec<GenerationEvent> {
    let mut events = Vec::new();
    while let Some(e) = gen.next().expect("no mid-stream error") {
        events.push(e);
    }
    events
}

#[test]
fn generate_produces_scripted_response() {
    let e = engine();
    // Enqueue a specific scripted response so we can assert
    // on its content.
    let transport = ScriptedTransport::new("test-scripted");
    transport.enqueue(ScriptedResponse {
        text_chunks: vec!["hello".into(), " world".into()],
        input_tokens: 5,
        output_tokens: 2,
        finish: FinishReason::Stop,
    });
    let e = RemoteEngine::new(transport).with_default_model("m");

    let model = e.load(&[], &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let messages = vec![Message::text(Role::User, "hi")];
    let gen = session.generate(&messages, &GenerationOptions::default()).unwrap();

    let events = drain(gen);
    let text_events: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GenerationEvent::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_events, vec!["hello", " world"]);
    // Session stats accumulated from the transport's usage event.
    let stats = session.stats();
    assert_eq!(stats.input_tokens, 5);
    assert_eq!(stats.output_tokens, 2);

    // Ignore unused `e` binding warning.
    let _ = e;
}

#[test]
fn generate_rejects_missing_user_text() {
    let e = engine();
    let model = e.load(&[], &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let sys_only = vec![Message::text(Role::System, "sys")];
    let err = session
        .generate(&sys_only, &GenerationOptions::default())
        .unwrap_err();
    matches!(
        err,
        cognition_llm::error::GenerationError::InvalidInput(_)
    )
    .then_some(())
    .expect("missing user text must be InvalidInput");
}

#[test]
fn max_output_tokens_caps_scripted_chunks() {
    let transport = ScriptedTransport::new("cap-test");
    transport.enqueue(ScriptedResponse {
        text_chunks: vec!["a".into(), "b".into(), "c".into(), "d".into()],
        input_tokens: 1,
        output_tokens: 4,
        finish: FinishReason::Length,
    });
    let e = RemoteEngine::new(transport).with_default_model("m");
    let model = e.load(&[], &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let messages = vec![Message::text(Role::User, "hi")];
    let opts = GenerationOptions {
        max_output_tokens: Some(2),
        ..GenerationOptions::default()
    };
    let events = drain(session.generate(&messages, &opts).unwrap());
    let text_count = events
        .iter()
        .filter(|e| matches!(e, GenerationEvent::Text(_)))
        .count();
    assert_eq!(text_count, 2);
}

#[test]
fn embed_returns_unsupported_task_for_now() {
    let e = engine();
    let model = e.load(&[], &LoadOptions::default()).unwrap();
    let err = model
        .embed("hi", &cognition_llm::EmbedOptions::default())
        .unwrap_err();
    match err {
        cognition_llm::error::EngineError::UnsupportedTask(msg) => {
            assert!(msg.contains("Transport"), "err must name the gap: {msg}");
        }
        other => panic!("expected UnsupportedTask, got {other:?}"),
    }
}

// ── WebSocketTransport scaffold ────────────────────────────

#[test]
fn websocket_transport_defaults() {
    use cognition_llm::engine::LlmEngine;
    let t = WebSocketTransport::new("wss://api.example.com/chat");
    assert_eq!(t.id(), "websocket");
    assert_eq!(t.subprotocol(), DEFAULT_SUBPROTOCOL);
    assert_eq!(t.url(), "wss://api.example.com/chat");

    // The transport plugs into RemoteEngine cleanly — trait
    // shape matches. Inspect works.
    let engine = RemoteEngine::new(t).with_default_model("m");
    let info = engine.inspect();
    assert!(info.id.contains("websocket"));
}

#[test]
fn websocket_transport_generate_surfaces_wire_error_on_unreachable_host() {
    // Real wire now — a bogus wss://example URL should
    // surface as a NETWORK-side failure (bad DNS, connect
    // refused, TLS refused, or an
    // EngineFailure with an io-shaped message) rather than
    // the old scaffold's "tungstenite deferred" string.
    // Non-websocket builds still yield EngineFailure but
    // with a "built without --features websocket" message.
    use cognition_llm::engine::LlmEngine;
    let engine = RemoteEngine::new(WebSocketTransport::new("wss://example.invalid/chat"))
        .with_default_model("m");
    let model = engine.load(&[], &LoadOptions::default()).unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let messages = vec![Message::text(Role::User, "hi")];
    let err = session
        .generate(&messages, &GenerationOptions::default())
        .unwrap_err();
    match err {
        cognition_llm::error::GenerationError::EngineFailure(_)
        | cognition_llm::error::GenerationError::InvalidInput(_) => {}
        other => panic!("expected EngineFailure or InvalidInput, got {other:?}"),
    }
}

#[test]
fn websocket_transport_with_subprotocol_and_key_builder() {
    let t = WebSocketTransport::new("wss://example/chat")
        .with_api_key("sk-test")
        .with_subprotocol("custom.v2");
    assert_eq!(t.subprotocol(), "custom.v2");
    // Debug output redacts the api key.
    let d = format!("{:?}", t);
    assert!(!d.contains("sk-test"), "api key leaked: {d}");
    assert!(d.contains("redacted"), "expected redaction marker: {d}");
}
