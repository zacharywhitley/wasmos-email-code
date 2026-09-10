//! ADR 0004 Layer-1 wasmos:host/http-streaming primitive — direct
//! Rust-level tests.
//!
//! Exercises `wasmos_runtime::http_streaming::fetch_streaming` — the
//! reqwest-async pump that backs the (not-yet-WIT-wired) Layer-1
//! `wasmos:host/http-streaming.fetch` primitive per ADR-0003
//! §Streaming. Tests below hit a hyper server bound to 127.0.0.1:0
//! that hand-chunks its response so we can prove:
//!
//! 1. Response headers arrive BEFORE any body byte (eager-headers
//!    semantics the WIT promises).
//! 2. Body chunks arrive incrementally — reading N chunks from the
//!    stream returns after each chunk, not after the whole body.
//! 3. A GET with no body works (empty request body stream).
//! 4. A POST with a real body streams the request too (server echoes,
//!    round-trip is exact).
//!
//! The WIT-wiring path (Host trait impl over
//! `wasmtime::component::HostStream<u8>` / `HostFuture<T>`) is
//! stubbed pending wasmtime's public stream/future host surface —
//! see `src/http_streaming.rs` module docs. Once that lands, these
//! same test cases port to the WIT boundary by swapping the direct
//! Rust call for a linker-driven `fetch` invocation.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{combinators::BoxBody, BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper::{Request as HyperReq, Response as HyperResp};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::sleep;

use wasmos_runtime::http_streaming::{
    body_from_bytes, empty_body, fetch_streaming, StreamingRequest,
};
use wasmos_runtime::wasmos::runtime::types::ErrorCategory;

// -----------------------------------------------------------------
// Chunking test server.
//
// For GET /chunked-body it returns 3 chunks with a short delay
// between each so the client can observe incremental delivery.
// For POST /echo it echoes the request body back in one chunk.
// -----------------------------------------------------------------

async fn spawn_test_server() -> SocketAddr {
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
            let io = TokioIo::new(stream);
            let svc = service_fn(handle);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });
    addr
}

async fn handle(
    req: HyperReq<Incoming>,
) -> Result<HyperResp<BoxBody<Bytes, Infallible>>, Infallible> {
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/chunked-body") => {
            // Push three chunks with delay between them so the reader
            // provably sees them one at a time.
            let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(4);
            tokio::spawn(async move {
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-1|"))))
                    .await;
                sleep(Duration::from_millis(30)).await;
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-2|"))))
                    .await;
                sleep(Duration::from_millis(30)).await;
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-3"))))
                    .await;
            });
            let body_stream = tokio_stream::wrappers::ReceiverStream::new(rx);
            let body = BodyExt::boxed(StreamBody::new(body_stream));
            Ok(HyperResp::builder()
                .status(200)
                .header("x-source", "chunked")
                .body(body)
                .unwrap())
        }
        ("POST", "/echo") => {
            let body_bytes = req
                .into_body()
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_default();
            let body = http_body_util::Full::new(body_bytes)
                .map_err(|_: Infallible| unreachable!())
                .boxed();
            Ok(HyperResp::builder()
                .status(200)
                .header("x-source", "echo")
                .body(body)
                .unwrap())
        }
        _ => Ok(HyperResp::builder()
            .status(404)
            .body(http_body_util::Empty::<Bytes>::new().boxed())
            .unwrap()),
    }
}

// -----------------------------------------------------------------
// Tests
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn streaming_get_delivers_headers_before_body_and_chunks_incrementally() {
    let addr = spawn_test_server().await;
    let url = format!("http://{addr}/chunked-body");

    let req = StreamingRequest {
        method: "GET".into(),
        url,
        headers: vec![],
        timeout_ns: 5_000_000_000,
    };

    // Send should resolve as soon as headers land — well before the
    // server has finished emitting all three body chunks (60ms of
    // sleep total between them).
    let t_start = Instant::now();
    let mut resp = fetch_streaming(req, empty_body())
        .await
        .expect("streaming fetch must succeed");
    let headers_at = t_start.elapsed();

    assert_eq!(resp.status, 200, "expected 200 from chunking server");
    let source: Vec<u8> = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("x-source"))
        .map(|(_, v)| v.clone())
        .expect("x-source header must be delivered eagerly");
    assert_eq!(source, b"chunked".to_vec(), "source header round-trips");

    // Headers should arrive well within the 60ms of server chunk
    // spacing. Even a slow CI box shouldn't take that long to send
    // headers when the total content is <100B.
    assert!(
        headers_at < Duration::from_millis(200),
        "headers took too long: {:?} — server sleeps 60ms between chunks, so \
         reading headers > 200ms suggests we're waiting for the whole body",
        headers_at,
    );

    // Now drain the body chunk-by-chunk and confirm we see them
    // arrive with time between them (not all buffered up in the
    // reqwest layer).
    let mut chunks: Vec<(Vec<u8>, Duration)> = Vec::new();
    while let Some(next) = resp.body.next().await {
        let bytes = next.expect("no mid-body error in this test");
        chunks.push((bytes.to_vec(), t_start.elapsed()));
    }

    assert!(
        chunks.len() >= 2,
        "expected at least 2 body chunks (server sends 3), got {}",
        chunks.len(),
    );

    // Full body is chunk-1|chunk-2|chunk-3. Reassemble and check.
    let assembled: Vec<u8> = chunks.iter().flat_map(|(b, _)| b.iter().copied()).collect();
    assert_eq!(
        assembled,
        b"chunk-1|chunk-2|chunk-3".to_vec(),
        "body reassembles correctly, got {:?}",
        String::from_utf8_lossy(&assembled),
    );

    // First-chunk vs last-chunk timing should span at least ~40ms
    // (server sleeps 30ms between each of 3 chunks — so first-to-last
    // is roughly 60ms in theory, allow slack for scheduling). If they
    // all arrive in <10ms, reqwest is buffering the whole body and
    // our streaming isn't actually streaming.
    let first = chunks.first().unwrap().1;
    let last = chunks.last().unwrap().1;
    let spread = last.saturating_sub(first);
    assert!(
        spread >= Duration::from_millis(20),
        "chunks arrived too close together ({:?} spread) — \
         streaming may be buffered. first={:?} last={:?}",
        spread,
        first,
        last,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_post_round_trips_body_via_echo() {
    let addr = spawn_test_server().await;
    let url = format!("http://{addr}/echo");

    let payload = b"hello-streaming-post".to_vec();
    let req = StreamingRequest {
        method: "POST".into(),
        url,
        headers: vec![(
            "content-type".to_string(),
            b"application/octet-stream".to_vec(),
        )],
        timeout_ns: 5_000_000_000,
    };

    let mut resp = fetch_streaming(req, body_from_bytes(payload.clone()))
        .await
        .expect("streaming POST must succeed");
    assert_eq!(resp.status, 200);

    let mut collected: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.body.next().await {
        collected.extend_from_slice(&chunk.expect("no mid-body error"));
    }
    assert_eq!(
        collected, payload,
        "echoed body must round-trip the sent body",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_rejects_bad_method_with_invalid_argument() {
    let req = StreamingRequest {
        method: "BAD METHOD".into(),
        url: "http://127.0.0.1:0/unused".into(),
        headers: vec![],
        timeout_ns: 0,
    };
    let err = fetch_streaming(req, empty_body())
        .await
        .expect_err("bad method must be rejected");
    assert!(
        matches!(err.category, ErrorCategory::InvalidArgument),
        "expected invalid-argument, got {:?}: {}",
        err.category,
        err.message,
    );
}
