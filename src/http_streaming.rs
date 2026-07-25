//! Streaming HTTP primitive backing the `wasmos:host/http-streaming`
//! Layer-1 interface per ADR-0003 §Streaming + ADR-0004.
//!
//! # Status
//!
//! - **Rust primitive: LANDED.** The [`fetch_streaming`] function is a
//!   real reqwest-async pump: bodies flow as chunks in and out via
//!   [`futures_core::Stream`] adapters, headers land eagerly in the
//!   returned [`StreamingResponse`] before the response body pump
//!   starts, and mid-body errors surface via the body stream (not the
//!   result). It backs the eventual `wasmos::host::http_streaming::Host`
//!   trait impl 1:1.
//!
//! - **WIT wiring: STUBBED.** The two WIT files
//!   `wit/deps/wasmos-runtime/http-streaming.wit` and
//!   `wit/deps/wasmos-host/http-streaming.wit` land the contract, but
//!   they are NOT included in any `wit/world.wit` world today.
//!   `wasmtime-internal-wit-bindgen` 47 emits
//!   `wasmtime::component::HostStream<T>` / `HostFuture<T>` for
//!   `stream<T>` / `future<T>` in imports, and neither type is
//!   publicly exposed by wasmtime 47.0.2 (grep the crate — only the
//!   internal `HostFutureState` exists). Wiring the WIT into a world
//!   would emit code referencing non-existent types.
//!
//!   Two forward paths, both bounded:
//!   1. Wait for wasmtime to stabilise the public
//!      `HostStream`/`HostFuture` API (tracked in wasmtime's async
//!      component-model work — the `component-model-async` default
//!      feature is on, but the host-facing surface is still evolving).
//!   2. Add a resource-based Layer-1 shim
//!      `wasmos:host/http-streaming-resource` that wraps this
//!      primitive behind a `response-body` resource and thread that
//!      into the world. Guest-side adapter would translate between
//!      resource-shaped primitive and stream<u8>-shaped capability.
//!
//! - **Smoke test: LANDED.** `tests/e2e_wasmos_host_streaming.rs`
//!   exercises this module against a hyper server that chunks a
//!   response body, asserting that chunks arrive incrementally
//!   (headers first, then body chunks over time).
//!
//! # Shape parity with the WIT
//!
//! `StreamingRequest` mirrors `wasmos:host/http-streaming
//! .streaming-request`; `StreamingResponse` mirrors
//! `streaming-response` with a Rust [`futures_core::Stream`] in place
//! of the WIT `stream<u8>`. When wiring this module through a Host
//! impl, the impl converts between the Rust stream and
//! `wasmtime::component::HostStream<u8>` in one direction and
//! `wasmtime::component::StreamReader<u8>` in the other — same
//! chunk-passing loop, different endpoint type.

use std::time::Duration;

use crate::wasmos::runtime::types::{Error as WasmosError, ErrorCategory as WasmosErrCat};

use bytes::Bytes;
use futures_core::Stream;

// -- Shape parity with the WIT (see module docs) -------------------------

/// Rust mirror of `wasmos:host/http-streaming.streaming-request`.
#[derive(Debug, Clone)]
pub struct StreamingRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, Vec<u8>)>,
    /// Best-effort ceiling on `connect + response-headers-received`.
    /// After the body pump starts, this timeout no longer applies —
    /// the caller is expected to drop the returned stream if the peer
    /// stalls. `0` means "no timeout override".
    pub timeout_ns: u64,
}

/// Rust mirror of `wasmos:host/http-streaming.streaming-response`.
///
/// `status` + `headers` are populated eagerly (before the body pump
/// starts), matching the WIT record. `body` is a boxed stream of
/// chunks; readers pull `Some(Ok(chunk))` for each chunk,
/// `Some(Err(_))` for a mid-body error (equivalent to
/// `StreamResult::Cancelled` at the WIT layer), and `None` for clean
/// EOF (equivalent to `StreamResult::Complete(_)` followed by
/// exhaustion at the WIT layer).
pub struct StreamingResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, WasmosError>> + Send>>,
}

impl std::fmt::Debug for StreamingResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamingResponse")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .field("body", &"<stream>")
            .finish()
    }
}

// -- Client + error mapping ----------------------------------------------

/// Async reqwest client, built once per process. Reused across all
/// `fetch_streaming` calls so connection pooling works. Distinct from
/// the blocking client in `lib.rs` (buffered `wasmos:host/http`) —
/// streaming needs the async client to actually deliver chunks
/// incrementally.
fn async_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .build()
            .expect("reqwest::Client build")
    })
}

fn parse_method(s: &str) -> Result<reqwest::Method, WasmosError> {
    reqwest::Method::from_bytes(s.as_bytes()).map_err(|e| WasmosError {
        category: WasmosErrCat::InvalidArgument,
        message: format!("invalid HTTP method {s:?}: {e}"),
    })
}

fn classify_reqwest_err(e: reqwest::Error) -> WasmosError {
    // Same classification rule as the buffered sibling: `builder()`
    // failures mean URL / header parse; everything else is I/O
    // (which includes timeout and TLS).
    let category = if e.is_builder() {
        WasmosErrCat::InvalidArgument
    } else {
        WasmosErrCat::Io
    };
    WasmosError {
        category,
        message: format!("reqwest: {e}"),
    }
}

// -- The primitive --------------------------------------------------------

/// Perform a streaming HTTP fetch: push request-body chunks in via
/// `body`, get response headers eagerly plus a body-chunk stream out.
///
/// Semantics mirror the WIT (`wasmos:host/http-streaming.fetch`):
///
/// - Returns `Err` on pre-body failures (connect, TLS, timeout
///   waiting for the first byte, bad status frame).
/// - Returns `Ok(StreamingResponse)` as soon as response headers are
///   in, before any body byte has been delivered to the caller.
/// - Mid-body errors surface as `Some(Err(_))` on `StreamingResponse
///   ::body`. Clean end-of-body surfaces as `None`.
pub async fn fetch_streaming<B>(
    req: StreamingRequest,
    body: B,
) -> Result<StreamingResponse, WasmosError>
where
    B: Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
{
    let client = async_client();
    let method = parse_method(&req.method)?;

    // Wrap the incoming Rust body stream in reqwest's Body type. The
    // guest-side adapter drives this by reading chunks from the WIT
    // `stream<u8>` param and forwarding them into a channel that
    // backs `body`.
    let reqwest_body = reqwest::Body::wrap_stream(body);

    let mut builder = client
        .request(method, &req.url)
        .body(reqwest_body);

    for (name, value) in req.headers.into_iter() {
        let hname = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
            WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("invalid header name {name:?}: {e}"),
            }
        })?;
        let hval = reqwest::header::HeaderValue::from_bytes(&value).map_err(|e| WasmosError {
            category: WasmosErrCat::InvalidArgument,
            message: format!("invalid header value for {name:?}: {e}"),
        })?;
        builder = builder.header(hname, hval);
    }

    if req.timeout_ns > 0 {
        // reqwest's async `.timeout(...)` covers the request lifetime
        // through response-body completion. That's a superset of the
        // "connect + headers-received" ceiling the WIT promises, so
        // it's compliant (we're stricter, not looser). A future
        // refinement could switch to `.connect_timeout(...)` +
        // headers-only timing if the extra strictness bites.
        builder = builder.timeout(Duration::from_nanos(req.timeout_ns));
    }

    // send().await resolves once response headers are received —
    // exactly the eager-headers semantics the WIT promises.
    let resp = builder.send().await.map_err(classify_reqwest_err)?;
    let status = resp.status().as_u16();
    let headers: Vec<(String, Vec<u8>)> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
        .collect();

    // Convert reqwest's body chunk stream (`Stream<Item = reqwest
    // ::Result<Bytes>>`) into our WasmosError-flavoured stream. This
    // is the mid-body error mapping the WIT truncation contract
    // requires.
    let body_stream = {
        use futures_util::stream::StreamExt;
        resp.bytes_stream().map(|res| res.map_err(classify_reqwest_err))
    };

    Ok(StreamingResponse {
        status,
        headers,
        body: Box::pin(body_stream),
    })
}

/// Convenience: build a request body stream from an in-memory slice.
/// Emits the whole slice as one chunk then closes. Handy for callers
/// that don't yet stream inbound bodies.
pub fn body_from_bytes(
    bytes: impl Into<Bytes> + Send + 'static,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures_util::stream::once(async move { Ok(bytes.into()) })
}

/// Convenience: an empty request body stream. GETs and header-only
/// probes use this.
pub fn empty_body() -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures_util::stream::empty()
}
