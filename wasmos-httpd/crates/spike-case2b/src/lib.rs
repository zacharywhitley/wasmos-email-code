//! Case-2b spike guest.
//!
//! Exports the bespoke `wasmos:http-duplex/server` world. The one
//! export — `serve(input, output) -> result<_, string>` — takes an
//! `input-stream` and `output-stream` pair, wraps them in `WasiIo`,
//! and drives hyper 1.11 HTTP/1 over the duplex until the connection
//! closes.
//!
//! Where `wasmos-spike-case2a` runs the same hyper stack over a
//! `wasi:sockets` listener the guest itself opens, this crate lets the
//! host own transport: the WasmOS CLI's `serve-duplex` subcommand
//! binds TCP, accepts sockets, and for each one calls
//! `wasmos:http-duplex/server.serve` with a fresh pair of
//! `wasi:io/streams` handles the host produces from the socket. Same
//! HTTP protocol engine, different boundary.
//!
//! Build: `cargo build --release -p wasmos-spike-case2b --target wasm32-wasip2`
//! Run:   `wasmos http serve-duplex \
//!             ./target/wasm32-wasip2/release/wasmos_spike_case2b.wasm \
//!             --listen 127.0.0.1:8090`
//!
//! then `curl http://127.0.0.1:8090/hello`.
//!
//! ## WebSocket echo (round-6 revisit trigger)
//!
//! `/ws` accepts an RFC 6455 WebSocket upgrade and echoes text/binary
//! frames back until the peer sends Close. This is the concrete case
//! that motivated case-2b's whole "guest owns the protocol engine"
//! framing: an upgraded WebSocket connection has state (frame
//! reassembly, ping/pong bookkeeping, close handshake) that outlives
//! any single request/response pair and can only be driven from wherever
//! the framing lives — here, inside the guest.
//!
//! The upgrade flow lifts the `hyper::upgrade::OnUpgrade` future out of
//! the service handler into a `Rc<RefCell<Option<_>>>` shared with the
//! outer `block_on` scope. hyper's `serve_connection().with_upgrades()`
//! resolves as soon as it sees the 101 response and hands the raw I/O
//! back through `Upgraded`; we then `.downcast::<WasiIo>()`, unwrap the
//! bare `wasi:io/streams` resources, and let tungstenite drive the
//! frame codec synchronously (via wasip2's `blocking_read` /
//! `blocking_write` `std::io::{Read, Write}` impls) — no async runtime
//! needed on that leg since this connection has exactly one task.

mod wasi_io;

use std::cell::RefCell;
use std::convert::Infallible;
use std::rc::Rc;

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper::{Request, Response, StatusCode};
use tungstenite::handshake::derive_accept_key;
use tungstenite::protocol::{Message, Role, WebSocket};

use crate::wasi_io::WasiIo;

// Generate the export bindings for the bespoke `wasmos:http-duplex`
// world. Every wasi:io/* interface is remapped to wasip2's already-
// published bindings so `WasiIo` (which takes
// `wasip2::io::streams::{InputStream, OutputStream}`) accepts exactly
// the types our `Guest::serve` receives — no conversion layer between
// generated and hand-written code.
wit_bindgen::generate!({
    path: "wit",
    world: "server",
    with: {
        "wasi:io/error@0.2.12": ::wasip2::io::error,
        "wasi:io/poll@0.2.12": ::wasip2::io::poll,
        "wasi:io/streams@0.2.12": ::wasip2::io::streams,
        "wasi:clocks/monotonic-clock@0.2.12": ::wasip2::clocks::monotonic_clock,
    },
});

struct Component;

impl Guest for Component {
    fn serve(
        input: ::wasip2::io::streams::InputStream,
        output: ::wasip2::io::streams::OutputStream,
    ) -> Result<(), String> {
        // Spin up wstd's block_on for the duration of one connection.
        // wstd's reactor uses the same `wasi:io/poll::poll` primitive
        // WasiIo subscribes to via `AsyncPollable`, so hyper's Read/
        // Write futures wake correctly whenever either stream half
        // reports ready.
        wstd::runtime::block_on(async move {
            let io = WasiIo::new(input, output);

            // Cross-scope slot for a pending WebSocket upgrade. The
            // service_fn handler runs inside hyper's connection driver;
            // when it detects a `/ws` upgrade request it stashes the
            // `OnUpgrade` future here and returns a 101 response.
            // hyper flushes the 101, transitions the connection into
            // upgraded state, resolves `.with_upgrades()`, and we then
            // pick the future up out here and drive the WebSocket echo
            // loop with sole ownership of the underlying streams.
            //
            // `Rc<RefCell<_>>` is fine (rather than Arc<Mutex<_>>):
            // wstd is single-threaded and the service_fn future is
            // polled in place by the same task that awaits the outer
            // connection future, so there's no cross-thread sharing.
            let upgrade_slot: Rc<RefCell<Option<OnUpgrade>>> =
                Rc::new(RefCell::new(None));

            {
                let slot_for_service = upgrade_slot.clone();
                let service = service_fn(move |req: Request<Incoming>| {
                    let slot = slot_for_service.clone();
                    async move {
                        if req.uri().path() == "/ws" && is_websocket_upgrade(&req) {
                            handle_ws_handshake(req, slot)
                        } else {
                            handle(req).await
                        }
                    }
                });

                http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(io, service)
                    .with_upgrades()
                    .await
                    .map_err(|e| e.to_string())?;
            }

            // After hyper's connection future resolves, check whether
            // the handler enqueued a WebSocket upgrade. If it did, take
            // ownership of the OnUpgrade future, await it to get the
            // raw `Upgraded` handle back, and run the echo loop until
            // Close.
            if let Some(on_upgrade) = upgrade_slot.borrow_mut().take() {
                let upgraded = on_upgrade
                    .await
                    .map_err(|e| format!("ws upgrade: {e}"))?;
                run_ws_echo(upgraded)?;
            }
            Ok(())
        })
    }
}

// Wire our `Guest` impl into the wasm export table for the world.
// The generated `export!` macro walks the world's exported items and
// emits `#[unsafe(no_mangle)]` shims that dispatch through
// `Component`.
export!(Component);

/// Tiny handler proving the round trip landed in-guest. Same routes
/// as case-2a so the smoke test transcript is directly comparable.
async fn handle(req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let (status, body) = match req.uri().path() {
        "/" | "/hello" => (
            StatusCode::OK,
            Bytes::from_static(b"hello from in-Wasm hyper (case-2b, host-owned TCP)\n"),
        ),
        "/health" => (StatusCode::OK, Bytes::from_static(b"ok\n")),
        _ => (StatusCode::NOT_FOUND, Bytes::from_static(b"not found\n")),
    };
    Ok(Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(body))
        .expect("valid response"))
}

/// RFC 6455 §4.2.1: an upgrade request must carry `Upgrade: websocket`
/// (case-insensitive), a `Connection` header whose comma-delimited
/// tokens include `Upgrade`, and a `Sec-WebSocket-Key`. We deliberately
/// don't check version/protocol/extensions here — the spike only cares
/// about proving the round trip.
fn is_websocket_upgrade(req: &Request<Incoming>) -> bool {
    let headers = req.headers();
    let upgrade_ok = headers
        .get(hyper::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);
    let connection_ok = headers
        .get(hyper::header::CONNECTION)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        })
        .unwrap_or(false);
    let has_key = headers.contains_key(hyper::header::SEC_WEBSOCKET_KEY);
    upgrade_ok && connection_ok && has_key
}

/// Build the 101 response and hand the pending `OnUpgrade` future to
/// the outer scope for post-response processing. `hyper::upgrade::on`
/// pulls the `OnUpgrade` extension off the request; storing it and
/// returning the 101 lets hyper (a) flush the switching-protocols
/// response, (b) surface the raw `Upgraded` to that future once the
/// connection transitions.
fn handle_ws_handshake(
    mut req: Request<Incoming>,
    slot: Rc<RefCell<Option<OnUpgrade>>>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    // Compute Sec-WebSocket-Accept = base64(sha1(key || WS_GUID)).
    // tungstenite exports the exact function so we don't hand-roll SHA1
    // in the guest.
    let accept = match req
        .headers()
        .get(hyper::header::SEC_WEBSOCKET_KEY)
        .map(|v| v.as_bytes().to_owned())
    {
        Some(key) => derive_accept_key(&key),
        None => {
            // Belt-and-suspenders — `is_websocket_upgrade` already
            // gated on this. If the header disappeared between check
            // and use, prefer a clean 400 over a panic.
            return Ok(Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header("content-type", "text/plain; charset=utf-8")
                .body(Full::new(Bytes::from_static(b"missing Sec-WebSocket-Key\n")))
                .expect("valid response"));
        }
    };

    // Register the pending upgrade *before* returning the 101. Hyper
    // resolves the OnUpgrade future once it has drained the response
    // and yielded control of the socket back to us; if we forgot to
    // stash it, the connection would still upgrade but the guest would
    // never learn of it.
    *slot.borrow_mut() = Some(hyper::upgrade::on(&mut req));

    let resp = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(hyper::header::UPGRADE, "websocket")
        .header(hyper::header::CONNECTION, "Upgrade")
        .header(hyper::header::SEC_WEBSOCKET_ACCEPT, accept)
        .body(Full::new(Bytes::new()))
        .expect("valid 101 response");
    Ok(resp)
}

/// Drive the WebSocket echo loop until the peer closes.
///
/// After hyper's upgrade completes the raw I/O is our `WasiIo` again;
/// `downcast::<WasiIo>()` returns the adapter plus any bytes hyper
/// had already read past the request-line boundary (`read_buf`). We
/// unwrap `WasiIo` back to the bare `wasi:io/streams` resources and
/// hand them, together with the leftover buffer, to a tiny
/// `SyncStreams` wrapper that implements `std::io::{Read, Write}` on
/// top of `blocking_read` / `blocking_write`. That's what tungstenite's
/// sync API expects, and it's cheap here because one WebSocket
/// connection has exactly one task — nothing to multiplex against, so
/// blocking is the natural shape.
fn run_ws_echo(upgraded: hyper::upgrade::Upgraded) -> Result<(), String> {
    let parts = upgraded
        .downcast::<WasiIo>()
        .map_err(|_| "ws upgrade did not surface WasiIo".to_string())?;
    let (istream, ostream) = parts.io.into_streams();
    let sync_io = ws_io::SyncStreams::new(parts.read_buf, istream, ostream);
    let mut ws = WebSocket::from_raw_socket(sync_io, Role::Server, None);

    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                ws.send(Message::Text(t)).map_err(|e| format!("ws send text: {e}"))?;
            }
            Ok(Message::Binary(b)) => {
                ws.send(Message::Binary(b))
                    .map_err(|e| format!("ws send binary: {e}"))?;
            }
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {
                // tungstenite auto-queues a pong reply to any received
                // ping and flushes it on the next read/write/flush —
                // nothing for us to do here.
            }
            Ok(Message::Close(frame)) => {
                // Complete the closing handshake: send our own Close
                // (tungstenite may already have queued one), flush, and
                // then break out.
                let _ = ws.close(frame);
                let _ = ws.flush();
                break;
            }
            Ok(Message::Frame(_)) => {
                // Raw frame variant is only produced when the caller
                // uses low-level frame APIs — never from `read()`.
                // Ignore defensively.
            }
            Err(tungstenite::Error::ConnectionClosed)
            | Err(tungstenite::Error::AlreadyClosed) => break,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                ) =>
            {
                break;
            }
            Err(e) => return Err(format!("ws read: {e}")),
        }
    }
    Ok(())
}

mod ws_io {
    //! Minimal `std::io::{Read, Write}` adapter over a
    //! `wasi:io/streams` duplex, used only after HTTP upgrade — hyper
    //! is out of the picture and this connection has one task, so
    //! wasip2's `blocking_read` / `blocking_write` are the natural
    //! surface: no reactor, no `AsyncPollable`, just synchronous frame
    //! I/O for tungstenite. Any bytes hyper had already read past the
    //! request boundary are prepended via `read_buf`.
    use std::io::{self, Read, Write};

    use hyper::body::Bytes;
    use wasip2::io::streams::{InputStream, OutputStream};

    pub struct SyncStreams {
        // Hyper may have buffered bytes it read speculatively past the
        // headers; RFC-compliant WS clients wait for 101 before sending
        // frames so this is almost always empty, but we drain it first
        // to keep frame reassembly correct in the pathological case.
        read_buf: Bytes,
        input: InputStream,
        output: OutputStream,
    }

    impl SyncStreams {
        pub fn new(read_buf: Bytes, input: InputStream, output: OutputStream) -> Self {
            Self {
                read_buf,
                input,
                output,
            }
        }
    }

    impl Read for SyncStreams {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.read_buf.is_empty() {
                let n = buf.len().min(self.read_buf.len());
                buf[..n].copy_from_slice(&self.read_buf[..n]);
                let _ = self.read_buf.split_to(n);
                return Ok(n);
            }
            // Delegates to wasip2's `impl io::Read for InputStream`,
            // which calls `blocking_read` under the hood and reports
            // `StreamError::Closed` as EOF (`Ok(0)`). Use fully
            // qualified syntax because `InputStream` also has an
            // inherent `read(&self, len: u64)` method that would
            // otherwise shadow the trait one via method resolution.
            <InputStream as Read>::read(&mut self.input, buf)
        }
    }

    impl Write for SyncStreams {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            // wasip2's `impl io::Write for OutputStream` polls
            // `check_write`, blocks on the pollable if the peer isn't
            // draining, and writes as much as fits in one permit.
            // Fully qualified for the same shadowing reason as `read`.
            <OutputStream as Write>::write(&mut self.output, buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            <OutputStream as Write>::flush(&mut self.output)
        }
    }
}
