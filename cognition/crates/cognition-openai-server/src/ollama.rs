//! §28 Ollama compatibility — `/api/chat`, `/api/generate`,
//! `/api/embeddings`, `/api/tags`.
//!
//! # Scope
//!
//! Wire-format compatibility so Ollama clients (langchain's
//! Ollama transport, the `ollama` Python SDK, Ollama-format
//! curl scripts) can point at a Cognition server unchanged.
//!
//! Not Ollama emulation: the model catalog, `/api/pull`,
//! `/api/push`, `/api/copy`, `/api/delete`, `/api/create`,
//! `/api/blobs/*` are out of scope — model provisioning is a
//! resolver-layer concern, not the runtime's.
//!
//! # Endpoints
//!
//! - `POST /api/chat` — chat completions in Ollama's shape.
//!   Streaming defaults to true (Ollama convention), so
//!   `stream: false` must be set for a single-shot response.
//! - `POST /api/generate` — legacy prompt/response endpoint.
//!   Not chat-templated; the raw `prompt` field is sent
//!   verbatim to the engine.
//! - `POST /api/embeddings` — single-input embeddings.
//! - `GET  /api/tags` — list registered models in Ollama's
//!   shape (each entry has `name`, `size`, `modified_at`,
//!   `digest`).
//!
//! # Streaming shape
//!
//! Ollama does NOT use SSE. Each chunk is a raw newline-
//! delimited JSON object (NDJSON) on the response body. Every
//! chunk is a complete `ChatResponseChunk` — no leading `data: `
//! frames, no terminal `[DONE]`. The final chunk has `done:
//! true` and (optionally) usage stats.

use std::sync::Arc;

use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use cognition_llm::{
    EmbedOptions, GenerationEvent, GenerationOptions, Message, Role, Session,
    SessionOptions,
};
use futures_util::stream::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::ServerState;

pub fn router(state: Arc<ServerState>) -> Router {
    Router::new()
        .route("/api/tags", get(handle_tags))
        .route("/api/chat", post(handle_chat))
        .route("/api/generate", post(handle_generate))
        .route("/api/embeddings", post(handle_embeddings))
        .route("/api/version", get(handle_version))
        .route("/api/show", post(handle_show))
        .with_state(state)
}

// ── /api/version — trivial identity endpoint ────────────────
//
// The `ollama` CLI (`ollama list`, `ollama pull`, ...) probes
// /api/version at startup to detect an Ollama-compatible server.
// A missing endpoint makes it refuse to talk. Return a stable
// version string — bumped when the compat surface's semantics
// change enough to warrant client attention.
async fn handle_version() -> Response {
    Json(serde_json::json!({
        "version": format!("cognition/{}", env!("CARGO_PKG_VERSION"))
    }))
    .into_response()
}

#[derive(Debug, Clone, Deserialize)]
pub struct OllamaShowRequest {
    /// Model name to describe. Ollama also honors `model` as an
    /// alias; support both fields.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

// ── /api/show — model metadata ───────────────────────────────
//
// The `ollama` CLI (`ollama show <model>`) posts `{name: "..."}`.
// Real Ollama returns a `modelfile`, `parameters`, `template`,
// `details`, `model_info` bundle. Cognition doesn't expose those
// under the "modelfile" name (its own registry surface is
// different), so return a shape that matches enough fields for
// the CLI to work — `details.parameter_size` + `model_info` map
// keys — with an empty modelfile.
async fn handle_show(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<OllamaShowRequest>,
) -> Response {
    let name = match req.name.or(req.model) {
        Some(n) => n,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "request body must include `name` or `model`"
                })),
            )
                .into_response()
        }
    };
    let slot = match state.model_slot(&name) {
        Some(s) => s,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": format!("model {name:?} is not registered")
                })),
            )
                .into_response()
        }
    };
    let descriptor = slot.descriptor().clone();
    Json(serde_json::json!({
        "modelfile": "",
        "parameters": "",
        "template": "",
        "details": {
            "family": "cognition",
            "parameter_size": "unknown",
            "quantization_level": "unknown",
        },
        "model_info": {
            "id": descriptor.id,
            "owned_by": descriptor.owned_by,
        },
    }))
    .into_response()
}

// ── Wire types ──────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct OllamaChatRequest {
    pub model: String,
    pub messages: Vec<OllamaMessage>,
    /// Ollama defaults `stream` to true. Deserialize with
    /// `Option<bool>` + default of true.
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub options: Option<OllamaOptions>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OllamaGenerateRequest {
    pub model: String,
    pub prompt: String,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub options: Option<OllamaOptions>,
    /// Ollama's `system` field — prepended as a system
    /// message. Ignored by the /api/generate raw-prompt path
    /// unless the caller opts in via `system`.
    #[serde(default)]
    pub system: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OllamaEmbedRequest {
    pub model: String,
    pub prompt: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OllamaMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OllamaOptions {
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub top_k: Option<u32>,
    #[serde(default)]
    pub num_predict: Option<i32>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub stop: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OllamaChatResponse {
    pub model: String,
    pub created_at: String,
    pub message: OllamaMessage,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_eval_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OllamaGenerateResponse {
    pub model: String,
    pub created_at: String,
    pub response: String,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_eval_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OllamaEmbedResponse {
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OllamaTagsResponse {
    pub models: Vec<OllamaModelEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OllamaModelEntry {
    pub name: String,
    #[serde(default)]
    pub modified_at: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: String,
}

// ── Handlers ────────────────────────────────────────────────

async fn handle_tags(State(state): State<Arc<ServerState>>) -> Response {
    let models = state
        .model_names()
        .into_iter()
        .map(|name| OllamaModelEntry {
            name,
            modified_at: String::new(),
            size: 0,
            digest: String::new(),
        })
        .collect();
    Json(OllamaTagsResponse { models }).into_response()
}

async fn handle_chat(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<OllamaChatRequest>,
) -> Response {
    let slot = match state.model_slot(&req.model) {
        Some(s) => s,
        None => return not_found(&req.model),
    };
    let messages = match convert_messages(&req.messages) {
        Ok(m) => m,
        Err(e) => return bad_request(e),
    };
    let prompt = match slot.template().render(&messages, true) {
        Ok(p) => p,
        Err(e) => return bad_request(format!("template render: {e}")),
    };
    let opts = generation_options(req.options.as_ref());
    // Ollama defaults stream=true. Explicit false disables.
    let stream = req.stream.unwrap_or(true);
    let model_name = req.model.clone();
    if stream {
        stream_chat_ndjson(slot.model_arc(), prompt, opts, model_name)
    } else {
        buffered_chat(slot.model_arc(), prompt, opts, model_name).await
    }
}

async fn handle_generate(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<OllamaGenerateRequest>,
) -> Response {
    let slot = match state.model_slot(&req.model) {
        Some(s) => s,
        None => return not_found(&req.model),
    };
    // /api/generate is the raw-prompt endpoint. If the request
    // carries a `system`, prepend it via the model's template;
    // otherwise send the prompt verbatim.
    let prompt = if let Some(sys) = req.system {
        let msgs = vec![
            Message::text(Role::System, sys),
            Message::text(Role::User, req.prompt.clone()),
        ];
        match slot.template().render(&msgs, true) {
            Ok(p) => p,
            Err(e) => return bad_request(format!("template render: {e}")),
        }
    } else {
        req.prompt.clone()
    };
    let opts = generation_options(req.options.as_ref());
    let stream = req.stream.unwrap_or(true);
    let model_name = req.model.clone();
    if stream {
        stream_generate_ndjson(slot.model_arc(), prompt, opts, model_name)
    } else {
        buffered_generate(slot.model_arc(), prompt, opts, model_name).await
    }
}

async fn handle_embeddings(
    State(state): State<Arc<ServerState>>,
    Json(req): Json<OllamaEmbedRequest>,
) -> Response {
    let slot = match state.model_slot(&req.model) {
        Some(s) => s,
        None => return not_found(&req.model),
    };
    let model_arc = slot.model_arc();
    let prompt = req.prompt.clone();
    let join = tokio::task::spawn_blocking(move || {
        let guard = model_arc.lock().expect("model mutex poisoned");
        guard.embed(&prompt, &EmbedOptions::default())
    });
    match join.await {
        Ok(Ok(emb)) => Json(OllamaEmbedResponse { embedding: emb.vector }).into_response(),
        Ok(Err(e)) => bad_request(format!("embed: {e}")),
        Err(join_err) => bad_request(format!("embed task join: {join_err}")),
    }
}

// ── Support ────────────────────────────────────────────────

fn convert_messages(inbound: &[OllamaMessage]) -> Result<Vec<Message>, String> {
    inbound
        .iter()
        .map(|m| {
            let role = match m.role.as_str() {
                "system" => Role::System,
                "user" => Role::User,
                "assistant" => Role::Assistant,
                "tool" => Role::Tool,
                other => return Err(format!("unknown role {other:?}")),
            };
            Ok(Message::text(role, m.content.clone()))
        })
        .collect()
}

fn generation_options(o: Option<&OllamaOptions>) -> GenerationOptions {
    let mut g = GenerationOptions::default();
    if let Some(o) = o {
        g.temperature = o.temperature;
        g.top_p = o.top_p;
        g.top_k = o.top_k;
        g.seed = o.seed;
        if let Some(np) = o.num_predict {
            if np > 0 {
                g.max_output_tokens = Some(np as u32);
            }
        }
        if let Some(stop) = &o.stop {
            g.stop = stop.clone();
        }
    }
    g
}

fn not_found(name: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "error": format!("model {:?} not registered", name)
        })),
    )
        .into_response()
}

fn bad_request(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

fn buffered_chat_response(model: String, text: String, done_reason: &str) -> OllamaChatResponse {
    OllamaChatResponse {
        model,
        created_at: "1970-01-01T00:00:00Z".into(),
        message: OllamaMessage {
            role: "assistant".into(),
            content: text,
        },
        done: true,
        done_reason: Some(done_reason.into()),
        prompt_eval_count: None,
        eval_count: None,
    }
}

async fn buffered_chat(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    model_name: String,
) -> Response {
    match tokio::task::spawn_blocking(move || run_generation(model, prompt, opts)).await {
        Ok(Ok(events)) => {
            let (text, done_reason) = flatten_events(&events);
            Json(buffered_chat_response(model_name, text, &done_reason)).into_response()
        }
        Ok(Err(e)) => bad_request(format!("generation: {e}")),
        Err(join_err) => bad_request(format!("generation join: {join_err}")),
    }
}

async fn buffered_generate(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    model_name: String,
) -> Response {
    match tokio::task::spawn_blocking(move || run_generation(model, prompt, opts)).await {
        Ok(Ok(events)) => {
            let (text, done_reason) = flatten_events(&events);
            Json(OllamaGenerateResponse {
                model: model_name,
                created_at: "1970-01-01T00:00:00Z".into(),
                response: text,
                done: true,
                done_reason: Some(done_reason),
                prompt_eval_count: None,
                eval_count: None,
            })
            .into_response()
        }
        Ok(Err(e)) => bad_request(format!("generation: {e}")),
        Err(join_err) => bad_request(format!("generation join: {join_err}")),
    }
}

fn stream_chat_ndjson(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    model_name: String,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<GenerationEvent, cognition_llm::GenerationError>>();
    tokio::task::spawn_blocking(move || {
        run_generation_streaming(model, prompt, opts, tx);
    });
    let body_stream = UnboundedReceiverStream::new(rx).filter_map(move |item| {
        let model = model_name.clone();
        async move { chat_chunk_line(item, model) }
    });
    let body = Body::from_stream(body_stream.map(|line: String| {
        Ok::<_, std::convert::Infallible>(line.into_bytes())
    }));
    let mut resp = Response::new(body);
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    resp
}

fn stream_generate_ndjson(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    model_name: String,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<GenerationEvent, cognition_llm::GenerationError>>();
    tokio::task::spawn_blocking(move || {
        run_generation_streaming(model, prompt, opts, tx);
    });
    let body_stream = UnboundedReceiverStream::new(rx).filter_map(move |item| {
        let model = model_name.clone();
        async move { generate_chunk_line(item, model) }
    });
    let body = Body::from_stream(body_stream.map(|line: String| {
        Ok::<_, std::convert::Infallible>(line.into_bytes())
    }));
    let mut resp = Response::new(body);
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    resp
}

fn chat_chunk_line(
    item: Result<GenerationEvent, cognition_llm::GenerationError>,
    model: String,
) -> Option<String> {
    match item {
        Ok(GenerationEvent::Text(t)) => Some(ndjson_line(&OllamaChatResponse {
            model,
            created_at: "1970-01-01T00:00:00Z".into(),
            message: OllamaMessage {
                role: "assistant".into(),
                content: t.text,
            },
            done: false,
            done_reason: None,
            prompt_eval_count: None,
            eval_count: None,
        })),
        Ok(GenerationEvent::Token(t)) => match std::str::from_utf8(&t.piece) {
            Ok(s) => Some(ndjson_line(&OllamaChatResponse {
                model,
                created_at: "1970-01-01T00:00:00Z".into(),
                message: OllamaMessage {
                    role: "assistant".into(),
                    content: s.into(),
                },
                done: false,
                done_reason: None,
                prompt_eval_count: None,
                eval_count: None,
            })),
            Err(_) => None,
        },
        Ok(GenerationEvent::Finish(reason)) => Some(ndjson_line(&OllamaChatResponse {
            model,
            created_at: "1970-01-01T00:00:00Z".into(),
            message: OllamaMessage {
                role: "assistant".into(),
                content: String::new(),
            },
            done: true,
            done_reason: Some(format!("{reason:?}").to_lowercase()),
            prompt_eval_count: None,
            eval_count: None,
        })),
        Ok(_) | Err(_) => None,
    }
}

fn generate_chunk_line(
    item: Result<GenerationEvent, cognition_llm::GenerationError>,
    model: String,
) -> Option<String> {
    match item {
        Ok(GenerationEvent::Text(t)) => Some(ndjson_line(&OllamaGenerateResponse {
            model,
            created_at: "1970-01-01T00:00:00Z".into(),
            response: t.text,
            done: false,
            done_reason: None,
            prompt_eval_count: None,
            eval_count: None,
        })),
        Ok(GenerationEvent::Token(t)) => match std::str::from_utf8(&t.piece) {
            Ok(s) => Some(ndjson_line(&OllamaGenerateResponse {
                model,
                created_at: "1970-01-01T00:00:00Z".into(),
                response: s.into(),
                done: false,
                done_reason: None,
                prompt_eval_count: None,
                eval_count: None,
            })),
            Err(_) => None,
        },
        Ok(GenerationEvent::Finish(reason)) => Some(ndjson_line(&OllamaGenerateResponse {
            model,
            created_at: "1970-01-01T00:00:00Z".into(),
            response: String::new(),
            done: true,
            done_reason: Some(format!("{reason:?}").to_lowercase()),
            prompt_eval_count: None,
            eval_count: None,
        })),
        Ok(_) | Err(_) => None,
    }
}

fn ndjson_line<T: Serialize>(payload: &T) -> String {
    let mut s = serde_json::to_string(payload).unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#));
    s.push('\n');
    s
}

fn flatten_events(events: &[GenerationEvent]) -> (String, String) {
    let mut text = String::new();
    let mut reason = "stop".to_string();
    for e in events {
        match e {
            GenerationEvent::Text(t) => text.push_str(&t.text),
            GenerationEvent::Token(t) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    text.push_str(s);
                }
            }
            GenerationEvent::Finish(r) => reason = format!("{r:?}").to_lowercase(),
            _ => {}
        }
    }
    (text, reason)
}

fn run_generation(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
) -> Result<Vec<GenerationEvent>, cognition_llm::GenerationError> {
    let guard = model.lock().expect("model mutex poisoned");
    let mut session: Box<dyn Session> = guard
        .create_session(&SessionOptions::default())
        .map_err(|e| cognition_llm::GenerationError::EngineFailure(e.to_string()))?;
    let msgs = vec![Message::text(Role::User, prompt)];
    let mut gen = session.generate(&msgs, &opts)?;
    let mut out = Vec::new();
    while let Some(ev) = gen.next()? {
        let stop = matches!(ev, GenerationEvent::Finish(_));
        out.push(ev);
        if stop {
            break;
        }
    }
    Ok(out)
}

fn run_generation_streaming(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    tx: tokio::sync::mpsc::UnboundedSender<
        Result<GenerationEvent, cognition_llm::GenerationError>,
    >,
) {
    let guard = match model.lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = tx.send(Err(cognition_llm::GenerationError::EngineFailure(
                "model mutex poisoned".into(),
            )));
            return;
        }
    };
    let mut session = match guard.create_session(&SessionOptions::default()) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Err(cognition_llm::GenerationError::EngineFailure(
                e.to_string(),
            )));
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
                let stop = matches!(ev, GenerationEvent::Finish(_));
                if tx.send(Ok(ev)).is_err() {
                    return;
                }
                if stop {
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
