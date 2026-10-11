//! `OpenAiTransport` — Transport implementation for OpenAI-
//! compatible chat-completions endpoints.
//!
//! Feature-gated behind `--features openai` so the default
//! build stays fast. Enabling it pulls in `reqwest` in blocking
//! mode (rustls-tls). One `POST /v1/chat/completions` per
//! `generate()` call; SSE streaming is a separate follow-on
//! that adds a `generate_stream` method on Transport.
//!
//! # Scope
//!
//! - Chat + text-generation via `messages: [{role, content}]`.
//!   Multimodal content (image / audio / document) is skipped
//!   with a `RuntimeFailure` — those need endpoint-specific
//!   shapes (OpenAI's `content: [...]` array) that a follow-on
//!   handles.
//! - Basic sampler options: temperature / top_p / max_tokens /
//!   seed / stop. Response format + tools are wired through
//!   opaquely: the caller's schema/tool bytes pass into the
//!   request body as-is.
//! - Non-streaming responses (`stream: false`). Returns the
//!   full text as ONE Text event + one Usage + one Finish.
//!
//! # Testing
//!
//! Serialization + deserialization are pure functions
//! (`request_body_for`, `parse_response`) and covered by unit
//! tests without networking. The full `generate()` path
//! (which does the HTTP call) exercises via an opt-in
//! integration test — see the crate's tests/ directory.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use cognition_llm::{
    Content, EmbedOptions, Embedding, EngineError, FinishReason, GenerationError, GenerationEvent,
    GenerationOptions, Message, Role, TextEvent, UsageEvent,
};

use crate::transport::{EmbedInput, Transport};

/// Default endpoint (openai.com). Override per-instance via
/// [`OpenAiTransport::with_base_url`] for any OpenAI-compat
/// server.
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com";

/// Resolves a Cognition TRI (`tg:image/foo@sha256:…`) into
/// raw bytes + media type so the OpenAI transport can
/// base64-encode them as a `data:` URI.
///
/// Kept as an `Arc<dyn Fn>` so callers can plug in any source
/// (cognition-store fetch, filesystem lookup, HTTP mirror, ...)
/// without this crate needing to know about cognition-store.
pub type MediaResolver =
    std::sync::Arc<dyn Fn(&str) -> Result<(Vec<u8>, String), String> + Send + Sync>;

/// OpenAI-compatible chat-completions transport.
///
/// `base_url` is the endpoint root ("https://api.openai.com" for
/// OpenAI itself, "http://localhost:8000" for a local vLLM,
/// "http://localhost:1234" for LM Studio, ...). The transport
/// appends `/v1/chat/completions` when sending.
///
/// Streaming: when `.with_streaming(true)` is set, the transport
/// requests SSE (`stream: true`) from the server and drains the
/// event stream as chunks arrive. This reduces time-to-first-byte
/// vs the batch path — the server starts sending as it generates
/// instead of waiting to buffer the whole response. Currently
/// the drained events still return as a `Vec<GenerationEvent>`
/// at the end (matches the Transport trait's shape); per-event
/// exposure through the SPI is a follow-on that adds a
/// `generate_stream` method returning an iterator.
#[derive(Clone)]
pub struct OpenAiTransport {
    base_url: String,
    api_key: Option<String>,
    /// HTTP timeout for a single request. Default 60s.
    timeout: std::time::Duration,
    /// Set to true to request SSE (`stream: true`).
    stream: bool,
    /// Optional media resolver — when set, `tg:` (and other
    /// non-URL) image TRIs get fetched + base64-encoded into
    /// `data:` URIs so GPT-4V + friends can see them. When
    /// unset, non-URL TRIs still reject with InvalidInput.
    media_resolver: Option<MediaResolver>,
    /// Extra HTTP headers attached to every outgoing request.
    /// Consumers that need identification headers (OpenRouter's
    /// HTTP-Referer / X-Title, Azure's api-version, etc.)
    /// wire them here. `Authorization: Bearer` is set from
    /// `api_key` and takes precedence.
    extra_headers: Vec<(String, String)>,
    /// Extra top-level JSON fields merged into every generated
    /// request body. Consumers that need endpoint-specific
    /// request-body fields (OpenRouter's `provider` config +
    /// `models` fallback array, vLLM extensions, etc.) wire
    /// them here. Merging is shallow — the extra map wins on
    /// key collision with the standard chat/embed body.
    extra_body: Option<serde_json::Value>,
}

impl std::fmt::Debug for OpenAiTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiTransport")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("timeout", &self.timeout)
            .field("stream", &self.stream)
            .field(
                "media_resolver",
                &self.media_resolver.as_ref().map(|_| "<closure>"),
            )
            .finish()
    }
}

impl Default for OpenAiTransport {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.into(),
            api_key: None,
            timeout: std::time::Duration::from_secs(60),
            stream: false,
            media_resolver: None,
            extra_headers: Vec::new(),
            extra_body: None,
        }
    }
}

impl OpenAiTransport {
    /// Build a transport pointed at a given endpoint root.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: None,
            timeout: std::time::Duration::from_secs(60),
            stream: false,
            media_resolver: None,
            extra_headers: Vec::new(),
            extra_body: None,
        }
    }

    /// Plug a resolver that turns Cognition TRIs into raw
    /// bytes + media type. When set, `Content::Image` messages
    /// whose TRI isn't already a URL get fetched + base64-encoded
    /// into `data:` URIs before shipping to OpenAI. Common wiring:
    /// close over a `cognition-store` handle inside the closure.
    pub fn with_media_resolver(mut self, resolver: MediaResolver) -> Self {
        self.media_resolver = Some(resolver);
        self
    }

    /// Set the API key (`Authorization: Bearer <key>` header).
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Override the HTTP timeout. Some endpoints (long-context
    /// generation on a small local box) need more than 60s.
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Enable server-side event streaming (SSE). Reduces
    /// time-to-first-byte on long generations; the transport
    /// still returns a batch `Vec<GenerationEvent>` at the end
    /// (per-event SPI exposure is a follow-on). Tool-call
    /// responses in streaming mode are rejected — argument
    /// fragmentation across deltas needs its own accumulator.
    pub fn with_streaming(mut self, streaming: bool) -> Self {
        self.stream = streaming;
        self
    }

    /// Attach an extra HTTP header sent with every outgoing
    /// request (`/v1/chat/completions`, `/v1/embeddings`,
    /// `/v1/models`, `/v1/completions`). Useful for
    /// provider-specific identification (OpenRouter's
    /// `HTTP-Referer` + `X-Title`, Azure's `api-version`,
    /// custom tenant-routing headers).
    ///
    /// Multiple calls accumulate. Extra headers are applied
    /// AFTER `Authorization: Bearer` (from
    /// [`Self::with_api_key`]), so an intentional
    /// `with_extra_header("Authorization", ...)` overrides
    /// the bearer.
    pub fn with_extra_header(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    /// Merge extra top-level JSON fields into every generated
    /// request body. Useful for endpoint-specific
    /// request-body extensions (OpenRouter's `provider`
    /// routing config + `models` fallback array, vLLM's
    /// `guided_json` / `use_beam_search`, etc.).
    ///
    /// Merging is shallow: keys in the extra map REPLACE
    /// same-named keys in the standard body. `messages`,
    /// `model`, `input` from the standard construction still
    /// win in the sense that they're populated first, but a
    /// caller who intentionally overrides them via
    /// `with_extra_body` gets that override.
    pub fn with_extra_body(mut self, extra: serde_json::Value) -> Self {
        self.extra_body = Some(extra);
        self
    }

    /// Access the accumulated extra headers — useful in tests
    /// and in adapters (e.g. cognition-openrouter-adapter)
    /// that want to inspect the wire shape they built.
    pub fn extra_headers(&self) -> &[(String, String)] {
        &self.extra_headers
    }

    /// Access the extra body payload if any.
    pub fn extra_body(&self) -> Option<&serde_json::Value> {
        self.extra_body.as_ref()
    }

    /// Ship a `generate()` request with an additional
    /// per-REQUEST `extra_body` merged on top of the static
    /// `with_extra_body` payload.  Enables sibling transports
    /// that translate per-request `GenerationOptions` into
    /// endpoint-specific fields (§26 vLLM: `top_k`, `min_p`,
    /// `guided_json` / `guided_regex` / `guided_grammar`, etc.)
    /// without maintaining a parallel HTTP + parsing stack.
    ///
    /// Merge order:
    ///   base body (from `messages` + fixed `options`)
    ///   → `self.extra_body` (static, constructor-time)
    ///   → `per_request_extras` (this argument, request-time)
    ///
    /// Later merges overwrite earlier same-named keys — the
    /// per-request payload wins.
    pub fn generate_with_extras(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
        per_request_extras: &Value,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        let mut body = request_body_for_ex(
            model,
            messages,
            options,
            self.stream,
            self.media_resolver.as_ref(),
        )?;
        if let Some(extra) = &self.extra_body {
            merge_extra_body(&mut body, extra);
        }
        merge_extra_body(&mut body, per_request_extras);

        let url = format!(
            "{}/v1/chat/completions",
            self.base_url.trim_end_matches('/')
        );
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| GenerationError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.post(&url).json(&body));
        let resp = req.send().map_err(map_reqwest_error)?;
        let status = resp.status();

        if self.stream {
            if !status.is_success() {
                let text = resp.text().unwrap_or_default();
                return Err(GenerationError::EngineFailure(format!(
                    "openai returned status {status}: {text}"
                )));
            }
            return parse_sse_stream(resp);
        }

        let text = resp
            .text()
            .map_err(|e| GenerationError::EngineFailure(format!("read body: {e}")))?;
        if !status.is_success() {
            return Err(GenerationError::EngineFailure(format!(
                "openai returned status {status}: {text}"
            )));
        }
        let json: Value = serde_json::from_str(&text).map_err(|e| {
            GenerationError::EngineFailure(format!("parse response json: {e} — body: {text}"))
        })?;
        parse_response(&json)
    }

    /// Internal: apply bearer auth + extra headers to any
    /// outgoing request. Bearer auth is applied FIRST so an
    /// extra_header that names "Authorization" wins on
    /// intentional override — matches the docstring on
    /// `with_extra_header`.
    fn decorate(&self, mut req: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        if let Some(k) = &self.api_key {
            req = req.bearer_auth(k);
        }
        for (name, value) in &self.extra_headers {
            req = req.header(name.as_str(), value.as_str());
        }
        req
    }
}

/// Internal: shallow-merge a caller's extra body into an
/// already-constructed request body. Extra keys REPLACE
/// same-named base keys. Both bodies must be JSON objects
/// (arrays / scalars in `extra` are ignored — no sensible
/// shallow-merge for those).
pub(crate) fn merge_extra_body(base: &mut serde_json::Value, extra: &serde_json::Value) {
    let (base_obj, extra_obj) = match (base.as_object_mut(), extra.as_object()) {
        (Some(b), Some(e)) => (b, e),
        _ => return,
    };
    for (k, v) in extra_obj {
        base_obj.insert(k.clone(), v.clone());
    }
}

impl Transport for OpenAiTransport {
    fn id(&self) -> &str {
        "openai"
    }

    fn version(&self) -> &str {
        "v1-blocking"
    }

    fn advertised_models(&self) -> Vec<String> {
        // Best-effort /v1/models discovery. Returns an empty
        // list on any network / parse error rather than
        // propagating — the trait spec says empty means "any".
        let url = format!("{}/v1/models", self.base_url.trim_end_matches('/'));
        let client = match reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
        {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let req = self.decorate(client.get(&url));
        let resp = match req.send() {
            Ok(r) if r.status().is_success() => r,
            _ => return Vec::new(),
        };
        let json: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        json.get("data")
            .and_then(|d| d.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        entry.get("id").and_then(|id| id.as_str()).map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn generate(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        let mut body =
            request_body_for_ex(model, messages, options, self.stream, self.media_resolver.as_ref())?;
        if let Some(extra) = &self.extra_body {
            merge_extra_body(&mut body, extra);
        }
        let url = format!("{}/v1/chat/completions", self.base_url.trim_end_matches('/'));

        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| GenerationError::EngineFailure(format!("http client build: {e}")))?;

        let req = self.decorate(client.post(&url).json(&body));

        let resp = req.send().map_err(map_reqwest_error)?;
        let status = resp.status();

        if self.stream {
            // Streaming path: reqwest's blocking Response
            // implements io::Read — feed it through a
            // BufReader so we can iterate lines as they arrive
            // rather than buffering the whole response.
            if !status.is_success() {
                let text = resp.text().unwrap_or_default();
                return Err(GenerationError::EngineFailure(format!(
                    "openai returned status {status}: {text}"
                )));
            }
            return parse_sse_stream(resp);
        }

        let text = resp
            .text()
            .map_err(|e| GenerationError::EngineFailure(format!("read body: {e}")))?;

        if !status.is_success() {
            return Err(GenerationError::EngineFailure(format!(
                "openai returned status {status}: {text}"
            )));
        }

        let json: Value = serde_json::from_str(&text).map_err(|e| {
            GenerationError::EngineFailure(format!("parse response json: {e} — body: {text}"))
        })?;
        parse_response(&json)
    }

    fn generate_stream(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<crate::transport::EventStream, GenerationError> {
        // Streaming path: return an iterator that yields events
        // as SSE chunks arrive on the wire. Non-streaming
        // callers fall back to the default trait impl (batch
        // generate() then Vec-as-iterator).
        if !self.stream {
            let events = self.generate(model, messages, options)?;
            return Ok(Box::new(events.into_iter().map(Ok)));
        }

        // Send with stream: true; hand the raw Response's line
        // reader into an SseEventIterator that yields Cognition
        // GenerationEvents as delta chunks decode.
        let mut body = request_body_for_ex(
            model,
            messages,
            options,
            true,
            self.media_resolver.as_ref(),
        )?;
        if let Some(extra) = &self.extra_body {
            merge_extra_body(&mut body, extra);
        }
        let url = format!("{}/v1/chat/completions", self.base_url.trim_end_matches('/'));
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| GenerationError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.post(&url).json(&body));
        let resp = req.send().map_err(map_reqwest_error)?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(GenerationError::EngineFailure(format!(
                "openai returned status {status}: {text}"
            )));
        }
        Ok(Box::new(SseEventIterator::new(resp)))
    }

    fn ping(&self) -> Result<(), EngineError> {
        // Cheap: HEAD the /v1/models endpoint (most
        // OpenAI-compat servers accept it). If reqwest is
        // configured wrong, this catches it before a real
        // generation call.
        let url = format!("{}/v1/models", self.base_url.trim_end_matches('/'));
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| EngineError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.head(&url));
        match req.send() {
            Ok(_) => Ok(()),
            Err(e) => Err(EngineError::NetworkFailure(format!(
                "openai ping failed: {e}"
            ))),
        }
    }

    fn cancel(&self, request_id: &str) -> Result<(), EngineError> {
        // Real DELETE /v1/chat/completions/{id} — OpenAI + some
        // openai-compat servers support this. Servers that
        // don't return 404 or 405; we surface those as
        // NetworkFailure so the caller knows cancel didn't
        // stick.
        let url = format!(
            "{}/v1/chat/completions/{request_id}",
            self.base_url.trim_end_matches('/')
        );
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .map_err(|e| EngineError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.delete(&url));
        match req.send() {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => Err(EngineError::NetworkFailure(format!(
                "openai cancel returned {}", r.status()
            ))),
            Err(e) => Err(EngineError::NetworkFailure(format!(
                "openai cancel failed: {e}"
            ))),
        }
    }

    fn supports_embeddings(&self) -> bool {
        true
    }

    fn embed(
        &self,
        model: &str,
        input: &str,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        let mut body = embed_request_body(model, input, options);
        if let Some(extra) = &self.extra_body {
            merge_extra_body(&mut body, extra);
        }

        let url = format!("{}/v1/embeddings", self.base_url.trim_end_matches('/'));

        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| EngineError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.post(&url).json(&body));
        let resp = req.send().map_err(|e| {
            if e.is_timeout() {
                EngineError::NetworkFailure(format!("openai embed timed out: {e}"))
            } else {
                EngineError::NetworkFailure(format!("openai embed request: {e}"))
            }
        })?;
        let status = resp.status();
        let text = resp
            .text()
            .map_err(|e| EngineError::EngineFailure(format!("read embed body: {e}")))?;
        if !status.is_success() {
            return Err(EngineError::EngineFailure(format!(
                "openai embed returned status {status}: {text}"
            )));
        }
        let json: Value = serde_json::from_str(&text).map_err(|e| {
            EngineError::EngineFailure(format!("parse embed response json: {e} — body: {text}"))
        })?;
        parse_embed_response(&json, options)
    }

    fn embed_multimodal(
        &self,
        model: &str,
        input: &EmbedInput,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        // Text delegates to `embed` — identical wire.
        if let EmbedInput::Text(t) = input {
            return self.embed(model, t, options);
        }

        // Image / Audio route through the same /v1/embeddings
        // endpoint but with a different `input` shape (the
        // OpenAI-compat multimodal-embed extension: each entry
        // is `{"type": "image_url" | "audio", ...}`). Servers
        // without the extension return 400; the caller sees a
        // typed `EngineFailure` with the server body preserved.
        let mut body = embed_request_body_multimodal(model, input, options)?;
        if let Some(extra) = &self.extra_body {
            merge_extra_body(&mut body, extra);
        }
        let url = format!("{}/v1/embeddings", self.base_url.trim_end_matches('/'));

        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .build()
            .map_err(|e| EngineError::EngineFailure(format!("http client build: {e}")))?;
        let req = self.decorate(client.post(&url).json(&body));
        let resp = req.send().map_err(|e| {
            if e.is_timeout() {
                EngineError::NetworkFailure(format!("openai embed_multimodal timed out: {e}"))
            } else {
                EngineError::NetworkFailure(format!("openai embed_multimodal request: {e}"))
            }
        })?;
        let status = resp.status();
        let text = resp
            .text()
            .map_err(|e| EngineError::EngineFailure(format!("read embed body: {e}")))?;
        if !status.is_success() {
            return Err(EngineError::EngineFailure(format!(
                "openai embed_multimodal ({}) returned status {status}: {text}",
                input.kind()
            )));
        }
        let json: Value = serde_json::from_str(&text).map_err(|e| {
            EngineError::EngineFailure(format!(
                "parse embed_multimodal response json: {e} — body: {text}"
            ))
        })?;
        parse_embed_response(&json, options)
    }
}

fn map_reqwest_error(e: reqwest::Error) -> GenerationError {
    if e.is_timeout() {
        GenerationError::EngineFailure(format!("openai timed out: {e}"))
    } else if e.is_connect() || e.is_request() {
        // Network-adjacent — surface as EngineFailure with the
        // detail preserved so callers can inspect.
        GenerationError::EngineFailure(format!("openai network: {e}"))
    } else {
        GenerationError::EngineFailure(format!("openai request: {e}"))
    }
}

// ── Request serialization (pure, unit-testable) ───────────

#[derive(Serialize)]
struct OpenAiRequest<'a> {
    model: &'a str,
    messages: Vec<OpenAiMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stop: Vec<String>,
    // Grammar / response_format / tools pass through as opaque
    // bytes when set; a follow-on wires the specific shapes.
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
}

/// A message shipped to OpenAI. `content` is either a plain
/// string (text-only messages — common case, keeps the request
/// body small) OR the content-array form (multimodal messages).
/// serde's `untagged` picks between the variants automatically.
#[derive(Serialize)]
struct OpenAiMessage {
    role: String,
    content: OpenAiContent,
}

#[derive(Serialize)]
#[serde(untagged)]
enum OpenAiContent {
    /// Text-only shorthand: OpenAI accepts a plain string here
    /// for text messages. We prefer it for smaller request
    /// bodies + broader server compatibility (older
    /// openai-compat servers may not handle the content-array
    /// form).
    Text(String),
    /// Multimodal content array: mix of text + images.
    /// Only used when the message has at least one non-text
    /// content item.
    Array(Vec<OpenAiContentPart>),
}

/// One element of a multimodal content array.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAiContentPart {
    Text { text: String },
    ImageUrl { image_url: OpenAiImageUrl },
}

#[derive(Serialize)]
struct OpenAiImageUrl {
    url: String,
}

/// Serialize a cognition request into the OpenAI request-body
/// shape. Pure — HTTP happens at the call site.
///
/// Multi-modal content (image / audio / document) surfaces as
/// `RuntimeFailure` — OpenAI's multimodal message shape uses a
/// content-array that a follow-on batch handles.
pub(crate) fn request_body_for(
    model: &str,
    messages: &[Message],
    options: &GenerationOptions,
) -> Result<Value, GenerationError> {
    request_body_for_ex(model, messages, options, false, None)
}

/// Extended request-body builder with an explicit `stream`
/// flag + optional media resolver. Public-crate for the openai
/// module; the trait-facing `request_body_for` defaults both
/// to their off states so pre-existing callers stay batch-
/// mode + URL-only.
pub(crate) fn request_body_for_ex(
    model: &str,
    messages: &[Message],
    options: &GenerationOptions,
    stream: bool,
    media_resolver: Option<&MediaResolver>,
) -> Result<Value, GenerationError> {
    let mut openai_messages: Vec<OpenAiMessage> = Vec::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        let role = map_role(m.role);
        let content = build_content(&m.content, i, media_resolver)?;
        openai_messages.push(OpenAiMessage { role: role.into(), content });
    }

    let req = OpenAiRequest {
        model,
        messages: openai_messages,
        stream,
        max_tokens: options.max_output_tokens,
        temperature: options.temperature,
        top_p: options.top_p,
        seed: options.seed,
        stop: options.stop.clone(),
        response_format: options.response_format.as_ref().and_then(response_format_json),
        tools: options.tools.iter().filter_map(tool_json).collect(),
    };
    serde_json::to_value(&req)
        .map_err(|e| GenerationError::EngineFailure(format!("serialize request: {e}")))
}

/// Build the JSON body for a `POST /v1/embeddings` call. Pure —
/// HTTP happens at the call site.
///
/// Wire shape (OpenAI + vLLM + Together + all openai-compat):
///
/// ```json
/// { "model": "text-embedding-3-small",
///   "input": "the text",
///   "encoding_format": "float",
///   "dimensions": <optional> }
/// ```
///
/// `EmbedOptions::pooling` doesn't map to a wire field — OpenAI's
/// server picks pooling internally per model. Cognition's pooling
/// intent is preserved for downstream normalization (the caller
/// can still cosine-normalize if `normalize` is set).
pub(crate) fn embed_request_body(
    model: &str,
    input: &str,
    _options: &EmbedOptions,
) -> Value {
    serde_json::json!({
        "model": model,
        "input": input,
        "encoding_format": "float",
    })
}

/// Parse an OpenAI-compatible embeddings response into
/// [`Embedding`]. Optionally L2-normalizes when
/// `options.normalize` is set.
///
/// Response shape:
///
/// ```json
/// { "object": "list",
///   "data": [{ "index": 0, "embedding": [0.1, 0.2, ...], "object": "embedding" }],
///   "model": "...",
///   "usage": { "prompt_tokens": 5, "total_tokens": 5 } }
/// ```
///
/// A response with zero data entries or a non-numeric embedding
/// vector surfaces as `EngineError::EngineFailure`. Vector length
/// becomes `Embedding::dimensions`.
pub(crate) fn parse_embed_response(
    json: &Value,
    options: &EmbedOptions,
) -> Result<Embedding, EngineError> {
    let data = json.get("data").and_then(|d| d.as_array()).ok_or_else(|| {
        EngineError::EngineFailure(format!(
            "openai embed response missing `data` array — body: {json}"
        ))
    })?;
    let first = data.first().ok_or_else(|| {
        EngineError::EngineFailure("openai embed response `data` array is empty".into())
    })?;
    let vec_json = first
        .get("embedding")
        .and_then(|e| e.as_array())
        .ok_or_else(|| {
            EngineError::EngineFailure(
                "openai embed response missing `data[0].embedding` array".into(),
            )
        })?;
    let mut vector: Vec<f32> = Vec::with_capacity(vec_json.len());
    for (i, v) in vec_json.iter().enumerate() {
        let f = v.as_f64().ok_or_else(|| {
            EngineError::EngineFailure(format!(
                "openai embed response embedding[{i}] is not numeric"
            ))
        })?;
        vector.push(f as f32);
    }
    if options.normalize && !vector.is_empty() {
        let norm: f32 = vector.iter().map(|&v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in &mut vector {
                *v /= norm;
            }
        }
    }
    let dimensions = vector.len() as u32;
    let input_tokens = json
        .get("usage")
        .and_then(|u| u.get("prompt_tokens"))
        .and_then(|t| t.as_u64())
        .unwrap_or(0);
    Ok(Embedding {
        vector,
        dimensions,
        input_tokens,
    })
}

/// Multimodal-embed request body — image / audio input via
/// the OpenAI-compat multimodal-embeddings extension.
///
/// Wire shape (mirrors the OpenAI multimodal extension used by
/// several CLIP-serving forks):
///
/// ```json
/// { "model": "clip-vit-base",
///   "input": [
///     { "type": "image_url",
///       "image_url": { "url": "data:image/png;base64,..." } }
///   ],
///   "encoding_format": "float" }
/// ```
///
/// Text input surfaces as `unreachable!` — the caller
/// (`embed_multimodal`) short-circuits Text into `embed_request_body`
/// before reaching here.
pub(crate) fn embed_request_body_multimodal(
    model: &str,
    input: &EmbedInput,
    _options: &EmbedOptions,
) -> Result<Value, EngineError> {
    use base64::Engine;
    let encoder = base64::engine::general_purpose::STANDARD;
    let entry = match input {
        EmbedInput::Text(_) => {
            return Err(EngineError::EngineFailure(
                "embed_request_body_multimodal called with Text — route \
                 through embed_request_body instead"
                    .into(),
            ));
        }
        EmbedInput::Image { bytes, mime } => {
            let b64 = encoder.encode(bytes);
            serde_json::json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{mime};base64,{b64}") }
            })
        }
        EmbedInput::Audio { bytes, mime } => {
            let b64 = encoder.encode(bytes);
            // OpenAI's audio-embed shape is less
            // standardized across forks; use the `audio_url`
            // convention that mirrors `image_url`. Servers
            // that expect a different shape return 400 with
            // a diagnostic.
            serde_json::json!({
                "type": "audio_url",
                "audio_url": { "url": format!("data:{mime};base64,{b64}") }
            })
        }
    };
    Ok(serde_json::json!({
        "model": model,
        "input": [entry],
        "encoding_format": "float",
    }))
}

fn map_role(role: Role) -> &'static str {
    match role {
        Role::System | Role::Developer => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Assemble a message's `content` for OpenAI. Picks the
/// plain-string shorthand when every content item is text /
/// tool-result (backward-compat with older servers and smaller
/// wire size); switches to the multimodal content-array shape
/// when any image / audio / document is present.
///
/// Media handling (Phase 1): `MediaRef.tri` must already be a
/// resolvable URL — either `http://…`, `https://…`, or a
/// `data:` URI (base64 payload inline). TRI strings without
/// one of those schemes surface as `InvalidInput` with a clear
/// message. A follow-on adds bytes-to-data-URI conversion
/// against the cognition-store cache so callers can point at
/// artifact TRIs directly.
///
/// Audio + document content types reject in Phase 1 —
/// OpenAI's Realtime API handles audio via a completely
/// separate shape, and PDF/document upload is a different
/// endpoint. Sibling batches ship those when needed.
fn build_content(
    content: &[Content],
    index: usize,
    media_resolver: Option<&MediaResolver>,
) -> Result<OpenAiContent, GenerationError> {
    // Fast path: message is text/tool-result only → plain string.
    let all_textual = content.iter().all(|c| {
        matches!(c, Content::Text(_) | Content::ToolResult(_))
    });
    if all_textual {
        let mut buf = String::new();
        for c in content {
            match c {
                Content::Text(t) => buf.push_str(t),
                Content::ToolResult(tr) => {
                    buf.push_str(&String::from_utf8_lossy(&tr.payload));
                }
                _ => unreachable!("filtered above"),
            }
        }
        return Ok(OpenAiContent::Text(buf));
    }

    // Multimodal path: build a content array.
    let mut parts: Vec<OpenAiContentPart> = Vec::with_capacity(content.len());
    for c in content {
        match c {
            Content::Text(t) => parts.push(OpenAiContentPart::Text { text: t.clone() }),
            Content::ToolResult(tr) => parts.push(OpenAiContentPart::Text {
                text: String::from_utf8_lossy(&tr.payload).into_owned(),
            }),
            Content::Image(mr) => {
                let url = image_url_from_ref(mr, index, media_resolver)?;
                parts.push(OpenAiContentPart::ImageUrl {
                    image_url: OpenAiImageUrl { url },
                });
            }
            Content::Audio(_) => {
                return Err(GenerationError::InvalidInput(format!(
                    "openai transport: audio content at message index {index} needs the Realtime API (deferred to a follow-on)"
                )));
            }
            Content::Document(_) => {
                return Err(GenerationError::InvalidInput(format!(
                    "openai transport: document content at message index {index} needs the files/assistant API (deferred to a follow-on)"
                )));
            }
        }
    }
    Ok(OpenAiContent::Array(parts))
}

/// Translate a Cognition `MediaRef` into an OpenAI
/// `image_url.url` string.
///
/// Resolution order:
/// 1. URL-shaped TRIs (`http://`, `https://`, `data:`) pass
///    through verbatim.
/// 2. Everything else (e.g. `tg:image/…@sha256:…`) requires a
///    media resolver; when set, the resolver fetches the bytes
///    and this function base64-encodes them into a `data:` URI.
///    When no resolver is set, InvalidInput surfaces with an
///    actionable message.
fn image_url_from_ref(
    mr: &cognition_llm::MediaRef,
    index: usize,
    media_resolver: Option<&MediaResolver>,
) -> Result<String, GenerationError> {
    let tri = &mr.tri;
    if tri.starts_with("http://")
        || tri.starts_with("https://")
        || tri.starts_with("data:")
    {
        return Ok(tri.clone());
    }
    let resolver = media_resolver.ok_or_else(|| {
        GenerationError::InvalidInput(format!(
            "openai transport: image at message index {index} has non-resolvable TRI '{tri}' — needs http(s):// or data:// scheme, or an OpenAiTransport::with_media_resolver closure to fetch bytes"
        ))
    })?;
    let (bytes, resolved_mime) = resolver(tri).map_err(|e| {
        GenerationError::InvalidInput(format!(
            "openai transport: media resolver rejected TRI '{tri}' for message index {index}: {e}"
        ))
    })?;
    // Prefer the resolver's media type; fall back to the
    // MediaRef's declared one if the resolver returned empty.
    let mime = if resolved_mime.is_empty() {
        mr.media_type.clone()
    } else {
        resolved_mime
    };
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:{mime};base64,{encoded}"))
}

/// Best-effort translation of ResponseFormat into OpenAI's
/// response_format field. If we can't map cleanly, drop it
/// (the sampler-side grammar path still enforces the constraint
/// locally when running against llama.cpp; a remote OpenAI-
/// compat server that ignores an unknown field just responds
/// without constraints).
fn response_format_json(rf: &cognition_llm::ResponseFormat) -> Option<Value> {
    use cognition_llm::ResponseFormat;
    match rf {
        ResponseFormat::Text => Some(serde_json::json!({"type": "text"})),
        ResponseFormat::Json => Some(serde_json::json!({"type": "json_object"})),
        ResponseFormat::JsonSchema(g) => {
            // OpenAI-shape json-schema wrapping.
            let schema = serde_json::from_slice::<Value>(&g.bytes).ok()?;
            Some(serde_json::json!({
                "type": "json_schema",
                "json_schema": { "name": "cognition_schema", "schema": schema }
            }))
        }
        ResponseFormat::GrammarBnf(_) => None,
    }
}

fn tool_json(t: &cognition_llm::Tool) -> Option<Value> {
    let schema = serde_json::from_slice::<Value>(&t.input_schema).ok()?;
    Some(serde_json::json!({
        "type": "function",
        "function": {
            "name": &t.name,
            "description": &t.description,
            "parameters": schema,
        }
    }))
}

// ── SSE streaming ──────────────────────────────────────────

/// Delta shape in a streaming chat-completions chunk:
/// `data: {"choices":[{"delta":{"content":"..."}}]}` per line.
#[derive(Deserialize)]
struct OpenAiStreamChunk {
    #[serde(default)]
    choices: Vec<OpenAiStreamChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Deserialize)]
struct OpenAiStreamChoice {
    #[serde(default)]
    delta: OpenAiStreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct OpenAiStreamDelta {
    #[serde(default)]
    content: Option<String>,
    /// Tool-call fragments — OpenAI fragments the function name
    /// + arguments across multiple deltas. Each entry carries
    /// an `index` identifying which tool call it extends.
    #[serde(default)]
    tool_calls: Vec<OpenAiStreamToolCallDelta>,
}

#[derive(Deserialize, Default)]
struct OpenAiStreamToolCallDelta {
    /// Which tool call this delta extends. The first delta for
    /// a given index carries the id + function.name; subsequent
    /// deltas append to function.arguments.
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<OpenAiStreamToolCallFunctionDelta>,
}

#[derive(Deserialize, Default)]
struct OpenAiStreamToolCallFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    /// JSON-serialized arguments — fragmented across deltas.
    /// The accumulator concatenates them; a final valid JSON
    /// object materializes only after all fragments arrive.
    #[serde(default)]
    arguments: Option<String>,
}

/// Accumulator for a tool call assembled from streaming
/// deltas. `id` + `name` typically arrive in the first delta
/// for the tool's index; `arguments` accumulates piece-by-piece
/// across every delta at that index.
#[derive(Debug, Default, Clone)]
struct PartialToolCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

/// Parse an SSE stream from an OpenAI chat-completions endpoint
/// into a batch of `GenerationEvent`s.
///
/// Line-oriented reader → each `data: {...}` chunk is parsed as
/// JSON, its delta.content appended to an accumulator. Final
/// `data: [DONE]` terminates. Missing DONE (server closed early)
/// still returns whatever accumulated + Finish(Stop).
///
/// Scope caveats (phase 1):
/// - Tool-call streaming is deliberately not accumulated —
///   OpenAI fragments `function.arguments` across deltas which
///   needs its own state machine. When a chunk has non-empty
///   tool_calls the parser returns an error naming the deferred
///   piece.
/// - Server-sent-event fields other than `data:` (`event:`,
///   `id:`, `retry:`) are ignored — OpenAI doesn't use them.
pub(crate) fn parse_sse_stream(
    resp: reqwest::blocking::Response,
) -> Result<Vec<GenerationEvent>, GenerationError> {
    use std::io::BufRead;

    let reader = std::io::BufReader::new(resp);
    let mut accumulated_text = String::new();
    let mut usage: Option<UsageEvent> = None;
    let mut finish = FinishReason::Stop;
    let mut got_done = false;

    for line_result in reader.lines() {
        let line = line_result.map_err(|e| {
            GenerationError::EngineFailure(format!("sse read: {e}"))
        })?;
        // SSE separates events with blank lines; ignore those.
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        // Only care about `data:` fields.
        let data = match trimmed.strip_prefix("data:") {
            Some(d) => d.trim_start(),
            None => continue,
        };
        if data == "[DONE]" {
            got_done = true;
            break;
        }
        let chunk: OpenAiStreamChunk = serde_json::from_str(data).map_err(|e| {
            GenerationError::EngineFailure(format!("sse chunk parse: {e} — chunk: {data}"))
        })?;

        for choice in chunk.choices {
            if let Some(content) = choice.delta.content {
                accumulated_text.push_str(&content);
            }
            if let Some(reason) = choice.finish_reason.as_deref() {
                finish = map_finish_reason(Some(reason));
            }
        }
        if let Some(u) = chunk.usage {
            usage = Some(UsageEvent {
                input_tokens: u.prompt_tokens.unwrap_or(0),
                output_tokens: u.completion_tokens.unwrap_or(0),
            });
        }
    }

    let mut events: Vec<GenerationEvent> = Vec::with_capacity(3);
    if !accumulated_text.is_empty() {
        events.push(GenerationEvent::Text(TextEvent {
            text: accumulated_text,
        }));
    }
    if let Some(u) = usage {
        events.push(GenerationEvent::Usage(u));
    }
    events.push(GenerationEvent::Finish(finish));

    // Signal via engine failure if the server closed WITHOUT
    // sending [DONE] AND we got nothing back — that's
    // usually a truncated response worth surfacing.
    if !got_done && events.len() == 1 {
        return Err(GenerationError::EngineFailure(
            "sse stream ended without any data chunks or [DONE] marker".into(),
        ));
    }
    Ok(events)
}

/// Per-event streaming iterator over an OpenAI SSE response.
///
/// Yields ONE `GenerationEvent` per SSE `data:` chunk that
/// carries content. Text deltas become their own Text events
/// (real per-event streaming — a UI observing via AgentLoop sees
/// them as they arrive). The final `[DONE]` marker (or wire
/// EOF) emits the trailing Finish event.
///
/// Constraints: Usage events streamed in mid-response are
/// yielded as they arrive. Tool-call fragments in streaming
/// mode are still rejected — argument-accumulation across
/// deltas needs its own state machine (deferred).
pub(crate) struct SseEventIterator<R: std::io::BufRead> {
    lines: std::io::Lines<R>,
    /// Set when we've seen `data: [DONE]` OR the wire closed;
    /// next call emits the trailing Finish and then None.
    end_pending: Option<FinishReason>,
    /// Set once we've emitted the trailing Finish.
    done: bool,
    /// Most recently observed finish reason from any chunk;
    /// held so the trailing Finish uses it.
    seen_finish: FinishReason,
    /// Tool-call fragments accumulated across deltas. Keyed by
    /// the `index` OpenAI assigns to each in-flight tool call.
    /// BTreeMap so drained emission is stable (index-ordered).
    partial_tool_calls: std::collections::BTreeMap<u32, PartialToolCall>,
    /// Queue of ToolCall events already assembled from the
    /// accumulator. Drained one-per-iterator-next before
    /// yielding the terminal Finish.
    tool_call_queue: std::collections::VecDeque<GenerationEvent>,
}

impl SseEventIterator<std::io::BufReader<reqwest::blocking::Response>> {
    fn new(resp: reqwest::blocking::Response) -> Self {
        use std::io::BufRead;
        let reader = std::io::BufReader::new(resp);
        Self {
            lines: reader.lines(),
            end_pending: None,
            done: false,
            seen_finish: FinishReason::Stop,
            partial_tool_calls: std::collections::BTreeMap::new(),
            tool_call_queue: std::collections::VecDeque::new(),
        }
    }
}

#[cfg(test)]
impl<R: std::io::BufRead> SseEventIterator<R> {
    /// Test-only constructor from any BufRead so unit tests
    /// don't need a mock reqwest::Response.
    fn from_reader(reader: R) -> Self {
        use std::io::BufRead;
        Self {
            lines: reader.lines(),
            end_pending: None,
            done: false,
            seen_finish: FinishReason::Stop,
            partial_tool_calls: std::collections::BTreeMap::new(),
            tool_call_queue: std::collections::VecDeque::new(),
        }
    }
}

impl<R: std::io::BufRead> Iterator for SseEventIterator<R> {
    type Item = Result<GenerationEvent, GenerationError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        // Tool-call fragments accumulate silently across chunks
        // (name/arguments arrive piece-by-piece). Once end is
        // pending, drain the accumulator into ToolCall events
        // BEFORE the terminal Finish so consumers see the
        // ordering Text*, ToolCall*, Finish that matches the
        // batch response shape.
        if let Some(event) = self.tool_call_queue.pop_front() {
            return Some(Ok(event));
        }
        if let Some(reason) = self.end_pending {
            // Close every in-flight tool call by emitting a
            // terminating ToolCallDelta with `is_last = true`.
            // Consumers that fold deltas into ToolCallEvent via
            // ToolCallAccumulator get their calls materialized
            // at this boundary; consumers that stream fragments
            // directly (chat SSE, realtime) see the close
            // frame and emit their `.done` events.
            //
            // Ordering matches the batch shape: per-call
            // Text* → ToolCallDelta*(is_last=true) → Finish.
            if !self.partial_tool_calls.is_empty() {
                let drained = std::mem::take(&mut self.partial_tool_calls);
                for (idx, ptc) in drained {
                    // Fragments arrived in real time via the
                    // main loop; this is the CLOSE marker only,
                    // with an empty arguments_delta unless the
                    // call never emitted any fragment content
                    // (edge case: an id-only delta with no
                    // name / no arguments arriving right before
                    // finish — surface whatever the parser
                    // captured).
                    self.tool_call_queue.push_back(GenerationEvent::ToolCallDelta(
                        cognition_llm::ToolCallDeltaEvent {
                            id: ptc.id.unwrap_or_else(|| format!("openai-tool-call-{idx}")),
                            index: idx,
                            name: None,
                            arguments_delta: Vec::new(),
                            arguments_media_type: None,
                            is_last: true,
                        },
                    ));
                }
                if let Some(event) = self.tool_call_queue.pop_front() {
                    return Some(Ok(event));
                }
            }
            self.done = true;
            self.end_pending = None;
            let _ = reason; // silence "unused binding" from the take path above
            return Some(Ok(GenerationEvent::Finish(self.seen_finish)));
        }

        loop {
            let line = match self.lines.next() {
                Some(Ok(l)) => l,
                Some(Err(e)) => {
                    return Some(Err(GenerationError::EngineFailure(format!(
                        "sse read: {e}"
                    ))));
                }
                None => {
                    self.end_pending = Some(self.seen_finish);
                    return self.next();
                }
            };
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            let data = match trimmed.strip_prefix("data:") {
                Some(d) => d.trim_start(),
                None => continue,
            };
            if data == "[DONE]" {
                self.end_pending = Some(self.seen_finish);
                return self.next();
            }
            let chunk: OpenAiStreamChunk = match serde_json::from_str(data) {
                Ok(c) => c,
                Err(e) => {
                    return Some(Err(GenerationError::EngineFailure(format!(
                        "sse chunk parse: {e} — chunk: {data}"
                    ))));
                }
            };
            for choice in chunk.choices {
                if let Some(reason) = choice.finish_reason.as_deref() {
                    self.seen_finish = map_finish_reason(Some(reason));
                }
                // Emit ToolCallDelta per fragment AND keep the
                // per-index partial state around so end-of-
                // stream can synthesize the `is_last=true`
                // close marker. Downstream consumers that fold
                // deltas via ToolCallAccumulator reconstruct
                // the fully-formed ToolCallEvent; consumers
                // that stream fragments directly (chat SSE,
                // realtime .arguments.delta) see them as they
                // arrive.
                for tc_delta in choice.delta.tool_calls {
                    let idx = tc_delta.index.unwrap_or(0);
                    let entry = self.partial_tool_calls.entry(idx).or_default();
                    let is_first_fragment = entry.id.is_none();
                    if let Some(id) = &tc_delta.id {
                        if entry.id.is_none() {
                            entry.id = Some(id.clone());
                        }
                    }
                    // Compose the fragment payload: name comes
                    // in on the first fragment (usually with an
                    // id), arguments accumulate over subsequent
                    // fragments. Emit ONE ToolCallDelta per
                    // wire fragment so downstream can render
                    // partial args live.
                    let mut delta_name: Option<String> = None;
                    let mut delta_args: Vec<u8> = Vec::new();
                    if let Some(func) = &tc_delta.function {
                        if let Some(name) = &func.name {
                            entry.name.push_str(name);
                            delta_name = Some(name.clone());
                        }
                        if let Some(args) = &func.arguments {
                            entry.arguments.push_str(args);
                            delta_args = args.as_bytes().to_vec();
                        }
                    }
                    // The id we surface on the delta prefers
                    // the fragment's own id (first fragment) or
                    // the entry's accumulated id (continuation
                    // fragments referring back to the earlier
                    // id-carrying fragment).
                    let surfaced_id = tc_delta
                        .id
                        .clone()
                        .or_else(|| entry.id.clone())
                        .unwrap_or_else(|| format!("openai-tool-call-{idx}"));
                    // Media type is `application/json` for
                    // OpenAI function-call streaming — declared
                    // on the FIRST fragment only per the SPI
                    // convention.
                    let media_type = if is_first_fragment {
                        Some("application/json".to_string())
                    } else {
                        None
                    };
                    self.tool_call_queue.push_back(GenerationEvent::ToolCallDelta(
                        cognition_llm::ToolCallDeltaEvent {
                            id: surfaced_id,
                            index: idx,
                            name: delta_name,
                            arguments_delta: delta_args,
                            arguments_media_type: media_type,
                            is_last: false, // close marker fires at end_pending
                        },
                    ));
                }
                // Content coexists with tool_calls in the same
                // chunk on some upstreams (OpenAI's assistant
                // "thinking" + tool_call combined delta). Queue
                // it AFTER the tool-call deltas so ordering
                // stays Text-follows-ToolCall — matches the
                // batch-response ordering. Earlier revisions
                // returned early on the first tool-call delta
                // and silently dropped the content; this drain
                // path preserves it.
                if let Some(content) = choice.delta.content {
                    if !content.is_empty() {
                        self.tool_call_queue.push_back(GenerationEvent::Text(TextEvent {
                            text: content,
                        }));
                    }
                }
                // Drain everything enqueued this chunk.
                if let Some(event) = self.tool_call_queue.pop_front() {
                    return Some(Ok(event));
                }
            }
            if let Some(u) = chunk.usage {
                return Some(Ok(GenerationEvent::Usage(UsageEvent {
                    input_tokens: u.prompt_tokens.unwrap_or(0),
                    output_tokens: u.completion_tokens.unwrap_or(0),
                })));
            }
        }
    }
}

// ── Response deserialization (pure, unit-testable) ────────

#[derive(Deserialize)]
struct OpenAiResponse {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiChoiceMessage,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiChoiceMessage {
    #[serde(default)]
    content: Option<String>,
    /// Newer OpenAI chat-completions responses include a
    /// `tool_calls: [{id, type, function: {name, arguments}}]`
    /// array when the model invokes tools. Parsed into
    /// `GenerationEvent::ToolCall` per entry so AgentLoop can
    /// dispatch them.
    #[serde(default)]
    tool_calls: Vec<OpenAiToolCall>,
}

#[derive(Deserialize)]
struct OpenAiToolCall {
    #[serde(default)]
    id: Option<String>,
    /// Always `"function"` in current OpenAI API; kept optional
    /// so a server dropping this field doesn't break parsing.
    #[serde(default, rename = "type")]
    _kind: Option<String>,
    function: OpenAiToolCallFunction,
}

#[derive(Deserialize)]
struct OpenAiToolCallFunction {
    name: String,
    /// OpenAI encodes arguments as a JSON-serialized STRING
    /// (not an object). Preserve verbatim as bytes so the tool
    /// handler can parse it back with whatever schema the tool
    /// declared.
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    /// vLLM extension: number of prompt tokens served from the
    /// prefix cache. When present, callers observing telemetry
    /// can distinguish cache hits from cold prefill. Non-vLLM
    /// servers omit this field.
    #[serde(default, rename = "prompt_tokens_details")]
    #[allow(dead_code)] // consumed via serde but not routed yet
    prompt_tokens_details: Option<serde_json::Value>,
    /// vLLM/OpenAI extension: breakdown of completion tokens
    /// (reasoning vs output). Passed through for future
    /// per-category tracking.
    #[serde(default, rename = "completion_tokens_details")]
    #[allow(dead_code)]
    completion_tokens_details: Option<serde_json::Value>,
}

/// Parse an OpenAI chat-completions response body into a
/// GenerationEvent sequence. Pure — no I/O.
pub(crate) fn parse_response(json: &Value) -> Result<Vec<GenerationEvent>, GenerationError> {
    let resp: OpenAiResponse = serde_json::from_value(json.clone()).map_err(|e| {
        GenerationError::EngineFailure(format!("openai response shape: {e}"))
    })?;

    let choice = resp
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| GenerationError::EngineFailure(
            "openai response missing choices[]".into(),
        ))?;

    let mut events: Vec<GenerationEvent> = Vec::with_capacity(
        3 + choice.message.tool_calls.len(),
    );
    if let Some(text) = choice.message.content {
        if !text.is_empty() {
            events.push(GenerationEvent::Text(TextEvent { text }));
        }
    }
    // Tool calls emit in declaration order — matches AgentLoop's
    // dispatch ordering, so the fold-back turn sees results in
    // the same sequence as calls.
    for (i, tc) in choice.message.tool_calls.into_iter().enumerate() {
        events.push(GenerationEvent::ToolCall(cognition_llm::ToolCallEvent {
            // Fall back to a generated id if the server omitted
            // one — AgentLoop uses the id purely for correlation.
            id: tc.id.unwrap_or_else(|| format!("openai-tool-call-{i}")),
            name: tc.function.name,
            arguments: tc.function.arguments.unwrap_or_default().into_bytes(),
            // OpenAI arguments are always JSON.
            arguments_media_type: "application/json".into(),
        }));
    }
    if let Some(u) = resp.usage {
        events.push(GenerationEvent::Usage(UsageEvent {
            input_tokens: u.prompt_tokens.unwrap_or(0),
            output_tokens: u.completion_tokens.unwrap_or(0),
        }));
    }
    events.push(GenerationEvent::Finish(map_finish_reason(
        choice.finish_reason.as_deref(),
    )));
    Ok(events)
}

fn map_finish_reason(raw: Option<&str>) -> FinishReason {
    match raw {
        Some("stop") | None => FinishReason::Stop,
        Some("length") => FinishReason::Length,
        Some("tool_calls") | Some("function_call") => FinishReason::ToolCall,
        Some("content_filter") => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::{EmbedOptions, GenerationOptions, Message, Role};
    use serde_json::json;

    // ── embed request/response ──────────────────────────

    #[test]
    fn embed_request_body_multimodal_image_wraps_data_uri() {
        let bytes = vec![137, 80, 78, 71]; // "\x89PNG" magic prefix
        let input = crate::transport::EmbedInput::image(bytes.clone(), "image/png");
        let body = embed_request_body_multimodal(
            "clip-vit-base",
            &input,
            &cognition_llm::EmbedOptions::default(),
        )
        .unwrap();
        assert_eq!(body["model"], "clip-vit-base");
        let arr = body["input"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let entry = &arr[0];
        assert_eq!(entry["type"], "image_url");
        let url = entry["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "url: {url}");
    }

    #[test]
    fn embed_request_body_multimodal_audio_wraps_data_uri() {
        let bytes = vec![0x52, 0x49, 0x46, 0x46]; // "RIFF" WAV magic
        let input = crate::transport::EmbedInput::audio(bytes.clone(), "audio/wav");
        let body = embed_request_body_multimodal(
            "clap-htsat-fused",
            &input,
            &cognition_llm::EmbedOptions::default(),
        )
        .unwrap();
        let entry = &body["input"].as_array().unwrap()[0];
        assert_eq!(entry["type"], "audio_url");
        let url = entry["audio_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:audio/wav;base64,"), "url: {url}");
    }

    #[test]
    fn embed_request_body_multimodal_text_is_error() {
        let input = crate::transport::EmbedInput::text("hello");
        let err = embed_request_body_multimodal(
            "any",
            &input,
            &cognition_llm::EmbedOptions::default(),
        )
        .unwrap_err();
        match err {
            EngineError::EngineFailure(msg) => {
                assert!(msg.contains("route through embed_request_body"), "msg: {msg}");
            }
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn embed_request_body_has_model_input_encoding_format() {
        let body = embed_request_body("text-embedding-3-small", "hello", &EmbedOptions::default());
        assert_eq!(body["model"], "text-embedding-3-small");
        assert_eq!(body["input"], "hello");
        assert_eq!(body["encoding_format"], "float");
    }

    #[test]
    fn parse_embed_response_pulls_vector_and_usage() {
        let json = json!({
            "object": "list",
            "data": [{
                "index": 0,
                "embedding": [0.1, 0.2, 0.3, 0.4],
                "object": "embedding",
            }],
            "model": "text-embedding-3-small",
            "usage": { "prompt_tokens": 5, "total_tokens": 5 },
        });
        let e = parse_embed_response(&json, &EmbedOptions::default()).unwrap();
        assert_eq!(e.vector, vec![0.1_f32, 0.2, 0.3, 0.4]);
        assert_eq!(e.dimensions, 4);
        assert_eq!(e.input_tokens, 5);
    }

    #[test]
    fn parse_embed_response_normalizes_when_requested() {
        let json = json!({
            "data": [{ "embedding": [3.0, 4.0] }],
        });
        let opts = EmbedOptions {
            normalize: true,
            ..EmbedOptions::default()
        };
        let e = parse_embed_response(&json, &opts).unwrap();
        // Norm of (0.6, 0.8) is exactly 1.
        let norm: f32 = e.vector.iter().map(|&v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "norm was {norm}");
    }

    #[test]
    fn parse_embed_response_rejects_missing_data() {
        let json = json!({ "object": "list" });
        let err = parse_embed_response(&json, &EmbedOptions::default()).unwrap_err();
        match err {
            EngineError::EngineFailure(msg) => assert!(msg.contains("missing `data`"), "msg: {msg}"),
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    #[test]
    fn parse_embed_response_rejects_non_numeric_embedding() {
        let json = json!({
            "data": [{ "embedding": [0.1, "banana", 0.3] }],
        });
        let err = parse_embed_response(&json, &EmbedOptions::default()).unwrap_err();
        match err {
            EngineError::EngineFailure(msg) => assert!(
                msg.contains("not numeric"),
                "msg: {msg}"
            ),
            other => panic!("expected EngineFailure, got {other:?}"),
        }
    }

    // ── request_body_for shape ──────────────────────────

    #[test]
    fn merge_extra_body_replaces_keys_shallow() {
        let mut base = json!({
            "model": "orig",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.7,
        });
        let extra = json!({
            "temperature": 0.9,
            "provider": { "allow": ["Anthropic"] },
            "user": "opaque",
        });
        merge_extra_body(&mut base, &extra);
        assert_eq!(base["model"], "orig", "unrelated keys untouched");
        assert_eq!(base["temperature"], 0.9, "extra key replaces base");
        assert_eq!(base["provider"]["allow"][0], "Anthropic");
        assert_eq!(base["user"], "opaque");
        assert!(base["messages"].is_array(), "arrays untouched");
    }

    #[test]
    fn merge_extra_body_ignores_non_object_extras() {
        let mut base = json!({"model": "orig"});
        let extra_arr = json!([1, 2, 3]);
        merge_extra_body(&mut base, &extra_arr);
        assert_eq!(base, json!({"model": "orig"}), "array extra must be a no-op");
        let extra_scalar = json!("hello");
        merge_extra_body(&mut base, &extra_scalar);
        assert_eq!(base, json!({"model": "orig"}), "scalar extra must be a no-op");
    }

    #[test]
    fn extra_headers_builder_accumulates() {
        let t = OpenAiTransport::new("http://x/")
            .with_extra_header("HTTP-Referer", "https://myapp.example")
            .with_extra_header("X-Title", "MyApp");
        let h = t.extra_headers();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0], ("HTTP-Referer".to_string(), "https://myapp.example".to_string()));
        assert_eq!(h[1], ("X-Title".to_string(), "MyApp".to_string()));
    }

    #[test]
    fn extra_body_builder_sets_the_value() {
        let payload = json!({"provider": {"only": ["OpenAI"]}});
        let t = OpenAiTransport::new("http://x/").with_extra_body(payload.clone());
        assert_eq!(t.extra_body(), Some(&payload));
    }


    // ── Streaming ──────────────────────────────────────

    /// Test-only SSE parser variant that reads from any `Read`
    /// so we can hand it a `&[u8]` in unit tests without
    /// mocking a full reqwest Response.
    fn parse_sse_from_reader<R: std::io::Read>(
        reader: R,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        use std::io::BufRead;
        let reader = std::io::BufReader::new(reader);
        let mut accumulated_text = String::new();
        let mut usage: Option<UsageEvent> = None;
        let mut finish = FinishReason::Stop;
        let mut got_done = false;
        for line_result in reader.lines() {
            let line = line_result.map_err(|e| {
                GenerationError::EngineFailure(format!("sse read: {e}"))
            })?;
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            let data = match trimmed.strip_prefix("data:") {
                Some(d) => d.trim_start(),
                None => continue,
            };
            if data == "[DONE]" {
                got_done = true;
                break;
            }
            let chunk: super::OpenAiStreamChunk =
                serde_json::from_str(data).unwrap();
            for choice in chunk.choices {
                if let Some(content) = choice.delta.content {
                    accumulated_text.push_str(&content);
                }
                if let Some(reason) = choice.finish_reason.as_deref() {
                    finish = super::map_finish_reason(Some(reason));
                }
            }
            if let Some(u) = chunk.usage {
                usage = Some(UsageEvent {
                    input_tokens: u.prompt_tokens.unwrap_or(0),
                    output_tokens: u.completion_tokens.unwrap_or(0),
                });
            }
        }
        let mut events: Vec<GenerationEvent> = Vec::with_capacity(3);
        if !accumulated_text.is_empty() {
            events.push(GenerationEvent::Text(TextEvent {
                text: accumulated_text,
            }));
        }
        if let Some(u) = usage {
            events.push(GenerationEvent::Usage(u));
        }
        events.push(GenerationEvent::Finish(finish));
        if !got_done && events.len() == 1 {
            return Err(GenerationError::EngineFailure(
                "sse stream ended without any data chunks or [DONE] marker".into(),
            ));
        }
        Ok(events)
    }

    // ── Media resolver ─────────────────────────────────

    #[test]
    fn media_resolver_encodes_tg_tri_as_data_uri() {
        // Resolver returns 3 bytes (\x89\x50\x4e — start of a
        // PNG file) — the transport base64-encodes into a
        // data URI.
        let resolver: super::MediaResolver = std::sync::Arc::new(|_tri: &str| {
            Ok((vec![0x89, 0x50, 0x4e], "image/png".to_string()))
        });
        let body = super::request_body_for_ex(
            "gpt-4o-mini",
            &[Message {
                role: Role::User,
                content: vec![Content::Image(cognition_llm::MediaRef {
                    tri: "tg:image/foo@sha256:abc".into(),
                    media_type: "image/png".into(),
                })],
            }],
            &GenerationOptions::default(),
            false,
            Some(&resolver),
        )
        .unwrap();
        // The rendered image_url.url starts with data:image/png;base64,
        // and contains the base64 encoding of the 3 bytes.
        let url = body["messages"][0]["content"][0]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(
            url.starts_with("data:image/png;base64,"),
            "expected data URI, got: {url}"
        );
        // base64("\x89\x50\x4e") = "iVBO"
        assert!(url.ends_with("iVBO"), "unexpected base64 tail: {url}");
    }

    #[test]
    fn media_resolver_error_surfaces_as_invalid_input() {
        let resolver: super::MediaResolver = std::sync::Arc::new(|_tri: &str| {
            Err("not found".to_string())
        });
        let err = super::request_body_for_ex(
            "m",
            &[Message {
                role: Role::User,
                content: vec![Content::Image(cognition_llm::MediaRef {
                    tri: "tg:image/missing@sha256:x".into(),
                    media_type: "image/png".into(),
                })],
            }],
            &GenerationOptions::default(),
            false,
            Some(&resolver),
        )
        .unwrap_err();
        match err {
            GenerationError::InvalidInput(msg) => {
                assert!(msg.contains("not found"), "err should carry resolver detail: {msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn no_resolver_keeps_pre_existing_rejection_behavior() {
        // Regression guard: without a resolver, non-URL TRIs
        // reject with the actionable "needs http(s):// or
        // data:// or a resolver" message.
        let err = super::request_body_for_ex(
            "m",
            &[Message {
                role: Role::User,
                content: vec![Content::Image(cognition_llm::MediaRef {
                    tri: "tg:image/x@sha256:a".into(),
                    media_type: "image/png".into(),
                })],
            }],
            &GenerationOptions::default(),
            false,
            None,
        )
        .unwrap_err();
        matches!(err, GenerationError::InvalidInput(_))
            .then_some(())
            .expect("no resolver + non-URL TRI must reject");
    }

    #[test]
    fn streaming_request_body_carries_stream_true() {
        let body = super::request_body_for_ex(
            "gpt-4o-mini",
            &[Message::text(Role::User, "hi")],
            &GenerationOptions::default(),
            true,
            None,
        )
        .unwrap();
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn sse_parses_delta_content_into_text_event() {
        // OpenAI SSE shape — three text deltas + finish.
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" \"}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let events = parse_sse_from_reader(sse.as_bytes()).unwrap();
        // Text (accumulated) + Finish(Stop) — no usage since
        // this stub omits it.
        assert_eq!(events.len(), 2);
        match &events[0] {
            GenerationEvent::Text(t) => assert_eq!(t.text, "hello world"),
            other => panic!("expected Text first, got {other:?}"),
        }
        match &events[1] {
            GenerationEvent::Finish(FinishReason::Stop) => {}
            other => panic!("expected Finish(Stop), got {other:?}"),
        }
    }

    #[test]
    fn sse_captures_usage_when_present() {
        // Some servers stream usage in a final chunk before
        // [DONE].
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n",
            "\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n",
            "\n",
            "data: [DONE]\n",
        );
        let events = parse_sse_from_reader(sse.as_bytes()).unwrap();
        let has_usage = events.iter().any(|e| matches!(
            e,
            GenerationEvent::Usage(u) if u.input_tokens == 3 && u.output_tokens == 1
        ));
        assert!(has_usage, "expected usage from streaming chunk");
    }

    #[test]
    fn sse_maps_finish_reason_length() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"cut\"},\"finish_reason\":\"length\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let events = parse_sse_from_reader(sse.as_bytes()).unwrap();
        assert!(matches!(
            events.last().unwrap(),
            GenerationEvent::Finish(FinishReason::Length)
        ));
    }

    #[test]
    fn sse_empty_stream_errors() {
        let events = parse_sse_from_reader(&b""[..]);
        matches!(events, Err(GenerationError::EngineFailure(_)))
            .then_some(())
            .expect("empty SSE stream must error");
    }

    // ── Per-event SSE iterator (Transport::generate_stream) ─

    #[test]
    fn sse_iterator_yields_one_event_per_delta_then_finish() {
        // Three deltas + finish_reason on the last chunk +
        // [DONE]. Iterator should emit: Text, Text, Text, Finish.
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" \"}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let mut iter = super::SseEventIterator::from_reader(reader);
        let mut kinds: Vec<String> = Vec::new();
        while let Some(res) = iter.next() {
            let event = res.unwrap();
            kinds.push(match event {
                GenerationEvent::Text(t) => format!("text:{}", t.text),
                GenerationEvent::Finish(r) => format!("finish:{r:?}"),
                other => format!("other:{other:?}"),
            });
        }
        assert_eq!(
            kinds,
            vec![
                "text:hello".to_string(),
                "text: ".to_string(),
                "text:world".to_string(),
                "finish:Stop".to_string(),
            ]
        );
    }

    #[test]
    fn sse_iterator_yields_usage_event() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n",
            "\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n",
            "\n",
            "data: [DONE]\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        // Text, Usage, Finish — usage in its own event, per
        // the iterator's per-chunk yield.
        let has_usage = events.iter().any(|e| matches!(
            e,
            GenerationEvent::Usage(u) if u.input_tokens == 3
        ));
        assert!(has_usage, "expected Usage event in stream");
        assert!(matches!(events.last().unwrap(), GenerationEvent::Finish(_)));
    }

    #[test]
    fn sse_iterator_emits_finish_on_wire_eof_without_done() {
        // Server that closes without sending [DONE] should
        // still yield a Finish event so the RemoteGeneration
        // shell reaches its terminal state cleanly.
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n",
            "\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        // Text, then Finish (Stop as default).
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], GenerationEvent::Text(_)));
        assert!(matches!(events[1], GenerationEvent::Finish(FinishReason::Stop)));
    }

    #[test]
    fn sse_iterator_returns_none_after_finish() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n";
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let mut iter = super::SseEventIterator::from_reader(reader);
        while iter.next().is_some() {} // drain
        assert!(iter.next().is_none(), "iterator must return None after Finish");
        assert!(iter.next().is_none(), "and stay None on repeated pulls");
    }

    /// Regression: a chunk that carries BOTH `content` AND
    /// `tool_calls` (some OpenAI-compat servers combine
    /// assistant "thinking" tokens with a tool-call fragment
    /// in one delta) previously dropped the content because
    /// the parser returned early on the first tool-call delta.
    /// The queue now enqueues content AFTER the tool-call
    /// deltas so both make it through.
    #[test]
    fn sse_iterator_mixed_content_and_tool_call_preserves_both() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{",
            "\"content\":\"thinking...\",",
            "\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",",
            "\"function\":{\"name\":\"do_thing\",\"arguments\":\"{}\"}}]",
            "}}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        let has_tool_call = events
            .iter()
            .any(|e| matches!(e, GenerationEvent::ToolCallDelta(_)));
        let has_text = events
            .iter()
            .any(|e| matches!(e, GenerationEvent::Text(t) if t.text == "thinking..."));
        assert!(has_tool_call, "expected ToolCallDelta in {events:#?}");
        assert!(
            has_text,
            "expected Text('thinking...') in {events:#?} (previously dropped)"
        );
        // Terminal Finish also present.
        assert!(events
            .iter()
            .any(|e| matches!(e, GenerationEvent::Finish(_))));
    }

    /// Regression: an SSE stream that ends mid-tool-call
    /// (no `[DONE]`, no `finish_reason`, connection closes)
    /// MUST still surface the accumulated partial as a
    /// close-marker ToolCallDelta with `is_last = true` before
    /// the terminal Finish. Ensures consumers building a
    /// ToolCallEvent via ToolCallAccumulator see the close
    /// signal even on a truncated wire.
    #[test]
    fn sse_iterator_stream_end_mid_tool_call_emits_close_marker() {
        let sse = concat!(
            // First fragment: name + partial args, NO finish.
            "data: {\"choices\":[{\"delta\":{",
            "\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",",
            "\"function\":{\"name\":\"do_thing\",\"arguments\":\"{\\\"a\\\":1\"}}]",
            "}}]}\n",
            "\n",
            // Stream ends here — no [DONE], no second fragment.
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        // Must contain: partial ToolCallDelta (is_last=false),
        // close ToolCallDelta (is_last=true), Finish.
        let deltas: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GenerationEvent::ToolCallDelta(d) => Some(d),
                _ => None,
            })
            .collect();
        assert!(
            deltas.len() >= 2,
            "expected at least 2 ToolCallDelta events (partial + close), got {deltas:?}"
        );
        assert!(
            !deltas.first().unwrap().is_last,
            "first delta must carry the partial with is_last=false"
        );
        assert!(
            deltas.last().unwrap().is_last,
            "final delta must carry the close marker with is_last=true"
        );
        // Terminal Finish present.
        assert!(events
            .iter()
            .any(|e| matches!(e, GenerationEvent::Finish(_))));
    }

    #[test]
    fn sse_iterator_streams_tool_call_fragments_as_deltas() {
        // OpenAI streams tool_calls in fragments: first delta
        // carries id + name, subsequent deltas append to
        // arguments piece-by-piece. Iterator emits one
        // ToolCallDelta per wire fragment (real streaming),
        // then a closing ToolCallDelta with is_last=true at
        // finish, then Finish. Consumers fold via
        // ToolCallAccumulator to reassemble the full call.
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_xyz\",\"type\":\"function\",\"function\":{\"name\":\"add\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"a\\\":\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"3,\\\"b\\\":4}\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        // 3 fragment deltas + 1 close delta (is_last) + 1 Finish.
        assert_eq!(events.len(), 5, "events: {events:?}");
        // Fragment 0: id + name.
        let d0 = match &events[0] {
            GenerationEvent::ToolCallDelta(d) => d,
            other => panic!("expected ToolCallDelta, got {other:?}"),
        };
        assert_eq!(d0.id, "call_xyz");
        assert_eq!(d0.index, 0);
        assert_eq!(d0.name.as_deref(), Some("add"));
        assert!(d0.arguments_delta.is_empty());
        assert_eq!(d0.arguments_media_type.as_deref(), Some("application/json"));
        assert!(!d0.is_last);
        // Fragments 1 + 2: argument bytes only.
        let d1 = match &events[1] {
            GenerationEvent::ToolCallDelta(d) => d,
            other => panic!("expected ToolCallDelta, got {other:?}"),
        };
        assert!(d1.name.is_none(), "continuation fragments carry no name");
        assert_eq!(d1.arguments_delta, br#"{"a":"#);
        assert!(!d1.is_last);
        let d2 = match &events[2] {
            GenerationEvent::ToolCallDelta(d) => d,
            other => panic!("expected ToolCallDelta, got {other:?}"),
        };
        assert_eq!(d2.arguments_delta, br#"3,"b":4}"#);
        // Fragment 3: close marker.
        let close = match &events[3] {
            GenerationEvent::ToolCallDelta(d) => d,
            other => panic!("expected ToolCallDelta close, got {other:?}"),
        };
        assert!(close.is_last);
        assert!(close.arguments_delta.is_empty());
        assert_eq!(close.id, "call_xyz");
        // Verify the accumulator reassembles the full call
        // correctly from these fragments — proves the
        // downstream contract still works.
        let mut acc = cognition_llm::ToolCallAccumulator::new();
        for ev in &events {
            if let GenerationEvent::ToolCallDelta(d) = ev {
                acc.apply(d);
            }
        }
        let calls = acc.drain_completed();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_xyz");
        assert_eq!(calls[0].name, "add");
        assert_eq!(
            std::str::from_utf8(&calls[0].arguments).unwrap(),
            "{\"a\":3,\"b\":4}"
        );
        assert!(matches!(
            events[4],
            GenerationEvent::Finish(FinishReason::ToolCall)
        ));
    }

    #[test]
    fn sse_iterator_streams_multiple_parallel_tool_calls_as_deltas() {
        // Two tool calls in parallel — index 0 + index 1
        // interleaved across deltas. Fragments arrive in wire
        // order; downstream ToolCallAccumulator demultiplexes
        // by (index, id).
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"weather\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"time\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"city\\\":\\\"SF\\\"}\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"{\\\"tz\\\":\\\"PST\\\"}\"}}]}}]}\n",
            "\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let reader = std::io::BufReader::new(std::io::Cursor::new(sse.as_bytes()));
        let events: Vec<GenerationEvent> = super::SseEventIterator::from_reader(reader)
            .filter_map(|r| r.ok())
            .collect();
        // Fold through the accumulator; must yield two
        // fully-formed calls in index-order.
        let mut acc = cognition_llm::ToolCallAccumulator::new();
        for ev in &events {
            if let GenerationEvent::ToolCallDelta(d) = ev {
                acc.apply(d);
            }
        }
        let calls = acc.drain_completed();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().any(|c| c.id == "call_a" && c.name == "weather"));
        assert!(calls.iter().any(|c| c.id == "call_b" && c.name == "time"));
    }

    #[test]
    fn sse_ignores_non_data_lines() {
        // OpenAI doesn't send event: / id: / retry: but the
        // parser tolerates them just in case a compat server
        // does.
        let sse = concat!(
            "event: message\n",
            "id: 1\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n",
            "\n",
            "data: [DONE]\n",
        );
        let events = parse_sse_from_reader(sse.as_bytes()).unwrap();
        match &events[0] {
            GenerationEvent::Text(t) => assert_eq!(t.text, "ok"),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn request_body_serializes_basic_chat() {
        let body = request_body_for(
            "gpt-4o-mini",
            &[Message::text(Role::User, "hi")],
            &GenerationOptions::default(),
        )
        .unwrap();
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], "hi");
        assert_eq!(body["stream"], false);
    }

    #[test]
    fn request_body_forwards_sampler_options() {
        let opts = GenerationOptions {
            max_output_tokens: Some(64),
            temperature: Some(0.7),
            top_p: Some(0.9),
            seed: Some(42),
            stop: vec!["</s>".into()],
            ..GenerationOptions::default()
        };
        let body = request_body_for("m", &[Message::text(Role::User, "x")], &opts).unwrap();
        assert_eq!(body["max_tokens"], 64);
        // f32 → f64 precision loss (0.7f32 → 0.699999988...f64),
        // so compare within a small tolerance rather than exact.
        let temp = body["temperature"].as_f64().unwrap();
        let top_p = body["top_p"].as_f64().unwrap();
        assert!((temp - 0.7).abs() < 1e-4, "temperature: got {temp}");
        assert!((top_p - 0.9).abs() < 1e-4, "top_p: got {top_p}");
        assert_eq!(body["seed"], 42);
        assert_eq!(body["stop"][0], "</s>");
    }

    #[test]
    fn request_body_json_response_format_maps_to_json_object() {
        let opts = GenerationOptions {
            response_format: Some(cognition_llm::ResponseFormat::Json),
            ..GenerationOptions::default()
        };
        let body = request_body_for("m", &[Message::text(Role::User, "x")], &opts).unwrap();
        assert_eq!(body["response_format"]["type"], "json_object");
    }

    #[test]
    fn request_body_json_schema_wraps_correctly() {
        let schema_bytes = serde_json::to_vec(&json!({"type": "integer"})).unwrap();
        let opts = GenerationOptions {
            response_format: Some(cognition_llm::ResponseFormat::JsonSchema(
                cognition_llm::Grammar {
                    dialect: "json-schema".into(),
                    bytes: schema_bytes,
                },
            )),
            ..GenerationOptions::default()
        };
        let body = request_body_for("m", &[Message::text(Role::User, "x")], &opts).unwrap();
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["schema"]["type"], "integer");
    }

    #[test]
    fn request_body_maps_roles() {
        let msgs = vec![
            Message::text(Role::System, "sys"),
            Message::text(Role::Developer, "dev"),
            Message::text(Role::User, "u"),
            Message::text(Role::Assistant, "a"),
        ];
        let body = request_body_for("m", &msgs, &GenerationOptions::default()).unwrap();
        // Developer collapses to system per OpenAI convention.
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "system");
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["messages"][3]["role"], "assistant");
    }

    // ── Multimodal content-array shape ────────────────

    #[test]
    fn request_body_uses_content_array_when_image_present() {
        let msg = Message {
            role: Role::User,
            content: vec![
                Content::Text("What is in this image?".into()),
                Content::Image(cognition_llm::MediaRef {
                    tri: "https://example.com/pic.png".into(),
                    media_type: "image/png".into(),
                }),
            ],
        };
        let body = request_body_for("m", &[msg], &GenerationOptions::default()).unwrap();
        // content field is now an array, not a string.
        let content = &body["messages"][0]["content"];
        assert!(content.is_array(), "expected content array, got: {content}");
        let arr = content.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[0]["text"], "What is in this image?");
        assert_eq!(arr[1]["type"], "image_url");
        assert_eq!(arr[1]["image_url"]["url"], "https://example.com/pic.png");
    }

    #[test]
    fn request_body_data_uri_image_passes_through() {
        // Base64-inline image via data URI — common when the
        // caller has already read + encoded the bytes locally.
        let msg = Message {
            role: Role::User,
            content: vec![Content::Image(cognition_llm::MediaRef {
                tri: "data:image/jpeg;base64,/9j/4AAQSkZJ".into(),
                media_type: "image/jpeg".into(),
            })],
        };
        let body = request_body_for("m", &[msg], &GenerationOptions::default()).unwrap();
        let content = &body["messages"][0]["content"];
        let arr = content.as_array().unwrap();
        assert!(arr[0]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn request_body_rejects_non_resolvable_image_tri() {
        // A TRI like "tg:image/foo@sha256:..." isn't a URL —
        // the caller must resolve it first (or a follow-on
        // batch will do it against cognition-store).
        let msg = Message {
            role: Role::User,
            content: vec![Content::Image(cognition_llm::MediaRef {
                tri: "tg:image/x@sha256:a".into(),
                media_type: "image/png".into(),
            })],
        };
        let err =
            request_body_for("m", &[msg], &GenerationOptions::default()).unwrap_err();
        matches!(err, GenerationError::InvalidInput(_))
            .then_some(())
            .expect("non-resolvable TRI should reject with actionable message");
    }

    #[test]
    fn request_body_text_only_still_uses_string_shorthand() {
        // Regression guard: text-only messages must keep
        // producing plain string content (compat with older
        // openai-compat servers that don't handle the array).
        let msg = Message::text(Role::User, "just text");
        let body = request_body_for("m", &[msg], &GenerationOptions::default()).unwrap();
        let content = &body["messages"][0]["content"];
        assert!(
            content.is_string(),
            "text-only messages should serialize as string, got: {content}"
        );
        assert_eq!(content.as_str().unwrap(), "just text");
    }

    #[test]
    fn request_body_rejects_audio_content() {
        let msg = Message {
            role: Role::User,
            content: vec![Content::Audio(cognition_llm::MediaRef {
                tri: "data:audio/wav;base64,UklGRg".into(),
                media_type: "audio/wav".into(),
            })],
        };
        let err =
            request_body_for("m", &[msg], &GenerationOptions::default()).unwrap_err();
        match err {
            GenerationError::InvalidInput(msg) => {
                assert!(msg.contains("Realtime API"), "err msg names the deferred piece: {msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    // ── parse_response shape ────────────────────────────

    #[test]
    fn parse_response_extracts_text_usage_and_finish() {
        let json = json!({
            "choices": [{
                "message": { "content": "hello world" },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 4,
                "completion_tokens": 2
            }
        });
        let events = parse_response(&json).unwrap();
        assert_eq!(events.len(), 3);
        // Text event first.
        match &events[0] {
            GenerationEvent::Text(t) => assert_eq!(t.text, "hello world"),
            other => panic!("expected Text first, got {other:?}"),
        }
        // Usage event.
        match &events[1] {
            GenerationEvent::Usage(u) => {
                assert_eq!(u.input_tokens, 4);
                assert_eq!(u.output_tokens, 2);
            }
            other => panic!("expected Usage, got {other:?}"),
        }
        // Finish(Stop).
        match &events[2] {
            GenerationEvent::Finish(FinishReason::Stop) => {}
            other => panic!("expected Finish(Stop), got {other:?}"),
        }
    }

    #[test]
    fn parse_response_maps_length_finish_reason() {
        let json = json!({
            "choices": [{
                "message": { "content": "cut off" },
                "finish_reason": "length"
            }]
        });
        let events = parse_response(&json).unwrap();
        assert!(matches!(
            events.last().unwrap(),
            GenerationEvent::Finish(FinishReason::Length)
        ));
    }

    #[test]
    fn parse_response_maps_tool_calls_finish_reason() {
        let json = json!({
            "choices": [{
                "message": { "content": null },
                "finish_reason": "tool_calls"
            }]
        });
        let events = parse_response(&json).unwrap();
        assert!(matches!(
            events.last().unwrap(),
            GenerationEvent::Finish(FinishReason::ToolCall)
        ));
    }

    #[test]
    fn parse_response_omits_text_when_content_is_null() {
        let json = json!({
            "choices": [{
                "message": {},
                "finish_reason": "stop"
            }]
        });
        let events = parse_response(&json).unwrap();
        // No Text event; just Finish(Stop). (Usage absent too.)
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], GenerationEvent::Finish(FinishReason::Stop)));
    }

    // ── Tool-call response deserialization ─────────────

    #[test]
    fn parse_response_emits_tool_call_events() {
        // OpenAI's tool_calls array — model wants to invoke
        // "add" with {"a":3,"b":4}. Should emit a ToolCall
        // event that AgentLoop can dispatch.
        let json = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [
                        {
                            "id": "call_abc123",
                            "type": "function",
                            "function": {
                                "name": "add",
                                "arguments": "{\"a\":3,\"b\":4}"
                            }
                        }
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let events = parse_response(&json).unwrap();
        // Expect: ToolCall event, then Finish(ToolCall). No text.
        assert_eq!(events.len(), 2, "events: {events:?}");
        match &events[0] {
            GenerationEvent::ToolCall(tc) => {
                assert_eq!(tc.id, "call_abc123");
                assert_eq!(tc.name, "add");
                assert_eq!(tc.arguments, b"{\"a\":3,\"b\":4}".to_vec());
                assert_eq!(tc.arguments_media_type, "application/json");
            }
            other => panic!("expected ToolCall first, got {other:?}"),
        }
        assert!(matches!(
            events[1],
            GenerationEvent::Finish(FinishReason::ToolCall)
        ));
    }

    #[test]
    fn parse_response_emits_multiple_tool_calls_in_order() {
        // Parallel tool calls — the model asks for two tools
        // in the same turn. AgentLoop dispatches them in the
        // order they arrive.
        let json = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [
                        {"id": "call_a", "type": "function",
                         "function": {"name": "get_weather", "arguments": "{\"city\":\"SF\"}"}},
                        {"id": "call_b", "type": "function",
                         "function": {"name": "get_time",    "arguments": "{\"tz\":\"PST\"}"}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let events = parse_response(&json).unwrap();
        let tool_call_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GenerationEvent::ToolCall(tc) => Some(tc),
                _ => None,
            })
            .collect();
        assert_eq!(tool_call_events.len(), 2);
        assert_eq!(tool_call_events[0].name, "get_weather");
        assert_eq!(tool_call_events[1].name, "get_time");
    }

    #[test]
    fn parse_response_synthesizes_id_when_server_omits_it() {
        // Some openai-compat servers drop the tool-call id.
        // The parser should generate a stable placeholder.
        let json = json!({
            "choices": [{
                "message": {
                    "tool_calls": [
                        {"type": "function",
                         "function": {"name": "search", "arguments": "{}"}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let events = parse_response(&json).unwrap();
        match &events[0] {
            GenerationEvent::ToolCall(tc) => {
                assert!(!tc.id.is_empty(), "id must be non-empty even without server-provided one");
                assert!(tc.id.contains("openai-tool-call"), "id: {}", tc.id);
            }
            other => panic!("expected ToolCall, got {other:?}"),
        }
    }

    #[test]
    fn parse_response_handles_content_and_tool_calls_together() {
        // Rare but valid — model produces some text AND a tool
        // call in the same response. Text emits first, then
        // tool call, then finish.
        let json = json!({
            "choices": [{
                "message": {
                    "content": "let me check that for you",
                    "tool_calls": [
                        {"id": "call_x", "type": "function",
                         "function": {"name": "lookup", "arguments": "{}"}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let events = parse_response(&json).unwrap();
        assert!(matches!(events[0], GenerationEvent::Text(_)));
        assert!(matches!(events[1], GenerationEvent::ToolCall(_)));
        assert!(matches!(
            events.last().unwrap(),
            GenerationEvent::Finish(FinishReason::ToolCall)
        ));
    }

    #[test]
    fn parse_response_errors_when_choices_empty() {
        let json = json!({ "choices": [] });
        let err = parse_response(&json).unwrap_err();
        matches!(err, GenerationError::EngineFailure(_))
            .then_some(())
            .expect("empty choices must error");
    }
}
