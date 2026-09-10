//! ADR-0007 Layer-1 `wasmos:host/websocket` — direct-host-trait e2e
//! test on the WAMR-native lane.
//!
//! Same shape as `e2e_wasmos_host.rs`: bypass the WIT boundary and drive
//! the `wasmos:host/websocket` `Host` + `HostConnection` impls on
//! `host_wamr::HostState` directly. No adapter-wamr.wasm involved yet —
//! that guest side is separate work — which keeps the test fast, offline,
//! and independent of both the guest tool chain and WAMR itself.
//!
//! Runs under the crate's default feature set (skeleton build, no
//! `--features wamr`) — the websocket impl is pure Rust on top of
//! `tungstenite`, doesn't touch WAMR C sources, so gating on `wamr`
//! would be misleading.
//!
//! Test topology:
//! - A `tungstenite`-backed echo server bound to `127.0.0.1:0` runs on a
//!   std::thread — pure sync accept loop, no tokio needed because the
//!   host-wamr client side is also sync.
//! - The test drives `host_wamr::HostState`'s `HostConnection` impl via
//!   the bindgen'd trait: `open` -> `send` (text) -> `recv` (text
//!   echoed) -> `send` (binary) -> `recv` (binary echoed) -> `close`.
//! - Both frames must round-trip byte-for-byte with their type tag
//!   preserved.

use std::net::{SocketAddr, TcpListener};

use host_wamr::wasmos::host::websocket::{
    Frame as WsFrame, Host as WsHost, HostConnection as WsHostConn,
};
use host_wamr::HostState;
use tungstenite::Message;

/// Spin up a sync `tungstenite`-backed echo server on an ephemeral
/// 127.0.0.1 port. Each incoming data frame is echoed back verbatim;
/// a client-initiated close is mirrored and terminates the connection.
/// Returns the bound address the client should target with `ws://<addr>`.
fn spawn_ws_echo() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local_addr");
    std::thread::spawn(move || {
        // Each accepted connection is handled on its own thread. The
        // test only makes one, but the loop is here so the server
        // survives past the first client without special-casing.
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(_) => return,
            };
            std::thread::spawn(move || {
                let mut ws = match tungstenite::accept(stream) {
                    Ok(w) => w,
                    Err(_) => return,
                };
                loop {
                    let msg = match ws.read() {
                        Ok(m) => m,
                        Err(_) => return,
                    };
                    match msg {
                        Message::Text(_) | Message::Binary(_) => {
                            if ws.send(msg).is_err() {
                                return;
                            }
                        }
                        Message::Close(cf) => {
                            let _ = ws.send(Message::Close(cf));
                            return;
                        }
                        // Ping / Pong / raw Frame — tungstenite auto-
                        // handles pings on the write side; nothing else
                        // to do.
                        _ => {}
                    }
                }
            });
        }
    });
    addr
}

#[test]
fn websocket_round_trips_text_and_binary_frames() {
    let addr = spawn_ws_echo();
    let url = format!("ws://{addr}/");

    let mut host = HostState::new();
    let conn = WsHostConn::open(&mut host, url, None, None)
        .expect("open must succeed against the local echo server");

    // Text round-trip.
    let text_payload = "hello wamr sandwich".to_string();
    WsHostConn::send(
        &mut host,
        wasmtime::component::Resource::new_borrow(conn.rep()),
        WsFrame::Text(text_payload.clone()),
    )
    .expect("send text frame");
    let echoed_text = WsHostConn::recv(
        &mut host,
        wasmtime::component::Resource::new_borrow(conn.rep()),
    )
    .expect("recv text frame");
    match echoed_text {
        WsFrame::Text(s) => assert_eq!(s, text_payload, "text frame must round-trip byte-for-byte"),
        WsFrame::Binary(b) => panic!("expected text frame back, got binary ({} bytes)", b.len()),
    }

    // Binary round-trip.
    let bin_payload: Vec<u8> = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x7F, 0xFF];
    WsHostConn::send(
        &mut host,
        wasmtime::component::Resource::new_borrow(conn.rep()),
        WsFrame::Binary(bin_payload.clone()),
    )
    .expect("send binary frame");
    let echoed_bin = WsHostConn::recv(
        &mut host,
        wasmtime::component::Resource::new_borrow(conn.rep()),
    )
    .expect("recv binary frame");
    match echoed_bin {
        WsFrame::Binary(b) => {
            assert_eq!(b, bin_payload, "binary frame must round-trip byte-for-byte")
        }
        WsFrame::Text(s) => panic!("expected binary frame back, got text ({s:?})"),
    }

    // Clean close from the client side. The echo server will mirror it
    // back and terminate its own read loop.
    WsHostConn::close(
        &mut host,
        wasmtime::component::Resource::new_borrow(conn.rep()),
        Some(1000),
        Some("bye".to_string()),
    )
    .expect("close must queue the close frame");

    // Drop via the WIT contract path so the resource-table entry
    // releases the underlying socket.
    WsHostConn::drop(&mut host, conn).expect("drop must succeed");
}

#[test]
fn websocket_open_rejects_bad_url_with_invalid_argument() {
    use host_wamr::wasmos::runtime::types::ErrorCategory;

    let mut host = HostState::new();
    // Not a `ws:` / `wss:` scheme, and not a well-formed URL either —
    // tungstenite's `IntoClientRequest` rejects it at parse time.
    let err = WsHostConn::open(&mut host, "not-a-url".to_string(), None, None)
        .expect_err("bad URL must fail");
    assert!(
        matches!(err.category, ErrorCategory::InvalidArgument),
        "expected invalid-argument, got: {:?} ({})",
        err.category,
        err.message,
    );
}

#[test]
fn add_to_linker_registers_websocket_interface() {
    // Interface-level Host trait exists so the `add_to_linker` call
    // succeeds; the actual wiring lives inside host_wamr::add_to_linker
    // (covered by e2e_wasmos_host.rs). Assert the trait is implemented
    // for HostState by taking a &mut reference into the trait method
    // set — statically resolves without hitting the network.
    fn assert_impl<T: WsHost + WsHostConn>() {}
    assert_impl::<HostState>();
}
