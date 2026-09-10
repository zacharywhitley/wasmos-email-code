//! End-to-end sandwich test for the WebSocket capability stack
//! (ADR-0007).
//!
//! Proves the wasm-cm Layer-2 `WebsocketGuest` impl in
//! adapter-wasm-cm.wasm forwards `wasmos:runtime/websocket` calls
//! through `wasmos:host/websocket` into wasmos-runtime's
//! `tungstenite`-inside-`spawn_blocking` implementation, and that
//! frames round-trip byte-for-byte against a real ws:// echo server:
//!
//! ```text
//! wasmtime driver (dynamic Val API)
//!   -> wasmos:runtime/websocket.connection.open / send / recv / close
//!     -> adapter-wasm-cm's WebsocketGuest impl (Layer 2)
//!       -> wasmos:host/websocket (Layer 1)
//!         -> wasmos-runtime's tungstenite impl
//!           -> local tokio-tungstenite echo server on 127.0.0.1
//! ```
//!
//! Two frames are exercised: a text frame (`"hello sandwich"`) and a
//! binary frame (`[0xDE, 0xAD, 0xBE, 0xEF]`). Both must arrive back
//! byte-for-byte with their type-tag preserved.
//!
//! Skipped if `adapter_wasm_cm.component.wasm` isn't on disk (build
//! via `just build-adapter-wasm-cm`). Env override:
//! `WASMOS_ADAPTER_WASM_CM` — path to the componentized adapter.

use std::path::PathBuf;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use wasmos_runtime::internal::{caps, HostState};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

fn adapter_wasm_cm_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WASM_CM") {
        return PathBuf::from(v);
    }
    // The recipe builds under `[profile.wasm-release]` so
    // `wasm-release/` is the canonical output dir. The `release/`
    // fallback covers users with a stale pre-profile build.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm_release =
        root.join("target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm");
    if wasm_release.exists() {
        return wasm_release;
    }
    root.join("target/wasm32-unknown-unknown/release/adapter_wasm_cm.component.wasm")
}

fn skip_if_missing(path: &PathBuf) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: adapter_wasm_cm.component.wasm not found at {}\n    build with: just build-adapter-wasm-cm",
            path.display()
        );
        return true;
    }
    false
}

/// Spin up a `tokio-tungstenite`-backed WebSocket echo server on an
/// ephemeral 127.0.0.1 port. Each incoming frame is echoed back
/// verbatim. Returns the socket address the client should target with
/// `ws://<addr>/`.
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
                        // Echo data frames verbatim.
                        Message::Text(_) | Message::Binary(_) => {
                            if w.send(msg).await.is_err() {
                                return;
                            }
                        }
                        // Client-initiated close: mirror back and exit.
                        Message::Close(cf) => {
                            let _ = w.send(Message::Close(cf)).await;
                            return;
                        }
                        _ => {} // ignore ping / pong / raw frame
                    }
                }
            });
        }
    });
    addr
}

/// Build the arg list for
/// `wasmos:runtime/websocket.connection.open(url, subprotocols, headers)`
/// as dynamic component `Val`s. All three args are positional in
/// wit-bindgen's static-method ABI. `subprotocols` and `headers` are
/// passed as `none` here — the test doesn't need them.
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
        Err(Some(e)) => panic!("{ctx}: fetch returned err: {e:?}"),
        Err(None) => panic!("{ctx}: fetch returned err(none)"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn websocket_sandwich_roundtrips_text_and_binary_frames() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(&adapter) {
        return;
    }

    let addr = spawn_ws_echo().await;
    let url = format!("ws://{addr}/");

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    // Same linker recipe as the HTTP sandwich test — trap-stub anything
    // the WebSocket path doesn't functionally touch, then layer the
    // real `wasmos:host/*` impls on top. Sandwich composition via `wac`
    // isn't needed for the middle-layer test.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + wasmos:host/*");
    let _ = caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasm-cm");

    // Look up the wasmos:runtime/websocket instance export and its
    // resource functions.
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
        &[conn.clone(), text_frame("hello sandwich")],
        &mut out,
    )
    .await
    .expect("call send(text)");
    unwrap_result_value(&out[0], "send(text)");

    // -- recv text ----------------------------------------------------
    let mut out = vec![Val::Bool(false)];
    recv.call_async(&mut store, &[conn.clone()], &mut out)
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
    assert_eq!(s, "hello sandwich", "text frame must round-trip verbatim");

    // -- send binary --------------------------------------------------
    let bin_payload: &[u8] = &[0xDE, 0xAD, 0xBE, 0xEF];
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
    recv.call_async(&mut store, &[conn.clone()], &mut out)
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
        "binary frame must round-trip byte-for-byte"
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
