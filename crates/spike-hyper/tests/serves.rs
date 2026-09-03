//! Prove hyper actually serves an HTTP/1 request when handed an
//! I/O type shaped like `hyper::rt::Read + Write` — the same shape a
//! wasi:io/streams-backed `WasiIo` will present.
//!
//! Uses `hyper_util::rt::TokioIo` (the canonical tokio→hyper::rt bridge)
//! over `tokio::io::duplex()`. Same three-hop shape a real driver would
//! present, minus the wasi:io resource plumbing.

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn echo_method_and_path(
    req: hyper::Request<hyper::body::Incoming>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let body = format!("{method} {path}\n");
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(body)))
        .unwrap())
}

/// Drive hyper server on one end of a duplex pipe; feed it an HTTP/1
/// request on the other, read the response bytes back.
async fn round_trip(request: &[u8]) -> String {
    let (server_side, client_side) = tokio::io::duplex(4096);
    let io = TokioIo::new(server_side);

    let server_fut = async move {
        http1::Builder::new()
            .keep_alive(false)
            .serve_connection(io, service_fn(echo_method_and_path))
            .await
            .expect("serve_connection");
    };

    let client_fut = async move {
        let (mut r, mut w) = tokio::io::split(client_side);
        w.write_all(request).await.expect("write request");
        w.flush().await.expect("flush write half");
        let mut response = Vec::new();
        r.read_to_end(&mut response).await.expect("read response");
        drop(w);
        response
    };

    let (_, response) = tokio::join!(server_fut, client_fut);
    String::from_utf8_lossy(&response).into_owned()
}

// The three shapes below all round-trip through the duplex + `Connection: close`
// setup. The trick is *not* to call `shutdown()` on the client's write half after
// sending the request: hyper 1.11's server treats an EOF while the connection
// still has any non-`Init` reading/writing state as `IncompleteMessage`
// (see `Conn::mid_message_detect_eof` in `hyper::proto::h1::conn`). We instead
// hold the write half open until the server closes its side after the response.
// Chunked "accidentally" survived shutdown because the extra chunk-decoding work
// let write-side state advance to `KeepAlive` before EOF was polled, so
// `try_keep_alive` had already closed both halves — GET/CL-POST hit EOF one poll
// earlier and errored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hyper_serves_chunked_post_over_duplex() {
    let req = b"POST /chunky HTTP/1.1\r\n\
                Host: spike\r\n\
                Transfer-Encoding: chunked\r\n\
                Connection: close\r\n\r\n\
                5\r\nhello\r\n\
                6\r\n world\r\n\
                0\r\n\r\n";
    let text = round_trip(req).await;
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "got:\n{text}");
    assert!(text.ends_with("POST /chunky\n"), "got:\n{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hyper_serves_http11_get_over_duplex() {
    let text = round_trip(
        b"GET /hello HTTP/1.1\r\nHost: spike\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "got:\n{text}");
    assert!(text.ends_with("GET /hello\n"), "got:\n{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hyper_serves_post_with_body_over_duplex() {
    let req = b"POST /submit HTTP/1.1\r\nHost: spike\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
    let text = round_trip(req).await;
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "got:\n{text}");
    assert!(text.ends_with("POST /submit\n"), "got:\n{text}");
}
