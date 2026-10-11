//! Integration tests for `/v1/realtime` — the OpenAI Realtime
//! WebSocket scaffold.
//!
//! Runs the router on a real bound socket (`127.0.0.1:0`) and
//! drives the connection with `tokio-tungstenite`. Every test
//! is self-contained: it spawns its own server task and lets
//! the OS pick the port, so tests run in parallel without
//! interference.

use std::net::SocketAddr;
use std::sync::Arc;

use cognition_language::PlainTemplate;
use cognition_llm::{EngineModel, LlmEngine, LoadOptions, MockEngine};
use cognition_openai_server::{router, ServerState};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

fn make_state(model_name: &str) -> Arc<ServerState> {
    let mut state = ServerState::new();
    let engine = MockEngine::new();
    let model: Box<dyn EngineModel> = engine
        .load(b"nonempty-mock-artifact", &LoadOptions::default())
        .expect("mock load");
    state.add_model(model_name, model, Arc::new(PlainTemplate::default()));
    Arc::new(state)
}

/// Bind axum on 127.0.0.1:0, spawn the server, and return the
/// bound address. Each test picks its own port.
async fn spawn_server(state: Arc<ServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

/// Open a ws connection to /v1/realtime?model={model}.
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
        let msg = stream.next().await.expect("stream ended").expect("ws err");
        if let Message::Text(t) = msg {
            return serde_json::from_str(&t).expect("json parse");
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
        .send(Message::Text(serde_json::to_string(&v).unwrap()))
        .await
        .unwrap();
}

// ── Tests ────────────────────────────────────────────────

#[tokio::test]
async fn ws_connect_emits_session_created() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "session.created");
    assert_eq!(ev["session"]["object"], "realtime.session");
    assert_eq!(ev["session"]["model"], "mock-1");
    assert!(ev["session"]["id"].as_str().unwrap().starts_with("sess_"));
    assert!(ev["event_id"].as_str().unwrap().starts_with("event_"));
}

#[tokio::test]
async fn session_update_is_echoed() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "instructions": "You are a helpful assistant.",
                "temperature": 0.7,
                "modalities": ["text"],
            },
        }),
    )
    .await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "session.updated");
    assert_eq!(
        ev["session"]["instructions"],
        "You are a helpful assistant."
    );
    let temp = ev["session"]["temperature"].as_f64().unwrap();
    assert!((temp - 0.7).abs() < 1e-4, "temperature round-trip: {temp}");
}

#[tokio::test]
async fn conversation_item_create_returns_created_ack() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "hello there"}],
            },
        }),
    )
    .await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "conversation.item.created");
    let id = ev["item"]["id"].as_str().unwrap();
    assert!(id.starts_with("item_"));
    assert_eq!(ev["item"]["role"], "user");
}

#[tokio::test]
async fn response_create_drives_text_delta_and_done() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;

    // Push a user turn first — MockEngine emits per-word Text
    // events based on the prompt tokens.
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "alpha beta gamma"}],
            },
        }),
    )
    .await;
    let _item_ack = recv_json(&mut stream).await;

    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;

    let first = recv_json(&mut stream).await;
    assert_eq!(first["type"], "response.created");
    assert_eq!(first["response"]["status"], "in_progress");
    let response_id = first["response"]["id"].as_str().unwrap().to_string();
    assert!(response_id.starts_with("resp_"));

    // Drain delta + done events. MockEngine's per-word deltas
    // produce a variable number of frames, so loop until
    // response.done.
    let mut deltas: Vec<String> = Vec::new();
    let mut done_seen = false;
    let mut text_done_full: Option<String> = None;
    for _ in 0..64 {
        let ev = recv_json(&mut stream).await;
        match ev["type"].as_str().unwrap() {
            "response.text.delta" => {
                deltas.push(ev["delta"].as_str().unwrap().to_string());
                assert_eq!(ev["response_id"], response_id);
            }
            "response.text.done" => {
                text_done_full = Some(ev["text"].as_str().unwrap().to_string());
            }
            "response.done" => {
                assert_eq!(ev["response"]["status"], "completed");
                done_seen = true;
                break;
            }
            other => panic!("unexpected event type: {other}"),
        }
    }
    assert!(done_seen, "response.done must arrive");
    assert!(!deltas.is_empty(), "must see at least one delta");
    let concatenated: String = deltas.join("");
    let full = text_done_full.expect("response.text.done must include full text");
    assert_eq!(full, concatenated, "text.done must sum the deltas");
    // MockEngine echoes each prompt word — expect them in the
    // concatenated output.
    assert!(concatenated.contains("alpha"), "text missing: {concatenated}");
    assert!(concatenated.contains("beta"), "text missing: {concatenated}");
    assert!(concatenated.contains("gamma"), "text missing: {concatenated}");
}

#[tokio::test]
async fn unknown_event_type_returns_error_frame() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;
    send_json(
        &mut stream,
        serde_json::json!({ "type": "not.a.real.event" }),
    )
    .await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "error");
    let msg = ev["error"]["message"].as_str().unwrap();
    assert!(msg.contains("not.a.real.event"));
}

#[tokio::test]
async fn audio_buffer_events_are_silent_success() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;

    // Append + commit — neither should produce a frame.
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "input_audio_buffer.append",
            "audio": "AAAA",
        }),
    )
    .await;
    send_json(
        &mut stream,
        serde_json::json!({ "type": "input_audio_buffer.commit" }),
    )
    .await;
    // Then send a real event and verify it lands next (proving
    // the socket wasn't held up by the audio frames).
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "session.update",
            "session": { "voice": "alloy" },
        }),
    )
    .await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "session.updated");
    assert_eq!(ev["session"]["voice"], "alloy");
}

#[tokio::test]
async fn response_cancel_ends_stream_with_cancelled_and_done() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;

    // Prime with a prompt that will produce many delta frames
    // (MockEngine emits one Text event per whitespace-separated
    // word). The cancel arrives while these are still in
    // flight — the writer channel keeps queuing them until the
    // driver notices the cancel flag between iterations.
    let long_prompt = (0..200)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    send_json(
        &mut stream,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": long_prompt}],
            },
        }),
    )
    .await;
    let _ack = recv_json(&mut stream).await;

    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
    let created = recv_json(&mut stream).await;
    assert_eq!(created["type"], "response.created");

    // Fire cancel immediately. The reader task keeps polling the
    // socket while the driver task is streaming — proves the
    // event-loop split works.
    send_json(&mut stream, serde_json::json!({ "type": "response.cancel" })).await;

    // Drain until response.done with status=cancelled OR
    // completed lands. On very fast machines the response may
    // beat the cancel — either outcome is legal but a cancel
    // ack MUST appear if we made it that fast, and if it does
    // land, response.done MUST carry status=cancelled and
    // response.text.done MUST be omitted.
    let mut saw_cancel_ack = false;
    let mut saw_text_done = false;
    let mut done_status: Option<String> = None;
    for _ in 0..1024 {
        let ev = recv_json(&mut stream).await;
        match ev["type"].as_str().unwrap() {
            "response.text.delta" => continue,
            "response.cancelled" => saw_cancel_ack = true,
            "response.text.done" => saw_text_done = true,
            "response.done" => {
                done_status = Some(ev["response"]["status"].as_str().unwrap().to_string());
                break;
            }
            other => panic!("unexpected event: {other}"),
        }
    }
    let status = done_status.expect("must see response.done");
    match status.as_str() {
        "cancelled" => {
            assert!(saw_cancel_ack, "cancel ack must precede done on cancellation");
            assert!(
                !saw_text_done,
                "response.text.done must be omitted on cancellation"
            );
        }
        "completed" => {
            // Cancel raced generation — that's fine, but the
            // writer must have delivered response.text.done.
            assert!(saw_text_done, "completed run must include text.done");
        }
        other => panic!("unexpected done status: {other}"),
    }
}

#[tokio::test]
async fn response_cancel_without_pending_returns_error() {
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;
    send_json(&mut stream, serde_json::json!({ "type": "response.cancel" })).await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "error");
    let msg = ev["error"]["message"].as_str().unwrap();
    assert!(msg.contains("no response in progress"));
}

#[tokio::test]
async fn second_response_create_after_done_is_accepted() {
    // Regression: the pending-response guard must release once
    // the driver task completes, or clients get "already in
    // progress" on legitimate follow-up turns.
    let addr = spawn_server(make_state("mock-1")).await;
    let mut stream = ws_connect(addr, "mock-1").await;
    let _created = recv_json(&mut stream).await;

    for turn in 0..2 {
        send_json(
            &mut stream,
            serde_json::json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": format!("turn {turn}")}],
                },
            }),
        )
        .await;
        let _ack = recv_json(&mut stream).await;
        send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
        // Drain to response.done.
        loop {
            let ev = recv_json(&mut stream).await;
            let ty = ev["type"].as_str().unwrap();
            if ty == "response.done" {
                assert_eq!(ev["response"]["status"], "completed");
                break;
            }
            assert!(
                matches!(
                    ty,
                    "response.created" | "response.text.delta" | "response.text.done"
                ),
                "unexpected event on turn {turn}: {ty}"
            );
        }
    }
}

#[tokio::test]
async fn response_create_with_unregistered_model_returns_error() {
    let addr = spawn_server(make_state("mock-1")).await;
    // Connect with a bogus model name; scaffold accepts the
    // handshake but rejects response.create at drive time.
    let mut stream = ws_connect(addr, "does-not-exist").await;
    let _created = recv_json(&mut stream).await;
    send_json(&mut stream, serde_json::json!({ "type": "response.create" })).await;
    let ev = recv_json(&mut stream).await;
    assert_eq!(ev["type"], "error");
    let msg = ev["error"]["message"].as_str().unwrap();
    assert!(msg.contains("does-not-exist"));
}
