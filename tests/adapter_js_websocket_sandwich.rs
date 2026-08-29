//! End-to-end sandwich test for adapter-js's WebSocket capability
//! stack (ADR-0007 §Rollout step 4/5 — browser + Cloudflare Workers
//! lanes).
//!
//! Structural mirror of root `tests/e2e_sandwich_websocket.rs` which
//! drives adapter-wasm-cm; this variant drives the adapter-js
//! component and proves the Layer-2 `WebsocketGuest` impl in
//! `crates/adapter-js/src/lib.rs` forwards frame ops through
//! `wasmos:host/websocket` correctly.
//!
//! Composition chain executed by the test:
//!
//! ```text
//! wasmtime driver (dynamic Val API)
//!   -> wasmos:runtime/websocket.connection.open / send / recv / close
//!     -> adapter-js's WebsocketGuest impl (Layer 2, this crate)
//!       -> wasmos:host/websocket (Layer 1)
//!         -> wasmos-runtime's tungstenite-in-spawn_blocking impl
//!           -> local tokio-tungstenite echo server on 127.0.0.1
//! ```
//!
//! ## Why a wasmtime driver, not a JS host
//!
//! adapter-js is a WASM guest that IMPORTS from `host:js/*` (engine /
//! store / component / features / workers) in production — those
//! imports are satisfied by `@tegmentum/wasmos-host-js` at deploy
//! time on browsers / Deno / Node / Workers. There is no offline
//! Rust-side JS runtime in this repo, so a true "in-JS-host" sandwich
//! can't run under `cargo test`. What we CAN do — and what this test
//! does — is trap-stub the `host:js/*` imports (the WebSocket path
//! never calls them) and satisfy `wasmos:host/websocket` from the
//! same native `tungstenite` Layer-1 primitive the wasmtime backend
//! uses. That exercises the exact adapter-js .wasm bytes that will
//! ship, over the exact ABI JS hosts wire up, without needing a JS
//! runtime.
//!
//! ## Test runner
//!
//! Standard `cargo test -p adapter-js`. The wasm component must be
//! pre-built (`cargo component build --release -p adapter-js`); the
//! test auto-skips with a diagnostic if `adapter_js.wasm` is missing.
//! `WASMOS_ADAPTER_JS` env var overrides the default lookup path.
//!
//! No network calls to real hosts — the echo server binds ephemeral
//! `127.0.0.1:0`.

use std::path::{Path, PathBuf};

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use wasmos_runtime::internal::HostState;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

fn adapter_js_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_JS") {
        return PathBuf::from(v);
    }
    // `cargo component build --release -p adapter-js` writes the
    // componentized artefact under wasm32-wasip1 (cargo-component
    // 0.21.1 uses wasip1 as its build target). CARGO_MANIFEST_DIR
    // points at `crates/adapter-js/`; the built artefact lives at the
    // workspace `target/`, so walk up two directories.
    // ADR-0029 Phase 4.6 (2026-08-28): this test was relocated from
    // `crates/adapter-js/tests/` into wasmos-runtime's own tests
    // tree to drain adapter-js's dev-dep on wasmtime +
    // wasmos-runtime. `CARGO_MANIFEST_DIR` now points at the
    // workspace root directly — no pops needed.
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("target/wasm32-wasip1/release/adapter_js.wasm");
    p
}

fn skip_if_missing(path: &Path) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: adapter_js.wasm not found at {}\n    build with: cargo component build --release -p adapter-js",
            path.display()
        );
        return true;
    }
    false
}

/// Spin up a `tokio-tungstenite`-backed WebSocket echo server on an
/// ephemeral 127.0.0.1 port. Each incoming data frame is echoed back
/// verbatim; a client-initiated close is mirrored and terminates the
/// connection. Returns the socket address the client should target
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
                        _ => {} // ignore ping / pong / raw frame
                    }
                }
            });
        }
    });
    addr
}

fn build_open_args(url: &str) -> Vec<Val> {
    vec![
        Val::String(url.to_string()),
        Val::Option(None), // subprotocols
        Val::Option(None), // headers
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
async fn adapter_js_websocket_sandwich_roundtrips_text_and_binary_frames() {
    let adapter = adapter_js_path();
    if skip_if_missing(&adapter) {
        return;
    }

    let addr = spawn_ws_echo().await;
    let url = format!("ws://{addr}/");

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-js");

    // Same linker recipe as the wasm-cm sandwich test:
    //   1. baseline: trap-stub every unknown import — that turns the
    //      adapter's `host:js/*` imports into runtime traps if hit
    //      (they aren't, along the WebSocket path);
    //   2. layer the real `wasmos:host/*` (http + websocket + timers +
    //      host:wasmtime GC hooks) impls from wasmos-runtime on top,
    //      shadowing the trap stubs for those specific import ids;
    //   3. wasi:cli / wasi:filesystem etc. via caps::wasi_p2 — same
    //      pattern; adapter-js doesn't actually import them today but
    //      the recipe stays uniform.
    let mut linker: Linker<HostState> = Linker::new(&engine);
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + wasmos:host/*");
    let _ = wasmos_runtime::internal::caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-js");

    // Look up the wasmos:runtime/websocket instance export and its
    // resource functions via the dynamic component API.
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
        &[conn.clone(), text_frame("hello adapter-js")],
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
    assert_eq!(s, "hello adapter-js", "text frame must round-trip verbatim");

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
