//! `/v1/realtime` — OpenAI Realtime API surface (scaffold).
//!
//! # What's covered
//!
//! - `GET /v1/realtime?model=<name>` — WebSocket handshake.
//!   On success the server upgrades and sends the initial
//!   `session.created` event.
//! - Client → server events wired: `session.update`,
//!   `input_audio_buffer.append`, `input_audio_buffer.commit`,
//!   `conversation.item.create`, `response.create`,
//!   `response.cancel`.
//! - Server → client events emitted: `session.created`,
//!   `session.updated`, `conversation.item.created`,
//!   `conversation.item.input_audio_transcription.completed`,
//!   `response.created`, `response.text.delta`,
//!   `response.text.done`,
//!   `response.function_call_arguments.delta` (fragmented),
//!   `response.function_call_arguments.done`,
//!   `response.audio.delta`, `response.audio.done`,
//!   `response.audio_transcript.done`, `response.cancelled`,
//!   `response.done`, `error`.
//!
//! # What's stubbed
//!
//! - **Audio in**. `input_audio_buffer.append` +
//!   `input_audio_buffer.commit` transcribe via a registered
//!   [`crate::SpeechRecognizer`] (`ServerState::with_speech_recognizer`);
//!   the transcript is pushed as a user conversation item.
//!   Servers without a recognizer accept + discard silently
//!   so text-only clients still work.
//! - **Audio out**. When a [`crate::SpeechSynthesizer`] is
//!   registered and the session opts into audio modality
//!   (default per OpenAI Realtime), the driver synthesizes
//!   the final response text and emits `response.audio.delta`
//!   + `response.audio.done` + `response.audio_transcript.done`
//!   before `response.done`. Per-chunk streaming TTS is a
//!   follow-on — the wire shape is the same either way, so
//!   clients that iterate delta frames work unchanged.
//! - **Function calling over the socket**. `tools` on
//!   `session.update` are stored on the session state but
//!   dispatch is not wired.
//! - **Barge-in + server-side VAD**. `turn_detection` +
//!   [`crate::VadDetectorFactory`] wired: server VAD
//!   opt-in emits `input_audio_buffer.speech_started` /
//!   `.speech_stopped` / `.committed`, auto-commits through
//!   STT on speech end, auto-fires `response.create` (unless
//!   `create_response=false`), AND cancels any in-flight
//!   response on speech start (barge-in). Note: OpenAI's
//!   nuance knobs (`threshold`, `silence_duration_ms`) are
//!   parsed but not passed to the detector — detector-
//!   specific config lives outside the trait's scaffold shape.
//! - **Item ordering guarantees**. Each incoming
//!   `conversation.item` is appended to a Vec; a real
//!   implementation would enforce OpenAI's linked-list ordering
//!   (`previous_item_id`).
//!
//! # Threading
//!
//! Each WebSocket connection owns two async tasks: a **reader**
//! (drives client → server events) and a **writer** (flushes
//! server-frame strings out the socket, fed by an unbounded
//! mpsc channel). Splitting them lets the reader keep pulling
//! new frames — including `response.cancel` — WHILE a response
//! is streaming out.
//!
//! Each `response.create` spawns a third task (the response
//! driver) that:
//!   1. runs `Session::generate` on `spawn_blocking`, matching
//!      the `/v1/chat/completions` pattern
//!   2. forwards `GenerationEvent`s to the writer channel,
//!      re-framed as `response.text.delta`
//!   3. checks a shared `CancelHandle` (Arc<AtomicBool>) before
//!      each frame; on cancel emits `response.cancelled` +
//!      `response.done` and drops the mpsc receiver so
//!      subsequent generator sends fail-fast.
//!
//! `response.cancel` in the reader looks up the pending
//! response's handle and flips the flag. The blocking
//! generator task polls the SAME flag between `gen.next()`
//! pulls and fires [`cognition_llm::Generation::cancel`] on
//! transition — per §50 the engine then yields
//! `Finish(Cancelled)` on the next pull, and the driver breaks
//! out of its loop. Wasted decode is bounded to one step, not
//! the full `max_output_tokens`.

use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    response::Response,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use cognition_llm::{
    CancelSignal, EngineModel, GenerationError, GenerationEvent, GenerationOptions, Message, Role,
    Session, SessionOptions,
};

/// Shared cancel flag attached to each pending response. The
/// reader task flips it when the client sends
/// `response.cancel`; the response driver, the mid-decode
/// cancel path inside `Session::generate_cancellable`, and the
/// event-drain loop all observe the same underlying atomic.
///
/// A newtype over [`CancelSignal`] would add no capability —
/// use the SPI type directly so the realtime driver passes the
/// same handle through unchanged.
type CancelHandle = CancelSignal;

// ── Wire schema ─────────────────────────────────────────────

/// Query params on the WS handshake. OpenAI uses
/// `?model=gpt-4o-realtime-preview` — we mirror the field name.
#[derive(Debug, Clone, Deserialize)]
pub struct RealtimeQuery {
    #[serde(default)]
    pub model: Option<String>,
}

/// Session-level configuration mirroring OpenAI's shape. Fields
/// we haven't wired are still parsed + echoed on `session.updated`
/// so clients that pass them through don't see silent drops.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RealtimeSessionConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_audio_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_audio_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_detection: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_response_output_tokens: Option<Value>,
}

/// The `session` object echoed by the server on
/// `session.created` / `session.updated`.
#[derive(Debug, Clone, Serialize)]
pub struct RealtimeSessionObject {
    pub id: String,
    pub object: String,
    pub model: String,
    #[serde(flatten)]
    pub config: RealtimeSessionConfig,
}

/// A conversation item — a message or tool call/response.
/// Scaffold accepts arbitrary shape via `Value` for content
/// (OpenAI's schema is nested and evolving); the text-extraction
/// helper walks it defensively.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealtimeConversationItem {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, rename = "type")]
    pub ty: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
    #[serde(default)]
    pub status: Option<String>,
    /// Catches unknown top-level keys — OpenAI's Realtime
    /// schema hoists `name` / `arguments` / `call_id` /
    /// `output` to the item root for function-call and
    /// function-call-output items rather than nesting under
    /// `content`. `#[serde(flatten)]` on a JSON object round-
    /// trips them unchanged so the round-trip helpers can
    /// pluck them out without a schema-per-item-type
    /// enumeration.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

/// Untagged catch-all client-event envelope. OpenAI's Realtime
/// wire tags via `type`, so we route on that string and stash
/// the rest of the JSON for handlers to pluck fields from.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientEvent {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub event_id: Option<String>,
    /// Verbatim JSON body — handlers deserialize the fields
    /// they care about into typed structs.
    #[serde(flatten)]
    pub extra: Value,
}

// ── Route ───────────────────────────────────────────────────

pub fn router(state: Arc<crate::ServerState>) -> Router {
    Router::new()
        .route("/v1/realtime", get(handle_upgrade))
        .with_state(state)
}

async fn handle_upgrade(
    State(state): State<Arc<crate::ServerState>>,
    Query(query): Query<RealtimeQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let model_name = query.model.unwrap_or_default();
    ws.on_upgrade(move |socket| async move { run_session(socket, state, model_name).await })
}

// ── Session loop ────────────────────────────────────────────

struct SessionState {
    id: String,
    model_name: String,
    config: RealtimeSessionConfig,
    conversation: Vec<RealtimeConversationItem>,
    /// The response driver currently in flight, if any. Only
    /// one response runs at a time in the scaffold; a follow-on
    /// that supports overlapping responses would key this by
    /// `response_id`.
    pending: Option<PendingResponse>,
    /// Raw audio bytes accumulated from
    /// `input_audio_buffer.append` frames. Cleared on
    /// `input_audio_buffer.commit`. Encoded per the session's
    /// declared `input_audio_format` (pcm16 default). Empty
    /// unless a [`crate::SpeechRecognizer`] is registered —
    /// with no recognizer we skip decode entirely so the
    /// buffer doesn't grow unbounded.
    audio_buffer: Vec<u8>,
    /// Per-session VAD instance. Populated on session.update
    /// when turn_detection.type == "server_vad" AND
    /// state.vad_factory is registered. `None` otherwise —
    /// the driver skips VAD analysis entirely to avoid paying
    /// for a detector call on every frame.
    vad: Option<Box<dyn crate::VadDetector>>,
    /// Tracks whether VAD is currently in a "speaking"
    /// segment. Transitions here drive the wire events
    /// (speech_started / speech_stopped).
    vad_speaking: bool,
    /// Copy of `turn_detection.create_response` (default true)
    /// captured on session.update so the VAD auto-commit path
    /// can decide whether to fire response.create.
    vad_auto_response: bool,
}

struct PendingResponse {
    response_id: String,
    cancel: CancelHandle,
    /// Join handle for the driver task; kept so we can drop
    /// the reference cleanly on socket teardown.
    #[allow(dead_code)]
    join: tokio::task::JoinHandle<()>,
}

/// Message the response-driver task sends back to the reader
/// to mutate `SessionState`. The reader owns `sess`
/// single-threaded via the `tokio::select!` loop, so all
/// mutations funnel through this channel to avoid a Mutex on
/// the session state.
enum DriverMutation {
    /// Append an item to `sess.conversation`. Used by the
    /// driver to auto-persist function_call items it emitted
    /// during the response, so the next turn's
    /// [`build_messages`] sees the assistant's tool call
    /// without the client having to re-push it.
    AppendItem(RealtimeConversationItem),
    /// Fire a fresh response.create-equivalent NOW. Used by
    /// the server-VAD auto-response path after STT has
    /// finished + AppendItem has landed — the reader
    /// processes messages in order, so an AutoRespond that
    /// follows AppendItem is guaranteed to see the transcribed
    /// user turn in sess.conversation.
    AutoRespond,
}

async fn run_session(socket: WebSocket, state: Arc<crate::ServerState>, model_name: String) {
    let (mut sink, mut stream) = socket.split();

    // Writer task: owns the ws sink; everything else pushes
    // frames through the writer channel. This is what lets the
    // reader keep pulling events (including response.cancel)
    // while a response driver is streaming out.
    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(payload) = writer_rx.recv().await {
            if sink.send(WsMessage::Text(payload)).await.is_err() {
                break;
            }
        }
        // Ensure the sink closes cleanly when the channel
        // drops. Ignore errors — the socket may already be gone.
        let _ = sink.close().await;
    });

    // Driver → reader mutation channel. Every response driver
    // task gets a clone of `mutation_tx`; the reader owns
    // `mutation_rx` and drains it via tokio::select! alongside
    // the client stream.
    let (mutation_tx, mut mutation_rx) = mpsc::unbounded_channel::<DriverMutation>();

    let mut sess = SessionState {
        id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
        model_name: model_name.clone(),
        config: RealtimeSessionConfig::default(),
        conversation: Vec::new(),
        pending: None,
        audio_buffer: Vec::new(),
        vad: None,
        vad_speaking: false,
        vad_auto_response: true,
    };

    // Emit session.created immediately.
    let _ = writer_tx.send(session_object_event("session.created", &sess));

    // Reader loop — interleaves client-event reads with
    // driver-mutation reads. tokio::select! picks whichever
    // arrives first; both futures resolve to Option<T> so
    // we bail from the loop when either channel closes.
    loop {
        let text: String = tokio::select! {
            maybe_msg = stream.next() => match maybe_msg {
                Some(Ok(WsMessage::Text(t))) => t,
                Some(Ok(WsMessage::Close(_))) => break,
                Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) | Some(Ok(WsMessage::Binary(_))) => continue,
                Some(Err(_)) => break,
                None => break,
            },
            maybe_mut = mutation_rx.recv() => {
                // Apply the mutation to sess and loop back.
                // mutation_rx.recv() returns None only if
                // every DriverMutation sender was dropped —
                // in that case we still want to keep the
                // reader alive (a new response.create will
                // spawn a new sender), so continue rather
                // than break.
                match maybe_mut {
                    Some(DriverMutation::AppendItem(item)) => {
                        sess.conversation.push(item);
                        continue;
                    }
                    Some(DriverMutation::AutoRespond) => {
                        start_response(&mut sess, &state, &writer_tx, &mutation_tx);
                        continue;
                    }
                    None => continue,
                }
            }
        };
        let event: ClientEvent = match serde_json::from_str(&text) {
            Ok(e) => e,
            Err(e) => {
                let _ = writer_tx
                    .send(error_event("invalid_request_error", format!("bad JSON: {e}")));
                continue;
            }
        };

        match event.ty.as_str() {
            "session.update" => {
                if let Some(v) = event.extra.get("session") {
                    if let Ok(cfg) =
                        serde_json::from_value::<RealtimeSessionConfig>(v.clone())
                    {
                        sess.config = cfg;
                    }
                }
                // Reconfigure server-side VAD to reflect the
                // new turn_detection block. Mint a fresh
                // per-session detector if the factory is
                // registered AND turn_detection.type ==
                // "server_vad"; otherwise clear any prior
                // detector so a client that turns VAD off
                // mid-session stops paying for analyze() calls.
                // The detector receives a VadConfig with the
                // sample rate + all turn_detection knobs
                // parsed from the session so it can honor
                // caller-supplied hysteresis / windowing.
                let (
                    want_vad,
                    auto_response,
                    threshold,
                    prefix_padding_ms,
                    silence_duration_ms,
                ) = parse_turn_detection(&sess.config.turn_detection);
                sess.vad_auto_response = auto_response;
                sess.vad = if want_vad {
                    state.vad_factory.as_ref().map(|f| {
                        f.new_detector(&crate::VadConfig {
                            sample_rate_hz: sample_rate_hz_for(&sess.config.input_audio_format),
                            threshold,
                            prefix_padding_ms,
                            silence_duration_ms,
                        })
                    })
                } else {
                    None
                };
                sess.vad_speaking = false;
                let _ = writer_tx.send(session_object_event("session.updated", &sess));
            }
            "input_audio_buffer.append" => {
                // Skip decode entirely when neither STT nor
                // VAD is wired — otherwise a client that
                // streams a long dictation would grow
                // sess.audio_buffer unbounded to be dropped
                // silently at commit time.
                if state.speech_recognizer.is_none() && sess.vad.is_none() {
                    continue;
                }
                let Some(audio_b64) = event.extra.get("audio").and_then(|v| v.as_str()) else {
                    let _ = writer_tx.send(error_event(
                        "invalid_request_error",
                        "input_audio_buffer.append missing base64 `audio` field".into(),
                    ));
                    continue;
                };
                use base64::Engine as _;
                let bytes = match base64::engine::general_purpose::STANDARD.decode(audio_b64) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = writer_tx.send(error_event(
                            "invalid_request_error",
                            format!("input_audio_buffer.append: base64 decode failed: {e}"),
                        ));
                        continue;
                    }
                };
                // Only buffer when STT is wired — a VAD-only
                // deployment with no recognizer still emits
                // the start/stop wire events but can't
                // transcribe.
                if state.speech_recognizer.is_some() {
                    sess.audio_buffer.extend_from_slice(&bytes);
                }
                // Server-side VAD (§Realtime turn_detection):
                // feed the frame through the per-session
                // detector; drive speech_started / speech_stopped
                // wire events + auto-commit on end.
                if let Some(vad) = sess.vad.as_mut() {
                    // Sample rate + knobs already live on the
                    // detector's VadConfig (captured at
                    // session.update). Frame-level call stays
                    // hot-path-cheap: just (self, frame).
                    let decision = vad.analyze(&bytes);
                    match decision {
                        crate::VadDecision::SpeechStarted if !sess.vad_speaking => {
                            sess.vad_speaking = true;
                            let _ = writer_tx.send(json_event(
                                "input_audio_buffer.speech_started",
                                serde_json::json!({
                                    "audio_start_ms": 0,
                                    "item_id": format!("item_{}", uuid::Uuid::new_v4().simple()),
                                }),
                            ));
                            // Barge-in: user started talking
                            // while the assistant was still
                            // responding — cancel the pending
                            // response. Same wire shape as a
                            // manual response.cancel: fire the
                            // shared CancelSignal and emit
                            // response.cancelled ack. Driver
                            // task observes the flag between
                            // events and closes with
                            // response.done status=cancelled.
                            // sess.pending is cleared next
                            // response.create via the
                            // is_finished() reap guard.
                            if let Some(p) = sess.pending.as_ref() {
                                p.cancel.cancel();
                                let _ = writer_tx.send(json_event(
                                    "response.cancelled",
                                    serde_json::json!({ "response_id": p.response_id }),
                                ));
                            }
                        }
                        crate::VadDecision::SpeechEnded if sess.vad_speaking => {
                            sess.vad_speaking = false;
                            let _ = writer_tx.send(json_event(
                                "input_audio_buffer.speech_stopped",
                                serde_json::json!({ "audio_end_ms": 0 }),
                            ));
                            let _ = writer_tx.send(json_event(
                                "input_audio_buffer.committed",
                                serde_json::json!({}),
                            ));
                            // Auto-commit through the same
                            // path manual commit uses; the
                            // helper sends AppendItem then (if
                            // opted in) AutoRespond via the
                            // mutation channel. FIFO ordering
                            // guarantees the auto-response
                            // sees the transcribed user turn
                            // in sess.conversation.
                            let auto_respond = sess.vad_auto_response;
                            audio_buffer_commit(
                                &mut sess,
                                &state,
                                &writer_tx,
                                &mutation_tx,
                                auto_respond,
                            );
                        }
                        _ => {}
                    }
                }
            }
            "input_audio_buffer.commit" => {
                audio_buffer_commit(
                    &mut sess,
                    &state,
                    &writer_tx,
                    &mutation_tx,
                    /* auto_respond_after_success */ false,
                );
            }
            "conversation.item.create" => {
                if let Some(v) = event.extra.get("item") {
                    if let Ok(mut item) =
                        serde_json::from_value::<RealtimeConversationItem>(v.clone())
                    {
                        if item.id.is_none() {
                            item.id = Some(format!("item_{}", uuid::Uuid::new_v4().simple()));
                        }
                        let echo = item.clone();
                        sess.conversation.push(item);
                        let _ = writer_tx.send(conversation_item_created_event(&echo));
                    }
                }
            }
            "response.create" => {
                start_response(&mut sess, &state, &writer_tx, &mutation_tx);
            }
            "response.cancel" => {
                if let Some(p) = sess.pending.as_ref() {
                    // Fire the cancel flag; the driver will
                    // observe it before its next writer_tx.send,
                    // emit response.cancelled + response.done,
                    // and exit. We do NOT clear sess.pending
                    // here — the driver clears it via a
                    // completion signal (see below).
                    p.cancel.cancel();
                    let _ = writer_tx.send(json_event(
                        "response.cancelled",
                        serde_json::json!({ "response_id": p.response_id }),
                    ));
                } else {
                    let _ = writer_tx.send(error_event(
                        "invalid_request_error",
                        "no response in progress to cancel".into(),
                    ));
                }
            }
            other => {
                let _ = writer_tx.send(error_event(
                    "invalid_request_error",
                    format!("unhandled event type {other:?}"),
                ));
            }
        }
    }

    // Reader loop exited — cancel any pending response, drop
    // the writer + mutation channels so the writer task closes
    // the socket.
    if let Some(p) = sess.pending.take() {
        p.cancel.cancel();
    }
    drop(writer_tx);
    drop(mutation_tx);
    let _ = writer.await;
}

// ── Response driver ─────────────────────────────────────────

/// Compose a text prompt, spawn the response driver task, and
/// return its join handle + the placeholder assistant item the
/// caller should push into the conversation optimistically.
///
/// Fails synchronously ONLY on setup errors that don't merit a
/// generation task (model not registered, template render
/// failure). Everything past prompt build runs on the driver
/// task and reports errors via the writer channel.
fn spawn_response_driver(
    state: &Arc<crate::ServerState>,
    sess: &SessionState,
    response_id: String,
    cancel: CancelHandle,
    writer_tx: mpsc::UnboundedSender<String>,
    mutation_tx: mpsc::UnboundedSender<DriverMutation>,
) -> Result<(tokio::task::JoinHandle<()>, RealtimeConversationItem), String> {
    let slot = state
        .model_slot(&sess.model_name)
        .ok_or_else(|| format!("model {:?} is not registered", sess.model_name))?;
    let messages = build_messages(sess);
    let prompt = slot
        .template()
        .render(&messages, true)
        .map_err(|e| format!("template render failed: {e}"))?;
    let opts = GenerationOptions {
        temperature: sess.config.temperature,
        ..GenerationOptions::default()
    };
    let model_arc = slot.model_arc();
    let item_id = format!("item_{}", uuid::Uuid::new_v4().simple());
    let placeholder = RealtimeConversationItem {
        id: Some(item_id.clone()),
        ty: Some("message".into()),
        role: Some("assistant".into()),
        content: Some(serde_json::json!([{"type": "text", "text": ""}])),
        status: Some("in_progress".into()),
        extra: Default::default(),
    };

    // TTS wiring: capture the synthesizer + voice/format at
    // spawn time so the driver task can synthesize the final
    // text without borrowing back into ServerState. Opt-in
    // policy: only run TTS when a synthesizer is registered
    // AND either the session's modalities list includes
    // "audio" or the caller didn't restrict modalities at all
    // (matches OpenAI Realtime default of ["text", "audio"]).
    let tts_config = state.speech_synthesizer.as_ref().and_then(|synth| {
        let wants_audio = match &sess.config.modalities {
            Some(m) => m.iter().any(|s| s == "audio"),
            None => true,
        };
        if !wants_audio {
            return None;
        }
        Some(TtsConfig {
            synthesizer: Arc::clone(synth),
            voice: sess
                .config
                .voice
                .clone()
                .unwrap_or_else(|| "alloy".into()),
            response_format: sess
                .config
                .output_audio_format
                .clone()
                .unwrap_or_else(|| "mp3".into()),
        })
    });

    let join = tokio::spawn(run_response_driver(
        model_arc,
        prompt,
        opts,
        response_id,
        item_id,
        cancel,
        writer_tx,
        mutation_tx,
        tts_config,
    ));
    Ok((join, placeholder))
}

/// Snapshot of the TTS registration + session-level voice /
/// format captured at response-spawn time.
struct TtsConfig {
    synthesizer: Arc<dyn crate::SpeechSynthesizer>,
    voice: String,
    response_format: String,
}

async fn run_response_driver(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    response_id: String,
    item_id: String,
    cancel: CancelHandle,
    writer_tx: mpsc::UnboundedSender<String>,
    mutation_tx: mpsc::UnboundedSender<DriverMutation>,
    tts: Option<TtsConfig>,
) {
    // response.created
    let _ = writer_tx.send(json_event(
        "response.created",
        serde_json::json!({
            "response": {
                "id": response_id,
                "object": "realtime.response",
                "status": "in_progress",
            }
        }),
    ));

    let (tx, mut rx) = mpsc::unbounded_channel::<Result<GenerationEvent, GenerationError>>();
    let gen_cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        run_generation_streaming(model, prompt, opts, gen_cancel, tx)
    });

    let mut collected = String::new();
    let mut tool_calls: Vec<RealtimeFunctionCall> = Vec::new();
    // Per-driver state for streaming tool-call fragments:
    // maps (index, call_id) → assigned item_id + accumulated
    // arguments + name so we can emit .delta directly and
    // materialize .done + auto-persist on is_last.
    let mut pending_tool_deltas: std::collections::HashMap<
        (u32, String),
        StreamingToolCallState,
    > = std::collections::HashMap::new();
    let mut cancelled = false;
    while let Some(item) = rx.recv().await {
        if cancel.is_cancelled() {
            cancelled = true;
            // Drop the receiver so any remaining events (the
            // terminal Finish(Cancelled) from the generator's
            // own cancel() path, or a stale event that was
            // already in flight when cancel fired) don't
            // pile up. The generator task itself observes the
            // shared cancel flag and calls Generation::cancel()
            // between events — real backends short-circuit
            // their decode loop on that signal per §50, so
            // wasted work is at most one step's worth.
            drop(rx);
            break;
        }
        match item {
            Ok(GenerationEvent::Text(t)) => {
                collected.push_str(&t.text);
                let _ = writer_tx.send(json_event(
                    "response.text.delta",
                    serde_json::json!({
                        "response_id": response_id,
                        "item_id": item_id,
                        "output_index": 0,
                        "content_index": 0,
                        "delta": t.text,
                    }),
                ));
            }
            Ok(GenerationEvent::Token(t)) => {
                if let Ok(s) = std::str::from_utf8(&t.piece) {
                    collected.push_str(s);
                    let _ = writer_tx.send(json_event(
                        "response.text.delta",
                        serde_json::json!({
                            "response_id": response_id,
                            "item_id": item_id,
                            "output_index": 0,
                            "content_index": 0,
                            "delta": s,
                        }),
                    ));
                }
            }
            Ok(GenerationEvent::Finish(_)) => break,
            Ok(GenerationEvent::Usage(_)) => {}
            Ok(GenerationEvent::ToolCall(tc)) => {
                // Each tool call gets its OWN output item
                // (OpenAI Realtime shape: one output_item per
                // function call, indexed after any text
                // message item). GenerationEvent::ToolCall
                // carries the fully-formed call from the
                // engine, so wire-fragment the arguments
                // string into .delta frames of up to
                // ARG_DELTA_CHUNK bytes each followed by a
                // .done — matches OpenAI's shape where
                // clients accumulate deltas and JSON-parse
                // the completed string. Clients that only
                // listen for .done still see the same total.
                let call_item_id = format!("item_{}", uuid::Uuid::new_v4().simple());
                // output_index: 0 is the text-message item;
                // tool calls start at 1 + prior tool count.
                let output_index = 1 + tool_calls.len();
                let arguments_str = tool_call_arguments_string(&tc);
                for chunk in arguments_delta_chunks(&arguments_str) {
                    let _ = writer_tx.send(json_event(
                        "response.function_call_arguments.delta",
                        serde_json::json!({
                            "response_id": response_id,
                            "item_id": call_item_id,
                            "output_index": output_index,
                            "call_id": tc.id,
                            "delta": chunk,
                        }),
                    ));
                }
                let _ = writer_tx.send(json_event(
                    "response.function_call_arguments.done",
                    serde_json::json!({
                        "response_id": response_id,
                        "item_id": call_item_id,
                        "output_index": output_index,
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": arguments_str,
                    }),
                ));
                // Auto-persist: push the function_call item
                // into sess.conversation via the mutation
                // channel so build_messages sees it on the
                // next response.create without the client
                // having to re-push it. Uses `extra` for the
                // root-level name/call_id/arguments fields,
                // matching what build_messages'
                // item_top_level_string extracts.
                let mut extra: serde_json::Map<String, Value> = serde_json::Map::new();
                extra.insert("name".into(), Value::String(tc.name.clone()));
                extra.insert("call_id".into(), Value::String(tc.id.clone()));
                extra.insert("arguments".into(), Value::String(arguments_str.clone()));
                let auto_item = RealtimeConversationItem {
                    id: Some(call_item_id.clone()),
                    ty: Some("function_call".into()),
                    role: None,
                    content: None,
                    status: Some("completed".into()),
                    extra,
                };
                let _ = mutation_tx.send(DriverMutation::AppendItem(auto_item));
                tool_calls.push(RealtimeFunctionCall {
                    item_id: call_item_id,
                    call_id: tc.id,
                    name: tc.name,
                    arguments: arguments_str,
                });
            }
            Ok(GenerationEvent::ToolCallDelta(d)) => {
                // Streaming tool-call fragment — emit
                // response.function_call_arguments.delta
                // immediately (real engine-level fragmentation,
                // not the wire-only chunking the ToolCall
                // branch does). On is_last, emit .done +
                // auto-persist just like the ToolCall branch.
                let key = (d.index, d.id.clone());
                // Compute the output_index a NEW call would
                // get before we borrow the map (or_insert_with
                // holds a mutable borrow for the closure's
                // scope; the count needs to be captured up
                // front).
                let next_output_index = 1 + tool_calls.len() + pending_tool_deltas.len();
                let entry = pending_tool_deltas.entry(key.clone()).or_insert_with(|| {
                    // First fragment for this call — mint the
                    // item_id and record the output_index at
                    // start-of-call time so parallel calls
                    // that interleave don't collide on index.
                    StreamingToolCallState {
                        item_id: format!("item_{}", uuid::Uuid::new_v4().simple()),
                        output_index: next_output_index,
                        name: String::new(),
                        arguments: String::new(),
                    }
                });
                if let Some(n) = &d.name {
                    entry.name = n.clone();
                }
                // Best-effort UTF-8 for the wire; non-texty
                // arg streams shouldn't fragment in practice.
                let delta_str = std::str::from_utf8(&d.arguments_delta)
                    .map(String::from)
                    .unwrap_or_default();
                entry.arguments.push_str(&delta_str);
                let _ = writer_tx.send(json_event(
                    "response.function_call_arguments.delta",
                    serde_json::json!({
                        "response_id": response_id,
                        "item_id": entry.item_id,
                        "output_index": entry.output_index,
                        "call_id": d.id,
                        "delta": delta_str,
                    }),
                ));
                if d.is_last {
                    let s = pending_tool_deltas.remove(&key).expect("just inserted");
                    let _ = writer_tx.send(json_event(
                        "response.function_call_arguments.done",
                        serde_json::json!({
                            "response_id": response_id,
                            "item_id": s.item_id,
                            "output_index": s.output_index,
                            "call_id": d.id,
                            "name": s.name,
                            "arguments": s.arguments,
                        }),
                    ));
                    let mut extra: serde_json::Map<String, Value> = serde_json::Map::new();
                    extra.insert("name".into(), Value::String(s.name.clone()));
                    extra.insert("call_id".into(), Value::String(d.id.clone()));
                    extra.insert("arguments".into(), Value::String(s.arguments.clone()));
                    let auto_item = RealtimeConversationItem {
                        id: Some(s.item_id.clone()),
                        ty: Some("function_call".into()),
                        role: None,
                        content: None,
                        status: Some("completed".into()),
                        extra,
                    };
                    let _ = mutation_tx.send(DriverMutation::AppendItem(auto_item));
                    tool_calls.push(RealtimeFunctionCall {
                        item_id: s.item_id,
                        call_id: d.id,
                        name: s.name,
                        arguments: s.arguments,
                    });
                }
            }
            Err(e) => {
                let _ = writer_tx.send(error_event("engine_error", e.to_string()));
                break;
            }
        }
    }

    // `cancelled` may still flip after this line — the TTS
    // block below observes a late barge-in and sets it before
    // we compute `status` for response.done.
    if !cancelled {
        // response.text.done only emits on successful
        // completion — a cancelled response omits it so
        // clients can distinguish partial vs whole.
        let _ = writer_tx.send(json_event(
            "response.text.done",
            serde_json::json!({
                "response_id": response_id,
                "item_id": item_id,
                "output_index": 0,
                "content_index": 0,
                "text": collected,
            }),
        ));
    }
    // TTS pass — progressive. When a synthesizer is
    // registered AND the session opted into audio modality,
    // we call synthesize_streaming and emit ONE
    // response.audio.delta per chunk as it becomes
    // available. Backends with natural segment boundaries
    // (Piper per-sentence) produce multiple chunks; single-
    // shot backends inherit the trait default and produce
    // one chunk with the whole utterance — same wire shape
    // either way.
    //
    // Barge-in cancels the streaming synth at the next
    // segment boundary AND stops the drain loop so no more
    // deltas fire after cancel.
    if !cancelled {
        if let Some(tts_cfg) = tts {
            if !collected.is_empty() {
                let text_for_tts = collected.clone();
                let voice = tts_cfg.voice.clone();
                let response_format = tts_cfg.response_format.clone();
                let synth = tts_cfg.synthesizer.clone();
                let synth_cancel = cancel.clone();

                // Chunk channel: the blocking synth task
                // sends each SynthesizedAudio through here;
                // the async drain loop below picks them up
                // and framestats them. Unbounded because
                // sentence-sized chunks are small and the
                // drain runs concurrently.
                let (chunk_tx, mut chunk_rx) =
                    mpsc::unbounded_channel::<crate::SynthesizedAudio>();
                let join = tokio::task::spawn_blocking(move || {
                    synth.synthesize_streaming(
                        &text_for_tts,
                        &crate::SpeechOptions {
                            model: "realtime-tts".into(),
                            voice,
                            response_format,
                            speed: 1.0,
                        },
                        &synth_cancel,
                        &mut |chunk| {
                            chunk_tx
                                .send(chunk)
                                .map_err(|_| "realtime driver dropped chunk receiver".into())
                        },
                    )
                });

                // Drain chunks + emit response.audio.delta
                // per chunk. Cancel is checked periodically
                // via a select!-with-sleep so a barge-in
                // wakes the drain loop even when the
                // blocking task is stuck (e.g. a backend
                // whose synth doesn't observe CancelSignal).
                // Wasted-work window: at most CANCEL_POLL_MS
                // between the barge-in and the drain loop
                // noticing.
                const CANCEL_POLL: std::time::Duration =
                    std::time::Duration::from_millis(50);
                let mut saw_any_chunk = false;
                loop {
                    tokio::select! {
                        maybe_chunk = chunk_rx.recv() => match maybe_chunk {
                            Some(chunk) => {
                                // Re-check cancel BEFORE emitting.
                                // A chunk that raced in concurrently
                                // with a barge-in must not surface
                                // as an audio.delta — the reader
                                // has already fired
                                // response.cancelled and the
                                // client's turn is over.
                                if cancel.is_cancelled() {
                                    cancelled = true;
                                    break;
                                }
                                saw_any_chunk = true;
                                use base64::Engine as _;
                                let b64 = base64::engine::general_purpose::STANDARD
                                    .encode(&chunk.bytes);
                                let _ = writer_tx.send(json_event(
                                    "response.audio.delta",
                                    serde_json::json!({
                                        "response_id": response_id,
                                        "item_id": item_id,
                                        "output_index": 0,
                                        "content_index": 0,
                                        "delta": b64,
                                    }),
                                ));
                            }
                            None => break, // sender dropped → synth done
                        },
                        _ = tokio::time::sleep(CANCEL_POLL) => {}
                    }
                    if cancel.is_cancelled() {
                        cancelled = true;
                        break;
                    }
                }
                // Drop the receiver explicitly so the sender
                // (still held inside the blocking closure)
                // notices the receiver's gone if cancel
                // fired mid-stream and stops trying to
                // enqueue.
                drop(chunk_rx);

                // Await the blocking task's outcome even if
                // we broke out of the drain loop on cancel —
                // otherwise it silently completes in the
                // background and its error (if any) is
                // swallowed. Small wait is fine because the
                // blocking task's next callback call fails
                // (receiver gone) and it exits within one
                // segment.
                let synth_result = join.await;

                // Emit trailing frames — audio.done +
                // audio_transcript.done — only on success
                // (not on cancel, not on error). Matches the
                // pre-streaming shape.
                if !cancelled && saw_any_chunk {
                    match &synth_result {
                        Ok(Ok(())) => {
                            let _ = writer_tx.send(json_event(
                                "response.audio.done",
                                serde_json::json!({
                                    "response_id": response_id,
                                    "item_id": item_id,
                                    "output_index": 0,
                                    "content_index": 0,
                                }),
                            ));
                            let _ = writer_tx.send(json_event(
                                "response.audio_transcript.done",
                                serde_json::json!({
                                    "response_id": response_id,
                                    "item_id": item_id,
                                    "output_index": 0,
                                    "content_index": 0,
                                    "transcript": collected,
                                }),
                            ));
                        }
                        Ok(Err(msg)) => {
                            let _ = writer_tx.send(error_event(
                                "synthesize_error",
                                format!("TTS backend failed: {msg}"),
                            ));
                        }
                        Err(join_err) => {
                            let _ = writer_tx.send(error_event(
                                "engine_error",
                                format!("TTS task join failure: {join_err}"),
                            ));
                        }
                    }
                } else if !cancelled && !saw_any_chunk {
                    // Zero-chunk outcome that ISN'T a
                    // cancellation: either the synthesizer
                    // never yielded (empty text upstream is
                    // guarded, but be defensive) or it
                    // errored before the first callback.
                    // Surface backend errors so the client
                    // sees the diagnosis.
                    //
                    // Cancellation-cased zero-chunk is
                    // silent: the drain loop broke on
                    // cancel before the sender was ever
                    // able to enqueue, and the client
                    // already got a response.cancelled from
                    // the reader when barge-in fired.
                    if let Ok(Err(msg)) = &synth_result {
                        let _ = writer_tx.send(error_event(
                            "synthesize_error",
                            format!("TTS backend failed: {msg}"),
                        ));
                    } else if let Err(join_err) = &synth_result {
                        let _ = writer_tx.send(error_event(
                            "engine_error",
                            format!("TTS task join failure: {join_err}"),
                        ));
                    }
                }
            }
        }
    }

    // Compute the final status AFTER the TTS block — the TTS
    // block may set `cancelled` on a late barge-in even when
    // the text pass already completed.
    let status = if cancelled { "cancelled" } else { "completed" };

    // Build the output array for response.done — a text
    // message item at index 0, then one function_call item
    // per collected tool call.
    let mut output = vec![serde_json::json!({
        "id": item_id,
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": collected}],
    })];
    for call in &tool_calls {
        output.push(serde_json::json!({
            "id": call.item_id,
            "type": "function_call",
            "call_id": call.call_id,
            "name": call.name,
            "arguments": call.arguments,
            "status": "completed",
        }));
    }
    let _ = writer_tx.send(json_event(
        "response.done",
        serde_json::json!({
            "response": {
                "id": response_id,
                "object": "realtime.response",
                "status": status,
                "output": output,
            }
        }),
    ));
}

/// Max bytes per `.arguments.delta` chunk. Kept small enough
/// that streaming feels progressive on a slow socket, large
/// enough that short tool calls emit one or two frames rather
/// than dozens. Not a wire-guaranteed size — clients that
/// accumulate deltas end up with the same total either way.
const ARG_DELTA_CHUNK: usize = 32;

/// Split `s` into chunks of at most [`ARG_DELTA_CHUNK`] bytes
/// each, respecting UTF-8 char boundaries. Empty input yields
/// an empty iterator (no chunks — the caller's `.done` frame
/// still carries the full string).
fn arguments_delta_chunks(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        let mut end = (start + ARG_DELTA_CHUNK).min(bytes.len());
        // Walk `end` down to the next char boundary. A byte at
        // position `end` is a char boundary iff `end == len` OR
        // the byte's top two bits are NOT 10 (continuation
        // pattern). Naive UTF-8; safe for anything
        // std::str::from_utf8 accepts.
        while end > start && end < bytes.len() && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
            end -= 1;
        }
        // Belt + suspenders: for a codepoint wider than
        // ARG_DELTA_CHUNK the loop above walks `end` all the
        // way back to `start`, which would emit an empty slice
        // and infinite-loop. Fall through to a single wider
        // chunk containing the full codepoint. `s` came from
        // tool_call_arguments_string which produces ASCII or
        // valid UTF-8, so char_indices always terminates.
        if end == start {
            end = s[start..]
                .char_indices()
                .nth(1)
                .map(|(i, _)| start + i)
                .unwrap_or(bytes.len());
        }
        out.push(&s[start..end]);
        start = end;
    }
    out
}

#[cfg(test)]
mod arg_delta_chunks_tests {
    use super::*;
    #[test]
    fn empty_yields_no_chunks() {
        assert!(arguments_delta_chunks("").is_empty());
    }
    #[test]
    fn short_fits_in_one_chunk() {
        assert_eq!(arguments_delta_chunks(r#"{"a":1}"#), vec![r#"{"a":1}"#]);
    }
    #[test]
    fn long_splits_into_multiple_chunks_summing_to_original() {
        let long: String = (0..100).map(|i| format!("k{i}:v{i},")).collect();
        let chunks = arguments_delta_chunks(&long);
        assert!(chunks.len() > 1, "should split into multiple chunks");
        assert_eq!(chunks.concat(), long, "concat must reproduce input");
        for c in &chunks {
            assert!(c.len() <= ARG_DELTA_CHUNK);
        }
    }
    #[test]
    fn multibyte_utf8_never_splits_mid_codepoint() {
        // Each 🎉 = 4 bytes; pack enough that boundaries land
        // inside the codepoint under naive slicing.
        let s = "🎉".repeat(20);
        let chunks = arguments_delta_chunks(&s);
        // All chunks must be valid UTF-8 (implicit — chunks are
        // &str, but ensure the loop didn't panic on split_at).
        assert_eq!(chunks.concat(), s);
    }
}

/// Per-driver state for an in-flight streaming tool call. A
/// call materializes on its first `ToolCallDelta` (fresh
/// item_id + fixed output_index) and lives here until `is_last`
/// drops it into `tool_calls` for inclusion in `response.done`.
struct StreamingToolCallState {
    item_id: String,
    output_index: usize,
    name: String,
    arguments: String,
}

/// Realized tool call collected from a `GenerationEvent::ToolCall`
/// during the response driver's stream. Kept local — the wire
/// event shapes are inlined via serde_json::json! at emission
/// so we don't need a serializable struct.
struct RealtimeFunctionCall {
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
}

/// Convert a `ToolCallEvent`'s raw argument bytes into the
/// OpenAI-shaped JSON-encoded string. Best-effort UTF-8 for
/// texty media types; opaque marker for binary media types so
/// clients don't attempt to JSON-parse random bytes. Mirrors
/// the chat-completions helper in `lib.rs` — kept separate to
/// avoid a public-API export just for this internal shape.
fn tool_call_arguments_string(tc: &cognition_llm::ToolCallEvent) -> String {
    if tc.arguments.is_empty() {
        return String::new();
    }
    let is_texty = tc.arguments_media_type == "application/json"
        || tc.arguments_media_type.starts_with("text/");
    if is_texty {
        return match std::str::from_utf8(&tc.arguments) {
            Ok(s) => s.to_string(),
            Err(_) => format!("<invalid utf8: {} bytes>", tc.arguments.len()),
        };
    }
    format!(
        "<opaque {} bytes; media_type={:?}>",
        tc.arguments.len(),
        tc.arguments_media_type
    )
}

/// Parses `session.turn_detection`. Returns
/// `(want_server_vad, create_response, threshold,
///   prefix_padding_ms, silence_duration_ms)`. Callers combine
/// with the sample rate from `input_audio_format` to build a
/// [`crate::VadConfig`] for the factory.
fn parse_turn_detection(
    td: &Option<Value>,
) -> (bool, bool, Option<f32>, Option<u32>, Option<u32>) {
    let Some(td) = td else {
        return (false, true, None, None, None);
    };
    let is_server_vad = td
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| s == "server_vad")
        .unwrap_or(false);
    let create_response = td
        .get("create_response")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let threshold = td.get("threshold").and_then(|v| v.as_f64()).map(|v| v as f32);
    let prefix_padding_ms = td
        .get("prefix_padding_ms")
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    let silence_duration_ms = td
        .get("silence_duration_ms")
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    (
        is_server_vad,
        create_response,
        threshold,
        prefix_padding_ms,
        silence_duration_ms,
    )
}

/// PCM sample rate implied by a session's `input_audio_format`.
/// Passed to `VadDetector::analyze` so detectors that need
/// frame duration in ms can derive it. OpenAI Realtime's
/// pcm16 default is 24kHz mono; g711 codecs are 8kHz.
fn sample_rate_hz_for(format: &Option<String>) -> u32 {
    match format.as_deref() {
        Some("pcm16") | None => 24_000,
        Some("g711_ulaw") | Some("g711_alaw") => 8_000,
        _ => 24_000,
    }
}

/// Manual + VAD-triggered commit path. Drains sess.audio_buffer
/// through the registered SpeechRecognizer + pushes the user
/// item via the mutation channel + emits transcription events.
/// Silent success when no recognizer is registered (matches the
/// scaffold behavior — text-only clients that stream stray
/// audio still work). Empty-buffer commit surfaces as an
/// invalid_request_error frame.
///
/// When `auto_respond_after_success == true`, the STT closure
/// sends an [`DriverMutation::AutoRespond`] mutation
/// immediately after the [`DriverMutation::AppendItem`]. The
/// reader processes mutations in FIFO order, so the auto-
/// response is guaranteed to see the transcribed user turn in
/// `sess.conversation` — races the earlier VAD scaffold had
/// with a synchronous start_response call are eliminated.
fn audio_buffer_commit(
    sess: &mut SessionState,
    state: &Arc<crate::ServerState>,
    writer_tx: &mpsc::UnboundedSender<String>,
    mutation_tx: &mpsc::UnboundedSender<DriverMutation>,
    auto_respond_after_success: bool,
) {
    let Some(recognizer) = state.speech_recognizer.clone() else {
        sess.audio_buffer.clear();
        return;
    };
    if sess.audio_buffer.is_empty() {
        let _ = writer_tx.send(error_event(
            "invalid_request_error",
            "input_audio_buffer.commit called with empty buffer".into(),
        ));
        return;
    }
    let audio: Vec<u8> = std::mem::take(&mut sess.audio_buffer);
    let format = sess
        .config
        .input_audio_format
        .clone()
        .unwrap_or_else(|| "pcm16".into());
    let opts = crate::TranscriptionOptions {
        model: "realtime-transcribe".into(),
        filename: "input_audio_buffer".into(),
        content_type: format,
        language: None,
        prompt: None,
        response_format: None,
        temperature: None,
        translate: false,
    };
    let writer_clone = writer_tx.clone();
    let mutation_clone = mutation_tx.clone();
    tokio::task::spawn_blocking(move || match recognizer.transcribe(&audio, &opts) {
        Ok(resp) => {
            let user_item_id = format!("item_{}", uuid::Uuid::new_v4().simple());
            let item = RealtimeConversationItem {
                id: Some(user_item_id.clone()),
                ty: Some("message".into()),
                role: Some("user".into()),
                content: Some(serde_json::json!([
                    {"type": "input_text", "text": resp.text}
                ])),
                status: Some("completed".into()),
                extra: Default::default(),
            };
            let echo = item.clone();
            let _ = mutation_clone.send(DriverMutation::AppendItem(item));
            if auto_respond_after_success {
                let _ = mutation_clone.send(DriverMutation::AutoRespond);
            }
            let _ = writer_clone.send(conversation_item_created_event(&echo));
            let _ = writer_clone.send(json_event(
                "conversation.item.input_audio_transcription.completed",
                serde_json::json!({
                    "item_id": user_item_id,
                    "content_index": 0,
                    "transcript": resp.text,
                }),
            ));
        }
        Err(msg) => {
            let _ = writer_clone.send(error_event(
                "transcribe_error",
                format!("STT backend failed: {msg}"),
            ));
        }
    });
}

/// Fires a fresh response.create-equivalent — reaping any
/// completed prior driver, spawning a new driver task,
/// appending the placeholder assistant item. Surfaces the
/// "already in progress" guard as an error frame like the
/// manual path.
fn start_response(
    sess: &mut SessionState,
    state: &Arc<crate::ServerState>,
    writer_tx: &mpsc::UnboundedSender<String>,
    mutation_tx: &mpsc::UnboundedSender<DriverMutation>,
) {
    if let Some(p) = sess.pending.as_ref() {
        if p.join.is_finished() {
            sess.pending = None;
        }
    }
    if sess.pending.is_some() {
        let _ = writer_tx.send(error_event(
            "invalid_request_error",
            "a response is already in progress on this session".into(),
        ));
        return;
    }
    let response_id = format!("resp_{}", uuid::Uuid::new_v4().simple());
    let cancel: CancelHandle = CancelSignal::new();
    match spawn_response_driver(
        state,
        sess,
        response_id.clone(),
        cancel.clone(),
        writer_tx.clone(),
        mutation_tx.clone(),
    ) {
        Ok((join, assistant_item)) => {
            sess.conversation.push(assistant_item);
            sess.pending = Some(PendingResponse {
                response_id,
                cancel,
                join,
            });
        }
        Err(msg) => {
            let _ = writer_tx.send(error_event("invalid_request_error", msg));
        }
    }
}

fn build_messages(sess: &SessionState) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::new();
    if let Some(inst) = sess.config.instructions.as_deref().filter(|s| !s.is_empty()) {
        out.push(Message::text(Role::System, inst.to_string()));
    }
    for item in &sess.conversation {
        // Function-call round-trip (tools over ws): items with
        // type=function_call / function_call_output are keyed
        // by `type`, not by `role`, in OpenAI's Realtime shape.
        // Handle those before the role dispatch so a client
        // that omits the (redundant) role field still gets the
        // right prompt shape.
        match item.ty.as_deref() {
            Some("function_call") => {
                // Assistant-side tool invocation. Emit as an
                // Assistant turn whose text captures the call
                // shape — enough for a plain chat template to
                // reproduce the "the assistant asked for X"
                // context on the next turn. Real chat
                // templates that natively encode tool calls
                // (e.g. Llama 3 tool-use grammar) can override
                // this path once the template contract grows
                // structured tool-call awareness.
                let name = extract_item_field(&item.content, "name")
                    .or_else(|| item_top_level_string(item, "name"))
                    .unwrap_or_else(|| "<unknown>".to_string());
                let args = extract_item_field(&item.content, "arguments")
                    .or_else(|| item_top_level_string(item, "arguments"))
                    .unwrap_or_default();
                out.push(Message::text(
                    Role::Assistant,
                    format!("[tool_call {name}({args})]"),
                ));
                continue;
            }
            Some("function_call_output") => {
                // Client-supplied tool result. Emit as a
                // Tool-role turn so templates that understand
                // Role::Tool render it correctly.
                let output = extract_item_field(&item.content, "output")
                    .or_else(|| item_top_level_string(item, "output"))
                    .unwrap_or_default();
                out.push(Message::text(Role::Tool, output));
                continue;
            }
            _ => {}
        }
        let role = match item.role.as_deref() {
            Some("system") => Role::System,
            Some("assistant") => Role::Assistant,
            Some("tool") => Role::Tool,
            _ => Role::User,
        };
        if let Some(text) = extract_item_text(&item.content) {
            if !text.is_empty() {
                out.push(Message::text(role, text));
            }
        }
    }
    if out.is_empty() {
        // Fallback: an empty response.create with no history is
        // legal — the template gets a single empty user turn so
        // it still produces a valid prompt.
        out.push(Message::text(Role::User, String::new()));
    }
    out
}

fn extract_item_text(content: &Option<Value>) -> Option<String> {
    let content = content.as_ref()?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        let mut acc = String::new();
        for part in arr {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                acc.push_str(t);
            } else if let Some(t) = part.get("input_text").and_then(|v| v.as_str()) {
                acc.push_str(t);
            }
        }
        if !acc.is_empty() {
            return Some(acc);
        }
    }
    None
}

/// Pluck a field out of an item's `content` payload. OpenAI's
/// Realtime schema for function-call items nests fields under
/// `content` for some clients but hoists them to the item's
/// top level for others; `build_messages` tries both.
fn extract_item_field(content: &Option<Value>, key: &str) -> Option<String> {
    let content = content.as_ref()?;
    // Object shape: {"name": "...", "arguments": "..."}
    if let Some(s) = content.get(key).and_then(|v| v.as_str()) {
        return Some(s.to_string());
    }
    // Array shape: [{"type": "text", "text": "..."}] — reuse
    // extract_item_text for that case, keyed only on
    // recognized text/output-shaped parts.
    None
}

fn item_top_level_string(item: &RealtimeConversationItem, key: &str) -> Option<String> {
    // See RealtimeConversationItem::extra — function-call
    // items typically carry `name` / `arguments` / `call_id`
    // / `output` at the item root, not nested under
    // `content`. Serde flattens them into `extra`.
    item.extra.get(key).and_then(|v| v.as_str()).map(String::from)
}

/// Cancel-aware generation streamer.
///
/// The `cancel` flag is polled between every `gen.next()` call.
/// On a set flag we fire `Generation::cancel` (per §50: engines
/// must yield `Finish(Cancelled)` on the next pull) and drain
/// exactly one more event so the caller sees the terminal
/// Finish before we bail. Real backends short-circuit their
/// decode loop on `cancel` — the wasted-work window shrinks to
/// at most one step instead of running the full max_output_tokens.
fn run_generation_streaming(
    model: crate::ModelArc,
    prompt: String,
    opts: GenerationOptions,
    cancel: CancelHandle,
    tx: mpsc::UnboundedSender<Result<GenerationEvent, GenerationError>>,
) {
    let guard = match model.lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = tx.send(Err(GenerationError::EngineFailure(
                "model mutex poisoned".into(),
            )));
            return;
        }
    };
    let mut session: Box<dyn Session> = match guard.create_session(&SessionOptions::default()) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Err(GenerationError::EngineFailure(e.to_string())));
            return;
        }
    };
    // Pass the same CancelHandle (a CancelSignal alias)
    // straight into `generate_cancellable`. For a mid-decode-
    // cancellable backend (llama.cpp with the run_decode
    // cancel poll), a flip that lands BEFORE this blocking
    // call returns short-circuits the token loop within one
    // step; for backends that materialize the whole batch
    // eagerly (mock, noop) the flag is observed on the
    // event-drain side by Generation::cancel() below.
    let msgs = vec![Message::text(Role::User, prompt)];
    let mut gen = match session.generate_cancellable(&msgs, &opts, &cancel) {
        Ok(g) => g,
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    let _ = &guard; // silence warning about unused var after lock scope
    let mut cancel_fired = false;
    loop {
        // Poll on each pull. Once fired we skip additional
        // cancel() calls — Generation::cancel is idempotent
        // but this saves a redundant atomic load.
        if !cancel_fired && cancel.is_cancelled() {
            gen.cancel();
            cancel_fired = true;
        }
        match gen.next() {
            Ok(Some(ev)) => {
                let is_finish = matches!(ev, GenerationEvent::Finish(_));
                if tx.send(Ok(ev)).is_err() {
                    return;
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
    // Silence unused type import for EngineModel — the trait
    // resolution above uses it implicitly.
    let _: fn(&dyn EngineModel) = |_| {};
}

// ── Event framing helpers ───────────────────────────────────

fn json_event(ty: &str, extra: Value) -> String {
    let event_id = format!("event_{}", uuid::Uuid::new_v4().simple());
    let mut obj = serde_json::json!({
        "event_id": event_id,
        "type": ty,
    });
    if let (Some(base), Some(extra_obj)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in extra_obj {
            base.insert(k.clone(), v.clone());
        }
    }
    serde_json::to_string(&obj).expect("json_event serialization")
}

fn session_object_event(ty: &str, sess: &SessionState) -> String {
    let session_obj = RealtimeSessionObject {
        id: sess.id.clone(),
        object: "realtime.session".into(),
        model: sess.model_name.clone(),
        config: sess.config.clone(),
    };
    json_event(ty, serde_json::json!({ "session": session_obj }))
}

fn conversation_item_created_event(item: &RealtimeConversationItem) -> String {
    json_event(
        "conversation.item.created",
        serde_json::json!({ "item": item }),
    )
}

fn error_event(code: &str, message: String) -> String {
    json_event(
        "error",
        serde_json::json!({
            "error": {
                "type": "invalid_request_error",
                "code": code,
                "message": message,
            }
        }),
    )
}
