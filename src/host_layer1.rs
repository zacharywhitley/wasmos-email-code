//! Layer-1 host primitives — `wasmos:host/{timers,http,websocket,http-streaming}`.
//!
//! Every interface here is registered per-cap by [`crate::caps`] and
//! implemented on BOTH `HostState` (outer wasmtime store) and
//! `GuestStoreState` (nested inner store built inside
//! `HostComponentLinker::new`). The dual-lane registration lets a
//! target loaded through the outer host linker OR a nested
//! `ComponentLinker` reach the same Layer-1 primitives without a
//! fallback.
//!
//! Extracted from `lib.rs` as part of the crate-root split — every
//! function / helper / Host trait impl in this file was previously a
//! top-level item in `lib.rs`. No behavior change; imports were
//! re-anchored on `crate::internal::{HostState, GuestStoreState,
//! HostData, GuestData}` and on `crate::conversions::wt_err`.

use wasmtime::component::Resource;

use crate::conversions::wt_err;
use crate::internal::{GuestData, GuestStoreState, HostData, HostState};
use crate::HostWebsocketConnection;

// ---------------------------------------------------------------------------
// wasmos:host/timers — Layer-1 uniform sleep primitive (ADR 0004).
//
// Both `HostState` and `GuestStoreState` implement the interface because the
// adapter-wasm-cm component (or a perf-native adapter) may be linked
// against either lane: the outer host linker or the inner GuestStoreState
// linker built inside `HostComponentLinker::new`. Both delegate to the
// same tokio-driven helpers.
//
// Monotonic reference: `std::time::Instant`, captured lazily via a
// process-wide OnceLock so `monotonic-now-nanos` reports nanoseconds
// since wasmos-runtime's first observation of the clock. Guests only
// need self-consistency (deadline math), not a specific epoch.
//
// Errors: WIT signature is `result<_, error>` from `wasmos:runtime/types`.
// Sleep cannot fail at the host in any realistic scenario, so both wait-*
// return `Ok(())` unconditionally. The `error` slot exists so future
// host implementations (e.g. the browser/Workers Layer-1 that needs
// Atomics.wait on SAB) can surface `unsupported` when the mechanism is
// missing.
// ---------------------------------------------------------------------------

/// Process-wide anchor for the monotonic clock. Set on first read; stays
/// fixed for the lifetime of the process so subsequent readings are
/// monotonic-relative to it.
static MONOTONIC_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn timers_monotonic_now_nanos() -> u64 {
    let epoch = MONOTONIC_EPOCH.get_or_init(std::time::Instant::now);
    // Duration::as_nanos returns u128; realistic process lifetimes stay
    // well under u64::MAX ns (≈ 584 years). Saturating cast keeps the
    // API infallible.
    let d = epoch.elapsed();
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

async fn timers_wait_for_nanos(nanos: u64) {
    if nanos == 0 {
        return;
    }
    let dur = std::time::Duration::from_nanos(nanos);
    // Run the sleep inside `spawn_blocking` so it doesn't lean on the
    // outer runtime's timer wheel in a way that couples wasmos-runtime
    // to `#[tokio::main(flavor = "multi_thread")]`. Any tokio runtime
    // driving the outer async layer already spawns a worker pool.
    let _ = tokio::task::spawn_blocking(move || std::thread::sleep(dur)).await;
}

async fn timers_wait_until_nanos(deadline_ns: u64) {
    let now = timers_monotonic_now_nanos();
    if deadline_ns <= now {
        return;
    }
    let remaining = deadline_ns - now;
    timers_wait_for_nanos(remaining).await;
}

impl crate::wasmos::host::timers::Host for HostState {
    async fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), crate::wasmos::runtime::types::Error> {
        timers_wait_for_nanos(nanos).await;
        Ok(())
    }
    async fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), crate::wasmos::runtime::types::Error> {
        timers_wait_until_nanos(deadline_monotonic_ns).await;
        Ok(())
    }
    async fn monotonic_now_nanos(&mut self) -> u64 {
        timers_monotonic_now_nanos()
    }
}

impl crate::wasmos::host::timers::Host for GuestStoreState {
    async fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), crate::wasmos::runtime::types::Error> {
        timers_wait_for_nanos(nanos).await;
        Ok(())
    }
    async fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), crate::wasmos::runtime::types::Error> {
        timers_wait_until_nanos(deadline_monotonic_ns).await;
        Ok(())
    }
    async fn monotonic_now_nanos(&mut self) -> u64 {
        timers_monotonic_now_nanos()
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/http — Layer-1 uniform fetch primitive (ADR 0004).
//
// Same dual-lane story as timers. `reqwest::blocking::Client` actually
// blocks the calling thread until the full response is buffered; to
// avoid stalling a tokio worker we run each request inside
// `tokio::task::spawn_blocking`. The `http_fetch` helper is the single
// point of truth; both Host impls delegate.
//
// Timeout: reqwest's blocking client takes a `std::time::Duration`. A
// `timeout-ns` of 0 means "no timeout override" (per the WIT doc) — we
// simply skip `builder.timeout(...)` in that case so the reqwest default
// applies.
//
// Error mapping:
// - URL / method / header parse failures -> invalid-argument
// - Connect / TLS / read / timeout       -> io
// - spawn_blocking panic / cancel        -> internal
// ---------------------------------------------------------------------------

use crate::wasmos::host::http::{Request as HttpRequest, Response as HttpResponse};
use crate::wasmos::runtime::types::{Error as WasmosError, ErrorCategory as WasmosErrCat};

/// Blocking reqwest client, built once per process. Reused across all
/// `fetch` calls so connection pooling actually works. Timeout is applied
/// per-request via `RequestBuilder::timeout` — no global default here.
fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .build()
            .expect("reqwest::blocking::Client build")
    })
}

fn http_parse_method(s: &str) -> std::result::Result<reqwest::Method, WasmosError> {
    reqwest::Method::from_bytes(s.as_bytes()).map_err(|e| WasmosError {
        category: WasmosErrCat::InvalidArgument,
        message: format!("invalid HTTP method {s:?}: {e}"),
    })
}

fn http_classify_reqwest_err(e: reqwest::Error) -> WasmosError {
    // reqwest doesn't expose a granular error-kind enum publicly enough
    // to cleanly distinguish "builder / URL parse" vs "network I/O",
    // so lean on the Builder marker for URL/builder failures and treat
    // everything else as `io`. Timeout is a subclass of io — same
    // classification; the message carries the distinction.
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

async fn http_fetch(req: HttpRequest) -> std::result::Result<HttpResponse, WasmosError> {
    let outcome =
        tokio::task::spawn_blocking(move || -> std::result::Result<HttpResponse, WasmosError> {
            let client = http_client();
            let method = http_parse_method(&req.method)?;
            let mut builder = client.request(method, &req.url);

            for (name, value) in req.headers.into_iter() {
                let hname = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(
                    |e| WasmosError {
                        category: WasmosErrCat::InvalidArgument,
                        message: format!("invalid header name {name:?}: {e}"),
                    },
                )?;
                let hval =
                    reqwest::header::HeaderValue::from_bytes(&value).map_err(|e| WasmosError {
                        category: WasmosErrCat::InvalidArgument,
                        message: format!("invalid header value for {name:?}: {e}"),
                    })?;
                builder = builder.header(hname, hval);
            }

            if req.timeout_ns > 0 {
                builder = builder.timeout(std::time::Duration::from_nanos(req.timeout_ns));
            }

            if !req.body.is_empty() {
                builder = builder.body(req.body);
            }

            let resp = builder.send().map_err(http_classify_reqwest_err)?;
            let status = resp.status().as_u16();
            let headers: Vec<(String, Vec<u8>)> = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
                .collect();
            let body = resp.bytes().map_err(http_classify_reqwest_err)?.to_vec();
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
        .await;

    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("http fetch task panicked or was cancelled: {join_err}"),
        }),
    }
}

impl crate::wasmos::host::http::Host for HostState {
    async fn fetch(
        &mut self,
        req: HttpRequest,
    ) -> std::result::Result<HttpResponse, WasmosError> {
        http_fetch(req).await
    }
}

impl crate::wasmos::host::http::Host for GuestStoreState {
    async fn fetch(
        &mut self,
        req: HttpRequest,
    ) -> std::result::Result<HttpResponse, WasmosError> {
        http_fetch(req).await
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/websocket — Layer-1 uniform WebSocket primitive
// (ADR-0007).
//
// Same "sync-inside-spawn_blocking" pattern as wasmos:host/http: the
// synchronous `tungstenite` crate drives handshake / send / recv, all
// wrapped in `tokio::task::spawn_blocking` so the async host method
// doesn't stall a tokio worker for the duration of the round-trip.
//
// The `connection` resource stores an `Arc<std::sync::Mutex<...>>`
// around the tungstenite socket so each op can clone the Arc, ship it
// to `spawn_blocking`, lock the mutex, and mutate the socket without
// borrowing from the ResourceTable across an await point.
//
// Both `Host` and `HostConnection` are implemented for HostState and
// for GuestStoreState so nested components can use WebSocket too.
// ---------------------------------------------------------------------------

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use crate::wasmos::host::websocket::{Frame as HostWsFrame, HostConnection as HostWsConnection};

type WsSocket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;
type WsSocketArc = std::sync::Arc<std::sync::Mutex<WsSocket>>;

/// Classify a `tungstenite::Error` into the shared wasmos error
/// taxonomy. Handshake / URL / header errors are `invalid-argument`;
/// clean close and transport failure both land as `io` with a
/// distinguishing message prefix (the `tegmentum:common/errors`
/// taxonomy has no dedicated `closed` variant; adding one is a
/// wider-scope refactor). Callers that need to distinguish clean
/// close from transport failure inspect the message text for the
/// `websocket closed` prefix.
fn ws_classify_err(e: tungstenite::Error) -> WasmosError {
    use tungstenite::Error as TE;
    let (category, prefix) = match &e {
        TE::ConnectionClosed | TE::AlreadyClosed => (WasmosErrCat::Io, "websocket closed"),
        TE::Url(_) | TE::HttpFormat(_) | TE::Http(_) => {
            (WasmosErrCat::InvalidArgument, "websocket handshake")
        }
        TE::Protocol(_) => (WasmosErrCat::InvalidArgument, "websocket protocol"),
        TE::Utf8(_) => (WasmosErrCat::InvalidArgument, "websocket utf8"),
        _ => (WasmosErrCat::Io, "websocket io"),
    };
    WasmosError {
        category,
        message: format!("{prefix}: {e}"),
    }
}

async fn ws_open(
    url: String,
    subprotocols: Option<Vec<String>>,
    headers: Option<Vec<(String, Vec<u8>)>>,
) -> std::result::Result<HostWebsocketConnection, WasmosError> {
    let outcome = tokio::task::spawn_blocking(
        move || -> std::result::Result<HostWebsocketConnection, WasmosError> {
            use tungstenite::client::IntoClientRequest;
            let mut req = url.as_str().into_client_request().map_err(ws_classify_err)?;
            // Subprotocols surface as a comma-separated
            // `Sec-WebSocket-Protocol` header per RFC 6455 §4.1.
            if let Some(protos) = subprotocols {
                if !protos.is_empty() {
                    let joined = protos.join(", ");
                    let val =
                        tungstenite::http::HeaderValue::from_str(&joined).map_err(|e| {
                            WasmosError {
                                category: WasmosErrCat::InvalidArgument,
                                message: format!("invalid subprotocol list {joined:?}: {e}"),
                            }
                        })?;
                    req.headers_mut().insert("sec-websocket-protocol", val);
                }
            }
            if let Some(hs) = headers {
                for (name, value) in hs {
                    let hname = tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                        .map_err(|e| WasmosError {
                            category: WasmosErrCat::InvalidArgument,
                            message: format!("invalid header name {name:?}: {e}"),
                        })?;
                    let hval = tungstenite::http::HeaderValue::from_bytes(&value).map_err(|e| {
                        WasmosError {
                            category: WasmosErrCat::InvalidArgument,
                            message: format!("invalid header value for {name:?}: {e}"),
                        }
                    })?;
                    req.headers_mut().insert(hname, hval);
                }
            }
            let (socket, _resp) = tungstenite::connect(req).map_err(ws_classify_err)?;
            Ok(HostWebsocketConnection::new(socket))
        },
    )
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket open task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_send(arc: WsSocketArc, frame: HostWsFrame) -> std::result::Result<(), WasmosError> {
    let outcome = tokio::task::spawn_blocking(move || -> std::result::Result<(), WasmosError> {
        let mut guard = arc.lock().map_err(|_| WasmosError {
            category: WasmosErrCat::Internal,
            message: "websocket mutex poisoned".to_string(),
        })?;
        let msg = match frame {
            HostWsFrame::Text(s) => Message::text(s),
            HostWsFrame::Binary(b) => Message::binary(b),
        };
        guard.send(msg).map_err(ws_classify_err)
    })
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket send task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_recv(arc: WsSocketArc) -> std::result::Result<HostWsFrame, WasmosError> {
    let outcome =
        tokio::task::spawn_blocking(move || -> std::result::Result<HostWsFrame, WasmosError> {
            let mut guard = arc.lock().map_err(|_| WasmosError {
                category: WasmosErrCat::Internal,
                message: "websocket mutex poisoned".to_string(),
            })?;
            // Skip over ping / pong / close-echo control frames so the
            // caller only sees data frames. Tungstenite auto-responds
            // to pings; we surface close as an error with category
            // `closed` for parity with browser + JS backends.
            loop {
                let msg = guard.read().map_err(ws_classify_err)?;
                match msg {
                    Message::Text(s) => return Ok(HostWsFrame::Text(s.to_string())),
                    Message::Binary(b) => return Ok(HostWsFrame::Binary(b.to_vec())),
                    Message::Close(_) => {
                        return Err(WasmosError {
                            category: WasmosErrCat::Io,
                            message: "websocket closed: peer sent close frame".to_string(),
                        });
                    }
                    // Control frames (Ping / Pong / Frame) are handled
                    // internally by tungstenite; if any leak through
                    // (Pong echo, protocol Frame variant) we just loop.
                    _ => continue,
                }
            }
        })
        .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket recv task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_close(
    arc: WsSocketArc,
    code: Option<u16>,
    reason: Option<String>,
) -> std::result::Result<(), WasmosError> {
    let outcome = tokio::task::spawn_blocking(move || -> std::result::Result<(), WasmosError> {
        let mut guard = arc.lock().map_err(|_| WasmosError {
            category: WasmosErrCat::Internal,
            message: "websocket mutex poisoned".to_string(),
        })?;
        let close_frame = match (code, reason) {
            (None, None) => None,
            (code, reason) => Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::from(
                    code.unwrap_or(1000),
                ),
                reason: reason.unwrap_or_default().into(),
            }),
        };
        // `close` queues the close frame; a subsequent `read` will
        // observe the peer's close ack (or a hard error if the peer
        // never acks). Both are surfaceable via the recv path.
        match guard.close(close_frame) {
            Ok(()) => Ok(()),
            // Tungstenite returns AlreadyClosed if the peer initiated
            // close first — treat as a no-op success on this side.
            Err(tungstenite::Error::AlreadyClosed | tungstenite::Error::ConnectionClosed) => Ok(()),
            Err(e) => Err(ws_classify_err(e)),
        }
    })
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket close task panicked or was cancelled: {join_err}"),
        }),
    }
}

// Interface-level Host trait — no top-level functions on
// `wasmos:host/websocket`, everything lives on the resource.
impl crate::wasmos::host::websocket::Host for HostState {}
impl crate::wasmos::host::websocket::Host for GuestStoreState {}

impl HostWsConnection for HostState {
    async fn open(
        &mut self,
        url: String,
        subprotocols: Option<Vec<String>>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) -> std::result::Result<Resource<HostWebsocketConnection>, WasmosError> {
        let conn = ws_open(url, subprotocols, headers).await?;
        self.table.push(conn).map_err(|e| WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket resource table push: {e}"),
        })
    }

    async fn send(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        frame: HostWsFrame,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_send(arc, frame).await
    }

    async fn recv(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
    ) -> std::result::Result<HostWsFrame, WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_recv(arc).await
    }

    async fn close(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_close(arc, code, reason).await
    }

    async fn drop(
        &mut self,
        rep: Resource<HostWebsocketConnection>,
    ) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

// GuestStoreState mirrors HostState — nested components loaded through
// the inner store (see the linker set up in `HostComponentLinker::new`)
// need to reach the same WebSocket primitive.
impl HostWsConnection for GuestStoreState {
    async fn open(
        &mut self,
        url: String,
        subprotocols: Option<Vec<String>>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) -> std::result::Result<Resource<HostWebsocketConnection>, WasmosError> {
        let conn = ws_open(url, subprotocols, headers).await?;
        self.wasi_p2_table.push(conn).map_err(|e| WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket resource table push: {e}"),
        })
    }

    async fn send(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        frame: HostWsFrame,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_send(arc, frame).await
    }

    async fn recv(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
    ) -> std::result::Result<HostWsFrame, WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_recv(arc).await
    }

    async fn close(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_close(arc, code, reason).await
    }

    async fn drop(
        &mut self,
        rep: Resource<HostWebsocketConnection>,
    ) -> wasmtime::Result<()> {
        self.wasi_p2_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/http-streaming — Layer-1 streaming fetch primitive
// (ADR-0003 §Streaming).
//
// Real bridge over the reqwest-async pump in src/http_streaming.rs.
// Uses wasmtime 47.0.2's public `wasmtime::component::{StreamReader,
// StreamProducer, StreamConsumer}` surface:
//
// * The inbound request body `stream<u8>` is `pipe()`d into
//   `RequestBodyConsumer`, which copies chunks into an unbounded mpsc.
//   The mpsc receiver becomes a `futures::Stream` that reqwest's
//   `Body::wrap_stream` consumes — this drives the request pump end-
//   to-end without touching disk or blocking the tokio scheduler.
//
// * The outbound response body from `fetch_streaming` is a
//   `Stream<Item = Result<Bytes, WasmosError>>`; it is wrapped in
//   `ResponseBodyProducer` and handed to `StreamReader::new` to
//   materialise a `StreamReader<u8>` the guest reads chunk-by-chunk.
//   Mid-body errors surface as `StreamResult::Dropped` on the reader
//   (ADR-0003 §Streaming truncation semantics).
//
// The inner `GuestData` lane stays unsupported — nested wasmtime
// stores can't drive host-owned stream-producers today (the
// concurrent event loop lives on the outer store), matching the
// existing constraint on adapter-wasmtime nested instantiation.
// ---------------------------------------------------------------------------

use crate::wasmos::host::http_streaming::StreamingRequest as HttpStreamingRequest;
use crate::wasmos::host::http_streaming::StreamingResponse as HttpStreamingResponse;

fn http_streaming_unsupported_err() -> WasmosError {
    WasmosError {
        category: WasmosErrCat::Unsupported,
        message: "wasmos:host/http-streaming: nested-store streaming HTTP is \
                  unsupported. The outer wasmtime store implements the real \
                  bridge; nested stores instantiated via host:wasmtime/store \
                  cannot drive host-owned stream producers (their event loop \
                  is not the outer store's). Use the buffered wasmos:host/http \
                  primitive from nested code."
            .to_string(),
    }
}

// The `fetch` fn is `async func` in the WIT; wit-bindgen 47 partitions
// async funcs into `HostWithStore<T>` (they need concurrent-store
// access). `Host` becomes a marker with no methods for interfaces
// whose funcs all live on `WithStore`.
impl crate::wasmos::host::http_streaming::Host for HostState {}
impl crate::wasmos::host::http_streaming::Host for GuestStoreState {}

// ---- Consumer: guest request body -> reqwest ---------------------------
//
// `pipe()`d on top of the incoming `StreamReader<u8>`. Each poll_consume
// call drains whatever bytes the writer produced this round into an
// unbounded mpsc, which the outbound reqwest body stream drains
// asynchronously. Dropping the consumer (writer closed / instance
// disposed) drops the mpsc sender and signals EOF to reqwest.
struct RequestBodyConsumer {
    tx: tokio::sync::mpsc::UnboundedSender<
        std::result::Result<bytes::Bytes, std::io::Error>,
    >,
}

impl<D> wasmtime::component::StreamConsumer<D> for RequestBodyConsumer {
    type Item = u8;

    fn poll_consume(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        store: wasmtime::StoreContextMut<'_, D>,
        src: wasmtime::component::Source<'_, Self::Item>,
        _finish: bool,
    ) -> std::task::Poll<wasmtime::Result<wasmtime::component::StreamResult>> {
        // Mirrors wasmtime-wasi-http's UnlimitedGuestBodyConsumer: drain
        // whatever bytes the writer sent this round (possibly zero),
        // forward to reqwest via the unbounded mpsc. Zero-length writes
        // are legal and cheap; unbounded means the reserve step never
        // stalls — the wasi-http PollSender path is overkill here.
        use wasmtime::component::StreamResult;
        let mut src = src.as_direct(store);
        let buf = src.remaining();
        let n = buf.len();
        let chunk = bytes::Bytes::copy_from_slice(buf);
        src.mark_read(n);
        if self.tx.send(Ok(chunk)).is_err() {
            // Reqwest side dropped the receiver — signal drop upstream.
            return std::task::Poll::Ready(Ok(StreamResult::Dropped));
        }
        std::task::Poll::Ready(Ok(StreamResult::Completed))
    }
}

// ---- Producer: reqwest response body -> guest stream<u8> ----------------
//
// Handed to `StreamReader::new` to materialise the caller-visible
// response body. Each poll_produce polls the underlying reqwest
// `bytes_stream()`; on a chunk, sets it as the destination buffer
// (Bytes is WriteBuffer<u8> under the component-model-bytes feature).
// End-of-stream and mid-body errors both surface as `Dropped` per
// ADR-0003 §Streaming truncation semantics — the WIT layer surfaces
// mid-body errors through stream cancellation, not the outer result.
struct ResponseBodyProducer {
    body: std::pin::Pin<
        Box<
            dyn futures_core::Stream<Item = std::result::Result<bytes::Bytes, WasmosError>>
                + Send,
        >,
    >,
}

impl<D> wasmtime::component::StreamProducer<D> for ResponseBodyProducer {
    type Item = u8;
    type Buffer = bytes::Bytes;

    fn poll_produce<'a>(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        _store: wasmtime::StoreContextMut<'a, D>,
        mut dst: wasmtime::component::Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> std::task::Poll<wasmtime::Result<wasmtime::component::StreamResult>> {
        use wasmtime::component::StreamResult;
        // `Self: Unpin` — no PhantomPinned — so this is safe.
        let this = self.get_mut();
        match this.body.as_mut().poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(chunk))) => {
                if chunk.is_empty() {
                    // Zero-length data frame — skip and let the reader
                    // re-poll rather than delivering an empty write
                    // (which would trip StreamProducer's "at least one
                    // item on Completed" contract for non-zero reads).
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                } else {
                    dst.set_buffer(chunk);
                    std::task::Poll::Ready(Ok(StreamResult::Completed))
                }
            }
            std::task::Poll::Ready(Some(Err(_e))) => {
                // Mid-body error: surface as Dropped so the reader
                // sees stream cancellation. The `result<_, error>` on
                // fetch has already returned Ok(response); WIT
                // semantics require mid-body errors flow via the
                // stream half, not the outer result.
                std::task::Poll::Ready(Ok(StreamResult::Dropped))
            }
            std::task::Poll::Ready(None) => {
                std::task::Poll::Ready(Ok(StreamResult::Dropped))
            }
            std::task::Poll::Pending if finish => {
                std::task::Poll::Ready(Ok(StreamResult::Cancelled))
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

// `HostWithStore<T>` is implemented on the `HasData::Data<'_>` carrier,
// which for us is `HostData` (the marker struct plumbing `&mut
// HostState` into bindgen's dispatch). The outer store owns the
// wasmtime concurrent event loop, so this is where the real bridge
// lives; the inner `GuestData` lane below stays stubbed for now.
impl<T> crate::wasmos::host::http_streaming::HostWithStore<T> for HostData
where
    T: 'static,
{
    async fn fetch(
        accessor: &wasmtime::component::Accessor<T, Self>,
        req: HttpStreamingRequest,
        body: wasmtime::component::StreamReader<u8>,
    ) -> std::result::Result<HttpStreamingResponse, WasmosError> {
        // Bridge guest request body -> reqwest via unbounded mpsc.
        // The consumer's Drop closes the tx, signalling EOF to reqwest.
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<
            std::result::Result<bytes::Bytes, std::io::Error>,
        >();
        accessor
            .with(|mut access| body.pipe(&mut access, RequestBodyConsumer { tx }))
            .map_err(|e| WasmosError {
                category: WasmosErrCat::Io,
                message: format!("pipe request body stream: {e}"),
            })?;

        // Convert the mpsc receiver into a futures::Stream reqwest's
        // Body::wrap_stream can consume. `stream::unfold` closes the
        // stream when `rx.recv()` returns `None` (all senders dropped).
        let req_body_stream =
            futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            });

        // Layer-1 primitive call. Runs the request end-to-end; returns
        // as soon as response headers land. Body chunks continue to
        // arrive lazily via `resp.body`.
        let resp = crate::http_streaming::fetch_streaming(
            crate::http_streaming::StreamingRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                timeout_ns: req.timeout_ns,
            },
            req_body_stream,
        )
        .await?;

        let status = resp.status;
        let headers = resp.headers;

        // Wrap the reqwest body stream in a StreamProducer and
        // register it with the store to get a StreamReader<u8> the
        // guest can drain.
        let producer = ResponseBodyProducer { body: resp.body };
        let response_body_reader = accessor
            .with(|mut access| {
                wasmtime::component::StreamReader::new(&mut access, producer)
            })
            .map_err(|e| WasmosError {
                category: WasmosErrCat::Io,
                message: format!("StreamReader::new(response body): {e}"),
            })?;

        Ok(HttpStreamingResponse {
            status,
            headers,
            body: response_body_reader,
        })
    }
}

// Inner nested-store lane — see module comment. Nested wasmtime stores
// don't own the outer concurrent event loop, so host-owned stream
// producers can't make progress there. Callers hit this only when a
// target loaded via adapter-wasmtime tries to use streaming HTTP;
// they should fall back to the buffered wasmos:host/http.
impl<T> crate::wasmos::host::http_streaming::HostWithStore<T> for GuestData
where
    T: 'static,
{
    async fn fetch(
        _accessor: &wasmtime::component::Accessor<T, Self>,
        _req: HttpStreamingRequest,
        _body: wasmtime::component::StreamReader<u8>,
    ) -> std::result::Result<HttpStreamingResponse, WasmosError> {
        Err(http_streaming_unsupported_err())
    }
}
