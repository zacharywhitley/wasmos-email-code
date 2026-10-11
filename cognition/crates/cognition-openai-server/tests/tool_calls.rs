//! /v1/chat/completions tool-call shape tests.
//!
//! MockEngine doesn't emit ToolCall events, so we plug in a
//! FakeToolCallModel that yields one hard-coded tool call
//! followed by a Finish. Exercises both:
//! - Buffered path: assistant.tool_calls populated on the
//!   response, content=null when there was no text.
//! - Streaming path: delta.tool_calls[] on a chunk, [DONE]
//!   terminator.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::PlainTemplate;
use cognition_llm::{
    engine::{EngineModel, Generation, LlmEngine, Session},
    error::{EngineError, GenerationError},
    resolver::{MapResolver, Registry},
    types::{
        DeviceKind, EngineFeature, EngineInfo, ExecutionRequirements, FinishReason,
        GenerationEvent, GenerationOptions, LoadOptions, MemoryInfo, Message, ModelRef,
        SessionOptions, SessionStats, SupportDetail, SupportResult, TokenizerRef, ToolCallEvent,
    },
    Cognition,
};
use cognition_openai_server::{router, ChatCompletionResponse, ServerState};
use serde_json::Value;
use tower::ServiceExt;

/// EngineModel whose sessions always emit a single hard-coded
/// tool call and finish. Simplest possible surface that
/// exercises the ToolCall event → delta.tool_calls wiring.
#[derive(Debug)]
struct FakeToolCallModel;

impl EngineModel for FakeToolCallModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(FakeToolCallSession))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef { tri: "tg:tokenizer/fake@0".into() }
    }
}

#[derive(Debug)]
struct FakeToolCallSession;

impl Session for FakeToolCallSession {
    fn generate(
        &mut self,
        _msgs: &[Message],
        _opts: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        Ok(Box::new(FakeToolCallGeneration { cursor: 0 }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}

#[derive(Debug)]
struct FakeToolCallGeneration {
    cursor: usize,
}

impl Generation for FakeToolCallGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        let out = match self.cursor {
            0 => Some(GenerationEvent::ToolCall(ToolCallEvent {
                id: "call_abc123".into(),
                name: "get_weather".into(),
                arguments: br#"{"location":"SF"}"#.to_vec(),
                arguments_media_type: "application/json".into(),
            })),
            1 => Some(GenerationEvent::Finish(FinishReason::ToolCall)),
            _ => None,
        };
        self.cursor += 1;
        Ok(out)
    }
    fn cancel(&mut self) {}
}

#[derive(Debug, Default)]
struct FakeToolCallEngine;

impl LlmEngine for FakeToolCallEngine {
    fn inspect(&self) -> EngineInfo {
        EngineInfo {
            id: "fake-tool-call".into(),
            version: "0.1.0".into(),
            formats: vec!["application/vnd.fake".into()],
            architectures: vec!["fake".into()],
            devices: vec![DeviceKind::Cpu],
            features: vec![EngineFeature::Streaming],
        }
    }

    fn supports(&self, _model: &ModelRef, _req: &ExecutionRequirements) -> SupportResult {
        SupportResult::Supported(SupportDetail {
            score: 50,
            device: DeviceKind::Cpu,
            estimated_memory: Some(0),
            features: vec![EngineFeature::Streaming],
        })
    }

    fn load(
        &self,
        _artifact: &[u8],
        _options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        Ok(Box::new(FakeToolCallModel))
    }
}

fn state_with_tool_model(name: &str) -> Arc<ServerState> {
    let mut resolver = MapResolver::new();
    resolver.insert(name, b"nonempty".to_vec());
    let chat_runtime = Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(FakeToolCallEngine),
        Arc::new(resolver),
    )));
    let mut state = ServerState::new().with_chat_runtime(chat_runtime);
    state.add_model(name, Box::new(FakeToolCallModel), Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

async fn post_json(app: axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&bytes)));
    (status, parsed)
}

#[tokio::test]
async fn buffered_response_populates_tool_calls_on_assistant_message() {
    let state = state_with_tool_model("tools");
    let app = router(state);
    let (status, body) = post_json(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "tools",
            "messages": [{"role": "user", "content": "what's the weather?"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: ChatCompletionResponse = serde_json::from_value(body).unwrap();
    let choice = &resp.choices[0];
    assert_eq!(choice.finish_reason.as_deref(), Some("tool_calls"));
    // Fake emitted no text — assistant.content must be null.
    assert!(
        choice.message.content.is_none(),
        "content must be null on pure tool-call turn: got {:?}",
        choice.message.content
    );
    let tool_calls = choice.message.tool_calls.as_ref().expect("tool_calls populated");
    assert_eq!(tool_calls.len(), 1);
    let call = &tool_calls[0];
    assert_eq!(call.id.as_deref(), Some("call_abc123"));
    assert_eq!(call.ty.as_deref(), Some("function"));
    assert_eq!(call.index, Some(0));
    let f = call.function.as_ref().expect("function populated");
    assert_eq!(f.name.as_deref(), Some("get_weather"));
    assert_eq!(f.arguments.as_deref(), Some(r#"{"location":"SF"}"#));
}

#[tokio::test]
async fn streaming_response_emits_tool_calls_delta_chunk() {
    let state = state_with_tool_model("tools");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "model": "tools",
                        "messages": [{"role": "user", "content": "weather?"}],
                        "stream": true
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("\"tool_calls\""), "stream must carry tool_calls: {body}");
    assert!(body.contains("call_abc123"), "stream must carry call id: {body}");
    assert!(body.contains("get_weather"), "stream must carry function name: {body}");
    assert!(body.contains("SF"), "stream must carry arguments: {body}");
    assert!(body.contains("\"finish_reason\":\"tool_calls\""), "finish frame: {body}");
    assert!(body.contains("[DONE]"));
}
