//! /v1/completions integration tests.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::PlainTemplate;
use cognition_llm::{EngineModel, LlmEngine, LoadOptions, MockEngine};
use cognition_openai_server::{router, CompletionResponse, ServerState};
use serde_json::Value;
use tower::ServiceExt;

fn state_with_mock(name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    let engine = MockEngine::new();
    let model: Box<dyn EngineModel> = engine
        .load(b"nonempty", &LoadOptions::default())
        .unwrap();
    state.add_model(name, model, Arc::new(PlainTemplate::default()));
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
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("body not JSON: {}", String::from_utf8_lossy(&bytes)));
    (status, parsed)
}

async fn raw_post(app: axum::Router, path: &str, body: Value) -> (StatusCode, String) {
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
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn text_prompt_returns_completion_shape() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hello world foo"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: CompletionResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.object, "text_completion");
    assert_eq!(resp.model, "mock");
    assert_eq!(resp.choices.len(), 1);
    let choice = &resp.choices[0];
    assert_eq!(choice.index, 0);
    // Mock echoes whitespace-split words; concatenated with
    // no spaces since Mock emits per-word Text events.
    assert!(choice.text.contains("hello"));
    assert!(choice.text.contains("world"));
    assert!(choice.text.contains("foo"));
    assert_eq!(choice.finish_reason.as_deref(), Some("stop"));
    assert!(resp.usage.prompt_tokens > 0);
    assert!(resp.usage.completion_tokens > 0);
}

#[tokio::test]
async fn single_element_batch_prompt_accepted() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, _body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": ["hello world"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn multi_element_batch_prompt_rejected() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": ["hello", "world"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("batch"), "err must name shape: {msg}");
}

#[tokio::test]
async fn token_id_prompt_rejected() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": [1, 2, 3]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("token-ID"), "err must name shape: {msg}");
}

#[tokio::test]
async fn n_greater_than_one_rejected() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hi",
            "n": 3
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("`n`"), "err must name field: {msg}");
}

#[tokio::test]
async fn n_equal_one_accepted() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, _body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hi",
            "n": 1
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_model_returns_404() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "does-not-exist",
            "prompt": "hi"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err = body.get("error").expect("openai error envelope");
    assert_eq!(err.get("type").and_then(|v| v.as_str()), Some("model_not_found"));
}

#[tokio::test]
async fn stop_field_accepts_string_or_array() {
    let state = state_with_mock("mock");
    let app = router(state);
    // Single string.
    let (s1, _) = json_post(
        app.clone(),
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hi",
            "stop": "\n"
        }),
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    // Array.
    let (s2, _) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hi",
            "stop": ["\n\n", "###"]
        }),
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
}

#[tokio::test]
async fn max_tokens_caps_output() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "one two three four five",
            "max_tokens": 2
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: CompletionResponse = serde_json::from_value(body).unwrap();
    let text = &resp.choices[0].text;
    assert!(text.contains("one"));
    assert!(text.contains("two"));
    assert!(!text.contains("three"), "max_tokens=2 must cap: {text}");
}

#[tokio::test]
async fn streaming_returns_sse_frames() {
    let state = state_with_mock("mock");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "model": "mock",
                        "prompt": "one two three",
                        "stream": true
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.starts_with("text/event-stream"), "must be SSE, got {ct:?}");
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("\"object\":\"text_completion\""));
    for w in ["one", "two", "three"] {
        assert!(body.contains(w), "stream missing {w:?}");
    }
    assert!(body.contains("\"finish_reason\":\"stop\""));
    assert!(body.contains("[DONE]"));
}

#[tokio::test]
async fn optional_user_field_accepted() {
    let state = state_with_mock("mock");
    let app = router(state);
    let (status, _) = json_post(
        app,
        "/v1/completions",
        serde_json::json!({
            "model": "mock",
            "prompt": "hi",
            "user": "tenant-99"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

// Silence unused-import if any test doesn't touch this shape.
#[allow(dead_code)]
fn _unused_raw_helper() {
    // just here to keep raw_post reachable if we drop the streaming test later
    let _ = raw_post;
}
