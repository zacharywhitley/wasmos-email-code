//! End-to-end integration test for the composed-guest chat
//! completion route.
//!
//! Requires the `composed-guest` feature + a pre-built
//! `dist/text-generation.via-mock.composed.wasm`.  Skips
//! gracefully otherwise so the standard `cargo test` sweep
//! isn't gated on the wasm toolchain.
//!
//! Build the fixture:
//!
//!     cargo component build --release --target wasm32-wasip2 \\
//!       -p text-generation-llm-adapter -p mock-llm-runtime-component
//!     cargo run -p text-generation-runner --bin compose-via-mock --release
//!
//! Then:
//!
//!     cargo test -p cognition-openai-server --features composed-guest \\
//!       --test via_composed_guest

#![cfg(feature = "composed-guest")]

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_openai_server::{
    router, ChatCompletionResponse, ComposedGuestChatState, ServerState,
};
use text_generation_runner::host::ComposedGuestHost;
use tower::ServiceExt;

fn dist_dir() -> PathBuf {
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root.join("dist")
}

fn composed_wasm_path() -> PathBuf {
    dist_dir().join("text-generation.via-mock.composed.wasm")
}

fn scripted_composed_wasm_path() -> PathBuf {
    dist_dir().join("text-generation.via-scripted.composed.wasm")
}

fn openai_remote_composed_wasm_path() -> PathBuf {
    dist_dir().join("text-generation.via-openai-remote.composed.wasm")
}

/// Spin up a mock OpenAI-compat `/v1/chat/completions` server on
/// 127.0.0.1:0 (random free port).  Returns `(base_url, join_handle)`;
/// the handle keeps the server alive for the test's duration.
async fn spawn_mock_openai_endpoint() -> (String, tokio::task::JoinHandle<()>) {
    use axum::response::IntoResponse;
    use axum::routing::post;
    async fn handler(
        axum::Json(_body): axum::Json<serde_json::Value>,
    ) -> impl IntoResponse {
        axum::Json(serde_json::json!({
            "id": "chatcmpl-mock",
            "object": "chat.completion",
            "created": 0,
            "model": "mock-remote",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "MOCKREPLYMARKER answer"
                },
                "finish_reason": "stop"
            }]
        }))
    }
    let app = axum::Router::new().route("/v1/chat/completions", post(handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock openai listener");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn composed_guest_route_echoes_user_words_end_to_end() {
    let path = composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(
        ServerState::new().with_composed_guest(chat_state),
    );
    let app = router(state);

    let body = serde_json::json!({
        "model": "composed-mock",
        "messages": [
            {"role": "user", "content": "hello world foo"}
        ]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let parsed: ChatCompletionResponse =
        serde_json::from_slice(&bytes).expect("valid response body");

    assert_eq!(parsed.object, "chat.completion");
    assert_eq!(parsed.choices.len(), 1);
    let choice = &parsed.choices[0];
    assert_eq!(choice.message.role, "assistant");
    let text = choice.message.content.as_deref().unwrap_or("");
    // Mock echoes the user turn one word per token event; the
    // adapter concatenates the tokens.  Expected text:
    // "helloworldfoo" (no separators between tokens).
    assert!(text.contains("hello"), "expected `hello` in reply: {text:?}");
    assert!(text.contains("world"), "expected `world` in reply: {text:?}");
    assert!(text.contains("foo"), "expected `foo` in reply: {text:?}");
    assert_eq!(choice.finish_reason.as_deref(), Some("stop"));
}

/// Substituting the scripted satisfier for the mock in the
/// compose step produces different observable behavior at
/// /v1/chat/completions — no code change above the SPI.
/// Confirms the LLM-engine slot behaves substitutably.
#[tokio::test]
async fn composed_guest_route_yields_different_content_with_scripted_satisfier() {
    let path = scripted_composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: scripted-composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(
        ServerState::new().with_composed_guest(chat_state),
    );
    let app = router(state);

    let body = serde_json::json!({
        "model": "composed-scripted",
        "messages": [{"role": "user", "content": "hello world foo"}]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let parsed: ChatCompletionResponse =
        serde_json::from_slice(&bytes).expect("valid response body");

    let text = parsed.choices[0].message.content.as_deref().unwrap_or("");
    // The scripted satisfier's compiled-in default is
    // "The answer is 42."  Tokens concatenate on the adapter
    // side (no whitespace between token events), so we look
    // for each word verbatim.
    for word in ["The", "answer", "is", "42"] {
        assert!(text.contains(word), "expected {word:?} in {text:?}");
    }
    // And critically, the mock's echo behavior (`hello world
    // foo`) should NOT surface — this is the different-
    // behavior half of the substitutability claim.
    assert!(
        !text.contains("hello"),
        "scripted satisfier must not echo the prompt: {text:?}"
    );
    assert!(
        !text.contains("world"),
        "scripted satisfier must not echo the prompt: {text:?}"
    );
}

/// Multi-turn messages flow through
/// `tegmentum:ai-chat/text-generation-chat.generate-chat` — a
/// [system, user, assistant, user] history reaches the
/// composed guest as a structured list rather than being
/// flattened to the last user message.  The mock satisfier
/// echoes only the LAST user turn's words (its
/// `last_user_text` decoder is by design), so the LATEST
/// user marker must appear in the response and the earlier
/// user marker must NOT (echoing an earlier turn would mean
/// the mock read the wrong message off the list).
#[tokio::test]
async fn multi_turn_messages_flow_through_composed_guest() {
    let path = composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    let body = serde_json::json!({
        "model": "composed",
        "messages": [
            {"role": "system",    "content": "SYSTEM_INSTRUCTION"},
            {"role": "user",      "content": "USERTURN_ONE"},
            {"role": "assistant", "content": "ASSISTANT_REPLY"},
            {"role": "user",      "content": "USERTURN_TWO"}
        ]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    assert_eq!(
        status,
        StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&bytes)
    );
    let parsed: ChatCompletionResponse =
        serde_json::from_slice(&bytes).expect("valid response body");
    let text = parsed.choices[0].message.content.as_deref().unwrap_or("");
    assert!(
        text.contains("USERTURN_TWO"),
        "expected mock to echo the LAST user turn, got: {text:?}"
    );
    assert!(
        !text.contains("USERTURN_ONE"),
        "mock echoed a prior user turn (should have echoed only last): {text:?}"
    );
    assert!(
        !text.contains("ASSISTANT_REPLY"),
        "mock echoed an assistant turn: {text:?}"
    );
}

/// GET /health reports composed-guest state so ops can
/// confirm which chat path is wired without hitting
/// `/v1/chat/completions`.
#[tokio::test]
async fn health_reports_composed_guest_wiring() {
    let path = composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host).with_model_id("mock-composed"));

    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/health")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("GET /health");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
    assert_eq!(body["status"].as_str(), Some("ok"));
    assert_eq!(body["chat_path"].as_str(), Some("composed-guest"));
    assert_eq!(body["composed_model_id"].as_str(), Some("mock-composed"));
    assert_eq!(body["auth"].as_str(), Some("open"));
    let models = body["models"].as_array().expect("models is array");
    let ids: Vec<&str> = models.iter().filter_map(|v| v.as_str()).collect();
    assert!(
        ids.contains(&"mock-composed"),
        "expected composed model_id in health.models, got {ids:?}"
    );
}

/// A composed guest registered with an explicit model id
/// shows up under GET /v1/models and GET /v1/models/:id so
/// callers who enumerate the endpoint discover the composed
/// path.  Default id is "composed"; with_model_id overrides.
#[tokio::test]
async fn composed_guest_is_advertised_on_models_endpoint() {
    let path = composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host).with_model_id("mock-composed"));

    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    // GET /v1/models returns a list including the composed entry.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("GET /v1/models");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let list: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
    let data = list["data"].as_array().expect("data is an array");
    let ids: Vec<&str> = data.iter().filter_map(|m| m["id"].as_str()).collect();
    assert!(
        ids.contains(&"mock-composed"),
        "expected composed guest in /v1/models, got {ids:?}"
    );

    // The composed entry's owned_by marks it as composed rather
    // than a Rust-native slot — lets clients tell them apart.
    let entry = data
        .iter()
        .find(|m| m["id"].as_str() == Some("mock-composed"))
        .expect("composed entry present");
    assert_eq!(entry["owned_by"].as_str(), Some("cognition-composed"));

    // GET /v1/models/mock-composed returns the same entry.
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models/mock-composed")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("GET /v1/models/mock-composed");
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let entry: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
    assert_eq!(entry["id"].as_str(), Some("mock-composed"));
    assert_eq!(entry["owned_by"].as_str(), Some("cognition-composed"));
}

/// `stream: true` on the composed-guest route returns a true
/// incremental OpenAI-shaped SSE stream — each token yielded
/// by the guest's `stream-generation` resource becomes its own
/// SSE frame instead of the whole response being buffered and
/// flushed at once.  Mock echoes each word as a separate
/// Token event, so the mock's user-turn "hello world foo"
/// produces at least three content-delta frames (one per
/// word).
#[tokio::test]
async fn composed_guest_route_stream_true_yields_sse_frames() {
    let path = composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm).expect("build ComposedGuestHost");
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(
        ServerState::new().with_composed_guest(chat_state),
    );
    let app = router(state);

    let body = serde_json::json!({
        "model": "composed-mock",
        "messages": [{"role": "user", "content": "hello world foo"}],
        "stream": true
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK);

    let ctype = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        ctype.starts_with("text/event-stream"),
        "expected SSE content-type, got {ctype:?}"
    );

    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    let text = std::str::from_utf8(&bytes).expect("utf-8 body");

    // The opening frame carries `role: "assistant"` + an empty
    // content string.  Subsequent frames each carry a content
    // delta.  The mock satisfier echoes each word of the user
    // turn ("hello world foo") as its own Token event, so with
    // true incremental streaming EACH word must land in its
    // own SSE frame — not batched into one content string.
    assert!(
        text.contains(r#""role":"assistant""#),
        "expected opening frame with role: assistant, got:\n{text}"
    );
    for word in ["hello", "world", "foo"] {
        let quoted = format!(r#""content":"{word}""#);
        let quoted_leading_space = format!(r#""content":" {word}""#);
        assert!(
            text.contains(&quoted) || text.contains(&quoted_leading_space),
            "expected token piece {word:?} as its own SSE frame, got:\n{text}"
        );
    }
    assert!(
        text.contains(r#""finish_reason":"stop""#)
            || text.contains(r#""finish_reason":"length""#),
        "expected a terminal chunk with a finish_reason, got:\n{text}"
    );
    assert!(
        text.contains("data: [DONE]"),
        "expected [DONE] sentinel, got:\n{text}"
    );
    // Frame accounting: opening + one per word + terminal + [DONE]
    // — five SSE frames minimum.  A buffered path would produce
    // exactly 3 frames (opening + one content batch + terminal +
    // DONE = 4), so ≥5 asserts the incremental shape.
    let frame_count = text.match_indices("data: ").count();
    assert!(
        frame_count >= 5,
        "expected ≥5 SSE frames (opening + 3 words + terminal + DONE), got {frame_count}:\n{text}"
    );
}

/// Tool calls flow through `chat-event.tool-call` on the
/// composed guest and surface as `message.tool_calls[]` +
/// `finish_reason: "tool_calls"` on the OpenAI-shaped
/// response.  The scripted satisfier's SCRIPTED_LLM_TOOL_CALL
/// env var drives it to emit a canned tool call before any
/// text so the whole path is testable in-tree.
#[tokio::test]
async fn tool_calls_flow_through_composed_guest() {
    let path = scripted_composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: scripted-composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }
    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm)
        .expect("build ComposedGuestHost")
        .with_env(vec![
            (
                "SCRIPTED_LLM_TOOL_CALL".into(),
                r#"get_weather|{"city":"Paris"}"#.into(),
            ),
            // Empty text response so the assistant turn is
            // tool-call-only (matches the common OpenAI shape).
            ("SCRIPTED_LLM_RESPONSE".into(), "".into()),
        ]);
    let chat_state = Arc::new(ComposedGuestChatState::new(host));

    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    let body = serde_json::json!({
        "model": "composed-scripted",
        "messages": [{"role": "user", "content": "what is the weather in Paris?"}]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    assert_eq!(
        status,
        StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&bytes)
    );
    let parsed: ChatCompletionResponse =
        serde_json::from_slice(&bytes).expect("valid response body");
    let choice = &parsed.choices[0];
    assert_eq!(
        choice.finish_reason.as_deref(),
        Some("tool_calls"),
        "expected tool_calls finish_reason, got: {choice:?}"
    );
    let tool_calls = choice
        .message
        .tool_calls
        .as_ref()
        .expect("assistant message must carry tool_calls");
    assert_eq!(tool_calls.len(), 1, "expected exactly one tool call");
    let tc = &tool_calls[0];
    assert_eq!(tc.ty.as_deref(), Some("function"));
    let func = tc.function.as_ref().expect("function payload");
    assert_eq!(func.name.as_deref(), Some("get_weather"));
    assert_eq!(func.arguments.as_deref(), Some(r#"{"city":"Paris"}"#));
    // Content should be None (tool-call-only assistant turn).
    assert!(
        choice.message.content.is_none() || choice.message.content.as_deref() == Some(""),
        "expected empty content on tool-call-only turn, got: {:?}",
        choice.message.content
    );
}

/// The openai-remote satisfier — an HTTP delegate that POSTs
/// each chat completion to a downstream OpenAI-compatible
/// endpoint — composes through wasmos-compose (as of
/// 189169b9) and hosts end-to-end when the host provides a
/// wasi:http linker + `OPENAI_API_BASE` env pointing at a
/// live endpoint.  This test spins up an in-process mock
/// endpoint, wires the composed guest at it via
/// `ComposedGuestHost::with_env`, drives a chat completion,
/// and verifies the mock's canned marker appears in the
/// response body.
#[tokio::test]
async fn openai_remote_composed_guest_hits_wasi_http_endpoint() {
    let path = openai_remote_composed_wasm_path();
    if !path.exists() {
        eprintln!(
            "SKIP: openai-remote composed guest not built yet — expected {}",
            path.display()
        );
        return;
    }

    let (mock_base, _mock_handle) = spawn_mock_openai_endpoint().await;

    let composed_wasm = std::fs::read(&path).expect("read composed wasm");
    let host = ComposedGuestHost::new(&composed_wasm)
        .expect("build ComposedGuestHost")
        .with_env(vec![
            ("OPENAI_API_BASE".into(), mock_base),
            ("OPENAI_API_KEY".into(), "sk-test-marker".into()),
            ("OPENAI_MODEL".into(), "mock-remote".into()),
        ]);
    let chat_state = Arc::new(ComposedGuestChatState::new(host));
    let state = Arc::new(ServerState::new().with_composed_guest(chat_state));
    let app = router(state);

    let body = serde_json::json!({
        "model": "mock-remote",
        "messages": [{"role": "user", "content": "please echo"}]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("oneshot");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    assert_eq!(
        status,
        StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&bytes)
    );
    let parsed: ChatCompletionResponse =
        serde_json::from_slice(&bytes).expect("valid response body");
    let text = parsed.choices[0].message.content.as_deref().unwrap_or("");
    assert!(
        text.contains("MOCKREPLYMARKER"),
        "expected mock endpoint's reply marker in composed-guest response, got: {text:?}"
    );
    assert_eq!(parsed.choices[0].finish_reason.as_deref(), Some("stop"));
}
