//! Auth middleware integration tests.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::PlainTemplate;
use cognition_llm::{
    Cognition, EngineModel, LlmEngine, LoadOptions, MapResolver, MockEngine, Registry,
};
use cognition_openai_server::{router, AuthPolicy, ServerState};
use serde_json::Value;
use tower::ServiceExt;

fn state_with_auth(policy: AuthPolicy) -> Arc<ServerState> {
    let mut resolver = MapResolver::new();
    resolver.insert("mock", b"nonempty".to_vec());
    let chat_runtime = Arc::new(Cognition::from_registry(Registry::new(
        Arc::new(MockEngine::new()),
        Arc::new(resolver),
    )));
    let mut state = ServerState::new()
        .with_auth(policy)
        .with_chat_runtime(chat_runtime);
    let engine = MockEngine::new();
    let model: Box<dyn EngineModel> = engine
        .load(b"nonempty", &LoadOptions::default())
        .unwrap();
    state.add_model("mock", model, Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

async fn get_with_auth(
    app: axum::Router,
    path: &str,
    bearer: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method("GET").uri(path);
    if let Some(t) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app
        .oneshot(builder.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn post_with_auth(
    app: axum::Router,
    path: &str,
    body: Value,
    bearer: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app
        .oneshot(
            builder
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn open_policy_accepts_requests_without_auth_header() {
    let state = state_with_auth(AuthPolicy::Open);
    let app = router(state);
    let (status, _) = get_with_auth(app, "/v1/models", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn bearer_policy_rejects_missing_auth_header() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (status, body) = get_with_auth(app, "/v1/models", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let err = body.get("error").expect("openai error envelope");
    assert_eq!(err.get("code").and_then(|v| v.as_str()), Some("invalid_api_key"));
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("missing"), "err must explain: {msg}");
}

#[tokio::test]
async fn bearer_policy_rejects_wrong_scheme() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bearer_policy_rejects_unknown_token() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (status, body) = get_with_auth(app, "/v1/models", Some("sk-wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let err = body.get("error").expect("openai error envelope");
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("not recognized"), "err msg: {msg}");
}

#[tokio::test]
async fn bearer_policy_accepts_allowlisted_token() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (status, _) = get_with_auth(app, "/v1/models", Some("sk-good")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn health_bypasses_auth() {
    // /health must be reachable without a token — load
    // balancers probe it without carrying application creds.
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (status, _) = get_with_auth(app, "/health", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn callback_policy_can_accept_dynamic_tokens() {
    let state = state_with_auth(AuthPolicy::callback(|token| {
        if token.starts_with("valid-") {
            Ok(())
        } else {
            Err("must start with valid-".into())
        }
    }));
    let app = router(state);
    let (accept, _) = get_with_auth(app.clone(), "/v1/models", Some("valid-alpha")).await;
    assert_eq!(accept, StatusCode::OK);
    let (reject, body) = get_with_auth(app, "/v1/models", Some("invalid-thing")).await;
    assert_eq!(reject, StatusCode::UNAUTHORIZED);
    let msg = body
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("must start with"), "cb reason surfaced: {msg}");
}

#[tokio::test]
async fn auth_applies_to_chat_completions() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (reject_status, _) = post_with_auth(
        app.clone(),
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock",
            "messages": [{"role": "user", "content": "hi"}]
        }),
        None,
    )
    .await;
    assert_eq!(reject_status, StatusCode::UNAUTHORIZED);

    let (accept_status, _) = post_with_auth(
        app,
        "/v1/chat/completions",
        serde_json::json!({
            "model": "mock",
            "messages": [{"role": "user", "content": "hi"}]
        }),
        Some("sk-good"),
    )
    .await;
    assert_eq!(accept_status, StatusCode::OK);
}

#[tokio::test]
async fn auth_applies_to_ollama_routes() {
    let state = state_with_auth(AuthPolicy::bearer(["sk-good".into()]));
    let app = router(state);
    let (status, _) = get_with_auth(app, "/api/tags", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "Ollama routes also gated");
}
