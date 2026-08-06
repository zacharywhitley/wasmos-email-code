//! Tiny in-process HTTP server used across the per-capability test
//! suites to assert on the exact requests the clients send.
//!
//! Deliberately hand-rolled hyper (not `wiremock`) — the workspace
//! already links hyper for the same purpose in `tests/e2e_wasmos_host.rs`
//! and `crates/host-wamr`, so reusing that stack keeps the workspace on
//! one HTTP test server rather than adding a new mock library.
//!
//! Contract:
//!
//! * [`run_mock_worker`] spawns a hyper server on `127.0.0.1:0`,
//!   returns its base URL, and installs the caller's handler for every
//!   inbound request.
//! * The handler is called with a decoded [`MockRequest`] (method +
//!   path + query + body). It returns a [`MockResponse`] the server
//!   serializes back to the client.
//! * The returned [`ShutdownGuard`] shuts the server down when dropped
//!   — tests hold it in a `_guard` binding so the server outlives the
//!   test's client calls but tears down cleanly at end-of-scope.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// One decoded incoming request the mock server hands to the caller's
/// handler.
#[derive(Debug, Clone)]
pub struct MockRequest {
    /// HTTP method — `"GET"`, `"PUT"`, `"POST"`, `"DELETE"`.
    pub method: String,
    /// Path only — the leading `/platform/...`, without any query.
    pub path: String,
    /// URL-encoded query string if present. Passed through verbatim
    /// so the test can assert on exact encoding.
    pub query: Option<String>,
    /// Full request body bytes.
    pub body: Vec<u8>,
}

/// One outgoing response the mock server sends back.
#[derive(Debug, Clone)]
pub struct MockResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
    /// Content-Type header. Kept static-str to keep the shape
    /// zero-cost — tests only ever want `"application/json"` or a
    /// couple of well-known other values.
    pub content_type: &'static str,
}

impl MockResponse {
    /// A 204-shaped empty response.
    #[must_use]
    pub fn empty_2xx() -> Self {
        Self {
            status: 200,
            body: Vec::new(),
            content_type: "application/octet-stream",
        }
    }

    /// A 200-shaped JSON response.
    #[must_use]
    pub fn json(body: String) -> Self {
        Self {
            status: 200,
            body: body.into_bytes(),
            content_type: "application/json",
        }
    }
}

/// Handle returned by [`run_mock_worker`]; drop it to shut the server
/// down.
pub struct ShutdownGuard {
    _tx: oneshot::Sender<()>,
    _handle: JoinHandle<()>,
}

/// Spawn a mock worker on `127.0.0.1:0` with `handler` installed for
/// every inbound request. Returns the base URL (`http://127.0.0.1:<port>`)
/// and a [`ShutdownGuard`].
///
/// The handler must be `Fn` + `Send + Sync + 'static` because hyper's
/// service_fn requires it — the mock server calls it once per inbound
/// request. Tests that need to capture per-request state pass a
/// closure with `move` and read the mock's assertions inside the
/// closure directly (as opposed to communicating out via a channel).
pub async fn run_mock_worker<F>(handler: F) -> (String, ShutdownGuard)
where
    F: Fn(MockRequest) -> MockResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock worker to 127.0.0.1:0");
    let addr: SocketAddr = listener.local_addr().expect("local_addr");
    let base_url = format!("http://{addr}");

    let (tx, mut rx) = oneshot::channel::<()>();
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let Ok((stream, _peer)) = accept else { break };
                    let io = TokioIo::new(stream);
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        // One request per connection is enough for the
                        // tests here; every client call opens a fresh
                        // connection (reqwest reuses on the client
                        // side but the mock does not need to care).
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let handler = handler.clone();
                            async move { Ok::<_, Infallible>(dispatch(req, handler).await) }
                        });
                        let _ = http1::Builder::new().serve_connection(io, svc).await;
                    });
                }
            }
        }
    });

    (
        base_url,
        ShutdownGuard {
            _tx: tx,
            _handle: handle,
        },
    )
}

async fn dispatch<F>(
    req: Request<Incoming>,
    handler: Arc<F>,
) -> Response<Full<Bytes>>
where
    F: Fn(MockRequest) -> MockResponse + Send + Sync + 'static,
{
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(str::to_string);
    let body_bytes = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes().to_vec())
        .unwrap_or_default();

    let mock_req = MockRequest {
        method,
        path,
        query,
        body: body_bytes,
    };
    let mock_resp = handler(mock_req);

    let mut builder = Response::builder()
        .status(mock_resp.status)
        .header("content-type", mock_resp.content_type);
    // Explicit content-length keeps hyper from chunk-encoding an
    // empty body — the reqwest client's connection-pool reuse depends
    // on getting a clean response back.
    builder = builder.header("content-length", mock_resp.body.len().to_string());
    builder
        .body(Full::new(Bytes::from(mock_resp.body)))
        .expect("build mock response")
}
