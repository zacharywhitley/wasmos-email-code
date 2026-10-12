//! End-to-end integration test for /v1/chat/completions
//! routed through the composed ggml-webgpu-consumer.
//!
//! Only compiles under `--features composed-guest` — the
//! `ComposedGuestChatState` + `ServerState::with_composed_guest`
//! surface is behind that feature gate on the library.
#![cfg(feature = "composed-guest")]
//!
//! # What runs
//!
//! 1. Loads
//!    `dist/text-generation.via-ggml-webgpu.composed.wasm`
//!    (produced by
//!    `cargo run -p text-generation-runner --bin compose-via-ggml-webgpu`).
//! 2. Points ComposedGuestHost's model_dir at a temp
//!    directory that contains `model.gguf` (a symlink to
//!    the smallest chat-model fixture).
//! 3. Spins the openai-server axum router in-process
//!    via `tower::ServiceExt::oneshot`.
//! 4. POSTs a real `/v1/chat/completions` request with a
//!    small max_tokens budget.
//! 5. Asserts non-empty `choices[0].message.content` +
//!    `finish_reason` present.
//!
//! # Prerequisites
//!
//! Both artifacts must be present:
//!
//! - `dist/text-generation.via-ggml-webgpu.composed.wasm`
//!   (compose step must have succeeded)
//! - `fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf`
//!   (fetched via `scripts/fetch-chat-model-fixture.sh`)
//!
//! Missing either causes a SKIP.  This keeps the test
//! CI-friendly on hosts without the fixture staged.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_openai_server::{
    router, ComposedGuestChatState, ServerState,
};
use serde_json::Value;
use text_generation_runner::host::ComposedGuestHost;
use tower::ServiceExt;

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.pop();
    p
}

fn composed_wasm_path() -> PathBuf {
    workspace_root()
        .join("dist")
        .join("text-generation.via-ggml-webgpu.composed.wasm")
}

fn chat_fixture_path() -> PathBuf {
    // Rev 9 investigation — allow the fixture to be
    // overridden via CHAT_FIXTURE env to test whether the
    // by-path decode failure is model-specific.
    if let Ok(p) = std::env::var("CHAT_FIXTURE") {
        return PathBuf::from(p);
    }
    workspace_root()
        .join("fixtures")
        .join("gguf")
        .join("SmolLM2-135M-Instruct-Q8_0.gguf")
}

#[tokio::test]
async fn ggml_webgpu_chat_completion_returns_real_response() {
    let composed = composed_wasm_path();
    let fixture = chat_fixture_path();

    if !composed.is_file() {
        eprintln!(
            "SKIP: {} not present.  Run `cargo run -p text-generation-runner \
             --bin compose-via-ggml-webgpu --release` to produce it.",
            composed.display(),
        );
        return;
    }
    if !fixture.is_file() {
        eprintln!(
            "SKIP: {} not present.  Run `scripts/fetch-chat-model-fixture.sh`.",
            fixture.display(),
        );
        return;
    }

    // Stage the GGUF fixture under a temp dir at the exact
    // name the consumer's by-path load mode expects
    // (model.gguf).  Copy rather than symlink: llama.cpp's
    // fopen through wasi-libc doesn't follow symlinks
    // reliably ("Operation not permitted" on symlinked
    // targets).  138 MB copy at SSD speeds is ~1 sec.
    let tmp = tempfile::tempdir()
        .expect("create tempdir for /models/llm preopen");
    let staged = tmp.path().join("model.gguf");
    std::fs::copy(&fixture, &staged).expect("copy fixture into staging dir");
    // ComposedGuestHost::new_with_model_dir preopens
    // model_dir at /models/llm inside the guest's WasiCtx.
    // Consumer's by-path load mode reads from
    // /models/llm/model.gguf.
    let composed_bytes = std::fs::read(&composed)
        .unwrap_or_else(|e| panic!("read {}: {e}", composed.display()));
    let host = ComposedGuestHost::new_with_model_dir(
        &composed_bytes,
        tmp.path().to_path_buf(),
    )
    .expect("build ComposedGuestHost");

    let chat_state = ComposedGuestChatState::new(host)
        .with_model_id("smollm2-135m-instruct");
    let server_state =
        ServerState::new().with_composed_guest(Arc::new(chat_state));
    let app = router(Arc::new(server_state));

    // Send a real /v1/chat/completions request with a small
    // token budget so the test completes in reasonable time
    // (SmolLM2 runs ~5-10 tok/s inside wasm here).
    let body = serde_json::json!({
        "model": "smollm2-135m-instruct",
        "messages": [
            {"role": "user", "content": "Say hi in one word."}
        ],
        "max_tokens": 8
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
        .expect("axum oneshot");

    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 16 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        panic!("body not JSON: {}", String::from_utf8_lossy(&bytes))
    });

    assert_eq!(
        status,
        StatusCode::OK,
        "expected 200 OK, got {status} with body: {parsed}",
    );

    // The composed-guest chat handler returns an OpenAI-shaped
    // response with choices[0].message.content and
    // choices[0].finish_reason.
    let content = parsed
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("missing choices[0].message.content in {parsed}"));
    assert!(
        !content.is_empty(),
        "choices[0].message.content is empty in {parsed}",
    );
    let finish_reason = parsed
        .pointer("/choices/0/finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(
        matches!(finish_reason, "stop" | "length"),
        "unexpected finish_reason {finish_reason:?} in {parsed}",
    );
    eprintln!(
        "chat completion content: {content:?} (finish_reason={finish_reason})",
    );
}
