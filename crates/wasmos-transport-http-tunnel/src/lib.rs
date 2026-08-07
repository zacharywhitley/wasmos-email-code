//! `wasmos-transport-http-tunnel` — ADR-0025 §Rollout **S6 landing**
//! (fallback provider).
//!
//! WebSocket-over-HTTPS implementation of the runtime-side
//! [`TransportProvider`] trait (defined in
//! `wasmos-runtime::host_network`) behind the identity-addressed
//! `wasmos:host/network` Layer-1 host capability. Guests never see
//! `tokio-tungstenite` vocabulary — WebSocket frames, upgrade
//! handshakes, and TLS stay host-side per ADR-0004's Layer-1 uniform
//! discipline.
//!
//! # Motivation (why a WebSocket fallback exists alongside iroh)
//!
//! iroh (S2) is the primary transport, but its `noq` QUIC-over-UDP
//! wire is blocked in a large fraction of production environments —
//! corporate proxies, hotel Wi-Fi, restrictive NAT boxes, and
//! browser sandboxes that permit only HTTPS + WebSocket egress. This
//! provider is the "everyone can reach it" fallback: WebSocket-over-
//! HTTPS survives every network path where `curl https://example.com`
//! succeeds, at the cost of needing a publicly-reachable relay
//! endpoint and paying ~50 ms of extra hop latency. Not a replacement
//! for iroh; a fallback for hostile network environments.
//!
//! Match order in the registry (per ADR-0025 §Decision) is
//! bootstrap-declared: an embedder that wants "iroh where it works,
//! this fallback everywhere else" registers `IrohTransportProvider`
//! first and `HttpTunnelTransportProvider` second.
//!
//! # Public surface
//!
//! - [`HttpTunnelTransportProvider`] — implements
//!   [`wasmos_runtime::host_network::TransportProvider`]. Constructors:
//!     - [`HttpTunnelTransportProvider::new`] — no base URL / no TLS
//!       override; dials any `ws://` / `wss://` identity as-is.
//!     - [`HttpTunnelTransportProvider::with_base_url`] — stores a
//!       relay base URL for documentation / operator inspection. The
//!       ADR-0012 cap-string identity carries the full WebSocket
//!       target today (see §Identity mapping); the base URL is a hint
//!       for a follow-up sub-slice that lets embedders shorten
//!       cap-strings to bare identities routed through a known relay.
//! - [`HttpTunnelConnection`] — [`Connection`] impl over a single
//!   split `tokio_tungstenite::WebSocketStream`. Public so downstream
//!   tests / follow-up providers can re-use it.
//! - [`HTTP_TUNNEL_WSS_SCHEME`] / [`HTTP_TUNNEL_WS_SCHEME`] — the two
//!   URI schemes this provider claims. Any identity that does not
//!   start with one of these is declined so the [`TransportRegistry`]
//!   falls through to the next registered provider.
//!
//! [`TransportRegistry`]: wasmos_runtime::host_network::TransportRegistry
//!
//! # Identity mapping (S6)
//!
//! The ADR-0012 cap-string grammar is transport-agnostic; individual
//! providers pick a URI-scheme sub-space they own. This crate claims
//! `wss://` (production) and `ws://` (loopback / test):
//!
//! ```text
//! wss://<host>[:<port>]/wasmos-tunnel/<cap-string>
//!                                       # dialed via connect_async
//!                                       # against the full URL as-is.
//!                                       # The `/wasmos-tunnel/` prefix
//!                                       # is a routing convention the
//!                                       # relay implements; this
//!                                       # provider does not police it.
//!
//! ws://<host>[:<port>]/<path>           # plain WebSocket, no TLS —
//!                                       # loopback + smoke-test use
//!                                       # only, never production.
//! ```
//!
//! Anything that does not parse as a `ws://` / `wss://` URL returns
//! `None` from [`TransportProvider::dial`], so the
//! [`TransportRegistry`] falls through to the next registered
//! provider (a future zenoh crate, wireguard crate, etc.). A well-
//! formed URL that then fails to connect surfaces as
//! `NetworkError::Transport(<diagnostic>)` — the registry short-
//! circuits at that point per ADR-0025 §Decision.
//!
//! # Protocol argument
//!
//! The `protocol` argument to
//! [`wasmos::host::network::connect`](../../wit/deps/wasmos-host/network.wit)
//! is a free-form label the guest and its peer agree on. This
//! provider does NOT map it into the WebSocket upgrade's
//! `Sec-WebSocket-Protocol` header at S6 — the tunnel relay is
//! expected to route on the trailing cap-string sub-path, and both
//! peers see the guest's `protocol` label at the application layer
//! by convention. A follow-up sub-slice may hoist `protocol` into
//! the subprotocol header once a real consumer needs it.
//!
//! # Honest limitations
//!
//! - **Requires a publicly-reachable HTTPS relay.** Unlike iroh,
//!   there is no hole-punching / DERP fallback baked in. The two
//!   peers dial a mutually-visible endpoint the operator has stood
//!   up (or that a browser-lane embedder has already provisioned).
//! - **~50 ms latency penalty** relative to iroh's direct QUIC path,
//!   assuming a nearby relay. Two extra network hops (client → relay,
//!   relay → target) plus the WebSocket framing overhead vs raw QUIC.
//! - **Message-framed, not byte-streamed.** WebSocket delivers whole
//!   messages, not byte streams — one `send` produces one WebSocket
//!   binary frame the peer receives via one `recv`. The ADR-0025
//!   `Connection` trait documents `recv` chunk boundaries as
//!   provider-defined, so this is contract-compliant, but a
//!   guest-side consumer expecting byte-stream semantics (a `Read`
//!   impl reading sub-frame slices) needs its own framing.
//! - **Grant check + audit** ride the runtime-side gate on `connect`
//!   (ADR-0025 §Rollout S3 landed in `src/host_network.rs`), NOT
//!   this crate. Any provider is only reached after the authority
//!   has issued `Decision::Permit`.
//!
//! # Not yet wired
//!
//! - Multi-stream framing per `connection`. S6 uses a single
//!   WebSocket connection per dial; the ADR-0025 §Open questions
//!   follow-up (`stream` sub-resource) lifts multi-stream to the
//!   WIT once a real consumer needs it.
//! - Relay-side `/wasmos-tunnel/` HTTP endpoint. This crate is the
//!   dialer only; the relay implementation ships in a follow-up
//!   sub-slice (either a native Rust axum service, a Cloudflare
//!   Workers script, or a wasm-hosted guest workload).
//! - Runtime-configurable TLS trust anchors (custom CA, self-signed
//!   pinning). The `rustls-tls-webpki-roots` feature ships the
//!   Mozilla root set; overriding it needs a `Connector`-style seam
//!   plumbed through `connect_async_tls_with_config`.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{fmt, future::Future, pin::Pin};

use futures_util::{
    sink::SinkExt,
    stream::{SplitSink, SplitStream, StreamExt},
};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        protocol::{frame::coding::CloseCode, CloseFrame, Message},
        Utf8Bytes,
    },
    MaybeTlsStream, WebSocketStream,
};
use url::Url;
use wasmos_runtime::host_network::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// URI scheme this provider claims for production WebSocket-over-TLS
/// dials — `wss://`. Every identity handed to
/// [`TransportProvider::dial`] that does not start with this or
/// [`HTTP_TUNNEL_WS_SCHEME`] is declined so the registry can fall
/// through to the next provider.
pub const HTTP_TUNNEL_WSS_SCHEME: &str = "wss";

/// URI scheme this provider claims for plain (non-TLS) WebSocket
/// dials — `ws://`. Loopback / smoke-test use only; production
/// deployments should never see this on the wire.
pub const HTTP_TUNNEL_WS_SCHEME: &str = "ws";

/// Convention prefix a canonical WasmOS tunnel identity uses. Kept
/// as a `const` so downstream fixtures can build canonical URLs
/// without depending on formatting.
///
/// The relay implementation is responsible for routing traffic on
/// `/wasmos-tunnel/<cap-string>` sub-paths; this provider does not
/// police the prefix — any well-formed `wss://` or `ws://` URL is
/// dialed as-is.
pub const HTTP_TUNNEL_PATH_PREFIX: &str = "/wasmos-tunnel/";

/// Human-readable provider name published via
/// [`TransportProvider::name`]. Registry-side telemetry / audit
/// records stamp this into the `provider-names` field on each
/// `network.connect` outcome (per ADR-0025 §Audit).
pub const PROVIDER_NAME: &str = "http-tunnel";

/// Configuration for [`HttpTunnelTransportProvider`]. Constructed via
/// the builder-style [`HttpTunnelTransportProvider::new`] /
/// [`HttpTunnelTransportProvider::with_base_url`] constructors.
///
/// The base URL is a documentation / operator-inspection field at S6
/// — the cap-string identity carries the full WebSocket target today,
/// so the provider does not synthesize a URL from it. A follow-up
/// sub-slice may let embedders route bare cap-strings through a known
/// relay by treating the base URL as the routing prefix.
#[derive(Clone, Debug, Default)]
pub struct HttpTunnelConfig {
    /// Optional relay base URL for documentation / operator
    /// inspection. Not consulted during `dial` at S6.
    pub base_url: Option<Url>,
}

/// WebSocket-over-HTTPS-backed [`TransportProvider`]. Dials peers
/// whose identity string parses as a `ws://` or `wss://` URL by
/// opening a WebSocket connection via
/// [`tokio_tungstenite::connect_async`] and wrapping the resulting
/// stream in a [`HttpTunnelConnection`].
///
/// The provider is `Send + Sync + 'static` because
/// [`TransportProvider`] requires it — the config carries no
/// interior mutability.
#[derive(Clone, Default)]
pub struct HttpTunnelTransportProvider {
    config: HttpTunnelConfig,
}

impl fmt::Debug for HttpTunnelTransportProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTunnelTransportProvider")
            .field("base_url", &self.config.base_url.as_ref().map(Url::as_str))
            .finish()
    }
}

impl HttpTunnelTransportProvider {
    /// Construct a provider with no relay base URL configured. The
    /// dialer accepts any `ws://` / `wss://` identity as-is; the
    /// caller is expected to hand the guest a full WebSocket URL as
    /// the ADR-0012 cap-string.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a provider that records `base_url` as the intended
    /// relay endpoint for operator inspection. `dial` still accepts
    /// any well-formed `ws://` / `wss://` identity — the base URL is
    /// not enforced against inbound identities at S6.
    ///
    /// # Errors
    /// Returns `Err` if `base_url` does not parse as a
    /// [`url::Url`] (e.g. malformed scheme, missing authority).
    pub fn with_base_url(base_url: impl AsRef<str>) -> anyhow::Result<Self> {
        let parsed = Url::parse(base_url.as_ref())?;
        Ok(Self {
            config: HttpTunnelConfig {
                base_url: Some(parsed),
            },
        })
    }

    /// Return the configured relay base URL, if any. Provided for
    /// operator introspection and downstream test assertions.
    #[must_use]
    pub fn base_url(&self) -> Option<&Url> {
        self.config.base_url.as_ref()
    }

    /// Parse an ADR-0012 cap-string as a WebSocket [`Url`], or return
    /// `None` if this provider does not claim the identity. Public so
    /// downstream tests can assert on the parse behavior without
    /// going through [`TransportProvider::dial`].
    ///
    /// Accepts `ws://` and `wss://` schemes only.
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<Url> {
        let url = Url::parse(peer).ok()?;
        match url.scheme() {
            HTTP_TUNNEL_WS_SCHEME | HTTP_TUNNEL_WSS_SCHEME => Some(url),
            _ => None,
        }
    }
}

impl TransportProvider for HttpTunnelTransportProvider {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let url = Self::parse_identity(peer)?;
            let result = async {
                // `connect_async` accepts anything `IntoClientRequest`
                // — including a `Url`. The tuple's second slot is the
                // HTTP upgrade `Response`, which we drop: guests do
                // not see WebSocket-level headers per ADR-0004's
                // Layer-1 uniform discipline.
                let (ws_stream, _resp) = connect_async(url.as_str()).await.map_err(|e| {
                    NetworkError::Transport(format!("http-tunnel connect: {e}"))
                })?;
                let boxed: BoxConnection = Box::new(HttpTunnelConnection::new(ws_stream));
                Ok::<_, NetworkError>(boxed)
            }
            .await;
            Some(result)
        })
    }
}

/// Concrete `WebSocketStream` type this crate wraps — a WebSocket
/// over `MaybeTlsStream<TcpStream>`, which the `tokio-tungstenite`
/// `connect_async` entry point returns.
type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// [`Connection`] impl over a single WebSocket stream, split into a
/// send half + a recv half.
///
/// The two halves are guarded by [`tokio::sync::Mutex`]es because the
/// [`Connection`] trait's methods take `&self` — the runtime resource-
/// table stores the connection behind a shared reference so a guest
/// calling `send` and `recv` concurrently is well-defined.
/// `SplitSink::send` and `SplitStream::next` both take `&mut self`;
/// the mutex is the minimum synchronization needed. Contention on
/// either half is application-controlled — a guest that issues
/// sequential send / recv pairs sees no lock overhead beyond the
/// uncontended acquire. Same discipline as
/// `wasmos-transport-iroh::IrohConnection`.
pub struct HttpTunnelConnection {
    sink: Mutex<SplitSink<Ws, Message>>,
    stream: Mutex<SplitStream<Ws>>,
}

impl HttpTunnelConnection {
    /// Close-frame status code emitted on the peer when
    /// [`Connection::close`] is invoked. `Normal` matches the RFC-6455
    /// §7.4.1 default for an application-initiated clean close.
    pub const CLOSE_CODE: CloseCode = CloseCode::Normal;

    /// Human-readable close reason emitted alongside
    /// [`Self::CLOSE_CODE`] — matches the diagnostics an ADR-0016
    /// audit consumer would want to see when correlating a
    /// `network.close` audit record with a peer's WebSocket-side
    /// view.
    pub const CLOSE_REASON: &'static str =
        "wasmos-transport-http-tunnel: connection closed";

    /// Wrap an already-established WebSocket stream. Public so
    /// downstream tests / follow-up providers can re-use the
    /// [`Connection`] impl over a pre-connected stream.
    #[must_use]
    pub fn new(stream: Ws) -> Self {
        let (sink, stream) = stream.split();
        Self {
            sink: Mutex::new(sink),
            stream: Mutex::new(stream),
        }
    }
}

impl Connection for HttpTunnelConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut guard = self.sink.lock().await;
            guard
                .send(Message::Binary(data.to_vec().into()))
                .await
                .map_err(|e| NetworkError::Transport(format!("http-tunnel send: {e}")))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut guard = self.stream.lock().await;
            loop {
                match guard.next().await {
                    // Stream ended cleanly — no more frames will
                    // ever arrive. Surface as `Closed` so guests can
                    // distinguish it from a mid-stream transport
                    // failure.
                    None => return Err(NetworkError::Closed),
                    Some(Err(e)) => {
                        return Err(NetworkError::Transport(format!(
                            "http-tunnel recv: {e}"
                        )))
                    }
                    Some(Ok(msg)) => match msg {
                        Message::Binary(bytes) => return Ok(bytes.to_vec()),
                        // Text frames are not part of the ADR-0025
                        // byte-stream contract; the peer sent one by
                        // mistake — surface as a transport error so
                        // the guest sees the boundary violation.
                        Message::Text(_) => {
                            return Err(NetworkError::Transport(
                                "http-tunnel recv: unexpected text frame".into(),
                            ))
                        }
                        // Control frames (Ping / Pong) are handled
                        // by `tokio-tungstenite` internally — a Ping
                        // we still observe means the peer echoed one
                        // back before completing its own auto-pong.
                        // Loop and read the next frame in either case.
                        Message::Ping(_) | Message::Pong(_) => continue,
                        // A Close frame from the peer signals an
                        // orderly shutdown. Surface as `Closed`.
                        Message::Close(_) => return Err(NetworkError::Closed),
                        // `Frame` is only emitted when the caller has
                        // opted into raw frame delivery via a
                        // tungstenite `raw_frame` feature; we don't,
                        // but the enum is `#[non_exhaustive]` so
                        // pattern-match completeness needs a catch-all.
                        _ => {
                            return Err(NetworkError::Transport(
                                "http-tunnel recv: unhandled frame kind".into(),
                            ))
                        }
                    },
                }
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Queue an application-initiated Close frame on the send
            // half, then finish the sink. Both steps are best-effort
            // — the ADR-0025 WIT documents `close` as idempotent +
            // async-nop-tolerant, so a second call (or one on an
            // already-closed stream) is fine to swallow.
            let mut guard = self.sink.lock().await;
            let frame = CloseFrame {
                code: Self::CLOSE_CODE,
                reason: Utf8Bytes::from_static(Self::CLOSE_REASON),
            };
            let _ = guard.send(Message::Close(Some(frame))).await;
            let _ = guard.close().await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declines_non_ws_identity() {
        assert!(HttpTunnelTransportProvider::parse_identity("wasmos:actor/x").is_none());
        assert!(HttpTunnelTransportProvider::parse_identity("http://example.com").is_none());
        assert!(HttpTunnelTransportProvider::parse_identity("https://example.com").is_none());
        assert!(HttpTunnelTransportProvider::parse_identity("iroh://abc").is_none());
        assert!(HttpTunnelTransportProvider::parse_identity("").is_none());
    }

    #[test]
    fn accepts_wss_identity() {
        let url = HttpTunnelTransportProvider::parse_identity(
            "wss://relay.example.com/wasmos-tunnel/wasmos:actor/cart",
        )
        .expect("wss should parse");
        assert_eq!(url.scheme(), "wss");
        assert_eq!(url.host_str(), Some("relay.example.com"));
    }

    #[test]
    fn accepts_ws_identity() {
        let url = HttpTunnelTransportProvider::parse_identity("ws://127.0.0.1:8080/hi")
            .expect("ws should parse");
        assert_eq!(url.scheme(), "ws");
        assert_eq!(url.port(), Some(8080));
    }

    #[test]
    fn provider_name_matches_const() {
        let p = HttpTunnelTransportProvider::new();
        assert_eq!(p.name(), PROVIDER_NAME);
    }

    #[test]
    fn with_base_url_stores_url() {
        let p = HttpTunnelTransportProvider::with_base_url("https://relay.example.com/")
            .expect("valid base url should parse");
        assert_eq!(
            p.base_url().map(Url::as_str),
            Some("https://relay.example.com/")
        );
    }

    #[test]
    fn with_base_url_rejects_garbage() {
        assert!(HttpTunnelTransportProvider::with_base_url("not a url").is_err());
    }
}
