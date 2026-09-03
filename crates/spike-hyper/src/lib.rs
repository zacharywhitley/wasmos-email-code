//! Case-2 feasibility spike — does hyper's HTTP/1 machinery compile
//! to wasm32-wasip2 and accept a hyper::rt::Read + Write adapter that
//! a wasi:io/streams driver can satisfy?
//!
//! Build:  `cargo build --release -p wasmos-spike-hyper --target wasm32-wasip2`
//!         (also builds natively as a rlib for the type-check-only check.)
//!
//! What this proves: the *codec* half — hyper's HTTP/1 parser +
//! serializer running in Wasm. It does NOT wire the codec to
//! `wasi:io/streams` yet — that adapter is `WasiIo` below, whose
//! `poll_read` / `poll_write` currently return `Pending` (i.e. it
//! type-checks against hyper's traits but doesn't actually move bytes).
//! Making those poll methods drive a real `input-stream::blocking-read`
//! / `output-stream::blocking-write-and-flush` is the mechanical next
//! step; the spike's whole purpose is to confirm the *shape* fits.
//!
//! To fully close the loop, `WasiIo` would need:
//!   * `poll_read` — subscribe to `input-stream` via `Pollable`, wire
//!     into a wstd-style executor's poll registration
//!   * `poll_write` — same with `output-stream`
//!   * an async executor at the top so `serve_connection(...).await`
//!     runs (wstd provides one).
//!
//! With both pieces landed, replacing `wasmos http serve`'s hyper
//! ("case 1", the current live path) with an in-Wasm hyper stack
//! becomes a swap-the-adapter change — no protocol code.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use http::{Method, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper::server::conn::http1;
use hyper::service::service_fn;

// ---------------------------------------------------------------------
// `WasiIo` — the shape hyper wants.
//
// This is where a real driver would call `input-stream::blocking-read`
// and `output-stream::blocking-write-and-flush` (via `Pollable`
// subscription for the async fit). For the compile spike we let both
// poll methods idle so we're really just proving hyper is happy to be
// handed something that isn't a tokio TcpStream.
// ---------------------------------------------------------------------

pin_project_lite::pin_project! {
    pub struct WasiIo {
        // Placeholders for the resource handles a real driver would
        // hold. Left as `()` in the spike; a live version stores
        // `wasi::io::streams::InputStream` and `OutputStream` here
        // and wires the pollables through in `poll_read`/`poll_write`.
        _input: (),
        _output: (),
    }
}

impl WasiIo {
    pub fn new() -> Self {
        Self { _input: (), _output: () }
    }
}

impl Read for WasiIo {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Pending
    }
}

impl Write for WasiIo {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<Result<usize, std::io::Error>> {
        Poll::Pending
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Poll::Ready(Ok(()))
    }
}

// ---------------------------------------------------------------------
// Prove hyper can build a serve-connection future over WasiIo.
// ---------------------------------------------------------------------

/// Build (but do not drive) the future that hyper produces for
/// `serve_connection(io, service_fn(handler))`. If this compiles,
/// hyper's HTTP/1 server accepts our I/O trait implementation — that's
/// the answer to the spike.
pub fn build_serve_future() -> impl Future<Output = Result<(), hyper::Error>> {
    let io = WasiIo::new();
    http1::Builder::new()
        .keep_alive(true)
        .serve_connection(io, service_fn(hello))
}

async fn hello(
    _req: hyper::Request<hyper::body::Incoming>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain")
        .body(Full::new(Bytes::from_static(b"hello from in-Wasm hyper\n")))
        .expect("valid response"))
}

// Also prove the http types compile — that's the smaller half. Useful
// as a fast smoke check if the full serve-future build breaks
// downstream and we need to bisect.
pub fn build_a_response() -> Response<Full<Bytes>> {
    Response::builder()
        .status(200)
        .header("x-spike", "compiled")
        .body(Full::new(Bytes::from_static(b"ok")))
        .expect("valid response")
}

pub fn methods_smoke() -> [Method; 5] {
    [Method::GET, Method::POST, Method::PUT, Method::DELETE, Method::PATCH]
}
