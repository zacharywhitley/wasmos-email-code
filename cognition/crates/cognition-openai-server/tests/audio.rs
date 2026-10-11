//! /v1/audio/* integration tests.
//!
//! Covers:
//! - default (no backend registered) → 501 + unsupported_task
//! - fake STT registered → returns the fake's transcription
//! - fake TTS registered → returns bytes + declared MIME
//! - basic validation (missing file, missing model, missing
//!   input/voice, oversized upload)

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_openai_server::{
    router, ServerState, SpeechOptions, SpeechRecognizer, SpeechSynthesizer, SynthesizedAudio,
    TranscriptionOptions, TranscriptionResponse,
};
use serde_json::Value;
use tower::ServiceExt;

#[derive(Debug)]
struct FakeSTT;

impl SpeechRecognizer for FakeSTT {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        // Reflect the shape back so the test can assert the
        // fields reached the backend intact.
        let translate = if options.translate { "T" } else { "N" };
        Ok(TranscriptionResponse {
            text: format!(
                "bytes={} model={} translate={} lang={:?}",
                audio.len(),
                options.model,
                translate,
                options.language
            ),
        })
    }
}

#[derive(Debug)]
struct FakeTTS;

impl SpeechSynthesizer for FakeTTS {
    fn synthesize(&self, input: &str, opts: &SpeechOptions) -> Result<SynthesizedAudio, String> {
        let content_type = match opts.response_format.as_str() {
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "opus" => "audio/opus",
            "flac" => "audio/flac",
            other => return Err(format!("unsupported response_format: {other}")),
        };
        // Payload: text bytes prefixed with voice name so the
        // test can spot both.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(opts.voice.as_bytes());
        bytes.push(b'|');
        bytes.extend_from_slice(input.as_bytes());
        Ok(SynthesizedAudio {
            bytes,
            content_type: content_type.into(),
        })
    }
}

fn state_no_audio() -> Arc<ServerState> {
    Arc::new(ServerState::new())
}

fn state_stt() -> Arc<ServerState> {
    Arc::new(ServerState::new().with_speech_recognizer(Arc::new(FakeSTT)))
}

fn state_tts() -> Arc<ServerState> {
    Arc::new(ServerState::new().with_speech_synthesizer(Arc::new(FakeTTS)))
}

async fn post_multipart(
    app: axum::Router,
    path: &str,
    body: Vec<u8>,
    boundary: &str,
) -> (StatusCode, Vec<u8>, Option<String>) {
    let ct = format!("multipart/form-data; boundary={boundary}");
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header(header::CONTENT_TYPE, ct)
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let ct_out = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, bytes, ct_out)
}

async fn post_json(app: axum::Router, path: &str, body: Value) -> (StatusCode, Vec<u8>, Option<String>) {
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
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, bytes, ct)
}

fn multipart_body(parts: &[(&str, Option<&str>, Option<&str>, &[u8])], boundary: &str) -> Vec<u8> {
    // Each part: (name, filename, content_type, bytes)
    let mut out = Vec::new();
    for (name, filename, ct, bytes) in parts {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(b"Content-Disposition: form-data; name=\"");
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b"\"");
        if let Some(fname) = filename {
            out.extend_from_slice(b"; filename=\"");
            out.extend_from_slice(fname.as_bytes());
            out.extend_from_slice(b"\"");
        }
        out.extend_from_slice(b"\r\n");
        if let Some(ct) = ct {
            out.extend_from_slice(b"Content-Type: ");
            out.extend_from_slice(ct.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");
    out
}

// ── Transcriptions ─────────────────────────────────────────

#[tokio::test]
async fn transcriptions_unregistered_returns_501_unsupported_task() {
    let app = router(state_no_audio());
    let boundary = "b1";
    let body = multipart_body(
        &[
            ("file", Some("a.wav"), Some("audio/wav"), b"AUDIODATA"),
            ("model", None, None, b"whisper-1"),
        ],
        boundary,
    );
    let (status, bytes, _) = post_multipart(app, "/v1/audio/transcriptions", body, boundary).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "unsupported_task");
}

#[tokio::test]
async fn transcriptions_with_backend_returns_text() {
    let app = router(state_stt());
    let boundary = "b2";
    let body = multipart_body(
        &[
            ("file", Some("a.wav"), Some("audio/wav"), b"AUDIODATA"),
            ("model", None, None, b"whisper-1"),
            ("language", None, None, b"en"),
        ],
        boundary,
    );
    let (status, bytes, _) = post_multipart(app, "/v1/audio/transcriptions", body, boundary).await;
    assert_eq!(status, StatusCode::OK);
    let v: TranscriptionResponse = serde_json::from_slice(&bytes).unwrap();
    // FakeSTT echoes back a shape summary.
    assert!(v.text.contains("bytes=9"), "text: {}", v.text);
    assert!(v.text.contains("model=whisper-1"), "text: {}", v.text);
    assert!(v.text.contains("translate=N"), "text: {}", v.text);
    assert!(v.text.contains("lang=Some(\"en\")"), "text: {}", v.text);
}

#[tokio::test]
async fn translations_with_backend_flips_translate_flag() {
    let app = router(state_stt());
    let boundary = "b3";
    let body = multipart_body(
        &[
            ("file", Some("a.wav"), Some("audio/wav"), b"XYZ"),
            ("model", None, None, b"whisper-1"),
        ],
        boundary,
    );
    let (status, bytes, _) = post_multipart(app, "/v1/audio/translations", body, boundary).await;
    assert_eq!(status, StatusCode::OK);
    let v: TranscriptionResponse = serde_json::from_slice(&bytes).unwrap();
    assert!(v.text.contains("translate=T"), "text: {}", v.text);
}

#[tokio::test]
async fn transcriptions_missing_file_returns_400() {
    let app = router(state_stt());
    let boundary = "b4";
    let body = multipart_body(
        &[("model", None, None, b"whisper-1")],
        boundary,
    );
    let (status, bytes, _) = post_multipart(app, "/v1/audio/transcriptions", body, boundary).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "missing_field");
    assert!(v["error"]["message"].as_str().unwrap().contains("file"));
}

#[tokio::test]
async fn transcriptions_missing_model_returns_400() {
    let app = router(state_stt());
    let boundary = "b5";
    let body = multipart_body(
        &[("file", Some("a.wav"), Some("audio/wav"), b"X")],
        boundary,
    );
    let (status, bytes, _) = post_multipart(app, "/v1/audio/transcriptions", body, boundary).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "missing_field");
    assert!(v["error"]["message"].as_str().unwrap().contains("model"));
}

// ── Speech ─────────────────────────────────────────────────

#[tokio::test]
async fn speech_unregistered_returns_501_unsupported_task() {
    let app = router(state_no_audio());
    let (status, bytes, _) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hello world",
            "voice": "alloy",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "unsupported_task");
}

#[tokio::test]
async fn speech_returns_bytes_with_declared_content_type() {
    let app = router(state_tts());
    let (status, bytes, ct) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hi",
            "voice": "alloy",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct.as_deref(), Some("audio/mpeg"), "default mp3 content-type");
    // FakeTTS payload: voice|input
    assert_eq!(&bytes, b"alloy|hi");
}

#[tokio::test]
async fn speech_wav_response_format_sets_wav_content_type() {
    let app = router(state_tts());
    let (status, bytes, ct) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hi",
            "voice": "onyx",
            "response_format": "wav",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct.as_deref(), Some("audio/wav"));
    assert_eq!(&bytes, b"onyx|hi");
}

#[tokio::test]
async fn speech_empty_input_returns_400() {
    let app = router(state_tts());
    let (status, _, _) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "",
            "voice": "alloy",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn speech_backend_error_surfaces_as_400() {
    let app = router(state_tts());
    // Unsupported format triggers FakeTTS error.
    let (status, bytes, _) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hi",
            "voice": "alloy",
            "response_format": "aac",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["error"]["code"], "synthesize_error");
    assert!(v["error"]["message"].as_str().unwrap().contains("aac"));
}
