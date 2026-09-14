//! HTTP transport for continuity envelopes.
//!
//! Phase 4 of the WasmOS state continuity substrate. Where
//! [`wasm_continuity_transport`] carries envelopes over raw TCP frames, this
//! crate carries them over HTTP so a browser page (which cannot open raw TCP
//! sockets) can hand off state to a Wasmtime server via `fetch`.
//!
//! ## Wire shape
//!
//! * Request: `POST /handoff` with body `{ "envelope": <ContinuityEnvelope> }`.
//! * Response: `200 OK` with body
//!   `{ "ack": "activated", "activated_generation": <u64> }` or
//!   `{ "ack": "rejected", "reason": <string> }`.
//! * `413 Payload Too Large` when the request body exceeds the configured cap.
//! * `404 Not Found` for any path other than `/handoff`.
//! * `405 Method Not Allowed` for anything other than `POST` on `/handoff`.
//!
//! ## Ack reuse
//!
//! [`HandoffAck`] is re-exported from `wasm-continuity-transport` unchanged so
//! source-side callers see the same acceptance semantics regardless of which
//! transport shipped the envelope.
//!
//! ## Concurrency
//!
//! The public API is blocking on both sides — the client uses `reqwest`'s
//! blocking client, and [`HttpServer::serve_one`] returns a
//! [`std::thread::JoinHandle`] that owns a private single-threaded Tokio
//! runtime for the hyper server. Callers with their own async runtime can
//! wire hyper directly and skip this crate.
//!
//! ## TLS
//!
//! [`HttpServer::serve_one_with_tls`] takes a [`TlsConfig`] with a PEM cert
//! chain + PEM private key and terminates TLS via `tokio-rustls`. The client
//! side ([`HttpClient`]) speaks HTTPS transparently when the endpoint URL
//! starts with `https://` (reqwest is built with the `rustls-tls` feature,
//! so no separate config is needed for well-known CAs). Self-signed certs
//! need [`HttpClient::with_danger_accept_invalid_certs`].
//!
//! ## What this crate does not do
//!
//! * No mutual TLS (mTLS). Adding a client-cert requirement is a
//!   [`TlsConfig`] extension, not landed here.
//! * No cert hot-reload. A cert change requires a fresh
//!   [`HttpServer::serve_one_with_tls`] call.
//! * No connection reuse across handoffs. [`HttpServer::serve_one`] is
//!   symmetric to [`wasm_continuity_transport::TcpTransport::accept_one`]:
//!   one bind, one handoff, one shutdown.
//! * No async public API. See the crate-level note on concurrency.

#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::io::BufReader;
use std::net::SocketAddr;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::CONTENT_LENGTH;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::oneshot;

use wasm_continuity::{ContinuityEnvelope, Generation};
pub use wasm_continuity_transport::HandoffAck;

/// Default maximum request body size — 16 MiB.
pub const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Errors surfaced by the HTTP transport.
#[derive(Debug, Error)]
pub enum HttpTransportError {
    /// Client-side transport failure (connection refused, timeout, non-2xx
    /// response, or bytes could not be read from the response body).
    #[error("http client error: {0}")]
    Client(String),
    /// Server-side failure (bind/accept error, handler panic, or the
    /// connection closed before a valid `/handoff` request arrived).
    #[error("http server error: {0}")]
    Server(String),
    /// The request or response body did not conform to the JSON wire
    /// contract, or exceeded the configured body cap.
    #[error("bad wire format: {0}")]
    Wire(String),
    /// The received envelope's digest did not match its body. The handler
    /// is not invoked; the client is told the envelope was rejected.
    #[error("envelope integrity check failed after receive")]
    IntegrityFailure,
    /// Serialization of a wire type failed.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

// --- wire types -----------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct WireRequest {
    envelope: ContinuityEnvelope,
}

/// On-wire ack. Kept private so the public [`HandoffAck`] does not have to
/// commit to a JSON representation.
#[derive(Serialize, Deserialize)]
#[serde(tag = "ack", rename_all = "lowercase")]
enum WireAck {
    Activated { activated_generation: Generation },
    Rejected { reason: String },
}

impl From<WireAck> for HandoffAck {
    fn from(w: WireAck) -> Self {
        match w {
            WireAck::Activated {
                activated_generation,
            } => Self::Activated {
                activated_generation,
            },
            WireAck::Rejected { reason } => Self::Rejected { reason },
        }
    }
}

fn wire_from_ack(ack: &HandoffAck) -> WireAck {
    match ack {
        HandoffAck::Activated {
            activated_generation,
        } => WireAck::Activated {
            activated_generation: *activated_generation,
        },
        HandoffAck::Rejected { reason } => WireAck::Rejected {
            reason: reason.clone(),
        },
    }
}

fn ack_body(ack: &HandoffAck) -> Bytes {
    // Infallible in practice: the wire types are all owned primitives and
    // Strings. The fallback exists solely so this function stays total.
    serde_json::to_vec(&wire_from_ack(ack)).map_or_else(
        |_| Bytes::from_static(b"{\"ack\":\"rejected\",\"reason\":\"encode\"}"),
        Bytes::from,
    )
}

// --- client ---------------------------------------------------------------

/// Source-side blocking HTTP client.
///
/// One instance per endpoint is fine — the underlying `reqwest` client is
/// cheap to clone and connection-pools internally, though this crate does
/// not itself reuse connections across handoffs.
pub struct HttpClient {
    endpoint: String,
    http: reqwest::blocking::Client,
    max_body_bytes: usize,
}

impl HttpClient {
    /// Build a client that will POST envelopes to `endpoint` (an absolute
    /// URL like `http://host:port/handoff`) with the default
    /// [`DEFAULT_MAX_BODY_BYTES`] request-size cap.
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            http: reqwest::blocking::Client::new(),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        }
    }

    /// Override the client-side request-body cap. A payload larger than
    /// `cap` is rejected locally before any network I/O with
    /// [`HttpTransportError::Wire`].
    #[must_use]
    pub fn with_max_body_bytes(mut self, cap: usize) -> Self {
        self.max_body_bytes = cap;
        self
    }

    /// Rebuild the internal reqwest client with certificate-chain
    /// validation disabled. Intended for tests that exercise the
    /// HTTPS path against a self-signed cert. **Never** call this in
    /// production — it defeats TLS authentication.
    #[must_use]
    pub fn with_danger_accept_invalid_certs(mut self, accept: bool) -> Self {
        self.http = reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(accept)
            .build()
            .expect("reqwest client build");
        self
    }

    /// Serialize `envelope`, POST it to `endpoint`, and return the ack the
    /// destination replied with.
    pub fn source_handoff(
        &self,
        envelope: &ContinuityEnvelope,
    ) -> Result<HandoffAck, HttpTransportError> {
        let wire = WireRequest {
            envelope: envelope.clone(),
        };
        let body = serde_json::to_vec(&wire)?;
        if body.len() > self.max_body_bytes {
            return Err(HttpTransportError::Wire("payload too large".into()));
        }

        let response = self
            .http
            .post(&self.endpoint)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .map_err(|e| HttpTransportError::Client(e.to_string()))?;

        let status = response.status();
        if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            return Err(HttpTransportError::Wire("payload too large".into()));
        }
        if !status.is_success() {
            return Err(HttpTransportError::Client(format!("http {status}")));
        }

        let bytes = response
            .bytes()
            .map_err(|e| HttpTransportError::Client(e.to_string()))?;
        let wire_ack: WireAck = serde_json::from_slice(&bytes)
            .map_err(|e| HttpTransportError::Wire(format!("bad response body: {e}")))?;
        Ok(wire_ack.into())
    }
}

// --- server ---------------------------------------------------------------

/// PEM-encoded cert chain + private key for server-side TLS termination.
///
/// Both paths point at PEM files: the chain may contain one or more
/// certificates (leaf first, then intermediates), and the key file must
/// contain a PKCS#8, PKCS#1, or SEC1-encoded private key. `rustls-pemfile`
/// handles all three key encodings.
#[derive(Debug, Clone)]
pub struct TlsConfig {
    /// Path to the PEM-encoded certificate chain (leaf first).
    pub cert_path: PathBuf,
    /// Path to the PEM-encoded private key.
    pub key_path: PathBuf,
}

impl TlsConfig {
    /// Construct a config from cert + key paths.
    pub fn new(cert_path: impl Into<PathBuf>, key_path: impl Into<PathBuf>) -> Self {
        Self {
            cert_path: cert_path.into(),
            key_path: key_path.into(),
        }
    }
}

fn build_rustls_config(
    tls: &TlsConfig,
) -> Result<Arc<tokio_rustls::rustls::ServerConfig>, HttpTransportError> {
    let cert_file = std::fs::File::open(&tls.cert_path).map_err(|e| {
        HttpTransportError::Server(format!("open cert {}: {e}", tls.cert_path.display()))
    })?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<_> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<_, _>>()
        .map_err(|e| {
            HttpTransportError::Server(format!("parse cert {}: {e}", tls.cert_path.display()))
        })?;
    if certs.is_empty() {
        return Err(HttpTransportError::Server(format!(
            "no certificates in {}",
            tls.cert_path.display()
        )));
    }

    let key_file = std::fs::File::open(&tls.key_path).map_err(|e| {
        HttpTransportError::Server(format!("open key {}: {e}", tls.key_path.display()))
    })?;
    let mut key_reader = BufReader::new(key_file);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| {
            HttpTransportError::Server(format!("parse key {}: {e}", tls.key_path.display()))
        })?
        .ok_or_else(|| {
            HttpTransportError::Server(format!("no private key in {}", tls.key_path.display()))
        })?;

    // Install a default crypto provider once per process. Ring is the
    // default `tokio-rustls` feature so this rarely does anything, but
    // being explicit means the call works even when another crate has
    // already tried to install a provider.
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();

    let config = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| HttpTransportError::Server(format!("build rustls config: {e}")))?;
    Ok(Arc::new(config))
}

/// Namespace for the single-shot server helper — see [`HttpServer::serve_one`].
#[derive(Debug)]
pub struct HttpServer;

impl HttpServer {
    /// Bind on `addr`, wait for exactly one `POST /handoff`, invoke `handler`
    /// with the parsed and integrity-verified envelope, respond with the ack
    /// `handler` returned, then shut down. Returns the actual bound address
    /// (so callers can pass `127.0.0.1:0`) and a join handle whose result is
    /// the ack that was actually delivered.
    ///
    /// Errors from the server task:
    /// * [`HttpTransportError::IntegrityFailure`] if the envelope digest did
    ///   not match its body — the handler is not invoked.
    /// * [`HttpTransportError::Wire`] if the request body exceeded
    ///   `max_body_bytes`, or if the body was not valid wire JSON.
    /// * [`HttpTransportError::Server`] if the handler panicked or the
    ///   connection terminated before a valid request arrived.
    pub fn serve_one<F>(
        addr: SocketAddr,
        handler: F,
    ) -> Result<
        (
            SocketAddr,
            JoinHandle<Result<HandoffAck, HttpTransportError>>,
        ),
        HttpTransportError,
    >
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
    {
        Self::serve_one_with(addr, DEFAULT_MAX_BODY_BYTES, handler)
    }

    /// Variant of [`Self::serve_one`] that lets callers override the body
    /// cap. Useful for tests that want to exercise the 413 path.
    pub fn serve_one_with<F>(
        addr: SocketAddr,
        max_body_bytes: usize,
        handler: F,
    ) -> Result<
        (
            SocketAddr,
            JoinHandle<Result<HandoffAck, HttpTransportError>>,
        ),
        HttpTransportError,
    >
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
    {
        // Bind synchronously so the caller has the port before the async
        // worker starts — mirrors TcpTransport::accept_one's ergonomics.
        let std_listener = std::net::TcpListener::bind(addr)
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;
        let bound = std_listener
            .local_addr()
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;

        let join = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| HttpTransportError::Server(e.to_string()))?;
            runtime.block_on(serve_one_async(std_listener, max_body_bytes, handler))
        });

        Ok((bound, join))
    }

    /// HTTPS variant of [`Self::serve_one`]. Wraps the accepted TCP
    /// stream in a `tokio-rustls` acceptor using the supplied
    /// [`TlsConfig`]; the rest of the request-handling pipeline is
    /// byte-identical to the plaintext path.
    ///
    /// Errors extending [`Self::serve_one`]'s error set:
    /// * [`HttpTransportError::Server`] if the cert / key files can't
    ///   be opened, parsed, or don't compose into a valid rustls
    ///   config.
    pub fn serve_one_with_tls<F>(
        addr: SocketAddr,
        tls: &TlsConfig,
        handler: F,
    ) -> Result<
        (
            SocketAddr,
            JoinHandle<Result<HandoffAck, HttpTransportError>>,
        ),
        HttpTransportError,
    >
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
    {
        Self::serve_one_with_tls_and(addr, tls, DEFAULT_MAX_BODY_BYTES, handler)
    }

    /// Variant of [`Self::serve_one_with_tls`] that also lets callers
    /// override the body cap. Shape mirrors [`Self::serve_one_with`]
    /// exactly.
    pub fn serve_one_with_tls_and<F>(
        addr: SocketAddr,
        tls: &TlsConfig,
        max_body_bytes: usize,
        handler: F,
    ) -> Result<
        (
            SocketAddr,
            JoinHandle<Result<HandoffAck, HttpTransportError>>,
        ),
        HttpTransportError,
    >
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
    {
        let rustls_cfg = build_rustls_config(tls)?;

        let std_listener = std::net::TcpListener::bind(addr)
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;
        let bound = std_listener
            .local_addr()
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| HttpTransportError::Server(e.to_string()))?;

        let join = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| HttpTransportError::Server(e.to_string()))?;
            runtime.block_on(serve_one_async_tls(
                std_listener,
                rustls_cfg,
                max_body_bytes,
                handler,
            ))
        });

        Ok((bound, join))
    }
}

/// Build a `TlsConfig` from the two conventional env vars used by the
/// service-runner + docs. Returns `Ok(None)` when neither var is set
/// (plaintext mode), `Ok(Some(_))` when both are set, and an error
/// when exactly one is set (misconfigured).
pub fn tls_config_from_env(
    cert_env: &str,
    key_env: &str,
) -> Result<Option<TlsConfig>, HttpTransportError> {
    let cert = std::env::var(cert_env).ok().filter(|s| !s.is_empty());
    let key = std::env::var(key_env).ok().filter(|s| !s.is_empty());
    match (cert, key) {
        (Some(c), Some(k)) => Ok(Some(TlsConfig::new(Path::new(&c), Path::new(&k)))),
        (None, None) => Ok(None),
        (Some(_), None) => Err(HttpTransportError::Server(format!(
            "{cert_env} is set but {key_env} is not — both required for TLS"
        ))),
        (None, Some(_)) => Err(HttpTransportError::Server(format!(
            "{key_env} is set but {cert_env} is not — both required for TLS"
        ))),
    }
}

async fn serve_one_async<F>(
    std_listener: std::net::TcpListener,
    max_body_bytes: usize,
    handler: F,
) -> Result<HandoffAck, HttpTransportError>
where
    F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
{
    let listener = tokio::net::TcpListener::from_std(std_listener)
        .map_err(|e| HttpTransportError::Server(e.to_string()))?;
    let (stream, _peer) = listener
        .accept()
        .await
        .map_err(|e| HttpTransportError::Server(e.to_string()))?;

    drive_connection(TokioIo::new(stream), max_body_bytes, handler).await
}

async fn serve_one_async_tls<F>(
    std_listener: std::net::TcpListener,
    tls_config: Arc<tokio_rustls::rustls::ServerConfig>,
    max_body_bytes: usize,
    handler: F,
) -> Result<HandoffAck, HttpTransportError>
where
    F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
{
    let listener = tokio::net::TcpListener::from_std(std_listener)
        .map_err(|e| HttpTransportError::Server(e.to_string()))?;
    let (tcp_stream, _peer) = listener
        .accept()
        .await
        .map_err(|e| HttpTransportError::Server(e.to_string()))?;

    let acceptor = tokio_rustls::TlsAcceptor::from(tls_config);
    let tls_stream = acceptor
        .accept(tcp_stream)
        .await
        .map_err(|e| HttpTransportError::Server(format!("tls handshake: {e}")))?;

    drive_connection(TokioIo::new(tls_stream), max_body_bytes, handler).await
}

/// Shared hyper-serving logic once the accept + optional TLS handshake
/// have produced a `TokioIo`-wrapped stream. Extracted so the plaintext
/// and TLS paths share every byte of the request-handling pipeline.
async fn drive_connection<S, F>(
    io: TokioIo<S>,
    max_body_bytes: usize,
    handler: F,
) -> Result<HandoffAck, HttpTransportError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
    F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
{
    let handler_slot: Arc<Mutex<Option<F>>> = Arc::new(Mutex::new(Some(handler)));
    let outcome_slot: Arc<Mutex<Option<Result<HandoffAck, HttpTransportError>>>> =
        Arc::new(Mutex::new(None));
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let done_tx: Arc<Mutex<Option<oneshot::Sender<()>>>> = Arc::new(Mutex::new(Some(done_tx)));

    let service = {
        let handler_slot = Arc::clone(&handler_slot);
        let outcome_slot = Arc::clone(&outcome_slot);
        let done_tx = Arc::clone(&done_tx);
        service_fn(move |req: Request<Incoming>| {
            let handler_slot = Arc::clone(&handler_slot);
            let outcome_slot = Arc::clone(&outcome_slot);
            let done_tx = Arc::clone(&done_tx);
            async move {
                let (status, body, outcome) =
                    handle_request(req, handler_slot, max_body_bytes).await;
                if let Some(o) = outcome {
                    *outcome_slot.lock().unwrap() = Some(o);
                    if let Some(tx) = done_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                }
                let response = Response::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Full::new(body))
                    .unwrap();
                Ok::<_, Infallible>(response)
            }
        })
    };

    let conn = http1::Builder::new().serve_connection(io, service);
    tokio::pin!(conn);

    tokio::select! {
        result = &mut conn => {
            result.map_err(|e| HttpTransportError::Server(e.to_string()))?;
        }
        _ = done_rx => {
            conn.as_mut().graceful_shutdown();
            // Give the client a bounded window to receive the response and
            // close cleanly; if it dawdles, hyper's shutdown still ends the
            // connection.
            let _ = tokio::time::timeout(Duration::from_secs(5), conn.as_mut()).await;
        }
    }

    let outcome = outcome_slot.lock().unwrap().take();
    outcome.unwrap_or_else(|| {
        Err(HttpTransportError::Server(
            "connection closed before a valid /handoff request arrived".into(),
        ))
    })
}

/// Dispatch one incoming HTTP request. Returns the status + body to send
/// back, and — when the request was addressed at `/handoff` — the outcome
/// that should terminate the server task.
async fn handle_request<F>(
    req: Request<Incoming>,
    handler_slot: Arc<Mutex<Option<F>>>,
    max_body_bytes: usize,
) -> (
    StatusCode,
    Bytes,
    Option<Result<HandoffAck, HttpTransportError>>,
)
where
    F: FnOnce(&ContinuityEnvelope) -> HandoffAck + Send + 'static,
{
    if req.uri().path() != "/handoff" {
        // Terminal outcome: this is single-shot, and once the client has
        // learned the path is wrong there is no meaningful continuation.
        return (
            StatusCode::NOT_FOUND,
            Bytes::new(),
            Some(Err(HttpTransportError::Server(
                "request addressed a path other than /handoff".into(),
            ))),
        );
    }
    if req.method() != Method::POST {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            Bytes::new(),
            Some(Err(HttpTransportError::Server(
                "request used a method other than POST".into(),
            ))),
        );
    }

    // Cheap up-front reject if the client is honest about oversized bodies.
    if let Some(cl) = req.headers().get(CONTENT_LENGTH) {
        if let Some(n) = cl.to_str().ok().and_then(|s| s.parse::<usize>().ok()) {
            if n > max_body_bytes {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Bytes::new(),
                    Some(Err(HttpTransportError::Wire("payload too large".into()))),
                );
            }
        }
    }

    let body = req.into_body();
    let collected = match Limited::new(body, max_body_bytes).collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Bytes::new(),
                Some(Err(HttpTransportError::Wire("payload too large".into()))),
            );
        }
    };

    let wire: WireRequest = match serde_json::from_slice(&collected) {
        Ok(w) => w,
        Err(e) => {
            let reject = HandoffAck::Rejected {
                reason: format!("bad request body: {e}"),
            };
            return (
                StatusCode::BAD_REQUEST,
                ack_body(&reject),
                Some(Err(HttpTransportError::Wire(format!(
                    "bad request body: {e}"
                )))),
            );
        }
    };

    let envelope = wire.envelope;
    if envelope.verify_integrity().is_err() {
        let reject = HandoffAck::Rejected {
            reason: "envelope integrity check failed".into(),
        };
        return (
            StatusCode::OK,
            ack_body(&reject),
            Some(Err(HttpTransportError::IntegrityFailure)),
        );
    }

    let handler = handler_slot.lock().unwrap().take();
    let Some(handler) = handler else {
        // Second request on the same connection after we already served
        // one — outcome slot is set from the earlier call, don't touch it.
        return (StatusCode::CONFLICT, Bytes::new(), None);
    };

    // AssertUnwindSafe: the trait bound does not require F: UnwindSafe, so we
    // assert it here. The handler is consumed on this call so partial-move
    // hazards do not apply — a panic terminates this single invocation.
    let result = panic::catch_unwind(AssertUnwindSafe(move || handler(&envelope)));
    if let Ok(ack) = result {
        (StatusCode::OK, ack_body(&ack), Some(Ok(ack)))
    } else {
        let reject = HandoffAck::Rejected {
            reason: "destination handler panicked".into(),
        };
        (
            StatusCode::OK,
            ack_body(&reject),
            Some(Err(HttpTransportError::Server("handler panicked".into()))),
        )
    }
}
