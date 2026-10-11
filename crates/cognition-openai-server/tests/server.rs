//! Integration tests for the OpenAI-compat server. Every test
//! wires a real axum router + MockEngine and drives it via
//! `tower::ServiceExt::oneshot` — no live socket, no client
//! library, so the tests stay in-process and fast.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::{ChatMlTemplate, PlainTemplate};
use cognition_llm::{
    Cognition, EngineModel, LlmEngine, LoadOptions, MapResolver, MockEngine, Registry,
};
use cognition_openai_server::{
    router, ChatCompletionRequest, ChatCompletionResponse, ChatMessage, ModelListResponse,
    ServerState,
};
use serde_json::Value;
use tower::ServiceExt;

fn chat_runtime_for(model_names: &[&str]) -> Arc<Cognition> {
    let mut resolver = MapResolver::new();
    for name in model_names {
        resolver.insert(*name, b"nonempty-mock-artifact".to_vec());
    }
    Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(MockEngine::new()),
        Arc::new(resolver),
    )))
}

fn make_state_with_mock(model_name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new().with_chat_runtime(chat_runtime_for(&[model_name]));
    let engine = MockEngine::new();
    let model: Box<dyn EngineModel> = engine
        .load(b"nonempty-mock-artifact", &LoadOptions::default())
        .expect("mock load");
    state.add_model(model_name, model, Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

async fn json_post(app: axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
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
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        panic!(
            "response body was not JSON: {:?}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

async fn text_get(app: axum::Router, path: &str) -> (StatusCode, String) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn health_returns_ok() {
    let state = ServerState::new();
    let app = router(Arc::new(state));
    let (status, body) = text_get(app, "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"status\":\"ok\""));
}

#[tokio::test]
async fn list_models_returns_registered_names() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, body) = text_get(app, "/v1/models").await;
    assert_eq!(status, StatusCode::OK);
    let list: ModelListResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(list.object, "list");
    assert_eq!(list.data.len(), 1);
    assert_eq!(list.data[0].id, "mock-1");
    assert_eq!(list.data[0].owned_by, "cognition");
}

#[tokio::test]
async fn chat_completions_non_streaming_returns_response() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock-1",
            "messages": [
                {"role": "user", "content": "hello world foo"}
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: ChatCompletionResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.object, "chat.completion");
    assert_eq!(resp.model, "mock-1");
    assert_eq!(resp.choices.len(), 1);
    let choice = &resp.choices[0];
    assert_eq!(choice.message.role, "assistant");
    // Mock emits per-word Text events; the buffered path
    // concatenates them (whitespace is dropped by the mock's
    // split_whitespace).
    let text = choice.message.content.as_deref().unwrap_or("");
    assert!(text.contains("hello"));
    assert!(text.contains("world"));
    assert!(text.contains("foo"));
    assert_eq!(choice.finish_reason.as_deref(), Some("stop"));
    // Usage should be populated from the mock's UsageEvent.
    // PlainTemplate injects `User: ` and `Assistant: ` markers
    // so prompt_tokens is the template-inflated word count,
    // not the raw user-content word count.
    assert!(resp.usage.prompt_tokens > 0);
    assert!(resp.usage.completion_tokens > 0);
    assert_eq!(
        resp.usage.total_tokens,
        resp.usage.prompt_tokens + resp.usage.completion_tokens
    );
}

#[tokio::test]
async fn chat_completions_unknown_model_returns_404_openai_error() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "does-not-exist",
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err = body.get("error").expect("openai-style error envelope");
    assert_eq!(err.get("type").and_then(|v| v.as_str()), Some("model_not_found"));
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("does-not-exist"));
}

#[tokio::test]
async fn chat_completions_rejects_unknown_role() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock-1",
            "messages": [{"role": "wizard", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").expect("openai-style error envelope");
    assert_eq!(
        err.get("type").and_then(|v| v.as_str()),
        Some("invalid_request_error")
    );
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("wizard"), "err must name the offending role: {msg}");
}

#[tokio::test]
async fn chat_completions_streaming_returns_sse_frames() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "model": "mock-1",
                        "messages": [{"role": "user", "content": "one two three"}],
                        "stream": true
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.starts_with("text/event-stream"),
        "streaming response must be SSE, got Content-Type: {content_type:?}"
    );
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    // Must include a role-assistant leading chunk.
    assert!(body.contains("\"role\":\"assistant\""), "missing leading role frame in:\n{body}");
    // Must include each of the mock's word events as content deltas.
    for w in ["one", "two", "three"] {
        assert!(body.contains(w), "streaming body missing word {w:?}:\n{body}");
    }
    // Must include the finish frame + [DONE] sentinel.
    assert!(body.contains("\"finish_reason\":\"stop\""), "missing finish frame:\n{body}");
    assert!(body.contains("[DONE]"), "missing terminal [DONE]:\n{body}");
}

#[tokio::test]
async fn multiple_models_are_addressable_by_name() {
    let mut state = ServerState::new().with_chat_runtime(chat_runtime_for(&["a-model", "b-model"]));
    let engine = MockEngine::new();
    for name in ["a-model", "b-model"] {
        let m = engine
            .load(b"nonempty-mock-artifact", &LoadOptions::default())
            .unwrap();
        state.add_model(name, m, Arc::new(ChatMlTemplate));
    }
    let app = router(Arc::new(state));
    // Route to a-model:
    let (s1, body1) = json_post(
        app.clone(),
        "/v1/chat/completions",
        serde_json::json!({
            "model": "a-model",
            "messages": [{"role": "user", "content": "hello"}]
        }),
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    let r1: ChatCompletionResponse = serde_json::from_value(body1).unwrap();
    assert_eq!(r1.model, "a-model");
    // Route to b-model:
    let (s2, body2) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "b-model",
            "messages": [{"role": "user", "content": "hello"}]
        }),
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    let r2: ChatCompletionResponse = serde_json::from_value(body2).unwrap();
    assert_eq!(r2.model, "b-model");
}

#[tokio::test]
async fn request_ignores_unknown_client_fields() {
    // OpenAI clients sometimes send fields we don't wire (n,
    // logit_bias, presence_penalty). `serde(deny_unknown_fields)`
    // is NOT set on the request struct so these must be
    // silently accepted.
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, _) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock-1",
            "messages": [{"role": "user", "content": "hi"}],
            "n": 2,
            "logit_bias": {"5": -100},
            "presence_penalty": 0.5,
            "user": "opaque-client-id"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn request_ids_are_unique_across_calls() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let mut ids = std::collections::HashSet::new();
    for _ in 0..3 {
        let (_, body) = json_post(
            app.clone(),
            "/v1/chat/completions",
            serde_json::json!({
                "model": "mock-1",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .await;
        let resp: ChatCompletionResponse = serde_json::from_value(body).unwrap();
        assert!(resp.id.starts_with("chatcmpl-"));
        ids.insert(resp.id);
    }
    assert_eq!(ids.len(), 3, "request ids must be unique");
}

#[tokio::test]
async fn request_struct_roundtrips_max_tokens_and_stop() {
    // Build a request that exercises the option fields, confirm
    // it deserializes without loss.
    let req = ChatCompletionRequest {
        model: "mock-1".into(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: Some("hi".into()),
            tool_calls: None,
        }],
        temperature: Some(0.7),
        top_p: Some(0.9),
        max_tokens: Some(2),
        seed: Some(42),
        stream: None,
        stop: Some(vec!["\n\n".into()]),
    };
    let s = serde_json::to_string(&req).unwrap();
    let back: ChatCompletionRequest = serde_json::from_str(&s).unwrap();
    assert_eq!(back.max_tokens, Some(2));
    assert_eq!(back.stop.as_deref(), Some(&["\n\n".to_string()][..]));
    // And a request with max_tokens=2 actually caps the mock's
    // output.
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock-1",
            "messages": [{"role": "user", "content": "one two three four five"}],
            "max_tokens": 2
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: ChatCompletionResponse = serde_json::from_value(body).unwrap();
    let text = resp.choices[0].message.content.as_deref().unwrap_or("");
    // Mock echoes the user turn one word per Text event; the
    // verb path passes the prompt through unmodified.  With
    // max_tokens=2 the mock emits the first two words verbatim
    // and stops before "three".
    assert!(text.contains("one"));
    assert!(text.contains("two"));
    assert!(
        !text.contains("three"),
        "max_tokens=2 must cap output before `three`: got {text:?}"
    );
}

#[tokio::test]
async fn get_model_returns_descriptor() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models/mock-1")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 4 * 1024).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["id"].as_str(), Some("mock-1"));
    assert_eq!(json["object"].as_str(), Some("model"));
    assert_eq!(json["owned_by"].as_str(), Some("cognition"));
}

#[tokio::test]
async fn get_model_404s_unknown() {
    let state = make_state_with_mock("mock-1");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models/not-registered")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
