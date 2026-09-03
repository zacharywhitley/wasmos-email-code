//! Case-2a spike entry point.
//!
//! A hyper 1.11 HTTP/1 server compiled into a `wasi:cli/command`
//! component. Binds a TCP listener via `wasi:sockets/tcp`, accepts
//! forever, and spawns a hyper `serve_connection` future per accepted
//! socket. The bytes hyper reads/writes go through `WasiIo`, which
//! implements `hyper::rt::Read + Write` over the raw `wasi:io/streams`
//! resources handed back by `accept`.
//!
//! Purpose: prove the "TCP-inside-Wasm" shape (case 2a from the round-3
//! investigation) builds and runs. If this component starts listening
//! and answers a curl, hyper + wstd's reactor + wasi:sockets compose
//! cleanly and the whole HTTP stack lives inside the guest — no host
//! wasi:http, no host TCP terminator.
//!
//! Build: `cargo build --release -p wasmos-spike-case2a --target wasm32-wasip2`
//! Run:   `wasmtime -S cli -S inherit-network -S tcp \
//!            target/wasm32-wasip2/release/wasmos_spike_case2a.wasm`
//!
//! then `curl http://127.0.0.1:8080/hello`.

mod tcp;
mod wasi_io;

use std::convert::Infallible;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};

use crate::tcp::TcpListener;
use crate::wasi_io::WasiIo;

const LISTEN_ADDR: &str = "0.0.0.0:8080";

#[wstd::main]
async fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind(LISTEN_ADDR).await?;
    let local = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| LISTEN_ADDR.to_string());
    println!("wasmos-spike-case2a listening on {local}");
    println!("try: curl http://{local}/hello");

    loop {
        let conn = match listener.accept().await {
            Ok(conn) => conn,
            Err(err) => {
                eprintln!("accept error: {err}");
                continue;
            }
        };

        // One task per connection. Detach so the task keeps running
        // after we go back to accept.
        wstd::runtime::spawn(async move {
            let io = WasiIo::new(conn);
            if let Err(err) = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(io, service_fn(handle))
                .await
            {
                // Not fatal — connection errors are expected (client
                // hang-ups, protocol violations, etc.).
                eprintln!("serve_connection error: {err}");
            }
        })
        .detach();
    }
}

/// Tiny handler proving the round trip actually landed in-guest. Any
/// hyper `Service` shape would work here; we keep the routing trivial
/// so the spike is about the plumbing, not the application.
async fn handle(req: Request<hyper::body::Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let (status, body) = match req.uri().path() {
        "/" | "/hello" => (
            StatusCode::OK,
            Bytes::from_static(b"hello from in-Wasm hyper (case-2a)\n"),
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
