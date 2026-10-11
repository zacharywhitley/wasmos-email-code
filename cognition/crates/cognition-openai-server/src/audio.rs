//! `/v1/audio/{transcriptions,translations,speech}` —
//! OpenAI-compat audio endpoints.
//!
//! # What this crate ships
//!
//! - The endpoint handlers + wire schema.
//! - Consumes the pluggable trait seams from `cognition-audio`
//!   ([`crate::SpeechRecognizer`] STT, [`crate::SpeechSynthesizer`]
//!   TTS). Neither is populated by default — the endpoints
//!   return `unsupported_task` until callers plug in a real
//!   backend via [`crate::ServerState::with_speech_recognizer`]
//!   / [`crate::ServerState::with_speech_synthesizer`]. Shipped
//!   backends live in the `cognition-{whisper,piper,remote-audio}`
//!   crates.
//!
//! # Wire shapes
//!
//! - `POST /v1/audio/transcriptions` — multipart with `file`
//!   (audio bytes) + `model` + optional `language`, `prompt`,
//!   `response_format`, `temperature`. Returns
//!   `{ "text": "..." }` (`json` response_format; `text` /
//!   `verbose_json` / `srt` / `vtt` are follow-ons that
//!   backends may opt in to via
//!   [`TranscriptionOptions::response_format`]).
//! - `POST /v1/audio/translations` — same shape, always
//!   translates to English. The server forwards the raw
//!   request; backends decide translation semantics.
//! - `POST /v1/audio/speech` — JSON with `model` + `input` +
//!   `voice` + optional `response_format`, `speed`. Returns
//!   raw audio bytes with Content-Type matching
//!   `response_format` (`audio/mpeg` for mp3 default,
//!   `audio/wav`, `audio/flac`, ...).
//!
//! # Downstream integration
//!
//! The realtime driver's `input_audio_buffer.commit` will
//! reach into `speech_recognizer` in a follow-on so audio
//! frames pushed via `input_audio_buffer.append` transcribe
//! into a user message before the next `response.create`.

use std::sync::Arc;

use axum::{
    extract::{Multipart, State},
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::post,
    Router,
};
use serde::Deserialize;

// Re-exports from cognition-audio for back-compat + local
// docstring context. Callers hitting `crate::TranscriptionResponse`
// etc. continue to work; the types themselves live one crate over.
pub use cognition_audio::{
    SpeechOptions, SpeechRecognizer, SpeechSynthesizer, SynthesizedAudio, TranscriptionOptions,
    TranscriptionResponse,
};

// ── Wire schema ─────────────────────────────────────────────

/// TTS request body (JSON — no multipart). Server-local
/// wire type; the underlying [`SpeechOptions`] carried into
/// the trait lives in `cognition-audio`.
#[derive(Debug, Clone, Deserialize)]
pub struct SpeechRequest {
    pub model: String,
    pub input: String,
    pub voice: String,
    /// Wire format for the response bytes. Defaults to
    /// `"mp3"` if omitted — matches OpenAI's schema.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Playback speed 0.25–4.0. Backends may clamp; a
    /// backend that doesn't support tempo variation SHOULD
    /// return `UnsupportedTask` for non-1.0 speeds rather
    /// than silently ignore.
    #[serde(default)]
    pub speed: Option<f32>,
}

// ── Route registration ──────────────────────────────────────

const MAX_AUDIO_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

pub fn router(state: Arc<crate::ServerState>) -> Router {
    use axum::extract::DefaultBodyLimit;
    Router::new()
        .route("/v1/audio/transcriptions", post(handle_transcriptions))
        .route("/v1/audio/translations", post(handle_translations))
        .route("/v1/audio/speech", post(handle_speech))
        .layer(DefaultBodyLimit::max(MAX_AUDIO_UPLOAD_BYTES + 1024 * 1024))
        .with_state(state)
}

// ── Handlers ────────────────────────────────────────────────

async fn handle_transcriptions(
    State(state): State<Arc<crate::ServerState>>,
    multipart: Multipart,
) -> Response {
    handle_transcribe_common(state, multipart, false).await
}

async fn handle_translations(
    State(state): State<Arc<crate::ServerState>>,
    multipart: Multipart,
) -> Response {
    handle_transcribe_common(state, multipart, true).await
}

async fn handle_transcribe_common(
    state: Arc<crate::ServerState>,
    mut multipart: Multipart,
    translate: bool,
) -> Response {
    let recognizer = match state.speech_recognizer.as_ref() {
        Some(r) => Arc::clone(r),
        None => {
            return audio_error(
                StatusCode::NOT_IMPLEMENTED,
                "unsupported_task",
                "no speech recognizer registered on this server",
            );
        }
    };

    let mut audio_bytes: Option<Vec<u8>> = None;
    let mut filename: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut model: Option<String> = None;
    let mut language: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut response_format: Option<String> = None;
    let mut temperature: Option<f32> = None;

    while let Some(field) = match multipart.next_field().await {
        Ok(f) => f,
        Err(e) => {
            return audio_error(
                StatusCode::BAD_REQUEST,
                "invalid_multipart",
                format!("multipart parse error: {e}"),
            );
        }
    } {
        let name = field.name().map(str::to_string);
        match name.as_deref() {
            Some("file") => {
                filename = field.file_name().map(str::to_string);
                content_type = field.content_type().map(str::to_string);
                let bytes = match field.bytes().await {
                    Ok(b) => b,
                    Err(e) => {
                        return audio_error(
                            StatusCode::BAD_REQUEST,
                            "invalid_multipart",
                            format!("failed to read file part: {e}"),
                        );
                    }
                };
                if bytes.len() > MAX_AUDIO_UPLOAD_BYTES {
                    return audio_error(
                        StatusCode::BAD_REQUEST,
                        "file_too_large",
                        format!(
                            "audio exceeds {}-byte limit ({} bytes uploaded)",
                            MAX_AUDIO_UPLOAD_BYTES,
                            bytes.len()
                        ),
                    );
                }
                audio_bytes = Some(bytes.to_vec());
            }
            Some("model") => model = field.text().await.ok(),
            Some("language") => language = field.text().await.ok(),
            Some("prompt") => prompt = field.text().await.ok(),
            Some("response_format") => response_format = field.text().await.ok(),
            Some("temperature") => {
                if let Ok(t) = field.text().await {
                    temperature = t.parse().ok();
                }
            }
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let audio = match audio_bytes {
        Some(b) => b,
        None => {
            return audio_error(
                StatusCode::BAD_REQUEST,
                "missing_field",
                "missing `file` multipart part",
            );
        }
    };
    let model = match model {
        Some(m) if !m.is_empty() => m,
        _ => {
            return audio_error(
                StatusCode::BAD_REQUEST,
                "missing_field",
                "missing `model` multipart part",
            );
        }
    };
    let opts = TranscriptionOptions {
        model,
        filename: filename.unwrap_or_else(|| "audio".into()),
        content_type: content_type.unwrap_or_else(|| "application/octet-stream".into()),
        language,
        prompt,
        response_format,
        temperature,
        translate,
    };

    // Backend is sync — run on the blocking pool to avoid
    // holding the async worker on a decode-bound call.
    let join = tokio::task::spawn_blocking(move || recognizer.transcribe(&audio, &opts));
    match join.await {
        Ok(Ok(resp)) => Json(resp).into_response(),
        Ok(Err(msg)) => audio_error(StatusCode::BAD_REQUEST, "transcribe_error", msg),
        Err(e) => audio_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "engine_error",
            format!("transcribe task join failure: {e}"),
        ),
    }
}

async fn handle_speech(
    State(state): State<Arc<crate::ServerState>>,
    Json(req): Json<SpeechRequest>,
) -> Response {
    let synth = match state.speech_synthesizer.as_ref() {
        Some(s) => Arc::clone(s),
        None => {
            return audio_error(
                StatusCode::NOT_IMPLEMENTED,
                "unsupported_task",
                "no speech synthesizer registered on this server",
            );
        }
    };
    if req.input.is_empty() {
        return audio_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "`input` must not be empty",
        );
    }
    if req.voice.is_empty() {
        return audio_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "`voice` must not be empty",
        );
    }
    let opts = SpeechOptions {
        model: req.model,
        voice: req.voice,
        response_format: req
            .response_format
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "mp3".into()),
        speed: req.speed.unwrap_or(1.0),
    };
    let input = req.input;
    let join = tokio::task::spawn_blocking(move || synth.synthesize(&input, &opts));
    match join.await {
        Ok(Ok(audio)) => {
            let mut resp = audio.bytes.into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                audio
                    .content_type
                    .parse()
                    .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
            );
            resp
        }
        Ok(Err(msg)) => audio_error(StatusCode::BAD_REQUEST, "synthesize_error", msg),
        Err(e) => audio_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "engine_error",
            format!("synthesize task join failure: {e}"),
        ),
    }
}

fn audio_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": {
                "message": message.into(),
                "type": "invalid_request_error",
                "code": code,
            }
        })),
    )
        .into_response()
}
