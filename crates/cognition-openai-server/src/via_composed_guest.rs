//! D.2 follow-on — an alternate `/v1/chat/completions`
//! handler that hosts a wasmos-composed
//! `text-generation-composed` guest and routes chat completion
//! requests through its `tegmentum:ai/text-generation.generate`
//! export.
//!
//! # Positioning
//!
//! Three paths for `/v1/chat/completions` now co-exist:
//!
//! 1. Legacy Rust-native path (`chat_runtime: Arc<Cognition>`)
//!    — pluggable at Rust link time via `Cognition::from_registry`.
//!    See `verb_handler::handle_chat_completions_via_generate`.
//! 2. **This module** — pluggable at wasmos-compose time.  The
//!    composed binary is a self-contained
//!    `text-generation-llm-adapter` + `<any llm-engine
//!    satisfier>` component; the same OpenAI HTTP surface
//!    routes through it via `wasmos_runtime` + wasmtime bindgen.
//!    Substituting a real satisfier for the current mock in the
//!    compose step produces the same route backed by real
//!    inference — no changes above the SPI.
//! 3. Future: a satisfier that itself imports `host:llama-runtime`
//!    (or equivalent), served by a native binding on the host
//!    side.  Same shape as this module — the satisfier just
//!    imports something the host wires up.
//!
//! # Scope
//!
//! v0.1 shipped the non-streaming (buffered) path.  v0.2 added
//! a `stream: true` SSE surface with the correct wire format
//! but frames flushed at once when the buffered generate()
//! returned.  v0.3 (this) routes `stream: true` through the
//! composed guest's new `stream-generation` resource — each
//! `stream-generation.next()` call yields one event from the
//! satisfier's pull cursor, and the SSE frame flushes as soon
//! as it lands.  True incremental streaming: tokens appear in
//! the client as they're produced instead of after the whole
//! response completes.

use std::sync::Arc;

use axum::{
    extract::State,
    http::StatusCode,
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::stream;
use text_generation_runner::host::{
    ChatEvent as GuestChatEvent, ChatMessage as GuestChatMessage, ChatRole as GuestChatRole,
    ChatStopReason as GuestChatStopReason, ComposedGuestHost, SamplingOptions,
};

use crate::schema::{
    ChatChoice, ChatCompletionRequest, ChatCompletionResponse, ChatCompletionStreamChunk,
    ChatMessage, ChatStreamChoice, ChatStreamDelta, ChatToolCall, ChatToolCallFunction, Usage,
};

/// Handler state.  Owns a shared [`ComposedGuestHost`] so
/// every request instantiates only a fresh Store — the
/// wasmtime Engine + compiled Component + resolved Linker are
/// shared.
#[derive(Clone)]
pub struct ComposedGuestChatState {
    /// The hosted composed guest.  Cheap to clone (internally
    /// `Arc<...>`).
    pub host: ComposedGuestHost,
    /// The display name this composed guest is advertised
    /// under on `GET /v1/models`.  The chat-completion handler
    /// itself doesn't gate on `req.model` — a satisfier is
    /// pluggable at compose time and the composed guest ignores
    /// the client's model choice — but callers still need a
    /// name to reference in `req.model` and to see when they
    /// enumerate `/v1/models`.  Defaults to "composed".
    pub model_id: String,
}

impl std::fmt::Debug for ComposedGuestChatState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposedGuestChatState")
            .field("model_id", &self.model_id)
            .finish_non_exhaustive()
    }
}

impl ComposedGuestChatState {
    /// Build a state wrapping `host` with the default model id
    /// "composed".
    pub fn new(host: ComposedGuestHost) -> Self {
        Self {
            host,
            model_id: "composed".into(),
        }
    }

    /// Override the composed guest's advertised model id.
    /// Chainable so a caller can build the state inline:
    ///
    /// ```ignore
    /// ComposedGuestChatState::new(host).with_model_id("llama-3.2-1b-instruct")
    /// ```
    pub fn with_model_id(mut self, id: impl Into<String>) -> Self {
        self.model_id = id.into();
        self
    }
}

/// Non-streaming `/v1/chat/completions` handler routed
/// through a wasmos-composed text-generation guest.
///
/// Semantics:
/// 1. Translate `messages[]` into a structured chat list for
///    the composed guest's
///    `tegmentum:ai-chat/text-generation-chat.generate-chat`
///    export — full multi-turn history is preserved (system +
///    prior user/assistant/tool turns + current user).
///    Downstream satisfiers that own a real chat template
///    (llama.cpp reading from GGUF, remote OpenAI, …) frame
///    the list as they see fit.
/// 2. Translate the OpenAI request's sampling knobs onto the
///    guest's `SamplingOptions`.
/// 3. Invoke `generate_chat()`; drain the returned event list
///    into a text response.
/// 4. Emit an OpenAI `ChatCompletionResponse` (buffered) or
///    an OpenAI-shaped SSE stream (when `stream: true`).
pub async fn handle_chat_completions_via_composed_guest(
    State(state): State<Arc<ComposedGuestChatState>>,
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

    // Validate roles + collect messages for the multi-turn
    // guest export.  Reject requests with no user message
    // (matches the earlier single-turn behavior).
    let mut guest_messages: Vec<GuestChatMessage> = Vec::with_capacity(req.messages.len());
    let mut saw_user = false;
    for msg in req.messages.iter() {
        let role = match msg.role.as_str() {
            "system" => GuestChatRole::System,
            "user" => GuestChatRole::User,
            "assistant" => GuestChatRole::Assistant,
            "tool" => GuestChatRole::Tool,
            other => {
                return openai_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("unknown role `{other}` in messages[]"),
                );
            }
        };
        let Some(content) = msg.content.as_deref() else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        if msg.role == "user" {
            saw_user = true;
        }
        guest_messages.push(GuestChatMessage {
            role,
            content: content.to_string(),
        });
    }
    if !saw_user {
        return openai_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "no user messages in request",
        );
    }

    let options = SamplingOptions {
        max_tokens: req.max_tokens,
        temperature: req.temperature,
        top_p: req.top_p,
        top_k: None,
        seed: req.seed,
        stop_sequences: req.stop.clone(),
    };

    if req.stream.unwrap_or(false) {
        // True incremental streaming: open the composed guest's
        // stream-generation resource and flush an SSE frame each
        // time it yields a token.  All frames go out as they're
        // produced instead of after the whole response is
        // buffered.
        let stream = match state
            .host
            .generate_chat_stream(&guest_messages, &options)
            .await
        {
            Ok(s) => s,
            Err(e) => {
                return openai_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "engine_error",
                    format!("composed guest generate-chat-stream failed: {e}"),
                );
            }
        };
        return sse_response_from_stream(request_id, created, req.model, stream);
    }

    let events = match state.host.generate_chat(&guest_messages, &options).await {
        Ok(events) => events,
        Err(e) => {
            return openai_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "engine_error",
                format!("composed guest generate-chat failed: {e}"),
            )
        }
    };

    // Buffered path: distill the event list into text + finish_reason.
    let mut token_pieces: Vec<String> = Vec::new();
    let mut tool_calls: Vec<ChatToolCall> = Vec::new();
    let mut finish_reason = "stop".to_string();
    let mut error_message: Option<String> = None;
    for ev in events {
        match ev {
            GuestChatEvent::Token(s) => token_pieces.push(s),
            GuestChatEvent::ToolCall(tc) => {
                tool_calls.push(guest_tool_call_to_openai(tc, tool_calls.len()));
                finish_reason = "tool_calls".into();
            }
            GuestChatEvent::Done(reason) => {
                // A ToolCall observed earlier pins finish_reason
                // to "tool_calls" (OpenAI convention).  Stop-token
                // terminations on tool-call-carrying responses
                // don't override that.
                if finish_reason != "tool_calls" {
                    finish_reason = stop_reason_to_openai(reason);
                }
            }
            GuestChatEvent::Error(msg) => {
                error_message = Some(msg);
                finish_reason = "error".into();
            }
        }
    }

    if let Some(msg) = error_message {
        return openai_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "engine_error",
            format!("composed guest reported error: {msg}"),
        );
    }

    let text: String = token_pieces.concat();
    let content = if text.is_empty() && !tool_calls.is_empty() {
        None
    } else {
        Some(text)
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
                tool_calls: if tool_calls.is_empty() {
                    None
                } else {
                    Some(tool_calls)
                },
            },
            finish_reason: Some(finish_reason),
        }],
        // Usage isn't threaded on the tegmentum:ai/text-generation
        // WIT surface today — same limitation as the earliest
        // slice of the verb_handler path.  Follow-on adds a
        // usage variant to the guest's Event enum.
        usage: Usage::default(),
    })
    .into_response()
}

/// Translate the guest's `chat-tool-call` shape into the
/// OpenAI-schema `tool_calls[]` entry that clients speak.
/// `index` is the position in the assistant's tool_calls
/// array — carried through for downstream deltas that
/// reference the same call.
fn guest_tool_call_to_openai(
    tc: text_generation_runner::host::ChatToolCall,
    index: usize,
) -> ChatToolCall {
    ChatToolCall {
        index: Some(index),
        id: Some(tc.id),
        ty: Some("function".into()),
        function: Some(ChatToolCallFunction {
            name: Some(tc.name),
            arguments: Some(tc.arguments_json),
        }),
    }
}

/// Build an OpenAI-shaped SSE response over the composed
/// guest's live event stream.  Wire format:
/// - `data: {role: "assistant", content: ""}\n\n` (opening)
/// - `data: {content: piece}\n\n` per token piece
/// - `data: {finish_reason: "stop"|"length"|...}\n\n` (terminal)
/// - `data: [DONE]\n\n`
///
/// Frames flush as the guest yields events (true incremental
/// streaming, not buffered-and-flushed-at-once).
fn sse_response_from_stream<S>(
    request_id: String,
    created: u64,
    model: String,
    events: S,
) -> Response
where
    S: futures_util::Stream<Item = anyhow::Result<GuestChatEvent>> + Send + 'static,
{
    use futures_util::StreamExt;

    let first_chunk = ChatCompletionStreamChunk {
        id: request_id.clone(),
        object: "chat.completion.chunk".into(),
        created,
        model: model.clone(),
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
    let first_event = Ok::<SseEvent, std::convert::Infallible>(
        SseEvent::default().data(serde_json::to_string(&first_chunk).unwrap_or_default()),
    );

    let request_id_body = request_id.clone();
    let model_body = model.clone();
    let terminal_reason = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let terminal_reason_body = terminal_reason.clone();

    let body_stream = events.filter_map(move |item| {
        let request_id = request_id_body.clone();
        let model = model_body.clone();
        let terminal_reason = terminal_reason_body.clone();
        async move {
            let ev = match item {
                Ok(ev) => ev,
                Err(e) => {
                    *terminal_reason.lock().unwrap() = Some("error".into());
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
                            finish_reason: None,
                        }],
                    };
                    return Some(Ok::<SseEvent, std::convert::Infallible>(
                        SseEvent::default().data(serde_json::to_string(&chunk).unwrap_or_default()),
                    ));
                }
            };
            match ev {
                GuestChatEvent::Token(piece) => {
                    let chunk = ChatCompletionStreamChunk {
                        id: request_id,
                        object: "chat.completion.chunk".into(),
                        created,
                        model,
                        choices: vec![ChatStreamChoice {
                            index: 0,
                            delta: ChatStreamDelta {
                                role: None,
                                content: Some(piece),
                                tool_calls: None,
                            },
                            finish_reason: None,
                        }],
                    };
                    Some(Ok(
                        SseEvent::default().data(serde_json::to_string(&chunk).unwrap_or_default()),
                    ))
                }
                GuestChatEvent::ToolCall(tc) => {
                    // Pin the terminal reason to "tool_calls" so
                    // the trailing chunk carries it — matches the
                    // OpenAI convention when an assistant turn
                    // ends via tool calls rather than a text stop.
                    *terminal_reason.lock().unwrap() = Some("tool_calls".into());
                    let openai_call = guest_tool_call_to_openai(tc, 0);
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
                                tool_calls: Some(vec![openai_call]),
                            },
                            finish_reason: None,
                        }],
                    };
                    Some(Ok(
                        SseEvent::default().data(serde_json::to_string(&chunk).unwrap_or_default()),
                    ))
                }
                GuestChatEvent::Done(reason) => {
                    let mut cur = terminal_reason.lock().unwrap();
                    // Preserve `tool_calls` if a ToolCall event
                    // already pinned it — the stop-token that
                    // terminates the generation loop shouldn't
                    // downgrade the reason clients see.
                    if cur.as_deref() != Some("tool_calls") {
                        *cur = Some(chat_stop_reason_to_openai(reason));
                    }
                    None
                }
                GuestChatEvent::Error(msg) => {
                    *terminal_reason.lock().unwrap() = Some("error".into());
                    let chunk = ChatCompletionStreamChunk {
                        id: request_id,
                        object: "chat.completion.chunk".into(),
                        created,
                        model,
                        choices: vec![ChatStreamChoice {
                            index: 0,
                            delta: ChatStreamDelta {
                                role: None,
                                content: Some(format!("[error: {msg}]")),
                                tool_calls: None,
                            },
                            finish_reason: None,
                        }],
                    };
                    Some(Ok(
                        SseEvent::default().data(serde_json::to_string(&chunk).unwrap_or_default()),
                    ))
                }
            }
        }
    });

    let terminal_reason_tail = terminal_reason.clone();
    let tail_request_id = request_id;
    let tail_model = model;
    let terminal_event_future = async move {
        let reason = terminal_reason_tail
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "stop".to_string());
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
        Ok::<SseEvent, std::convert::Infallible>(
            SseEvent::default().data(serde_json::to_string(&terminal_chunk).unwrap_or_default()),
        )
    };
    let done_event = Ok::<SseEvent, std::convert::Infallible>(SseEvent::default().data("[DONE]"));

    let combined = stream::once(async move { first_event })
        .chain(body_stream)
        .chain(stream::once(terminal_event_future))
        .chain(stream::iter(vec![done_event]));

    Sse::new(combined)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn stop_reason_to_openai(reason: GuestChatStopReason) -> String {
    chat_stop_reason_to_openai(reason)
}

fn chat_stop_reason_to_openai(reason: GuestChatStopReason) -> String {
    match reason {
        GuestChatStopReason::StopToken => "stop".into(),
        GuestChatStopReason::MaxTokens => "length".into(),
        GuestChatStopReason::Cancelled => "stop".into(),
        GuestChatStopReason::OutOfCache => "length".into(),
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
