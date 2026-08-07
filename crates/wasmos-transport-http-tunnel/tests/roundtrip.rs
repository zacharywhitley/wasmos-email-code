//! Smoke test — ADR-0025 §Rollout S6, definition-of-done.
//!
//! Spins up an in-process WebSocket echo server on a random loopback
//! TCP port, dials it via [`HttpTunnelTransportProvider`] using a
//! `ws://127.0.0.1:<port>/` identity, byte-roundtrips a payload
//! through the runtime-side [`Connection`] trait, and tears down
//! cleanly.
//!
//! Fully hermetic: no external network, no DNS lookups, no TLS
//! certificates required (plain `ws://` on loopback). Runs in under
//! a second on a warm-cache build; no `#[ignore]` needed. Run with:
//!
//! ```text
//! cd crates/wasmos-transport-http-tunnel
//! cargo test --test roundtrip
//! ```
//!
//! [`Connection`]: wasmos_runtime::host_network::Connection

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::protocol::Message};
// `Connection`'s trait methods (`send` / `recv` / `close`) are
// callable directly on the returned `BoxConnection` — the trait
// object's vtable handles dispatch without the trait needing to be
// in scope. Only `TransportProvider::dial` requires the import.
use wasmos_runtime::host_network::TransportProvider;
use wasmos_transport_http_tunnel::HttpTunnelTransportProvider;

/// End-to-end: client dials an echo server by `ws://127.0.0.1:<port>/`
/// through the provider, server echoes one binary frame, client
/// asserts the roundtrip and tears down cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dial_ws_identity_roundtrips_bytes() {
    // Bind a random loopback TCP port for the echo server. Port `0`
    // asks the OS to pick a free one; we read it back with
    // `local_addr()` so the client can dial the same address.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener local_addr");

    // Spawn the echo server: accept one TCP connection, upgrade it
    // to a WebSocket, echo one binary frame, then acknowledge the
    // peer's Close frame and exit. Do NOT loop the accept — the
    // smoke test only needs a single connection, and letting the
    // task die after echoing keeps the test tear-down deterministic.
    let server_task = tokio::spawn(async move {
        let (tcp, _peer) = listener
            .accept()
            .await
            .expect("server accept: listener closed early");
        let ws = accept_async(tcp).await.expect("server accept_async");
        let (mut sink, mut stream) = ws.split();
        while let Some(frame) = stream.next().await {
            let msg = frame.expect("server stream error");
            match msg {
                Message::Binary(bytes) => {
                    sink.send(Message::Binary(bytes))
                        .await
                        .expect("server echo send");
                }
                Message::Close(_) => {
                    // Best-effort acknowledge; the client has
                    // already queued its own Close, so this may
                    // race against the socket teardown.
                    let _ = sink.send(Message::Close(None)).await;
                    let _ = sink.close().await;
                    break;
                }
                // Ignore Ping / Pong / anything else — tungstenite
                // handles Ping / Pong internally, so we should not
                // typically see them here.
                _ => {}
            }
        }
    });

    // Client side: build a provider and dial the echo server.
    let provider = HttpTunnelTransportProvider::new();
    let identity = format!("ws://{addr}/roundtrip");

    let dial = provider
        .dial(&identity, "wasmos-transport-http-tunnel/roundtrip/0")
        .await
        .expect("provider declined the ws:// identity")
        .expect("provider dial failed");

    let payload: &[u8] = b"ADR-0025 S6 lives";
    dial.send(payload).await.expect("dial.send");

    // WebSocket is message-framed, so one send produces one recv.
    // We wrap the recv in a timeout so a stalled echo does not
    // block the test suite forever.
    let received = tokio::time::timeout(Duration::from_secs(10), dial.recv())
        .await
        .expect("recv timed out")
        .expect("dial.recv");

    assert_eq!(&received, payload, "roundtrip payload mismatch");

    // Clean close: queues an application-initiated Close frame on
    // the WebSocket and finishes the sink. The server task's
    // Close branch takes care of the peer-side acknowledgement.
    dial.close().await;

    // Wait for the server task to finish cleanly — surfaces any
    // panics from the echo side.
    tokio::time::timeout(Duration::from_secs(10), server_task)
        .await
        .expect("server task timed out")
        .expect("server task panicked");
}
