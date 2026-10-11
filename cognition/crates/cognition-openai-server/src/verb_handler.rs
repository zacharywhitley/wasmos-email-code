//! D.2 migration slice — an alternate `/v1/chat/completions`
//! handler that routes through `cognition::generate()` instead
//! of driving `cognition_llm::EngineModel` directly.
//!
//! # Usage
//!
//! Callers wire this into their axum router in place of (or
//! alongside) the default [`super::handle_chat_completions`]:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use axum::routing::post;
//! # use cognition_openai_server::verb_handler::{
//! #     handle_chat_completions_via_generate, VerbHandlerState,
//! # };
//! # let cog: Arc<cognition_llm::Cognition> = todo!();
//! let state = Arc::new(VerbHandlerState::new(cog));
//! let router: axum::Router = axum::Router::new()
//!     .route(
//!         "/v1/chat/completions",
//!         post(handle_chat_completions_via_generate),
//!     )
//!     .with_state(state);
//! ```
//!
//! # Scope
//!
//! Handles both `stream: false` (buffered `ChatCompletionResponse`)
//! and `stream: true` (SSE) paths.  Both drive through
//! [`cognition::ChatSession::user_events`], so tool-call
//! events (`GenerationEvent::ToolCall` / `ToolCallDelta`)
//! surface on both paths — the buffered path collects them
//! into `ChatMessage.tool_calls` + `finish_reason:
//! "tool_calls"`; the streaming path emits per-fragment
//! `data: { tool_calls: [...] }` chunks and terminates with
//! a `finish_reason: "tool_calls"` chunk when appropriate.
//!
//! # Non-features
//!
//! - No per-request auth / metrics / logging middleware —
//!   those are the caller's `axum::Router` layer choices.
//! - No `usage` accounting yet in the response — a follow-on
//!   plumbs `GenerationEvent::Usage` through.

use std::pin::Pin;
use std::sync::Arc;

use axum::{
    extract::State,
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        Response,
    },
    Json,
};
use cognition::{generate, CognitionError};
use cognition_llm::{Cognition, GenerationEvent, ToolCallAccumulator, ToolCallEvent};
use futures_util::stream::{Stream, StreamExt};

use crate::schema::{
    ChatChoice, ChatCompletionRequest, ChatCompletionResponse, ChatCompletionStreamChunk,
    ChatMessage, ChatStreamChoice, ChatStreamDelta, ChatToolCall, ChatToolCallFunction, Usage,
};

/// State the verb-based handler carries.  Wraps a
/// [`cognition_llm::Cognition`] runtime (engine + resolver
/// pre-plugged).
#[derive(Clone)]
pub struct VerbHandlerState {
    /// The [`Cognition`] runtime `cognition::generate()`
    /// delegates through.
    pub runtime: Arc<Cognition>,
}

impl std::fmt::Debug for VerbHandlerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerbHandlerState")
            .finish_non_exhaustive()
    }
}

impl VerbHandlerState {
    /// Build a fresh handler state wrapping `runtime`.
    pub fn new(runtime: Arc<Cognition>) -> Self {
        Self { runtime }
    }
}

/// Non-streaming `/v1/chat/completions` handler wired through
/// `cognition::generate()`.  Handles the buffered
/// (`stream: false`) path only in this slice.
///
/// Semantics:
/// 1. Extracts a `system` prompt from the incoming messages
///    (the first `role == "system"` message, if any).
/// 2. Opens a fresh [`cognition::ChatSession`] scoped to
///    `req.model`, seeded with the system prompt.
/// 3. Replays every prior user/assistant turn onto the
///    session so per-turn context lands.
/// 4. Sends the last user message through `.user(...)` and
///    returns the concatenated reply.
pub async fn handle_chat_completions_via_generate(
    State(state): State<Arc<VerbHandlerState>>,
    Json(req): Json<ChatCompletionRequest>,
) -> Response {
    let request_id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
    let created = 0u64;

    if req.messages.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "messages[] is required + must be non-empty",
        );
    }

    if req.stream.unwrap_or(false) {
        return stream_via_generate(state, req, request_id, created).await;
    }

    // Peel off the system prompt if present.
    let system_prompt = req
        .messages
        .iter()
        .find(|m| m.role == "system")
        .and_then(|m| m.content.clone());

    // Build the verb builder.
    let mut builder = generate().runtime(state.runtime.clone()).model(&req.model);
    if let Some(sys) = system_prompt {
        builder = builder.system(sys);
    }
    if let Some(n) = req.max_tokens {
        builder = builder.max_tokens(n);
    }
    if let Some(t) = req.temperature {
        builder = builder.temperature(t);
    }
    if let Some(s) = req.seed {
        builder = builder.seed(s);
    }

    let mut session = match builder.session().await {
        Ok(s) => s,
        Err(e) => return cognition_error_to_response(e),
    };

    // Validate roles + collect user messages (last drives
    // generation; earlier ones seed history).  Reject unknown
    // roles up-front instead of when we try to feed them.
    let mut user_messages: Vec<String> = Vec::new();
    for msg in req.messages.iter() {
        match msg.role.as_str() {
            "system" | "user" | "assistant" | "tool" => {}
            other => {
                return openai_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("unknown role `{other}` in messages[]"),
                );
            }
        }
        if msg.role == "user" {
            if let Some(content) = msg.content.clone() {
                if !content.is_empty() {
                    user_messages.push(content);
                }
            }
        }
    }
    if user_messages.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "no user messages in request",
        );
    }
    // Replay prior user turns as text; the last one drives the
    // tool-call-aware event stream.
    for prior in &user_messages[..user_messages.len() - 1] {
        if let Err(e) = session.user(prior).await {
            return cognition_error_to_response(e);
        }
    }
    let last_user = user_messages.last().unwrap().clone();

    // Drain the event stream — text pieces accumulate into
    // `reply`, tool-call fragments accumulate via
    // ToolCallAccumulator, terminal ToolCallEvents push
    // directly.
    let mut stream = session.user_events(last_user);
    let mut reply = String::new();
    let mut tool_calls: Vec<ChatToolCall> = Vec::new();
    let mut tool_acc = ToolCallAccumulator::new();
    let mut finish_reason = "stop".to_string();
    let mut usage = Usage::default();
    while let Some(item) = stream.next().await {
        let ev = match item {
            Ok(e) => e,
            Err(e) => return cognition_error_to_response(e),
        };
        match ev {
            GenerationEvent::Text(t) => reply.push_str(&t.text),
            GenerationEvent::Token(tk) => {
                if let Ok(s) = std::str::from_utf8(&tk.piece) {
                    reply.push_str(s);
                }
            }
            GenerationEvent::ToolCall(tc) => {
                let idx = tool_calls.len();
                tool_calls.push(tool_call_to_openai(&tc, idx));
                finish_reason = "tool_calls".into();
            }
            GenerationEvent::ToolCallDelta(d) => {
                tool_acc.apply(&d);
                let completed = tool_acc.drain_completed();
                if !completed.is_empty() {
                    for c in &completed {
                        let idx = tool_calls.len();
                        tool_calls.push(tool_call_to_openai(c, idx));
                    }
                    finish_reason = "tool_calls".into();
                }
            }
            GenerationEvent::Finish(reason) => {
                finish_reason = finish_reason_to_openai(reason);
            }
            GenerationEvent::Usage(u) => {
                usage.prompt_tokens = u.input_tokens;
                usage.completion_tokens = u.output_tokens;
                usage.total_tokens = u.input_tokens + u.output_tokens;
            }
        }
    }
    // Flush any final tool-calls the accumulator holds after
    // the terminal Finish drained.
    for c in tool_acc.drain_completed() {
        let idx = tool_calls.len();
        tool_calls.push(tool_call_to_openai(&c, idx));
        finish_reason = "tool_calls".into();
    }

    let tool_calls_field = if tool_calls.is_empty() {
        None
    } else {
        Some(tool_calls)
    };
    // OpenAI convention: content is null on a pure tool-call
    // turn.
    let content = if tool_calls_field.is_some() && reply.is_empty() {
        None
    } else {
        Some(reply)
    };

    Json(ChatCompletionResponse {
        id: request_id,
        object: "chat.completion".into(),
        created,
        model: req.model,
        choices: vec![ChatChoice {
            index: 0,
            message: ChatMessage {
                role: "assistant".into(),
                content,
                tool_calls: tool_calls_field,
            },
            finish_reason: Some(finish_reason),
        }],
        usage,
    })
    .into_response()
}

/// Translate a [`ToolCallEvent`] into the OpenAI ChatToolCall
/// wire shape.  `index` is the call's position in the assistant
/// turn's `tool_calls[]` array.
fn tool_call_to_openai(tc: &ToolCallEvent, index: usize) -> ChatToolCall {
    ChatToolCall {
        index: Some(index),
        id: Some(tc.id.clone()),
        ty: Some("function".into()),
        function: Some(ChatToolCallFunction {
            name: Some(tc.name.clone()),
            arguments: tool_call_arguments_to_string(tc),
        }),
    }
}

/// Convert raw ToolCallEvent argument bytes to the OpenAI
/// JSON-encoded string.  application/json + text/* → verbatim
/// as string; other media types → opaque marker.
fn tool_call_arguments_to_string(tc: &ToolCallEvent) -> Option<String> {
    if tc.arguments.is_empty() {
        return Some(String::new());
    }
    let is_texty = tc.arguments_media_type == "application/json"
        || tc.arguments_media_type.starts_with("text/");
    if is_texty {
        return match std::str::from_utf8(&tc.arguments) {
            Ok(s) => Some(s.to_string()),
            Err(_) => Some(format!("\"<invalid utf8: {} bytes>\"", tc.arguments.len())),
        };
    }
    Some(format!(
        "\"<opaque {} bytes; media_type={:?}>\"",
        tc.arguments.len(),
        tc.arguments_media_type,
    ))
}

fn finish_reason_to_openai(reason: cognition_llm::FinishReason) -> String {
    use cognition_llm::FinishReason;
    match reason {
        FinishReason::Stop => "stop".into(),
        FinishReason::Length => "length".into(),
        FinishReason::ToolCall => "tool_calls".into(),
        FinishReason::ContentFilter => "content_filter".into(),
        FinishReason::Cancelled => "stop".into(),
        FinishReason::Error => "stop".into(),
    }
}

/// SSE streaming path for `stream: true`.  Opens a ChatSession
/// via `cognition::generate()`, feeds every non-system message
/// through it (each `.user_stream(...)` emits an OpenAI-shaped
/// chunk per text piece), and terminates with `data: [DONE]`.
///
/// Only the LAST user message drives streaming — prior turns
/// seed history synchronously to match the non-streaming path's
/// last-user-drives-generation shape.
async fn stream_via_generate(
    state: Arc<VerbHandlerState>,
    req: ChatCompletionRequest,
    request_id: String,
    created: u64,
) -> Response {
    let system_prompt = req
        .messages
        .iter()
        .find(|m| m.role == "system")
        .and_then(|m| m.content.clone());

    let mut builder = generate().runtime(state.runtime.clone()).model(&req.model);
    if let Some(sys) = system_prompt {
        builder = builder.system(sys);
    }
    if let Some(n) = req.max_tokens {
        builder = builder.max_tokens(n);
    }
    if let Some(t) = req.temperature {
        builder = builder.temperature(t);
    }
    if let Some(s) = req.seed {
        builder = builder.seed(s);
    }

    let mut session = match builder.session().await {
        Ok(s) => s,
        Err(e) => return cognition_error_to_response(e),
    };

    // Replay every non-last user turn synchronously so history
    // is fully seeded before we start streaming.
    let user_messages: Vec<String> = req
        .messages
        .iter()
        .filter(|m| m.role == "user")
        .filter_map(|m| m.content.clone())
        .collect();
    if user_messages.is_empty() {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "streaming request has no user messages",
        );
    }
    for prior in &user_messages[..user_messages.len() - 1] {
        if let Err(e) = session.user(prior).await {
            return cognition_error_to_response(e);
        }
    }
    let last_user = user_messages.last().unwrap().clone();

    // Open the tool-call-aware event stream for the last user
    // turn.  Package events as OpenAI-shaped chunks:
    // - Text/Token → { delta: { content: piece } }
    // - ToolCall / ToolCallDelta → { delta: { tool_calls: [...] } }
    // - Finish(reason) → captured as the terminal-chunk
    //   finish_reason
    let event_stream = session.user_events(last_user);
    let model_name = req.model.clone();

    let first_chunk = ChatCompletionStreamChunk {
        id: request_id.clone(),
        object: "chat.completion.chunk".into(),
        created,
        model: model_name.clone(),
        choices: vec![ChatStreamChoice {
            index: 0,
            delta: ChatStreamDelta {
                role: Some("assistant".into()),
                content: Some(String::new()),
                tool_calls: None,
            },
            finish_reason: None,
        }],
    };
    let first_event =
        Event::default().data(serde_json::to_string(&first_chunk).unwrap_or_default());

    let request_id_body = request_id.clone();
    let model_body = model_name.clone();
    // Wrap the finish reason in an Arc<Mutex> so the terminal
    // chunk can pick it up after the body stream drains.  Same
    // wrapper covers the tool-call accumulator that spans
    // fragment events.
    use std::sync::Mutex as SyncMutex;
    let terminal_reason = Arc::new(SyncMutex::new("stop".to_string()));
    let terminal_reason_body = terminal_reason.clone();
    let tool_acc = Arc::new(SyncMutex::new(ToolCallAccumulator::new()));
    let tool_acc_body = tool_acc.clone();

    let body_stream = event_stream.filter_map(move |item| {
        let request_id = request_id_body.clone();
        let model = model_body.clone();
        let terminal_reason = terminal_reason_body.clone();
        let tool_acc = tool_acc_body.clone();
        async move {
            let ev = match item {
                Ok(e) => e,
                Err(e) => {
                    let chunk = ChatCompletionStreamChunk {
                        id: request_id,
                        object: "chat.completion.chunk".into(),
                        created,
                        model,
                        choices: vec![ChatStreamChoice {
                            index: 0,
                            delta: ChatStreamDelta {
                                role: None,
                                content: Some(format!("[error: {e}]")),
                                tool_calls: None,
                            },
                            finish_reason: Some("stop".into()),
                        }],
                    };
                    return Some(Ok::<Event, std::convert::Infallible>(
                        Event::default().data(serde_json::to_string(&chunk).unwrap_or_default()),
                    ));
                }
            };
            match ev {
                GenerationEvent::Text(t) => {
                    let chunk = ChatCompletionStreamChunk {
                        id: request_id,
                        object: "chat.completion.chunk".into(),
                        created,
                        model,
                        choices: vec![ChatStreamChoice {
                            index: 0,
                            delta: ChatStreamDelta {
                                role: None,
                                content: Some(t.text),
                                tool_calls: None,
                            },
                            finish_reason: None,
                        }],
                    };
                    Some(Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default())))
                }
                GenerationEvent::Token(tk) => {
                    if let Ok(piece) = std::str::from_utf8(&tk.piece) {
                        let chunk = ChatCompletionStreamChunk {
                            id: request_id,
                            object: "chat.completion.chunk".into(),
                            created,
                            model,
                            choices: vec![ChatStreamChoice {
                                index: 0,
                                delta: ChatStreamDelta {
                                    role: None,
                                    content: Some(piece.into()),
                                    tool_calls: None,
                                },
                                finish_reason: None,
                            }],
                        };
                        Some(Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default())))
                    } else {
                        None
                    }
                }
                GenerationEvent::ToolCall(tc) => {
                    *terminal_reason.lock().unwrap() = "tool_calls".into();
                    let chunk = ChatCompletionStreamChunk {
                        id: request_id,
                        object: "chat.completion.chunk".into(),
                        created,
                        model,
                        choices: vec![ChatStreamChoice {
                            index: 0,
                            delta: ChatStreamDelta {
                                role: None,
                                content: None,
                                tool_calls: Some(vec![tool_call_to_openai(&tc, 0)]),
                            },
                            finish_reason: None,
                        }],
                    };
                    Some(Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default())))
                }
                GenerationEvent::ToolCallDelta(d) => {
                    let mut acc = tool_acc.lock().unwrap();
                    acc.apply(&d);
                    let completed = acc.drain_completed();
                    if completed.is_empty() {
                        // Fragment mid-stream — emit a delta
                        // with just the argument bytes so
                        // clients see live progress.
                        let chunk = ChatCompletionStreamChunk {
                            id: request_id,
                            object: "chat.completion.chunk".into(),
                            created,
                            model,
                            choices: vec![ChatStreamChoice {
                                index: 0,
                                delta: ChatStreamDelta {
                                    role: None,
                                    content: None,
                                    tool_calls: Some(vec![ChatToolCall {
                                        index: Some(d.index as usize),
                                        id: Some(d.id.clone()),
                                        ty: Some("function".into()),
                                        function: Some(ChatToolCallFunction {
                                            name: d.name.clone(),
                                            arguments: std::str::from_utf8(&d.arguments_delta)
                                                .ok()
                                                .map(String::from),
                                        }),
                                    }]),
                                },
                                finish_reason: None,
                            }],
                        };
                        Some(Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default())))
                    } else {
                        *terminal_reason.lock().unwrap() = "tool_calls".into();
                        let tool_calls: Vec<ChatToolCall> = completed
                            .iter()
                            .enumerate()
                            .map(|(i, c)| tool_call_to_openai(c, i))
                            .collect();
                        let chunk = ChatCompletionStreamChunk {
                            id: request_id,
                            object: "chat.completion.chunk".into(),
                            created,
                            model,
                            choices: vec![ChatStreamChoice {
                                index: 0,
                                delta: ChatStreamDelta {
                                    role: None,
                                    content: None,
                                    tool_calls: Some(tool_calls),
                                },
                                finish_reason: None,
                            }],
                        };
                        Some(Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default())))
                    }
                }
                GenerationEvent::Finish(reason) => {
                    let mut cur = terminal_reason.lock().unwrap();
                    // ToolCall finish takes precedence over
                    // whatever the engine emitted (some
                    // engines emit Stop after tool_calls).
                    if *cur != "tool_calls" {
                        *cur = finish_reason_to_openai(reason);
                    }
                    None
                }
                GenerationEvent::Usage(_) => None,
            }
        }
    });

    // Terminal chunk: finish_reason picked up from what the
    // body stream observed.  Since the terminal_reason lives
    // on an Arc<Mutex>, capture it lazily via an async block
    // so the value is read AFTER body_stream drains.
    let terminal_reason_tail = terminal_reason.clone();
    let tail_model = model_name.clone();
    let tail_request_id = request_id.clone();
    let terminal_event_future = async move {
        let reason = terminal_reason_tail.lock().unwrap().clone();
        let terminal_chunk = ChatCompletionStreamChunk {
            id: tail_request_id,
            object: "chat.completion.chunk".into(),
            created,
            model: tail_model,
            choices: vec![ChatStreamChoice {
                index: 0,
                delta: ChatStreamDelta {
                    role: None,
                    content: None,
                    tool_calls: None,
                },
                finish_reason: Some(reason),
            }],
        };
        Ok(Event::default().data(serde_json::to_string(&terminal_chunk).unwrap_or_default()))
    };
    let done_event = Event::default().data("[DONE]");

    let combined: Pin<
        Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
    > = Box::pin(
        futures_util::stream::once(async move { Ok(first_event) })
            .chain(body_stream)
            .chain(futures_util::stream::once(terminal_event_future))
            .chain(futures_util::stream::iter(vec![Ok(done_event)])),
    );
    let sse = Sse::new(combined).keep_alive(KeepAlive::default());

    sse.into_response()
}

fn cognition_error_to_response(err: CognitionError) -> Response {
    match err {
        CognitionError::ModelNotFound { name, reason } => openai_error(
            StatusCode::NOT_FOUND,
            "model_not_found",
            format!("model `{name}` not found: {reason}"),
        ),
        CognitionError::MissingField { field } => openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!("missing required field `{field}`"),
        ),
        CognitionError::Cancelled { reason } => openai_error(
            StatusCode::from_u16(499).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            "request_cancelled",
            reason,
        ),
        CognitionError::NotImplemented { verb, sub_track } => openai_error(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            format!("verb `{verb}` not implemented (A.2.{sub_track})"),
        ),
        other => openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "engine_error",
            other.to_string(),
        ),
    }
}

fn openai_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let body = serde_json::json!({
        "error": {
            "type": code,
            "code": code,
            "message": message.into(),
        }
    });
    (status, Json(body)).into_response()
}

// Bring axum's IntoResponse into scope for the Json impls above.
use axum::response::IntoResponse;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use cognition_llm::{Cognition, MockEngine, Registry, StaticResolver};
    use tower::ServiceExt;

    fn mock_state() -> Arc<VerbHandlerState> {
        let cog = Arc::new(Cognition::from_registry(Registry::new(
            Arc::new(MockEngine::new()),
            Arc::new(StaticResolver::new(b"MOCK_BYTES".to_vec())),
        )));
        Arc::new(VerbHandlerState::new(cog))
    }

    fn router(state: Arc<VerbHandlerState>) -> axum::Router {
        use axum::routing::post;
        axum::Router::new()
            .route(
                "/v1/chat/completions",
                post(handle_chat_completions_via_generate),
            )
            .with_state(state)
    }

    async fn run_request(body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let app = router(mock_state());
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let response = app.oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1_048_576)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, json)
    }

    #[tokio::test]
    async fn empty_messages_returns_bad_request() {
        let (status, json) = run_request(serde_json::json!({
            "model": "tg:model/mock/x@sha256:0",
            "messages": [],
        }))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["error"]["code"], "invalid_request_error");
    }

    #[tokio::test]
    async fn stream_true_serves_sse_chunks() {
        // Streaming path — pull the raw response bytes and
        // verify the SSE frame shape (data: {...}\n\n + a
        // terminal data: [DONE]).
        let app = router(mock_state());
        let body = serde_json::json!({
            "model": "tg:model/mock/x@sha256:0",
            "stream": true,
            "max_tokens": 2,
            "messages": [ { "role": "user", "content": "alpha beta" } ],
        });
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let response = app.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            content_type.starts_with("text/event-stream"),
            "expected SSE content-type, got {content_type:?}",
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1_048_576)
            .await
            .unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        // First chunk carries the role delta.
        assert!(text.contains("\"role\":\"assistant\""));
        // At least one content piece.
        assert!(text.contains("\"content\":\"alpha\"") || text.contains("\"content\":\"beta\""));
        // Terminal finish_reason + [DONE] sentinel.
        assert!(text.contains("\"finish_reason\":\"stop\""));
        assert!(text.contains("data: [DONE]"));
    }

    #[tokio::test]
    async fn single_user_turn_returns_assistant_reply() {
        let (status, json) = run_request(serde_json::json!({
            "model": "tg:model/mock/x@sha256:0",
            "max_tokens": 3,
            "messages": [
                { "role": "user", "content": "one two three" }
            ],
        }))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["object"], "chat.completion");
        assert_eq!(json["model"], "tg:model/mock/x@sha256:0");
        let choices = json["choices"].as_array().unwrap();
        assert_eq!(choices.len(), 1);
        let content = choices[0]["message"]["content"].as_str().unwrap();
        // MockEngine tokenizes the user turn and echoes it back
        // in pieces; we expect at least one of the input words
        // to appear.
        assert!(content.contains("one") || content.contains("two") || content.contains("three"));
    }

    #[tokio::test]
    async fn system_prompt_flows_to_session() {
        let (status, _json) = run_request(serde_json::json!({
            "model": "tg:model/mock/x@sha256:0",
            "max_tokens": 2,
            "messages": [
                { "role": "system", "content": "you are helpful" },
                { "role": "user", "content": "alpha beta" }
            ],
        }))
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_role_is_rejected() {
        let (status, json) = run_request(serde_json::json!({
            "model": "tg:model/mock/x@sha256:0",
            "messages": [
                { "role": "wizard", "content": "cast" }
            ],
        }))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["error"]["code"], "invalid_request_error");
    }
}
