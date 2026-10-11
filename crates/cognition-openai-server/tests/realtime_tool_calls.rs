//! Realtime tool-call wire tests.
//!
//! Uses a FakeToolCallModel that yields a single hard-coded
//! ToolCall event followed by Finish. Verifies the realtime
//! driver:
//! - Emits `response.function_call_arguments.done` on the ws
//!   with the correct call_id, name, and arguments payload.
//! - Includes a `function_call` output item in `response.done`
//!   alongside the text-message item.

use std::net::SocketAddr;
use std::sync::Arc;

use cognition_language::PlainTemplate;
use cognition_llm::{
    engine::{EngineModel, Generation, Session},
    error::{EngineError, GenerationError},
    types::{
        FinishReason, GenerationEvent, GenerationOptions, MemoryInfo, Message, SessionOptions,
        SessionStats, ToolCallEvent, TokenizerRef,
    },
};
use cognition_openai_server::{router, ServerState};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMsg;

#[derive(Debug)]
struct FakeToolCallModel;

impl EngineModel for FakeToolCallModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(FakeToolCallSession))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/fake@0".into(),
        }
    }
}

#[derive(Debug)]
struct FakeToolCallSession;

impl Session for FakeToolCallSession {
    fn generate(
        &mut self,
        _msgs: &[Message],
        _opts: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        Ok(Box::new(FakeToolCallGeneration { cursor: 0 }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}

#[derive(Debug)]
struct FakeToolCallGeneration {
    cursor: usize,
}

impl Generation for FakeToolCallGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        let out = match self.cursor {
            0 => Some(GenerationEvent::ToolCall(ToolCallEvent {
                id: "call_realtime_1".into(),
                name: "get_time".into(),
                arguments: br#"{"tz":"UTC"}"#.to_vec(),
                arguments_media_type: "application/json".into(),
            })),
            1 => Some(GenerationEvent::Finish(FinishReason::ToolCall)),
            _ => None,
        };
        self.cursor += 1;
        Ok(out)
    }
    fn cancel(&mut self) {}
}

fn state_with_tool_model(name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    state.add_model(name, Box::new(FakeToolCallModel), Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

/// Streams tool-call arguments in three ToolCallDelta
/// fragments (is_last on the third). Exercises the realtime
/// driver's ToolCallDelta path — proves fragments flow to
/// .arguments.delta frames + .done closure on is_last.
#[derive(Debug)]
struct FakeStreamingToolCallModel;
impl EngineModel for FakeStreamingToolCallModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(FakeStreamingToolCallSession))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef { tri: "tg:tokenizer/streamed@0".into() }
    }
}
#[derive(Debug)]
struct FakeStreamingToolCallSession;
impl Session for FakeStreamingToolCallSession {
    fn generate(
        &mut self,
        _msgs: &[Message],
        _o: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        Ok(Box::new(FakeStreamingToolCallGen { cursor: 0 }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}
#[derive(Debug)]
struct FakeStreamingToolCallGen {
    cursor: usize,
}
impl Generation for FakeStreamingToolCallGen {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        use cognition_llm::ToolCallDeltaEvent;
        let out = match self.cursor {
            0 => Some(GenerationEvent::ToolCallDelta(ToolCallDeltaEvent {
                id: "call_stream_1".into(),
                index: 0,
                name: Some("get_stock".into()),
                arguments_delta: br#"{"ti"#.to_vec(),
                arguments_media_type: Some("application/json".into()),
                is_last: false,
            })),
            1 => Some(GenerationEvent::ToolCallDelta(ToolCallDeltaEvent {
                id: "call_stream_1".into(),
                index: 0,
                name: None,
                arguments_delta: br#"cker""#.to_vec(),
                arguments_media_type: None,
                is_last: false,
            })),
            2 => Some(GenerationEvent::ToolCallDelta(ToolCallDeltaEvent {
                id: "call_stream_1".into(),
                index: 0,
                name: None,
                arguments_delta: br#":"AAPL"}"#.to_vec(),
                arguments_media_type: None,
                is_last: true,
            })),
            3 => Some(GenerationEvent::Finish(FinishReason::ToolCall)),
            _ => None,
        };
        self.cursor += 1;
        Ok(out)
    }
    fn cancel(&mut self) {}
}

fn state_with_streaming_tool_model(name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    state.add_model(
        name,
        Box::new(FakeStreamingToolCallModel),
        Arc::new(PlainTemplate::default()),
    );
    Arc::new(state)
}

async fn spawn_server(state: Arc<ServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

async fn ws_connect(
    addr: SocketAddr,
    model: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{addr}/v1/realtime?model={model}");
    let (stream, _resp) = tokio_tungstenite::connect_async(url).await.unwrap();
    stream
}

async fn recv_json(
    stream: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    loop {
        let m = stream.next().await.expect("stream").expect("ws");
        if let WsMsg::Text(t) = m {
            return serde_json::from_str(&t).expect("json");
        }
    }
}

async fn send_json(
    stream: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    v: Value,
) {
    stream
        .send(WsMsg::Text(serde_json::to_string(&v).unwrap()))
        .await
        .unwrap();
}

/// Engine that records the last `messages` slice passed to
/// `Session::generate` and emits a single hard-coded text
/// turn back. Enough surface to prove the realtime driver
/// composed the right prompt from conversation history —
/// including function_call and function_call_output items
/// pushed via conversation.item.create.
#[derive(Debug)]
struct RecordingModel {
    seen_messages: Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>>,
}

impl EngineModel for RecordingModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(RecordingSession {
            seen: Arc::clone(&self.seen_messages),
        }))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/recording@0".into(),
        }
    }
}

#[derive(Debug)]
struct RecordingSession {
    seen: Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>>,
}

impl Session for RecordingSession {
    fn generate(
        &mut self,
        msgs: &[Message],
        _opts: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        use cognition_llm::types::Content;
        let mut captured: Vec<(cognition_llm::Role, String)> = Vec::new();
        for m in msgs {
            let mut txt = String::new();
            for c in &m.content {
                if let Content::Text(s) = c {
                    txt.push_str(s);
                }
            }
            captured.push((m.role.clone(), txt));
        }
        *self.seen.lock().unwrap() = captured;
        Ok(Box::new(RecordingGeneration { cursor: 0 }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}

#[derive(Debug)]
struct RecordingGeneration {
    cursor: usize,
}

impl Generation for RecordingGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        use cognition_llm::types::TextEvent;
        let out = match self.cursor {
            0 => Some(GenerationEvent::Text(TextEvent {
                text: "ack".into(),
            })),
            1 => Some(GenerationEvent::Finish(FinishReason::Stop)),
            _ => None,
        };
        self.cursor += 1;
        Ok(out)
    }
    fn cancel(&mut self) {}
}

fn state_with_recording_model(
    name: &str,
) -> (
    Arc<ServerState>,
    Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>>,
) {
    let seen: Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = ServerState::new();
    state.add_model(
        name,
        Box::new(RecordingModel {
            seen_messages: Arc::clone(&seen),
        }),
        Arc::new(PlainTemplate::default()),
    );
    (Arc::new(state), seen)
}

async fn drain_to_response_done(
    stream: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
    loop {
        let ev = recv_json(stream).await;
        if ev["type"] == "response.done" {
            return;
        }
    }
}

#[tokio::test]
async fn function_call_output_reaches_next_turn_as_tool_message() {
    // Two-turn flow simulating what a real client does after
    // response.function_call_arguments.done arrives:
    //   1. Push a function_call item (recording what the
    //      assistant just asked for).
    //   2. Push a function_call_output item (the tool's
    //      result).
    //   3. Send response.create.
    // The engine records what messages reached generate(); we
    // assert both the [tool_call ...] assistant turn AND the
    // tool-role output text are present.
    let (state, seen) = state_with_recording_model("recorder");
    let addr = spawn_server(state).await;
    let mut stream = ws_connect(addr, "recorder").await;
    let _created = recv_json(&mut stream).await;

    // Turn 1: user asks something (kept for shape realism)
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "what time is it?"}]},
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;

    // Client-side: record the tool call (item_top_level uses
    // extra{name, arguments} at the item root, matching
    // OpenAI's Realtime shape).
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call",
                "call_id": "call_realtime_1",
                "name": "get_time",
                "arguments": r#"{"tz":"UTC"}"#,
            },
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;

    // Client-side: tool result
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call_output",
                "call_id": "call_realtime_1",
                "output": "2025-01-15T12:00:00Z",
            },
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;

    // Kick off the next response.
    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
    drain_to_response_done(&mut stream).await;

    // Inspect what the engine actually got. The realtime
    // driver pre-renders the whole conversation through the
    // slot's ChatTemplate and wraps the rendered string as a
    // single Role::User message (see run_generation_streaming
    // — this keeps engines that re-apply their own template
    // idempotent). So we scan for template-rendered chunks
    // inside that single message's text.
    let messages = seen.lock().unwrap().clone();
    assert_eq!(messages.len(), 1, "engine should see one wrapped message: {messages:?}");
    let (role, text) = &messages[0];
    assert!(matches!(role, cognition_llm::Role::User));
    // Ordering: user turn → assistant tool_call turn → tool
    // output turn. PlainTemplate renders each Message on its
    // own line prefixed by role, so we assert those substrings
    // appear in order.
    let user_idx = text
        .find("User: what time is it?")
        .expect(&format!("user turn missing: {text:?}"));
    let call_idx = text
        .find("Assistant: [tool_call get_time(")
        .expect(&format!("assistant tool_call turn missing: {text:?}"));
    let out_idx = text
        .find("Tool: 2025-01-15T12:00:00Z")
        .expect(&format!("tool output turn missing: {text:?}"));
    assert!(text.contains(r#"{"tz":"UTC"}"#), "arguments payload missing: {text:?}");
    assert!(user_idx < call_idx, "user must precede call: {text:?}");
    assert!(call_idx < out_idx, "call must precede tool output: {text:?}");
}

/// A model whose first session emits a hard-coded tool call
/// and whose second session (created by the second
/// response.create) is a RecordingSession that captures the
/// prompt. Together they exercise the auto-persist flow:
/// turn-1 assistant emits function_call → server auto-appends
/// it to conversation → turn-2 build_messages includes the
/// function_call context — all WITHOUT the client re-pushing
/// the function_call item.
#[derive(Debug)]
struct FakeThenRecordingModel {
    turn: Arc<std::sync::Mutex<u32>>,
    seen: Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>>,
}

impl EngineModel for FakeThenRecordingModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        let n = {
            let mut t = self.turn.lock().unwrap();
            let cur = *t;
            *t = cur + 1;
            cur
        };
        if n == 0 {
            Ok(Box::new(FakeToolCallSession))
        } else {
            Ok(Box::new(RecordingSession {
                seen: Arc::clone(&self.seen),
            }))
        }
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/two-turn@0".into(),
        }
    }
}

#[tokio::test]
async fn function_call_auto_persisted_visible_to_next_turn() {
    let turn = Arc::new(std::sync::Mutex::new(0u32));
    let seen: Arc<std::sync::Mutex<Vec<(cognition_llm::Role, String)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = ServerState::new();
    state.add_model(
        "auto",
        Box::new(FakeThenRecordingModel {
            turn: Arc::clone(&turn),
            seen: Arc::clone(&seen),
        }),
        Arc::new(PlainTemplate::default()),
    );
    let addr = spawn_server(Arc::new(state)).await;
    let mut stream = ws_connect(addr, "auto").await;
    let _created = recv_json(&mut stream).await;

    // Turn 1: user asks; model tool-calls.
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "what time is it?"}]},
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;
    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
    drain_to_response_done(&mut stream).await;

    // Client pushes ONLY the tool output — NOT the
    // function_call item itself. The auto-persist path in
    // the driver → reader mutation channel must have already
    // appended the function_call to sess.conversation.
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "function_call_output",
                "call_id": "call_realtime_1",
                "output": "12:00 UTC",
            },
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;

    // Turn 2: fire response.create. Recording session
    // captures the prompt.
    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
    drain_to_response_done(&mut stream).await;

    let messages = seen.lock().unwrap().clone();
    assert_eq!(messages.len(), 1, "engine sees one wrapped message: {messages:?}");
    let text = &messages[0].1;
    assert!(text.contains("User: what time is it?"), "user turn: {text:?}");
    // The auto-persisted function_call reaches turn-2 as an
    // Assistant marker even though the client never re-pushed
    // it. This is what fixes the "client must re-push" caveat
    // from the earlier realtime-tool-round-trip commit.
    assert!(
        text.contains("Assistant: [tool_call get_time("),
        "auto-persisted tool_call marker missing on turn 2: {text:?}"
    );
    // Arguments payload survives round-trip through the extra
    // map serialization into build_messages.
    assert!(text.contains(r#"{"tz":"UTC"}"#), "arguments missing: {text:?}");
    // Tool output surfaces as Role::Tool.
    assert!(text.contains("Tool: 12:00 UTC"), "tool output missing: {text:?}");
}

#[tokio::test]
async fn tool_call_emits_function_call_arguments_done_and_response_done_output_item() {
    let addr = spawn_server(state_with_tool_model("tools")).await;
    let mut stream = ws_connect(addr, "tools").await;
    let _created = recv_json(&mut stream).await;

    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "what time is it?"}],
            },
        }),
    )
    .await;
    let _ack = recv_json(&mut stream).await;

    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;

    let mut saw_args_done = false;
    let mut saw_text_done = false;
    let mut arg_delta_frames: Vec<String> = Vec::new();
    let mut done_output: Option<Value> = None;
    for _ in 0..64 {
        let ev = recv_json(&mut stream).await;
        match ev["type"].as_str().unwrap() {
            "response.created" => continue,
            "response.text.delta" => continue,
            "response.text.done" => {
                saw_text_done = true;
                // Fake emits no text — this must land as empty.
                assert_eq!(ev["text"], "");
            }
            "response.function_call_arguments.delta" => {
                assert_eq!(ev["call_id"], "call_realtime_1");
                let out_idx = ev["output_index"].as_u64().unwrap();
                assert_eq!(out_idx, 1);
                arg_delta_frames.push(ev["delta"].as_str().unwrap().to_string());
            }
            "response.function_call_arguments.done" => {
                saw_args_done = true;
                assert_eq!(ev["call_id"], "call_realtime_1");
                assert_eq!(ev["name"], "get_time");
                assert_eq!(ev["arguments"], r#"{"tz":"UTC"}"#);
                let out_idx = ev["output_index"].as_u64().unwrap();
                assert_eq!(out_idx, 1, "tool call output_index is 1 (after text message)");
            }
            "response.done" => {
                done_output = Some(ev["response"]["output"].clone());
                assert_eq!(ev["response"]["status"], "completed");
                break;
            }
            other => panic!("unexpected event type: {other}"),
        }
    }
    assert!(saw_text_done, "text.done must fire (even for empty text) on completion");
    assert!(saw_args_done, "function_call_arguments.done must fire on ToolCall event");
    // Wire-fragmented arguments: at least one .delta frame,
    // concatenation equals the .done arguments payload.
    assert!(!arg_delta_frames.is_empty(), "must see at least one .delta before .done");
    assert_eq!(
        arg_delta_frames.concat(),
        r#"{"tz":"UTC"}"#,
        "delta frames concatenated must equal the full arguments string"
    );
    let output = done_output.expect("response.done must arrive");
    let output = output.as_array().unwrap();
    assert_eq!(output.len(), 2, "expected message + function_call: {output:?}");
    assert_eq!(output[0]["type"], "message");
    assert_eq!(output[1]["type"], "function_call");
    assert_eq!(output[1]["call_id"], "call_realtime_1");
    assert_eq!(output[1]["name"], "get_time");
    assert_eq!(output[1]["arguments"], r#"{"tz":"UTC"}"#);
    assert_eq!(output[1]["status"], "completed");
}

#[tokio::test]
async fn tool_call_delta_stream_emits_per_fragment_delta_and_done_on_is_last() {
    // FakeStreamingToolCallModel emits three ToolCallDelta
    // fragments and closes on is_last. Proves the realtime
    // driver's ToolCallDelta path:
    //   1. .arguments.delta arrives once per fragment with
    //      the exact bytes emitted (not wire-chunked from a
    //      completed string).
    //   2. .done arrives on is_last with the concatenated
    //      arguments + first-fragment name.
    //   3. response.done includes the function_call output
    //      item, same shape as the ToolCall-emitting path.
    let addr = spawn_server(state_with_streaming_tool_model("s")).await;
    let mut stream = ws_connect(addr, "s").await;
    let _created = recv_json(&mut stream).await;

    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "quote?"}],
            },
        }),
    )
    .await;
    let _ = recv_json(&mut stream).await;
    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;

    let mut delta_frames: Vec<String> = Vec::new();
    let mut done_arguments: Option<String> = None;
    let mut done_name: Option<String> = None;
    let mut done_output: Option<Value> = None;
    for _ in 0..64 {
        let ev = recv_json(&mut stream).await;
        match ev["type"].as_str().unwrap() {
            "response.created" | "response.text.delta" | "response.text.done" => continue,
            "response.function_call_arguments.delta" => {
                assert_eq!(ev["call_id"], "call_stream_1");
                delta_frames.push(ev["delta"].as_str().unwrap().to_string());
            }
            "response.function_call_arguments.done" => {
                done_arguments = Some(ev["arguments"].as_str().unwrap().to_string());
                done_name = Some(ev["name"].as_str().unwrap().to_string());
            }
            "response.done" => {
                done_output = Some(ev["response"]["output"].clone());
                break;
            }
            other => panic!("unexpected event: {other}"),
        }
    }
    // Three delta frames, one per fragment the engine sent.
    assert_eq!(delta_frames.len(), 3, "one .delta per fragment: {delta_frames:?}");
    assert_eq!(delta_frames[0], r#"{"ti"#);
    assert_eq!(delta_frames[1], r#"cker""#);
    assert_eq!(delta_frames[2], r#":"AAPL"}"#);
    assert_eq!(done_name.as_deref(), Some("get_stock"));
    assert_eq!(
        done_arguments.as_deref(),
        Some(r#"{"ticker":"AAPL"}"#),
        "concat of fragments equals .done arguments"
    );
    let output = done_output.expect("response.done").as_array().unwrap().clone();
    assert_eq!(output.len(), 2);
    assert_eq!(output[1]["type"], "function_call");
    assert_eq!(output[1]["call_id"], "call_stream_1");
    assert_eq!(output[1]["arguments"], r#"{"ticker":"AAPL"}"#);
}
