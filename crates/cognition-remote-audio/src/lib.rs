//! HTTP-proxy implementations of the [`cognition_audio`]
//! traits. Same-interface principle: a caller registers
//! `Arc<RemoteSpeechRecognizer>` on `ServerState` and the
//! rest of the stack doesn't know or care that transcription
//! happens over HTTP to OpenAI / Groq / Deepgram / a
//! self-hosted whisper-server / etc.
//!
//! # Configuration
//!
//! [`RemoteAudioConfig`] carries base_url + api_key + custom
//! headers, mirroring the shape `cognition-remote-adapter`
//! uses for its OpenAI chat transport. Point at any
//! OpenAI-compatible `/v1/audio/*` server:
//!
//! - OpenAI: `https://api.openai.com`
//! - Groq: `https://api.groq.com/openai` (Whisper endpoint
//!   only — Groq doesn't currently ship TTS)
//! - Deepgram (via their OpenAI-compat shim), self-hosted
//!   whisper-server / speaches / etc.
//!
//! Auth is a bearer token in the `Authorization` header;
//! non-standard providers that use a different header can
//! add it via [`RemoteAudioConfig::with_extra_header`].
//!
//! # What ships
//!
//! - [`RemoteSpeechRecognizer`] — implements
//!   [`cognition_audio::SpeechRecognizer`]. Posts the audio
//!   as a multipart upload, parses the `{"text": "..."}`
//!   response. Handles both `/v1/audio/transcriptions` and
//!   `/v1/audio/translations` via [`TranscriptionOptions::translate`].
//! - [`RemoteSpeechSynthesizer`] — implements
//!   [`cognition_audio::SpeechSynthesizer`]. Posts the JSON
//!   TTS request, returns raw audio bytes + content-type.
//!
//! Both types are cheap `Clone` (Arc<Inner>), so a single
//! configured backend can back both traits behind
//! `ServerState.with_speech_recognizer` +
//! `ServerState.with_speech_synthesizer` without duplicating
//! the http client.
//!
//! # Cancellation
//!
//! The `*_cancellable` variants use an async reqwest client
//! plus `tokio::select!` between the request future and a
//! periodic cancel poll. When [`CancelSignal`] fires
//! mid-flight, we drop the request future — reqwest closes
//! the underlying connection — so barge-in during a slow
//! remote TTS actually aborts the upstream request instead
//! of waiting for the response to arrive and getting
//! discarded downstream.
//!
//! The runtime is a dedicated multi-threaded tokio runtime
//! built once via `LazyLock`. It's separate from any caller
//! runtime by design: if we tried to `block_on` on the
//! caller's runtime we'd risk deadlock (worker-thread reentry)
//! and if we used a `current_thread` runtime we couldn't
//! `select!` cleanly. Two worker threads is enough — HTTP
//! requests spend nearly all their wall clock in `.await`.

use std::sync::{Arc, LazyLock};

use cognition_audio::{
    SpeechOptions, SpeechRecognizer, SpeechSynthesizer, SynthesizedAudio, TranscriptionOptions,
    TranscriptionResponse,
};
use cognition_llm::CancelSignal;

// ── Configuration ──────────────────────────────────────────

/// Shared configuration for both the STT + TTS proxies. Cheap
/// `Clone` — pass the same value to both constructors when
/// pointing at one provider.
#[derive(Clone, Debug)]
pub struct RemoteAudioConfig {
    /// Base URL. Endpoints are constructed as
    /// `{base}/v1/audio/{transcriptions,translations,speech}`.
    /// No trailing slash.
    pub base_url: String,
    /// Optional bearer token. When present, gets sent as
    /// `Authorization: Bearer {api_key}`.
    pub api_key: Option<String>,
    /// Additional headers appended AFTER Authorization. Useful
    /// for provider-specific extras (OpenAI Assistants
    /// version headers, custom auth schemes).
    pub extra_headers: Vec<(String, String)>,
    /// Request timeout. Defaults to 120 s — audio requests
    /// can take a while, especially for large TTS inputs.
    pub timeout: std::time::Duration,
    /// How often the *_cancellable variants poll the shared
    /// CancelSignal while an HTTP request is in flight.
    /// Default 50 ms — matches the realtime driver's own
    /// drain-loop poll cadence.
    pub cancel_poll: std::time::Duration,
}

impl RemoteAudioConfig {
    /// Fresh config pointed at OpenAI. Callers override
    /// `base_url` for Groq / Deepgram / self-hosted.
    pub fn openai(api_key: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.openai.com".into(),
            api_key: Some(api_key.into()),
            extra_headers: Vec::new(),
            timeout: std::time::Duration::from_secs(120),
            cancel_poll: std::time::Duration::from_millis(50),
        }
    }

    /// Bare config with no auth — useful for self-hosted
    /// endpoints that don't require a bearer token.
    pub fn unauthenticated(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: None,
            extra_headers: Vec::new(),
            timeout: std::time::Duration::from_secs(120),
            cancel_poll: std::time::Duration::from_millis(50),
        }
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    pub fn with_extra_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override the cancel-signal poll cadence. Shorter =
    /// faster abort at the cost of a few extra wakeups per
    /// request; longer = wasted work window grows.
    pub fn with_cancel_poll(mut self, cancel_poll: std::time::Duration) -> Self {
        self.cancel_poll = cancel_poll;
        self
    }
}

impl Default for RemoteAudioConfig {
    fn default() -> Self {
        Self::unauthenticated("https://api.openai.com")
    }
}

// ── Shared runtime + client ────────────────────────────────

/// Dedicated tokio runtime for all remote-audio HTTP work.
/// Built once on first use. Two worker threads is plenty —
/// HTTP is nearly-all-await, and callers already parallelize
/// STT/TTS across concurrent sessions.
static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("cognition-remote-audio")
        .enable_all()
        .build()
        .expect("build tokio runtime for cognition-remote-audio")
});

#[derive(Debug)]
struct Inner {
    config: RemoteAudioConfig,
    client: reqwest::Client,
}

impl Inner {
    fn new(config: RemoteAudioConfig) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|e| format!("build reqwest client: {e}"))?;
        Ok(Self { config, client })
    }

    fn decorate(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut req = req;
        if let Some(key) = &self.config.api_key {
            req = req.bearer_auth(key);
        }
        for (name, value) in &self.config.extra_headers {
            req = req.header(name, value);
        }
        req
    }

    fn endpoint(&self, suffix: &str) -> String {
        format!("{}{}", self.config.base_url.trim_end_matches('/'), suffix)
    }
}

/// Run a future to completion, aborting on `cancel`.
/// - If `cancel` is None the future is awaited normally.
/// - If `cancel` fires mid-flight the future is dropped
///   (reqwest closes the connection) and `on_cancel` is
///   returned as the error.
async fn run_with_cancel<F, T>(
    fut: F,
    cancel: Option<&CancelSignal>,
    poll: std::time::Duration,
    on_cancel: &'static str,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    match cancel {
        None => fut.await,
        Some(c) => {
            tokio::pin!(fut);
            loop {
                tokio::select! {
                    // Bias toward the request future so a
                    // fast response wins even if the poll
                    // sleep is ready at the same tick.
                    biased;
                    r = &mut fut => return r,
                    _ = tokio::time::sleep(poll) => {
                        if c.is_cancelled() {
                            return Err(on_cancel.into());
                        }
                    }
                }
            }
        }
    }
}

// ── STT proxy ──────────────────────────────────────────────

/// SpeechRecognizer that POSTs to an OpenAI-compat
/// `/v1/audio/{transcriptions,translations}` endpoint.
#[derive(Debug, Clone)]
pub struct RemoteSpeechRecognizer {
    inner: Arc<Inner>,
}

impl RemoteSpeechRecognizer {
    pub fn new(config: RemoteAudioConfig) -> Result<Self, String> {
        Ok(Self {
            inner: Arc::new(Inner::new(config)?),
        })
    }

    /// Build the multipart form + async request for a
    /// transcribe call. Shared between the plain and
    /// cancellable variants.
    fn build_form(
        options: &TranscriptionOptions,
        audio: &[u8],
    ) -> Result<reqwest::multipart::Form, String> {
        let filename = if options.filename.is_empty() {
            "audio.wav"
        } else {
            options.filename.as_str()
        };
        let mut form = reqwest::multipart::Form::new()
            .part(
                "file",
                reqwest::multipart::Part::bytes(audio.to_vec())
                    .file_name(filename.to_string())
                    .mime_str(if options.content_type.is_empty() {
                        "application/octet-stream"
                    } else {
                        options.content_type.as_str()
                    })
                    .map_err(|e| format!("mime for audio part: {e}"))?,
            )
            .text("model", options.model.clone());
        if let Some(lang) = &options.language {
            form = form.text("language", lang.clone());
        }
        if let Some(prompt) = &options.prompt {
            form = form.text("prompt", prompt.clone());
        }
        if let Some(fmt) = &options.response_format {
            form = form.text("response_format", fmt.clone());
        }
        if let Some(t) = options.temperature {
            form = form.text("temperature", t.to_string());
        }
        Ok(form)
    }

    async fn transcribe_async(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        let suffix = if options.translate {
            "/v1/audio/translations"
        } else {
            "/v1/audio/transcriptions"
        };
        let url = self.inner.endpoint(suffix);
        let form = Self::build_form(options, audio)?;
        let resp = self
            .inner
            .decorate(self.inner.client.post(&url).multipart(form))
            .send()
            .await
            .map_err(|e| format!("remote audio transcribe request failed: {e}"))?;
        let status = resp.status();
        let body_bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("remote audio transcribe body read failed: {e}"))?;
        if !status.is_success() {
            let body_text = String::from_utf8_lossy(&body_bytes);
            return Err(format!("remote audio transcribe HTTP {status}: {body_text}"));
        }
        // response_format "text" returns a bare text body;
        // other formats return JSON. Default (None or
        // "json") always returns { "text": "..." }.
        if matches!(options.response_format.as_deref(), Some("text")) {
            let text = String::from_utf8_lossy(&body_bytes).to_string();
            return Ok(TranscriptionResponse { text });
        }
        let parsed: TranscriptionResponse = serde_json::from_slice(&body_bytes).map_err(|e| {
            format!(
                "remote audio transcribe parse failed: {e} — body: {}",
                String::from_utf8_lossy(&body_bytes)
            )
        })?;
        Ok(parsed)
    }
}

impl SpeechRecognizer for RemoteSpeechRecognizer {
    fn transcribe(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        RT.block_on(run_with_cancel(
            self.transcribe_async(audio, options),
            None,
            self.inner.config.cancel_poll,
            "unreachable — no cancel token",
        ))
    }

    fn transcribe_cancellable(
        &self,
        audio: &[u8],
        options: &TranscriptionOptions,
        cancel: &CancelSignal,
    ) -> Result<TranscriptionResponse, String> {
        if cancel.is_cancelled() {
            return Err("remote audio transcribe cancelled before send".into());
        }
        RT.block_on(run_with_cancel(
            self.transcribe_async(audio, options),
            Some(cancel),
            self.inner.config.cancel_poll,
            "remote audio transcribe cancelled mid-request",
        ))
    }
}

// ── TTS proxy ──────────────────────────────────────────────

/// SpeechSynthesizer that POSTs to an OpenAI-compat
/// `/v1/audio/speech` endpoint.
#[derive(Debug, Clone)]
pub struct RemoteSpeechSynthesizer {
    inner: Arc<Inner>,
}

impl RemoteSpeechSynthesizer {
    pub fn new(config: RemoteAudioConfig) -> Result<Self, String> {
        Ok(Self {
            inner: Arc::new(Inner::new(config)?),
        })
    }

    async fn synthesize_async(
        &self,
        input: &str,
        options: &SpeechOptions,
    ) -> Result<SynthesizedAudio, String> {
        let url = self.inner.endpoint("/v1/audio/speech");
        let body = serde_json::json!({
            "model": options.model,
            "input": input,
            "voice": options.voice,
            "response_format": options.response_format,
            "speed": options.speed,
        });
        let resp = self
            .inner
            .decorate(self.inner.client.post(&url).json(&body))
            .send()
            .await
            .map_err(|e| format!("remote audio synthesize request failed: {e}"))?;
        let status = resp.status();
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(String::from)
            .unwrap_or_else(|| mime_for_format(&options.response_format).into());
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("remote audio synthesize body read failed: {e}"))?;
        if !status.is_success() {
            let body_text = String::from_utf8_lossy(&bytes);
            return Err(format!("remote audio synthesize HTTP {status}: {body_text}"));
        }
        Ok(SynthesizedAudio {
            bytes: bytes.to_vec(),
            content_type: ct,
        })
    }
}

impl SpeechSynthesizer for RemoteSpeechSynthesizer {
    fn synthesize(&self, input: &str, options: &SpeechOptions) -> Result<SynthesizedAudio, String> {
        RT.block_on(run_with_cancel(
            self.synthesize_async(input, options),
            None,
            self.inner.config.cancel_poll,
            "unreachable — no cancel token",
        ))
    }

    fn synthesize_cancellable(
        &self,
        input: &str,
        options: &SpeechOptions,
        cancel: &CancelSignal,
    ) -> Result<SynthesizedAudio, String> {
        if cancel.is_cancelled() {
            return Err("remote audio synthesize cancelled before send".into());
        }
        RT.block_on(run_with_cancel(
            self.synthesize_async(input, options),
            Some(cancel),
            self.inner.config.cancel_poll,
            "remote audio synthesize cancelled mid-request",
        ))
    }
}

/// Fallback MIME when the server doesn't set Content-Type
/// (rare on real OpenAI-compat servers, but be defensive).
fn mime_for_format(fmt: &str) -> &'static str {
    match fmt {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "opus" => "audio/opus",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "pcm" => "audio/pcm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the cancel poll utility. The
    //! httpmock-backed roundtrip tests live in
    //! tests/roundtrip.rs and exercise the async client
    //! against a real bound port.

    use super::*;

    #[test]
    fn run_with_cancel_none_awaits_normally() {
        let out: Result<u32, String> =
            RT.block_on(run_with_cancel(async { Ok(42u32) }, None, std::time::Duration::from_millis(10), "x"));
        assert_eq!(out.unwrap(), 42);
    }

    #[test]
    fn run_with_cancel_aborts_when_signal_fires_mid_flight() {
        let cancel = CancelSignal::new();
        let cancel_bg = cancel.clone();
        // Flip cancel after 30 ms; the inner future takes 5s
        // so cancel must win.
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            cancel_bg.cancel();
        });
        let start = std::time::Instant::now();
        let out: Result<u32, String> = RT.block_on(run_with_cancel(
            async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok(0u32)
            },
            Some(&cancel),
            std::time::Duration::from_millis(5),
            "cancelled test",
        ));
        assert!(out.is_err(), "expected cancel-err, got {out:?}");
        assert!(
            out.unwrap_err().contains("cancelled test"),
            "expected our on_cancel message"
        );
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "cancel should abort well under the 5s inner sleep"
        );
    }

    #[test]
    fn run_with_cancel_returns_ok_when_future_finishes_first() {
        let cancel = CancelSignal::new();
        let out: Result<u32, String> = RT.block_on(run_with_cancel(
            async { Ok(7u32) },
            Some(&cancel),
            std::time::Duration::from_millis(100),
            "cancelled",
        ));
        assert_eq!(out.unwrap(), 7);
    }
}
