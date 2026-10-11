//! /v1/embeddings integration tests. MockEngine's embed
//! defaults to UnsupportedTask so we cover both:
//! - Real handler shape with a fake EmbedModel that supports embed.
//! - Graceful error mapping when the underlying model doesn't.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_language::PlainTemplate;
use cognition_llm::{
    engine::{EngineModel, LlmEngine, Session},
    error::EngineError,
    types::{EmbedOptions, Embedding, LoadOptions, MemoryInfo, SessionOptions, TokenizerRef},
    MockEngine,
};
use cognition_openai_server::{router, EmbeddingResponse, ServerState};
use serde_json::Value;
use tower::ServiceExt;

/// A fake EngineModel whose embed / embed_batch return a
/// deterministic embedding derived from the input text's
/// length + character sum. Used to exercise the /v1/embeddings
/// happy path without a real inference stack.
#[derive(Debug)]
struct FakeEmbedModel;

impl EngineModel for FakeEmbedModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Err(EngineError::UnsupportedTask("chat: FakeEmbedModel is embed-only".into()))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef { tri: "tg:tokenizer/fake@0".into() }
    }
    fn embed(&self, text: &str, _o: &EmbedOptions) -> Result<Embedding, EngineError> {
        // 4-dim vector: [len, char_sum_low, char_sum_high, 0].
        // Deterministic + testable.
        let len = text.len() as f32;
        let sum: u32 = text.chars().map(|c| c as u32).sum();
        Ok(Embedding {
            vector: vec![len, (sum & 0xffff) as f32, (sum >> 16) as f32, 0.0],
            dimensions: 4,
            input_tokens: text.split_whitespace().count() as u64,
        })
    }
}

fn state_with_fake_embed(name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    state.add_model(name, Box::new(FakeEmbedModel), Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

fn state_with_mock(name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    let engine = MockEngine::new();
    let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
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
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("body not JSON: {}", String::from_utf8_lossy(&bytes)));
    (status, parsed)
}

#[tokio::test]
async fn single_string_input_returns_one_embedding() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": "hello world"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: EmbeddingResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.object, "list");
    assert_eq!(resp.model, "emb-model");
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.data[0].object, "embedding");
    assert_eq!(resp.data[0].index, 0);
    assert_eq!(resp.data[0].embedding.len(), 4);
    // Fake model puts text.len() at index 0
    assert_eq!(resp.data[0].embedding[0], 11.0);
    // "hello world" — 2 whitespace-split tokens
    assert_eq!(resp.usage.prompt_tokens, 2);
    assert_eq!(resp.usage.total_tokens, 2);
}

#[tokio::test]
async fn batch_input_returns_one_embedding_per_prompt_in_order() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": ["a", "bb", "ccc"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let resp: EmbeddingResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.data.len(), 3);
    for (i, obj) in resp.data.iter().enumerate() {
        assert_eq!(obj.index, i);
    }
    // Fake model: dim0 = text.len(), so we can verify order
    // was preserved.
    assert_eq!(resp.data[0].embedding[0], 1.0);
    assert_eq!(resp.data[1].embedding[0], 2.0);
    assert_eq!(resp.data[2].embedding[0], 3.0);
}

#[tokio::test]
async fn empty_batch_returns_400() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": []
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").expect("openai error envelope");
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("at least one"), "err must explain: {msg}");
}

#[tokio::test]
async fn token_id_input_shape_rejected_with_targeted_error() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": [1, 2, 3, 4, 5]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").expect("openai error envelope");
    assert_eq!(
        err.get("type").and_then(|v| v.as_str()),
        Some("invalid_request_error")
    );
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("token-ID"), "err must name the shape: {msg}");
}

#[tokio::test]
async fn base64_encoding_format_rejected_until_implemented() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": "hi",
            "encoding_format": "base64"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").expect("openai error envelope");
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("base64"), "err must name the format: {msg}");
    assert!(msg.contains("float"), "err must suggest the alternative: {msg}");
}

#[tokio::test]
async fn float_encoding_format_is_accepted_explicitly() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, _body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": "hi",
            "encoding_format": "float"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_model_returns_404() {
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "does-not-exist",
            "input": "hi"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err = body.get("error").expect("openai error envelope");
    assert_eq!(err.get("type").and_then(|v| v.as_str()), Some("model_not_found"));
}

#[tokio::test]
async fn model_that_does_not_embed_returns_400_with_engine_message() {
    // MockEngine's embed default is UnsupportedTask. The server
    // must translate that to a 400 with the engine's message
    // preserved so callers can diagnose.
    let state = state_with_mock("mock-model");
    let app = router(state);
    let (status, body) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "mock-model",
            "input": "hi"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let err = body.get("error").expect("openai error envelope");
    assert_eq!(
        err.get("type").and_then(|v| v.as_str()),
        Some("invalid_request_error")
    );
    let msg = err.get("message").and_then(|v| v.as_str()).unwrap_or("");
    assert!(msg.contains("embed"), "err must preserve engine message: {msg}");
}

#[tokio::test]
async fn optional_fields_dimensions_and_user_are_accepted() {
    // OpenAI sends `dimensions` (Matryoshka projection) and
    // `user` (opaque tenant id). Server currently ignores
    // both but must accept them without erroring.
    let state = state_with_fake_embed("emb-model");
    let app = router(state);
    let (status, _) = json_post(
        app,
        "/v1/embeddings",
        serde_json::json!({
            "model": "emb-model",
            "input": "hi",
            "dimensions": 256,
            "user": "tenant-42"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
