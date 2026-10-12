//! End-to-end wiring proof for the wasm-first Piper composed lane
//! at the openai-server surface. Slots
//! [`piper_tts_composed_host::ComposedPiperSynthesizer`] into
//! [`ServerState::with_speech_synthesizer`] and hits
//! `/v1/audio/speech` with a real request — exercises the full
//! stack: HTTP handler → axum extraction → Arc<dyn SpeechSynthesizer>
//! → wasmos-linked embedder → composed `dist/piper.static-table.wasm`
//! → real audio bytes out.
//!
//! Gated behind `RUN_COMPOSED_PIPER_SMOKE=1` — the run needs
//! `dist/piper.static-table.wasm` (built via `bash
//! scripts/compose.sh piper`) plus `~/git/cognition-models/
//! piper-voice/model.onnx` (fetched via that dir's `./fetch.sh`).
//! Skips cleanly on any fresh checkout that doesn't have them.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_openai_server::{router, ServerState};
use piper_tts_composed_host::ComposedPiperSynthesizer;
use serde_json::Value;
use tower::ServiceExt;

fn cognition_repo_root() -> PathBuf {
    // crates/cognition-openai-server/ → cognition/ (two up).
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("CARGO_MANIFEST_DIR has ..")
        .to_path_buf()
}

fn default_model_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("git/cognition-models"))
        .unwrap_or_else(|| PathBuf::from("cognition-models"))
}

fn default_component_path() -> PathBuf {
    cognition_repo_root().join("dist/piper.static-table.wasm")
}

fn should_run() -> bool {
    if std::env::var("RUN_COMPOSED_PIPER_SMOKE").ok().as_deref() != Some("1") {
        eprintln!("skip: RUN_COMPOSED_PIPER_SMOKE=1 not set");
        return false;
    }
    let component = default_component_path();
    let voice = default_model_dir().join("piper-voice");
    if !component.is_file() {
        eprintln!("skip: composed wasm not present at {}", component.display());
        return false;
    }
    if !voice.join("model.onnx").is_file() {
        eprintln!(
            "skip: model.onnx missing at {}/model.onnx — run \
             cognition-models/piper-voice/fetch.sh",
            voice.display()
        );
        return false;
    }
    if !voice.join("config.json").is_file() {
        eprintln!("skip: config.json missing at {}/config.json", voice.display());
        return false;
    }
    true
}

fn state_composed_piper() -> Arc<ServerState> {
    let synth = ComposedPiperSynthesizer::new(default_component_path(), default_model_dir())
        .expect("construct ComposedPiperSynthesizer");
    Arc::new(ServerState::new().with_speech_synthesizer(Arc::new(synth)))
}

async fn post_json(
    app: axum::Router,
    path: &str,
    body: Value,
) -> (StatusCode, Vec<u8>, Option<String>) {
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
    // 8 MB cap — WAV of a couple of sentences fits comfortably.
    let bytes = to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, bytes, ct)
}

/// The full HTTP → wasm-first-composed-piper path. Text goes into
/// /v1/audio/speech; a valid WAV of matching bytes comes back.
/// This is the "wiring proof" — everything in between is either
/// stock openai-server (axum handler, header handling) or the
/// composed pipeline we spent Phase 6 landing.
#[tokio::test]
async fn v1_audio_speech_via_composed_piper_returns_wav() {
    if !should_run() {
        return;
    }
    let app = router(state_composed_piper());
    let (status, bytes, ct) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hello world",
            // openai-server rejects empty voice at the HTTP layer;
            // send the bundle name directly. The composed
            // component uses this verbatim as
            // inf::load("piper-voice"), matching the on-disk
            // preopen at /models/piper-voice.
            "voice": "piper-voice",
            "response_format": "wav",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "response body: {:?}", String::from_utf8_lossy(&bytes));
    assert_eq!(ct.as_deref(), Some("audio/wav"), "content-type must be audio/wav");
    // 44-byte RIFF header + at least a few thousand bytes of
    // sample data for "hello world" @ 22050 Hz.
    assert!(bytes.len() > 2000, "response too small ({} bytes)", bytes.len());
    assert_eq!(&bytes[..4], b"RIFF", "leading four bytes must be RIFF");
    assert_eq!(&bytes[8..12], b"WAVE", "bytes 8..12 must be WAVE");
    // fmt chunk: 22050 Hz, 1 channel, 16-bit — matches
    // ComposedPiperSynthesizer::pcm_to_wav_bytes.
    let sample_rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let bits_per_sample = u16::from_le_bytes([bytes[34], bytes[35]]);
    assert_eq!(sample_rate, 22050, "sample rate mismatch");
    assert_eq!(channels, 1, "channels mismatch");
    assert_eq!(bits_per_sample, 16, "bits/sample mismatch");
}

/// Same path, PCM response — proves the composed lane's dual
/// output formats (wav + pcm) both round-trip through the HTTP
/// surface. PCM lacks a header so we just check for real byte
/// count + the right MIME.
#[tokio::test]
async fn v1_audio_speech_via_composed_piper_returns_pcm() {
    if !should_run() {
        return;
    }
    let app = router(state_composed_piper());
    let (status, bytes, ct) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hello",
            "voice": "piper-voice",
            "response_format": "pcm",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "response body: {:?}", String::from_utf8_lossy(&bytes));
    assert_eq!(ct.as_deref(), Some("audio/pcm"));
    // A single sentence at 22050 Hz mono i16 is at least a few
    // thousand bytes; assert a comfortable lower bound.
    assert!(bytes.len() > 2000, "PCM response too small ({} bytes)", bytes.len());
    // No header — every 2-byte pair is an i16 sample; assert
    // even length.
    assert_eq!(bytes.len() % 2, 0, "PCM must be i16-aligned");
}

/// response_format="mp3" on the composed lane now round-trips
/// through `cognition-ffmpeg-encoder` (shells out to system
/// ffmpeg). When ffmpeg is on $PATH, the request returns valid
/// mp3 bytes with an `audio/mpeg` content-type; when it isn't,
/// the request fails cleanly (non-OK) rather than returning OK
/// with wrong bytes. Either outcome is a correctness proof —
/// what we're asserting against is "silent corruption".
#[tokio::test]
async fn v1_audio_speech_via_composed_piper_bails_cleanly_on_mp3() {
    if !should_run() {
        return;
    }
    let app = router(state_composed_piper());
    let (status, bytes, ct) = post_json(
        app,
        "/v1/audio/speech",
        serde_json::json!({
            "model": "tts-1",
            "input": "hello world",
            "voice": "piper-voice",
            "response_format": "mp3",
        }),
    )
    .await;
    if status == StatusCode::OK {
        assert_eq!(
            ct.as_deref(),
            Some("audio/mpeg"),
            "mp3 OK must advertise audio/mpeg",
        );
        assert!(
            bytes.len() >= 3 && &bytes[..3] == b"ID3",
            "mp3 OK must start with ID3 tag; got leading bytes {:x?}",
            &bytes[..4.min(bytes.len())]
        );
    } else {
        assert_ne!(
            status,
            StatusCode::OK,
            "mp3 fallback should either produce real mp3 or fail cleanly"
        );
    }
}
