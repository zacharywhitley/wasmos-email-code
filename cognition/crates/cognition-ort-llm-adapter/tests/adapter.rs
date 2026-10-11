//! Adapter-shape tests for OrtLlmEngine via NoopBackend.

use cognition_llm::{
    engine::LlmEngine, DeviceKind, EngineFeature, ExecutionRequirements, GenerationOptions,
    LoadOptions, Message, ModelRef, Role, SessionOptions, SupportResult, Task,
};
use cognition_ort_llm_adapter::{NoopBackend, OrtLlmEngine};

fn engine() -> OrtLlmEngine<NoopBackend> {
    OrtLlmEngine::new(NoopBackend::new())
}

#[test]
fn inspect_reports_ort_llm_shape() {
    let info = engine().inspect();
    assert!(info.id.starts_with("cognition.ort-llm/"), "id: {}", info.id);
    assert!(
        info.formats.iter().any(|f| f == "application/onnx"),
        "must advertise ONNX format"
    );
    assert!(info.features.contains(&EngineFeature::Streaming));
    assert!(info.devices.contains(&DeviceKind::Cpu));
    assert!(info.devices.contains(&DeviceKind::Gpu));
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
        .expect("ort llm must support chat/text-generation/embedding");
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
fn load_rejects_empty_artifact() {
    let err = engine()
        .load(&[], &LoadOptions::default())
        .expect_err("empty artifact must be rejected");
    matches!(err, cognition_llm::error::EngineError::InvalidInput(_))
        .then_some(())
        .expect("empty artifact should surface as InvalidInput");
}

#[test]
fn load_accepts_non_empty_artifact() {
    let model = engine()
        .load(b"synthetic-onnx-bytes", &LoadOptions::default())
        .unwrap();
    let mem = model.memory_usage();
    assert_eq!(mem.weights, Some(20), "noop reports artifact length as weights");
    assert!(!model.tokenizer_ref().tri.is_empty());
}

#[test]
fn session_generate_surfaces_deferred_wiring_error() {
    let model = engine()
        .load(b"synthetic-onnx-bytes", &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let messages = vec![Message::text(Role::User, "hi")];
    let err = session
        .generate(&messages, &GenerationOptions::default())
        .unwrap_err();
    match err {
        cognition_llm::error::GenerationError::EngineFailure(msg) => {
            assert!(msg.contains("ort-genai"), "err must name the wiring gap: {msg}");
        }
        other => panic!("expected EngineFailure, got {other:?}"),
    }
}

#[test]
fn session_generate_rejects_missing_user_text() {
    let model = engine()
        .load(b"synthetic-onnx-bytes", &LoadOptions::default())
        .unwrap();
    let mut session = model.create_session(&SessionOptions::default()).unwrap();
    let sys_only = vec![Message::text(Role::System, "just a system prompt")];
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
