//! End-to-end sandwich test for the WebSocket capability stack
//! (ADR-0007) driven through the adapter-wamr component instead of
//! adapter-wasm-cm.
//!
//! Mirrors `tests/e2e_sandwich_websocket.rs` (commit fca107d) exactly
//! in shape — same dynamic wasmtime Val API, same tokio-tungstenite
//! echo server, same text + binary round-trip assertions — but points
//! at `target/wasm32-unknown-unknown/release/adapter_wamr.component.wasm`.
//!
//! The full sandwich under test:
//!
//! ```text
//! wasmtime driver (dynamic Val API)
//!   -> wasmos:runtime/websocket.connection.open / send / recv / close
//!     -> adapter-wamr's WebsocketGuest impl (Layer 2 — Layer-3 perf
//!                                            adapter over Layer-1
//!                                            per ADR-0004)
//!       -> wasmos:host/websocket (Layer 1)
//!         -> wasmos-runtime's tungstenite-inside-spawn_blocking impl
//!           -> local tokio-tungstenite echo server on 127.0.0.1
//! ```
//!
//! Why wasmtime as the driver and not host-wamr:
//! - adapter-wamr.wasm is a `wasmos:runtime/*` frontend component; its
//!   Layer-1 primitives (`wasmos:host/{http,websocket}`) are provided
//!   by *any* wasmtime-compatible host that implements them. The
//!   canonical native embedder is `host-wamr` (uses tungstenite too),
//!   but for a middle-layer sandwich test we only need to prove
//!   frames round-trip verbatim through the adapter's Layer-2 body.
//!   Using wasmtime as the driver keeps the test out of WAMR-C-source
//!   territory (no wamr feature required) while exercising exactly
//!   the same adapter code path.
//! - adapter-wamr additionally imports `host:wamr/*`. The websocket
//!   path never touches those, so wasmtime's
//!   `define_unknown_imports_as_traps` stubs them out. Any call that
//!   inadvertently invoked a WAMR primitive would trap loudly.
//!
//! Two frames are exercised: a text frame (`"hello wamr sandwich"`)
//! and a binary frame (`[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x7F, 0xFF]`).
//! Both must arrive back byte-for-byte with their type-tag preserved.
//!
//! Skipped if `adapter_wamr.component.wasm` isn't on disk. Build first
//! with the two-step recipe (bare `cargo build` + `wasm-tools component
//! new`) — same shape adapter-wasm-cm uses:
//!
//! ```sh
//! just build-adapter-wamr
//! ```
//!
//! Env override: `WASMOS_ADAPTER_WAMR` — absolute path to the
//! componentized adapter.

// Test file: this mirrors `tests/e2e_sandwich_websocket.rs` (commit
// fca107d) verbatim in shape. That file was written for readability
// against wasmtime's dynamic Val API, not clippy::pedantic, and the
// same style choices are preserved here so a future reader can diff
// the two side-by-side without noise. Bindings-only Layer-2 code in
// `src/lib.rs` remains under strict clippy pedantic.
#![allow(clippy::pedantic, clippy::nursery)]

use std::path::{Path, PathBuf};

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use wasmos_runtime::internal::HostState;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

/// Locate the built `adapter_wamr.component.wasm` component. Since
/// commit 841f7b8 the adapter-wamr build recipe (`just
/// build-adapter-wamr`) uses bare `cargo build` + `wasm-tools
/// component new` — same shape adapter-wasm-cm uses — so the raw
/// `adapter_wamr.wasm` on disk is a bare core module and the
/// componentized artefact lives at `adapter_wamr.component.wasm`.
fn adapter_wamr_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WAMR") {
        return PathBuf::from(v);
    }
    // ADR-0029 Phase 4.6 (2026-08-28): this test was relocated from
    // `crates/adapter-wamr/tests/` into wasmos-runtime's own tests
    // tree to drain adapter-wamr's dev-dep on wasmtime +
    // wasmos-runtime. `CARGO_MANIFEST_DIR` now points at the
    // workspace root directly — no pops needed. Recipe builds
    // under `[profile.wasm-release]`; `release/` covers stale
    // pre-profile builds.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm_release =
        root.join("target/wasm32-unknown-unknown/wasm-release/adapter_wamr.component.wasm");
    if wasm_release.exists() {
        return wasm_release;
    }
    root.join("target/wasm32-unknown-unknown/release/adapter_wamr.component.wasm")
}

fn skip_if_missing(path: &Path) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: adapter_wamr.component.wasm not found at {}\n    build with: just build-adapter-wamr",
            path.display()
        );
        return true;
    }
    false
}

/// Spin up a `tokio-tungstenite`-backed WebSocket echo server on an
/// ephemeral 127.0.0.1 port. Each data frame (Text / Binary) is echoed
/// back verbatim; a client-initiated close is mirrored and terminates
/// the connection. Returns the socket address the client should target
/// with `ws://<addr>/`.
async fn spawn_ws_echo() -> std::net::SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(x) => x,
                Err(_) => return,
            };
            tokio::spawn(async move {
                let ws = match tokio_tungstenite::accept_async(stream).await {
                    Ok(w) => w,
                    Err(_) => return,
                };
                let (mut w, mut r) = ws.split();
                while let Some(next) = r.next().await {
                    let msg = match next {
                        Ok(m) => m,
                        Err(_) => return,
                    };
                    match msg {
                        Message::Text(_) | Message::Binary(_) => {
                            if w.send(msg).await.is_err() {
                                return;
                            }
                        }
                        Message::Close(cf) => {
                            let _ = w.send(Message::Close(cf)).await;
                            return;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    addr
}

/// Positional arg list for
/// `wasmos:runtime/websocket.connection.open(url, subprotocols, headers)`
/// as dynamic component `Val`s. Both option-typed args are passed as
/// `none` because the test doesn't need subprotocol negotiation or
/// extra headers to reach the echo server.
fn build_open_args(url: &str) -> Vec<Val> {
    vec![
        Val::String(url.to_string()),
        Val::Option(None),
        Val::Option(None),
    ]
}

fn text_frame(s: &str) -> Val {
    Val::Variant(
        "text".to_string(),
        Some(Box::new(Val::String(s.to_string()))),
    )
}

fn binary_frame(bytes: &[u8]) -> Val {
    Val::Variant(
        "binary".to_string(),
        Some(Box::new(Val::List(
            bytes.iter().map(|b| Val::U8(*b)).collect(),
        ))),
    )
}

/// Unwrap a `result<T, error>` returned from a dynamic component call
/// and hand back `T`. Panics with a diagnostic if the call surfaced
/// an `err` variant.
fn unwrap_result_value(v: &Val, ctx: &str) -> Val {
    let Val::Result(inner) = v else {
        panic!("{ctx}: expected Val::Result, got {v:?}");
    };
    match inner {
        Ok(Some(inner)) => (**inner).clone(),
        Ok(None) => Val::Tuple(vec![]),
        Err(Some(e)) => panic!("{ctx}: call returned err: {e:?}"),
        Err(None) => panic!("{ctx}: call returned err(none)"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_sandwich_roundtrips_text_and_binary_frames_through_adapter_wamr() {
    let adapter = adapter_wamr_path();
    if skip_if_missing(&adapter) {
        return;
    }

    let addr = spawn_ws_echo().await;
    let url = format!("ws://{addr}/");

    let engine = Engine::default();
    let component =
        Component::from_file(&engine, &adapter).expect("load adapter_wamr.component.wasm");

    // Same linker recipe as the adapter-wasm-cm sandwich test:
    // trap-stub every import baseline (in adapter-wamr's case that
    // catches all `host:wamr/*` imports the websocket path doesn't
    // touch), then layer real `wasmos:host/*` impls on top with
    // `allow_shadowing(true)` so the shadowing beats the trap-stub.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + wasmos:host/*");

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wamr");

    // Look up the wasmos:runtime/websocket instance export and its
    // resource functions by their canonical CM names.
    let ws_iface_idx = instance
        .get_export_index(&mut store, None, "wasmos:runtime/websocket@0.3.0")
        .expect("find wasmos:runtime/websocket@0.3.0 export");
    let open_idx = instance
        .get_export_index(&mut store, Some(&ws_iface_idx), "[static]connection.open")
        .expect("find [static]connection.open");
    let send_idx = instance
        .get_export_index(&mut store, Some(&ws_iface_idx), "[method]connection.send")
        .expect("find [method]connection.send");
    let recv_idx = instance
        .get_export_index(&mut store, Some(&ws_iface_idx), "[method]connection.recv")
        .expect("find [method]connection.recv");
    let close_idx = instance
        .get_export_index(&mut store, Some(&ws_iface_idx), "[method]connection.close")
        .expect("find [method]connection.close");

    let open = instance
        .get_func(&mut store, open_idx)
        .expect("get open func");
    let send = instance
        .get_func(&mut store, send_idx)
        .expect("get send func");
    let recv = instance
        .get_func(&mut store, recv_idx)
        .expect("get recv func");
    let close = instance
        .get_func(&mut store, close_idx)
        .expect("get close func");

    // -- open ---------------------------------------------------------
    let mut open_out = vec![Val::Bool(false)];
    open.call_async(&mut store, &build_open_args(&url), &mut open_out)
        .await
        .expect("call open");
    let conn = unwrap_result_value(&open_out[0], "open");
    let Val::Resource(_) = &conn else {
        panic!("open must return a resource handle; got {conn:?}");
    };

    // -- send text ----------------------------------------------------
    let mut out = vec![Val::Bool(false)];
    send.call_async(
        &mut store,
        &[conn.clone(), text_frame("hello wamr sandwich")],
        &mut out,
    )
    .await
    .expect("call send(text)");
    unwrap_result_value(&out[0], "send(text)");

    // -- recv text ----------------------------------------------------
    let mut out = vec![Val::Bool(false)];
    recv.call_async(&mut store, std::slice::from_ref(&conn), &mut out)
        .await
        .expect("call recv(text)");
    let text_echo = unwrap_result_value(&out[0], "recv(text)");
    let Val::Variant(tag, payload) = &text_echo else {
        panic!("expected variant<frame>, got {text_echo:?}");
    };
    assert_eq!(tag, "text", "expected text arm; got tag {tag:?}");
    let payload = payload.as_ref().expect("text arm carries payload");
    let Val::String(s) = payload.as_ref() else {
        panic!("text payload must be string; got {payload:?}");
    };
    assert_eq!(
        s, "hello wamr sandwich",
        "text frame must round-trip verbatim through adapter-wamr"
    );

    // -- send binary --------------------------------------------------
    let bin_payload: &[u8] = &[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x7F, 0xFF];
    let mut out = vec![Val::Bool(false)];
    send.call_async(
        &mut store,
        &[conn.clone(), binary_frame(bin_payload)],
        &mut out,
    )
    .await
    .expect("call send(binary)");
    unwrap_result_value(&out[0], "send(binary)");

    // -- recv binary --------------------------------------------------
    let mut out = vec![Val::Bool(false)];
    recv.call_async(&mut store, std::slice::from_ref(&conn), &mut out)
        .await
        .expect("call recv(binary)");
    let bin_echo = unwrap_result_value(&out[0], "recv(binary)");
    let Val::Variant(tag, payload) = &bin_echo else {
        panic!("expected variant<frame>, got {bin_echo:?}");
    };
    assert_eq!(tag, "binary", "expected binary arm; got tag {tag:?}");
    let payload = payload.as_ref().expect("binary arm carries payload");
    let Val::List(items) = payload.as_ref() else {
        panic!("binary payload must be list<u8>; got {payload:?}");
    };
    let echoed: Vec<u8> = items
        .iter()
        .map(|v| match v {
            Val::U8(b) => *b,
            other => panic!("binary payload element not u8: {other:?}"),
        })
        .collect();
    assert_eq!(
        echoed, bin_payload,
        "binary frame must round-trip byte-for-byte through adapter-wamr"
    );

    // -- close --------------------------------------------------------
    let mut out = vec![Val::Bool(false)];
    close
        .call_async(
            &mut store,
            &[
                conn,
                Val::Option(Some(Box::new(Val::U16(1000)))),
                Val::Option(None),
            ],
            &mut out,
        )
        .await
        .expect("call close");
    unwrap_result_value(&out[0], "close");
}
