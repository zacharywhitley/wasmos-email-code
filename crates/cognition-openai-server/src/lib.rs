//! Phase 8 — OpenAI-compatible HTTP surface.
//!
//! # What this crate is
//!
//! An [`axum`] router that presents Cognition's
//! [`cognition_llm::LlmEngine`] SPI as an OpenAI-compatible
//! HTTP endpoint. Applications that speak the OpenAI schema
//! (the OpenAI SDKs themselves, langchain, dozens of others)
//! can point at this server unchanged.
//!
//! # What's in scope
//!
//! - `POST /v1/chat/completions` — three routing paths, one at
//!   a time:
//!     - **composed-guest path** (feature `composed-guest`,
//!       precedence 1) — routes through a wasmos-composed
//!       adapter + llm-engine satisfier binary hosted via
//!       `wasmos_runtime`.  See [`via_composed_guest::
//!       handle_chat_completions_via_composed_guest`].
//!       Enabled by [`ServerState::with_composed_guest`].
//!       This is the D.2 target — compose-time-pluggable.
//!     - **Rust-native verb path** (always available,
//!       precedence 2) — routes through
//!       [`verb_handler::handle_chat_completions_via_generate`],
//!       which drives a [`cognition_llm::Cognition`] runtime
//!       through [`cognition::generate()`] (buffered + SSE +
//!       tool-calls).  Enabled by
//!       [`ServerState::with_chat_runtime`].
//!     - **none** — when neither is registered, `router()`
//!       omits `/v1/chat/completions`.
//! - `POST /v1/completions` — legacy text-completion endpoint,
//!   routed through the per-`ServerState` model registry +
//!   [`cognition_language::ChatTemplate`].
//! - `POST /v1/embeddings` — routed through
//!   `EngineModel::embed_batch`.
//! - `GET /v1/models` — enumerate registered models.
//! - `GET /health` — liveness probe (returns 200 with a small
//!   JSON body).
//!
//! # What's not in scope (yet)
//!
//! - Multi-tenancy, rate limiting, request queueing.
//!
//! # Threading model
//!
//! The engine SPI is sync + `Send + Sync`, and `Session` needs
//! `&mut`.  Chat completions route through
//! `cognition::generate()`, which internally hops sync engine
//! calls onto `tokio::task::spawn_blocking` so the async handler
//! never blocks a runtime worker.  Each request opens a new
//! session — the transport is stateless per OpenAI semantics.
//! Conversation state lives in the client's `messages[]` array.
//! Callers who want KV-cache reuse across turns can wire their
//! own layer on top of `cognition_llm::PrefixCache` /
//! `ChatBuilder::with_cache`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::State,
    http::StatusCode,
    response::{
        sse::{Event, Sse},
        IntoResponse, Json, Response,
    },
    routing::{get, post},
    Router,
};
use cognition_language::ChatTemplate;
use cognition_llm::{
    EngineError, EngineModel, GenerationError, GenerationEvent, GenerationOptions, Message,
    Role, Session, SessionOptions,
};
use futures_util::stream::{Stream, StreamExt};
use tokio_stream::wrappers::UnboundedReceiverStream;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub mod auth;
pub use auth::{require_auth, AuthPolicy};

pub mod audio;
pub use audio::{
    SpeechOptions, SpeechRecognizer, SpeechRequest, SpeechSynthesizer, SynthesizedAudio,
    TranscriptionOptions, TranscriptionResponse,
};

pub mod vad;
pub use vad::{VadConfig, VadDecision, VadDetector, VadDetectorFactory, VadFactoryFn};

pub mod files;
pub use files::{
    FileDeletionResponse, FileListQuery, FileListResponse, FileObject, FileStore,
    InMemoryFileStore, StoredFile,
};

pub mod schema;
pub use schema::{
    ChatChoice, ChatCompletionRequest, ChatCompletionResponse, ChatCompletionStreamChunk,
    ChatMessage, ChatStreamChoice, ChatStreamDelta, ChatToolCall, ChatToolCallFunction,
    CompletionChoice, CompletionPrompt, CompletionRequest, CompletionResponse, CompletionStop,
    CompletionStreamChoice, CompletionStreamChunk, EmbeddingInput, EmbeddingObject,
    EmbeddingRequest, EmbeddingResponse, EmbeddingUsage, ModelDescriptor, ModelListResponse,
    Usage,
};

pub mod ollama;

pub mod realtime;

pub mod verb_handler;
pub use verb_handler::{handle_chat_completions_via_generate, VerbHandlerState};

#[cfg(feature = "composed-guest")]
pub mod via_composed_guest;
#[cfg(feature = "composed-guest")]
pub use via_composed_guest::{
    handle_chat_completions_via_composed_guest, ComposedGuestChatState,
};
pub use realtime::{
    RealtimeConversationItem, RealtimeQuery, RealtimeSessionConfig, RealtimeSessionObject,
};

/// Shared alias — a live engine model behind a Mutex + Arc.
/// Exposed so the ollama subcrate can share the same handle
/// pool without redefining the shape.
pub type ModelArc = Arc<Mutex<Box<dyn EngineModel>>>;

/// One registered model slot.
pub struct ModelSlot {
    /// Live engine model. Wrapped in `Mutex` because
    /// `Session::generate` needs `&mut Session`, and multiple
    /// concurrent requests to the same model would race
    /// otherwise. Serialization is coarse — a production
    /// deployment would front-run this with a pool of pre-warmed
    /// sessions.
    model: ModelArc,
    /// Chat template used to fold `messages[]` into a prompt.
    template: Arc<dyn ChatTemplate>,
    /// Optional metadata surfaced via `GET /v1/models`.
    descriptor: ModelDescriptor,
}

impl ModelSlot {
    /// Cheap clone of the shared model handle — used by
    /// per-request handlers that hand the model off to a
    /// `spawn_blocking`.
    pub fn model_arc(&self) -> ModelArc {
        Arc::clone(&self.model)
    }

    /// Reference to the model's chat template.
    pub fn template(&self) -> &Arc<dyn ChatTemplate> {
        &self.template
    }

    pub fn descriptor(&self) -> &ModelDescriptor {
        &self.descriptor
    }
}

impl std::fmt::Debug for ModelSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelSlot")
            .field("descriptor", &self.descriptor)
            .finish()
    }
}

/// Shared server state — the registered models keyed by the
/// name the OpenAI request references them by.
#[derive(Debug)]
pub struct ServerState {
    models: HashMap<String, ModelSlot>,
    /// Auth policy applied to /v1/* and /api/* routes.
    /// Default is [`AuthPolicy::Open`] — no check. See
    /// [`ServerState::with_auth`].
    pub auth: AuthPolicy,
    /// Files API storage. Default is
    /// [`InMemoryFileStore`]; production deployments swap
    /// in a persistent backend via
    /// [`ServerState::with_file_store`].
    pub file_store: Arc<dyn FileStore>,
    /// Optional speech-to-text backend for
    /// `/v1/audio/transcriptions` and `/v1/audio/translations`.
    /// Unset by default — the endpoints return
    /// `unsupported_task` until a real backend is registered
    /// via [`ServerState::with_speech_recognizer`].
    pub speech_recognizer: Option<Arc<dyn SpeechRecognizer>>,
    /// Optional text-to-speech backend for
    /// `/v1/audio/speech`. Same registration pattern via
    /// [`ServerState::with_speech_synthesizer`].
    pub speech_synthesizer: Option<Arc<dyn SpeechSynthesizer>>,
    /// Optional server-side VAD factory. When registered AND
    /// a realtime session sets
    /// `turn_detection.type = "server_vad"`, the driver mints
    /// a per-session detector via `new_detector()` and feeds
    /// each `input_audio_buffer.append` frame through it. On
    /// SpeechEnded → auto-commit + auto-response.create
    /// (subject to `turn_detection.create_response`, default
    /// true).
    pub vad_factory: Option<Arc<dyn VadDetectorFactory>>,
    /// Optional [`cognition_llm::Cognition`] runtime that
    /// drives `/v1/chat/completions` via the
    /// [`verb_handler::handle_chat_completions_via_generate`]
    /// path (buffered + SSE + tool-calls).  Unset by default —
    /// `router()` omits the chat-completion route when this
    /// AND `composed_guest` are both `None`.
    pub chat_runtime: Option<Arc<cognition_llm::Cognition>>,
    /// Optional wasmos-composed text-generation guest that
    /// drives `/v1/chat/completions` via
    /// [`via_composed_guest::handle_chat_completions_via_composed_guest`].
    /// When set, this beats `chat_runtime` for the route
    /// (the composed-guest path IS the D.2 target — the Rust-
    /// native `chat_runtime` path stays for callers that
    /// haven't migrated).  Requires the `composed-guest`
    /// feature.
    #[cfg(feature = "composed-guest")]
    pub composed_guest: Option<Arc<via_composed_guest::ComposedGuestChatState>>,
}

impl Default for ServerState {
    fn default() -> Self {
        Self {
            models: HashMap::new(),
            auth: AuthPolicy::default(),
            file_store: Arc::new(InMemoryFileStore::new()),
            speech_recognizer: None,
            speech_synthesizer: None,
            vad_factory: None,
            chat_runtime: None,
            #[cfg(feature = "composed-guest")]
            composed_guest: None,
        }
    }
}

impl ServerState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the auth policy for this server. Default is
    /// [`AuthPolicy::Open`] — no check.
    pub fn with_auth(mut self, policy: AuthPolicy) -> Self {
        self.auth = policy;
        self
    }

    /// Swap the file store backend. Default is
    /// [`InMemoryFileStore`]; production deployments plug
    /// in a persistent backend (SQLite, xet-cas, S3, etc.)
    /// that implements [`FileStore`].
    pub fn with_file_store(mut self, store: Arc<dyn FileStore>) -> Self {
        self.file_store = store;
        self
    }

    /// Register a speech-to-text backend for
    /// `/v1/audio/transcriptions` and `/v1/audio/translations`.
    /// Whisper.cpp, remote services, etc. plug in here.
    pub fn with_speech_recognizer(mut self, recognizer: Arc<dyn SpeechRecognizer>) -> Self {
        self.speech_recognizer = Some(recognizer);
        self
    }

    /// Register a text-to-speech backend for
    /// `/v1/audio/speech`. Piper / coqui / remote synth
    /// engines plug in here.
    pub fn with_speech_synthesizer(mut self, synth: Arc<dyn SpeechSynthesizer>) -> Self {
        self.speech_synthesizer = Some(synth);
        self
    }

    /// Register a server-side VAD factory. Enables the
    /// auto-commit / auto-response.create path on realtime
    /// sessions that opt into `turn_detection.type = "server_vad"`.
    pub fn with_vad_factory(mut self, factory: Arc<dyn VadDetectorFactory>) -> Self {
        self.vad_factory = Some(factory);
        self
    }

    /// Register a [`cognition_llm::Cognition`] runtime to drive
    /// `/v1/chat/completions`.  When set, [`router`] wires the
    /// chat-completion route through
    /// [`verb_handler::handle_chat_completions_via_generate`]
    /// (buffered + SSE + tool-calls).  When absent AND no
    /// composed guest is registered, the chat-completion route
    /// is omitted.
    pub fn with_chat_runtime(mut self, runtime: Arc<cognition_llm::Cognition>) -> Self {
        self.chat_runtime = Some(runtime);
        self
    }

    /// Register a wasmos-composed text-generation guest to
    /// drive `/v1/chat/completions`.  When set, [`router`]
    /// routes chat completions through
    /// [`via_composed_guest::handle_chat_completions_via_composed_guest`]
    /// — the D.2-follow-on compose-time-pluggable path —
    /// taking precedence over any `chat_runtime` registered
    /// via [`Self::with_chat_runtime`].
    ///
    /// Requires the `composed-guest` feature.
    #[cfg(feature = "composed-guest")]
    pub fn with_composed_guest(
        mut self,
        state: Arc<via_composed_guest::ComposedGuestChatState>,
    ) -> Self {
        self.composed_guest = Some(state);
        self
    }

    /// Register a model under `name`. `template` is used to
    /// convert incoming OpenAI `messages[]` into a prompt string
    /// before handing off to the engine.
    pub fn add_model(
        &mut self,
        name: impl Into<String>,
        model: Box<dyn EngineModel>,
        template: Arc<dyn ChatTemplate>,
    ) -> &mut Self {
        let name = name.into();
        self.models.insert(
            name.clone(),
            ModelSlot {
                model: Arc::new(Mutex::new(model)),
                template,
                descriptor: ModelDescriptor {
                    id: name,
                    object: "model".into(),
                    owned_by: "cognition".into(),
                    created: 0,
                },
            },
        );
        self
    }

    pub fn model_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.models.keys().cloned().collect();
        names.sort();
        names
    }

    fn get(&self, name: &str) -> Option<&ModelSlot> {
        self.models.get(name)
    }

    /// Public accessor for the ollama sub-module — same
    /// semantics as `get` but reachable from adjacent
    /// modules.
    pub fn model_slot(&self, name: &str) -> Option<&ModelSlot> {
        self.models.get(name)
    }
}

/// Build an [`axum::Router`] serving BOTH the OpenAI-compat
/// endpoints AND the Ollama-compat endpoints (§28), wired to
/// the given state.
///
/// `/v1/chat/completions` is wired only when
/// [`ServerState::chat_runtime`] is set (via
/// [`ServerState::with_chat_runtime`]) — the handler routes
/// through
/// [`verb_handler::handle_chat_completions_via_generate`] for
/// buffered + SSE + tool-call output.  Callers without a
/// Cognition runtime get every other route (models list,
/// completions, embeddings, audio, files, realtime, ollama)
/// but no chat completion.
pub fn router(state: Arc<ServerState>) -> Router {
    let auth_state = Arc::clone(&state);
    let r = Router::new()
        .route("/health", get(handle_health).with_state(state.clone()))
        .route("/v1/models", get(handle_list_models))
        .route("/v1/models/:model_id", get(handle_get_model))
        .route("/v1/completions", post(handle_completions))
        .route("/v1/embeddings", post(handle_embeddings))
        .with_state(state.clone());

    // Precedence: composed-guest path (if wired) beats the
    // Rust-native chat_runtime path.  Falls through to an
    // empty router if neither is registered.
    #[cfg(feature = "composed-guest")]
    let composed_guest_state = state.composed_guest.clone();
    #[cfg(not(feature = "composed-guest"))]
    let composed_guest_state: Option<()> = None;

    let chat_router: Router = if let Some(_composed) = composed_guest_state {
        #[cfg(feature = "composed-guest")]
        {
            Router::new()
                .route(
                    "/v1/chat/completions",
                    post(handle_chat_completions_via_composed_guest),
                )
                .with_state(_composed)
        }
        #[cfg(not(feature = "composed-guest"))]
        {
            unreachable!("composed_guest_state is None when the feature is off");
        }
    } else if let Some(runtime) = state.chat_runtime.clone() {
        let verb_state = Arc::new(VerbHandlerState::new(runtime));
        Router::new()
            .route(
                "/v1/chat/completions",
                post(handle_chat_completions_via_generate),
            )
            .with_state(verb_state)
    } else {
        Router::new()
    };

    r.merge(chat_router)
        .merge(audio::router(state.clone()))
        .merge(files::router(state.clone()))
        .merge(realtime::router(state.clone()))
        .merge(ollama::router(state))
        // Auth middleware runs BEFORE the handler. /health
        // is exempted inside the middleware. Wrap the whole
        // router in an extension carrying ServerState so the
        // middleware can consult the auth policy.
        .layer(axum::middleware::from_fn(require_auth))
        .layer(axum::Extension(auth_state))
}

/// Enriched health report so ops can confirm at a glance
/// which chat-completion path is wired (composed-guest vs
/// Rust-native), which models are registered, and whether
/// auth is on.  `status: "ok"` stays as the load-balancer
/// probe field.
async fn handle_health(State(state): State<Arc<ServerState>>) -> Response {
    let auth = match state.auth {
        AuthPolicy::Open => "open",
        AuthPolicy::Bearer { .. } => "bearer",
        AuthPolicy::Callback(_) => "callback",
    };
    let mut chat_path = "none";
    #[cfg(feature = "composed-guest")]
    let composed_model_id = state
        .composed_guest
        .as_ref()
        .map(|c| c.model_id.clone());
    #[cfg(not(feature = "composed-guest"))]
    let composed_model_id: Option<String> = None;
    if composed_model_id.is_some() {
        chat_path = "composed-guest";
    } else if state.chat_runtime.is_some() {
        chat_path = "chat-runtime";
    }
    let mut model_names = state.model_names();
    if let Some(id) = &composed_model_id {
        if !model_names.contains(id) {
            model_names.push(id.clone());
            model_names.sort();
        }
    }
    Json(serde_json::json!({
        "status": "ok",
        "auth": auth,
        "chat_path": chat_path,
        "composed_model_id": composed_model_id,
        "models": model_names,
        "speech_recognizer": state.speech_recognizer.is_some(),
        "speech_synthesizer": state.speech_synthesizer.is_some(),
    }))
    .into_response()
}

async fn handle_get_model(
    State(state): State<Arc<ServerState>>,
    axum::extract::Path(model_id): axum::extract::Path<String>,
) -> Response {
    if let Some(slot) = state.get(&model_id) {
        return Json(slot.descriptor.clone()).into_response();
    }
    #[cfg(feature = "composed-guest")]
    if let Some(composed) = state.composed_guest.as_ref() {
        if composed.model_id == model_id {
            return Json(composed_guest_descriptor(&composed.model_id)).into_response();
        }
    }
    openai_error(
        StatusCode::NOT_FOUND,
        "model_not_found",
        format!("model {model_id:?} is not registered"),
    )
}

async fn handle_list_models(State(state): State<Arc<ServerState>>) -> Response {
    let mut list: Vec<ModelDescriptor> = state
        .models
        .values()
        .map(|slot| slot.descriptor.clone())
        .collect();
    #[cfg(feature = "composed-guest")]
    if let Some(composed) = state.composed_guest.as_ref() {
        // Don't shadow a real registered model with the same
        // name; the Rust-native slot wins.  Otherwise surface
        // the composed guest's advertised id.
        if !state.models.contains_key(&composed.model_id) {
            list.push(composed_guest_descriptor(&composed.model_id));
        }
    }
    // Deterministic ordering so /v1/models is a stable enumeration.
    list.sort_by(|a, b| a.id.cmp(&b.id));
    Json(ModelListResponse {
        object: "list".into(),
        data: list,
    })
    .into_response()
}

/// Synthetic ModelDescriptor for the composed-guest entry.
/// `owned_by: "cognition-composed"` lets callers distinguish
/// a wasmos-composed guest from a Rust-native ModelSlot when
/// they inspect `/v1/models` — the chat-completion route still
/// works the same way in both cases.
#[cfg(feature = "composed-guest")]
fn composed_guest_descriptor(model_id: &str) -> ModelDescriptor {
    ModelDescriptor {
        id: model_id.into(),
        object: "model".into(),
        owned_by: "cognition-composed".into(),
        created: 0,
    }
}

async fn handle_embeddings(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<EmbeddingRequest>,
) -> Response {
    let slot = match state.get(&req.model) {
        Some(s) => s,
        None => {
            return openai_error(
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("model {:?} is not registered", req.model),
            )
        }
    };

    // Reject token-ID inputs — Cognition's EngineModel::embed_batch
    // takes text; tokenized-input embed is a follow-on that would
    // route through EngineModel.tokenizer() then pass ids directly
    // to the engine's embed path.
    let texts: Vec<String> = match &req.input {
        EmbeddingInput::Text(s) => vec![s.clone()],
        EmbeddingInput::Batch(v) => v.clone(),
        EmbeddingInput::Tokens(_) | EmbeddingInput::TokenBatch(_) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "token-ID `input` shapes are not yet supported; send text prompts instead",
            );
        }
    };
    if texts.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "`input` must contain at least one prompt",
        );
    }
    if !matches!(req.encoding_format.as_deref(), None | Some("float")) {
        // "base64" is on the OpenAI schema but not yet
        // implemented on this server. Bail with a targeted
        // error rather than silently returning float.
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!(
                "encoding_format {:?} is not supported; use \"float\"",
                req.encoding_format.as_deref().unwrap_or("null")
            ),
        );
    }

    let model_arc = slot.model_arc();
    let model_name = req.model.clone();
    let join = tokio::task::spawn_blocking(move || {
        let guard = model_arc.lock().expect("model mutex poisoned");
        guard.embed_batch(
            &texts.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            &cognition_llm::EmbedOptions::default(),
        )
    });

    let embeddings = match join.await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return embed_error(e, &req.model),
        Err(join_err) => {
            return openai_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "engine_error",
                format!("embed task join failure: {join_err}"),
            )
        }
    };

    let prompt_tokens: u64 = embeddings.iter().map(|e| e.input_tokens).sum();
    let data = embeddings
        .into_iter()
        .enumerate()
        .map(|(i, e)| EmbeddingObject {
            object: "embedding".into(),
            embedding: e.vector,
            index: i,
        })
        .collect();

    Json(EmbeddingResponse {
        object: "list".into(),
        data,
        model: model_name,
        usage: EmbeddingUsage {
            prompt_tokens,
            total_tokens: prompt_tokens,
        },
    })
    .into_response()
}

async fn handle_completions(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<CompletionRequest>,
) -> Response {
    let slot = match state.get(&req.model) {
        Some(s) => s,
        None => {
            return openai_error(
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("model {:?} is not registered", req.model),
            )
        }
    };
    // Only single-text prompt in this MVP. Batch prompts are
    // legal per OpenAI's schema but need N generations run
    // in sequence; the batching seam (§Phase 9) handles that
    // cleanly, follow-on.
    let prompt = match &req.prompt {
        CompletionPrompt::Text(s) => s.clone(),
        CompletionPrompt::Batch(v) if v.len() == 1 => v[0].clone(),
        CompletionPrompt::Batch(_) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "batch `prompt` arrays are not yet supported; send one prompt per request",
            );
        }
        CompletionPrompt::Tokens(_) | CompletionPrompt::TokenBatch(_) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "token-ID `prompt` shapes are not yet supported; send text prompts instead",
            );
        }
    };
    if let Some(n) = req.n {
        if n > 1 {
            return openai_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`n` > 1 is not yet supported; the batching seam will land it as a follow-on",
            );
        }
    }
    let opts = completion_generation_options(&req);
    let is_stream = req.stream.unwrap_or(false);
    let request_id = format!("cmpl-{}", uuid::Uuid::new_v4().simple());
    let created = 0u64;

    if is_stream {
        stream_completion(slot, prompt, opts, request_id, created, req.model)
    } else {
        buffered_completion(slot, prompt, opts, request_id, created, req.model).await
    }
}

fn completion_generation_options(req: &CompletionRequest) -> GenerationOptions {
    let stop: Vec<String> = match &req.stop {
        Some(CompletionStop::One(s)) => vec![s.clone()],
        Some(CompletionStop::Many(v)) => v.clone(),
        None => Vec::new(),
    };
    GenerationOptions {
        max_output_tokens: req.max_tokens,
        temperature: req.temperature,
        top_p: req.top_p,
        top_k: None,
        min_p: None,
        seed: req.seed,
        stop,
        repetition_penalty: None,
        grammar: None,
        response_format: None,
        tools: Vec::new(),
        speculative: None,
    }
}

async fn buffered_completion(
    slot: &ModelSlot,
    prompt: String,
    opts: GenerationOptions,
    request_id: String,
    created: u64,
    model_name: String,
) -> Response {
    let model = Arc::clone(&slot.model);
    let join = tokio::task::spawn_blocking(move || run_generation(model, prompt, opts));
    let result = match join.await {
        Ok(r) => r,
        Err(join_err) => {
            return openai_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "engine_error",
                format!("generation task join failure: {join_err}"),
            )
        }
    };
    let events = match result {
        Ok(ev) => ev,
        Err(e) => return generation_error(e),
    };

    let mut text = String::new();
    let mut usage = Usage::default();
    let mut finish = "stop".to_string();
    for ev in events {
        match ev {
            GenerationEvent::Text(t) => text.push_str(&t.text),
            GenerationEvent::Token(t) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    text.push_str(s);
                }
            }
            GenerationEvent::Usage(u) => {
                usage.prompt_tokens = u.input_tokens;
                usage.completion_tokens = u.output_tokens;
                usage.total_tokens = u.input_tokens + u.output_tokens;
            }
            GenerationEvent::Finish(reason) => {
                finish = finish_reason_to_openai(reason);
            }
            GenerationEvent::ToolCall(_) | GenerationEvent::ToolCallDelta(_) => {}
            // /v1/completions is the legacy text endpoint —
            // no tools; drop both variants.
        }
    }

    Json(CompletionResponse {
        id: request_id,
        object: "text_completion".into(),
        created,
        model: model_name,
        choices: vec![CompletionChoice {
            text,
            index: 0,
            finish_reason: Some(finish),
            logprobs: None,
        }],
        usage,
    })
    .into_response()
}

fn stream_completion(
    slot: &ModelSlot,
    prompt: String,
    opts: GenerationOptions,
    request_id: String,
    created: u64,
    model_name: String,
) -> Response {
    let model = Arc::clone(&slot.model);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<
        Result<GenerationEvent, GenerationError>,
    >();
    tokio::task::spawn_blocking(move || {
        run_generation_streaming(model, prompt, opts, tx);
    });
    let stream = completion_event_stream(rx, request_id, created, model_name);
    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

fn completion_event_stream(
    rx: tokio::sync::mpsc::UnboundedReceiver<Result<GenerationEvent, GenerationError>>,
    request_id: String,
    created: u64,
    model_name: String,
) -> impl Stream<Item = Result<Event, std::convert::Infallible>> + Send + 'static {
    let body = UnboundedReceiverStream::new(rx).filter_map(move |item| {
        let req_id = request_id.clone();
        let model = model_name.clone();
        async move {
            match item {
                Ok(GenerationEvent::Text(t)) => Some(Ok(Event::default().data(
                    completion_chunk_json(&req_id, created, &model, t.text, None),
                ))),
                Ok(GenerationEvent::Token(t)) => match std::str::from_utf8(&t.piece) {
                    Ok(s) => Some(Ok(Event::default().data(completion_chunk_json(
                        &req_id,
                        created,
                        &model,
                        s.to_string(),
                        None,
                    )))),
                    Err(_) => None,
                },
                Ok(GenerationEvent::Finish(reason)) => Some(Ok(Event::default().data(
                    completion_chunk_json(
                        &req_id,
                        created,
                        &model,
                        String::new(),
                        Some(finish_reason_to_openai(reason)),
                    ),
                ))),
                Ok(GenerationEvent::Usage(_)) => None,
                Ok(GenerationEvent::ToolCall(_)) => None,
                Ok(GenerationEvent::ToolCallDelta(_)) => None,
                Err(_) => None,
            }
        }
    });
    let tail = futures_util::stream::once(async {
        Ok(Event::default().data("[DONE]"))
    });
    body.chain(tail)
}

fn completion_chunk_json(
    request_id: &str,
    created: u64,
    model_name: &str,
    text: String,
    finish_reason: Option<String>,
) -> String {
    serde_json::to_string(&CompletionStreamChunk {
        id: request_id.into(),
        object: "text_completion".into(),
        created,
        model: model_name.into(),
        choices: vec![CompletionStreamChoice {
            text,
            index: 0,
            finish_reason,
        }],
    })
    .unwrap()
}

fn embed_error(err: EngineError, _model: &str) -> Response {
    let (status, ty) = match &err {
        EngineError::UnsupportedTask(_) | EngineError::UnsupportedModel(_) => {
            (StatusCode::BAD_REQUEST, "invalid_request_error")
        }
        EngineError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "invalid_request_error"),
        EngineError::ResourceLimit(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limit_exceeded"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "engine_error"),
    };
    openai_error(status, ty, err.to_string())
}

/// Sync helper: open a session, drain every event into a
/// `Vec`, return.
fn run_generation(
    model: Arc<Mutex<Box<dyn EngineModel>>>,
    prompt: String,
    opts: GenerationOptions,
) -> Result<Vec<GenerationEvent>, GenerationError> {
    let model_guard = model.lock().expect("model mutex poisoned");
    let mut session: Box<dyn Session> = model_guard
        .create_session(&SessionOptions::default())
        .map_err(|e| GenerationError::EngineFailure(e.to_string()))?;
    // The engine's `generate` takes messages, not a bare prompt.
    // Wrap the pre-rendered prompt in a single user message so
    // engines that re-apply their own template still land on the
    // same prompt bytes.
    let msgs = vec![Message::text(Role::User, prompt)];
    let mut gen = session.generate(&msgs, &opts)?;
    let mut out = Vec::new();
    while let Some(ev) = gen.next()? {
        let is_finish = matches!(ev, GenerationEvent::Finish(_));
        out.push(ev);
        if is_finish {
            break;
        }
    }
    Ok(out)
}

/// Sync helper: open a session and stream events into `tx`.
fn run_generation_streaming(
    model: Arc<Mutex<Box<dyn EngineModel>>>,
    prompt: String,
    opts: GenerationOptions,
    tx: tokio::sync::mpsc::UnboundedSender<Result<GenerationEvent, GenerationError>>,
) {
    let model_guard = match model.lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = tx.send(Err(GenerationError::EngineFailure(
                "model mutex poisoned".into(),
            )));
            return;
        }
    };
    let mut session = match model_guard.create_session(&SessionOptions::default()) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Err(GenerationError::EngineFailure(e.to_string())));
            return;
        }
    };
    let msgs = vec![Message::text(Role::User, prompt)];
    let mut gen = match session.generate(&msgs, &opts) {
        Ok(g) => g,
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    loop {
        match gen.next() {
            Ok(Some(ev)) => {
                let is_finish = matches!(ev, GenerationEvent::Finish(_));
                if tx.send(Ok(ev)).is_err() {
                    return; // receiver dropped — client hung up
                }
                if is_finish {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                let _ = tx.send(Err(e));
                break;
            }
        }
    }
}

fn finish_reason_to_openai(r: cognition_llm::FinishReason) -> String {
    use cognition_llm::FinishReason::*;
    match r {
        Stop => "stop",
        Length => "length",
        ToolCall => "tool_calls",
        ContentFilter => "content_filter",
        Cancelled => "stop",
        Error => "error",
    }
    .into()
}

#[derive(Serialize, Deserialize)]
struct OpenAiErrorBody {
    error: OpenAiErrorInner,
}
#[derive(Serialize, Deserialize)]
struct OpenAiErrorInner {
    message: String,
    #[serde(rename = "type")]
    ty: String,
}

pub(crate) fn openai_error(
    status: StatusCode,
    ty: impl Into<String>,
    msg: impl Into<String>,
) -> Response {
    let body = OpenAiErrorBody {
        error: OpenAiErrorInner {
            message: msg.into(),
            ty: ty.into(),
        },
    };
    (status, Json(body)).into_response()
}

fn generation_error(e: GenerationError) -> Response {
    let (status, ty) = match &e {
        GenerationError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "invalid_request_error"),
        GenerationError::InvalidTemplate(_) => (StatusCode::BAD_REQUEST, "invalid_request_error"),
        GenerationError::ContextOverflow(_) => (StatusCode::BAD_REQUEST, "context_length_exceeded"),
        GenerationError::ResourceLimit(_) => (StatusCode::TOO_MANY_REQUESTS, "rate_limit_exceeded"),
        GenerationError::Cancelled => (StatusCode::CONFLICT, "request_cancelled"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "engine_error"),
    };
    openai_error(status, ty, e.to_string())
}

/// Server-level error surface — for the binary path and any
/// callers who want to distinguish setup errors from request
/// errors.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("engine load failed: {0}")]
    EngineLoad(#[from] EngineError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

