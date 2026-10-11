//! §28 Ollama-compat integration tests via
//! tower::ServiceExt::oneshot — no live socket.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::PlainTemplate;
use cognition_llm::{EngineModel, LlmEngine, LoadOptions, MockEngine};
use cognition_openai_server::{router, ServerState};
use serde_json::Value;
use tower::ServiceExt;

fn make_state(model_name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    let engine = MockEngine::new();
    let model: Box<dyn EngineModel> = engine
        .load(b"nonempty", &LoadOptions::default())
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
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        panic!("body was not JSON: {}", String::from_utf8_lossy(&bytes))
    });
    (status, parsed)
}

async fn raw_post(
    app: axum::Router,
    path: &str,
    body: Value,
) -> (StatusCode, String, Option<String>) {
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
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned(), content_type)
}

#[tokio::test]
async fn tags_lists_registered_models() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/tags")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    let models = parsed
        .get("models")
        .and_then(|v| v.as_array())
        .expect("`models` array");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].get("name").and_then(|v| v.as_str()), Some("qwen3-4b"));
}

#[tokio::test]
async fn chat_non_streaming_returns_ollama_shape() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/chat",
        serde_json::json!({
            "model": "qwen3-4b",
            "stream": false,
            "messages": [{"role": "user", "content": "hello world foo"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.get("model").and_then(|v| v.as_str()), Some("qwen3-4b"));
    assert_eq!(body.get("done").and_then(|v| v.as_bool()), Some(true));
    let content = body
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(content.contains("hello"));
    assert!(content.contains("world"));
}

#[tokio::test]
async fn chat_streaming_returns_ndjson() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    // Default stream (Ollama = true when omitted).
    let (status, body, content_type) = raw_post(
        app,
        "/api/chat",
        serde_json::json!({
            "model": "qwen3-4b",
            "messages": [{"role": "user", "content": "one two three"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.as_deref().is_some_and(|c| c.contains("application/x-ndjson")),
        "content-type must be ndjson, got {content_type:?}"
    );
    // Each line must parse as a valid Ollama chat chunk.
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 2, "must have at least data + done frames");
    let mut saw_done = false;
    for line in &lines {
        if line.is_empty() {
            continue;
        }
        let obj: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("chunk not JSON: {e} ({line:?})"));
        assert!(obj.get("model").is_some(), "chunk must carry model: {line}");
        if obj.get("done").and_then(|v| v.as_bool()) == Some(true) {
            saw_done = true;
        }
    }
    assert!(saw_done, "must include a done=true terminal chunk");
    // Text content should carry the mock's per-word events.
    let joined = lines.join(" ");
    for w in ["one", "two", "three"] {
        assert!(joined.contains(w), "stream missing {w:?}");
    }
}

#[tokio::test]
async fn chat_unknown_model_returns_404_json() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/chat",
        serde_json::json!({
            "model": "does-not-exist",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
    assert!(err.contains("does-not-exist"), "err must name model: {err}");
}

#[tokio::test]
async fn chat_unknown_role_returns_400() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/chat",
        serde_json::json!({
            "model": "qwen3-4b",
            "stream": false,
            "messages": [{"role": "wizard", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").and_then(|v| v.as_str()).unwrap_or("");
    assert!(err.contains("wizard"), "err must name role: {err}");
}

#[tokio::test]
async fn generate_endpoint_treats_prompt_as_raw() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/generate",
        serde_json::json!({
            "model": "qwen3-4b",
            "stream": false,
            "prompt": "hello world foo"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
    assert!(response.contains("hello"));
    assert!(response.contains("world"));
    assert!(response.contains("foo"));
    assert_eq!(body.get("done").and_then(|v| v.as_bool()), Some(true));
}

#[tokio::test]
async fn generate_with_system_applies_template() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/generate",
        serde_json::json!({
            "model": "qwen3-4b",
            "stream": false,
            "system": "be helpful",
            "prompt": "hello"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
    // PlainTemplate prepends "System: be helpful\nUser: hello\n
    // Assistant: " — mock echoes all words including "System"
    // and "helpful" back.
    assert!(response.contains("hello"), "response missing 'hello': {response}");
}

#[tokio::test]
async fn generate_num_predict_caps_output() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/generate",
        serde_json::json!({
            "model": "qwen3-4b",
            "stream": false,
            "prompt": "one two three four five",
            "options": { "num_predict": 2 }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
    // Mock caps at 2 words when max_output_tokens=2 → "onetwo"
    assert!(!response.contains("three"), "num_predict=2 must cap: {response}");
}

#[tokio::test]
async fn version_endpoint_returns_cognition_prefix() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/version")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 4 * 1024).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    let v = json.get("version").and_then(|s| s.as_str()).unwrap();
    assert!(
        v.starts_with("cognition/"),
        "expected `cognition/<ver>`, got {v}"
    );
}

#[tokio::test]
async fn show_endpoint_returns_model_metadata() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/api/show",
        serde_json::json!({ "name": "qwen3-4b" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["model_info"]["id"].as_str(),
        Some("qwen3-4b"),
        "body: {body}"
    );
    assert!(body.get("modelfile").is_some());
    assert!(body.get("details").is_some());
}

#[tokio::test]
async fn show_endpoint_404s_unknown_model() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, _body) = json_post(
        app,
        "/api/show",
        serde_json::json!({ "name": "does-not-exist" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn show_endpoint_400s_missing_name_and_model() {
    let state = make_state("qwen3-4b");
    let app = router(state);
    let (status, _body) = json_post(app, "/api/show", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
