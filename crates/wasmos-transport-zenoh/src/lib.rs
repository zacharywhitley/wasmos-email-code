//! `wasmos-transport-zenoh` — ADR-0025 §Rollout **S6 landing**.
//!
//! zenoh-backed implementation of the runtime-side
//! [`TransportProvider`] trait (defined in
//! `wasmos-runtime::host_network`) behind the identity-addressed
//! `wasmos:host/network` Layer-1 host capability. Guests never see
//! zenoh vocabulary — `KeyExpr`, `Session`, and the pub/sub
//! primitives stay host-side per ADR-0004's Layer-1 uniform
//! discipline.
//!
//! # Public surface
//!
//! - [`ZenohTransportProvider`] — owns a [`zenoh::Session`] and
//!   implements [`wasmos_runtime::host_network::TransportProvider`].
//!   Constructors:
//!     - [`ZenohTransportProvider::new`] wraps a pre-built session
//!       an embedder has already configured (transport endpoints,
//!       peer-mode vs client-mode, discovery settings).
//!     - [`ZenohTransportProvider::open`] is a convenience that
//!       calls [`zenoh::open`] with a default [`zenoh::Config`] —
//!       suitable for a native embedder that just wants a peer
//!       session with zenoh's default gossip/multicast discovery.
//! - [`ZENOH_URI_SCHEME`] — the cap-string prefix this provider
//!   claims. Any identity that does not start with `zenoh://` is
//!   declined so the `TransportRegistry` can fall through to the
//!   next provider (iroh, wireguard, http-tunnel-fallback, ...).
//! - [`ZENOH_URI_SCHEME_WITH_SLASHES`] — same as [`ZENOH_URI_SCHEME`],
//!   kept as a `const` so downstream tests can build the canonical
//!   identity without depending on formatting.
//!
//! # Identity mapping (S6)
//!
//! The cap-string grammar (ADR-0012) is transport-agnostic;
//! individual providers pick a URI-scheme sub-space they own. This
//! crate claims `zenoh://`:
//!
//! ```text
//! zenoh://<keyexpr>          # the substring after `zenoh://` is
//!                            #   handed to `KeyExpr::try_from`
//!                            #   verbatim; the base for both the
//!                            #   uplink and downlink sub-keyexprs
//! ```
//!
//! Anything that does not parse (missing `zenoh://` prefix,
//! malformed key-expression) returns `None` from
//! [`TransportProvider::dial`] so the `TransportRegistry` falls
//! through to the next registered provider. A well-formed identity
//! whose session or subscriber declaration then fails surfaces as
//! [`NetworkError::Transport`] — the registry short-circuits at
//! that point per ADR-0025 §Decision.
//!
//! # Byte-stream mapping
//!
//! Zenoh is natively a pub/sub + query system, not a byte-stream
//! transport. To satisfy the ADR-0025
//! [`Connection`](wasmos_runtime::host_network::Connection) trait's
//! bidirectional send / recv verbs this provider carves the base
//! key-expression into two sub-keyexprs:
//!
//! ```text
//! <keyexpr>/c2s        # dialer → peer; dialer PUBLISHES here
//! <keyexpr>/s2c        # peer → dialer; dialer SUBSCRIBES here
//! ```
//!
//! The peer on the other side of the channel is expected to mirror
//! the mapping (subscribe on `.../c2s`, publish on `.../s2c`) — the
//! smoke test at `tests/roundtrip.rs` demonstrates the pattern.
//! This is a provider-owned convention; the ADR-0025 WIT surface
//! never mentions either sub-keyexpr. A follow-up may lift the
//! convention to a configurable strategy if a real consumer wants
//! it (see ADR-0025 §Open questions).
//!
//! The `protocol` argument to
//! [`wasmos::host::network::connect`](../../wit/deps/wasmos-host/network.wit)
//! is currently **ignored** by this provider — zenoh has no direct
//! ALPN-style protocol negotiator on a per-session basis. A
//! follow-up may thread `protocol` into the keyexpr suffix
//! (`<keyexpr>/c2s/<protocol>`) or a zenoh attachment; deferred to
//! avoid picking a wire shape before a real consumer surfaces.
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — enforced
//!   above this crate. The provider is called only after the
//!   runtime-side grant check passes (per ADR-0025 §Consequences),
//!   so grant semantics are enforced above this crate.
//! - Audit emission (ADR-0016) — same story; emitted from the
//!   runtime, not this provider.
//! - Multi-stream framing per `connection`. S6 uses a single c2s /
//!   s2c pair per dial; a `stream` sub-resource lifting on the WIT
//!   is deferred to ADR-0025 §Open questions.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{fmt, future::Future, pin::Pin, sync::Arc};

use tokio::sync::Mutex;
use wasmos_runtime::host_network::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};
use zenoh::{
    handlers::{DefaultHandler, FifoChannelHandler},
    key_expr::KeyExpr,
    pubsub::Subscriber,
    sample::Sample,
    Session,
};

/// URI scheme this provider claims — `zenoh` (without the `://`).
/// Every identity handed to [`TransportProvider::dial`] that does
/// not start with the `zenoh://` prefix is declined so the registry
/// can fall through to the next provider.
pub const ZENOH_URI_SCHEME: &str = "zenoh";

/// Full `"zenoh://"` marker string — the scheme plus the URI's
/// authority separator. Callers embedding this in a formatted
/// identity can use this constant so a rename cascades in one place.
pub const ZENOH_URI_SCHEME_WITH_SLASHES: &str = "zenoh://";

/// Sub-keyexpr suffix the dialer PUBLISHES on. The peer on the
/// other side of the byte-stream subscribes on the same suffix.
pub const C2S_SUFFIX: &str = "c2s";

/// Sub-keyexpr suffix the dialer SUBSCRIBES on. The peer on the
/// other side of the byte-stream publishes on the same suffix.
pub const S2C_SUFFIX: &str = "s2c";

/// zenoh-backed [`TransportProvider`]. Owns an [`zenoh::Session`]
/// and dials peers whose identity string decodes as
/// `zenoh://<keyexpr>`.
///
/// Construction is decoupled from configuration deliberately: the
/// caller decides which zenoh mode / endpoints / discovery settings
/// to use, then hands the built session to
/// [`ZenohTransportProvider::new`]. The
/// [`ZenohTransportProvider::open`] convenience covers the "just
/// make it work with zenoh defaults" case.
///
/// The provider is `Send + Sync + 'static` because
/// [`TransportProvider`] requires it — [`zenoh::Session`] is itself
/// clonable and internally reference-counted, and we hold it behind
/// an [`Arc`] so subscribers/publishers created against it can
/// outlive a local binding.
pub struct ZenohTransportProvider {
    session: Arc<Session>,
}

impl fmt::Debug for ZenohTransportProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZenohTransportProvider").finish()
    }
}

impl ZenohTransportProvider {
    /// Wrap an already-configured [`zenoh::Session`]. Preferred
    /// entry point — the embedder is responsible for the session's
    /// mode (peer / client / router), transport endpoints, and
    /// discovery settings.
    #[must_use]
    pub fn new(session: Arc<Session>) -> Self {
        Self { session }
    }

    /// Open a fresh peer-mode session with zenoh's default
    /// [`zenoh::Config`] and return the wrapped provider. Suitable
    /// for a native embedder that just wants a session on zenoh's
    /// gossip / multicast discovery mesh with no bespoke transport
    /// configuration.
    ///
    /// # Errors
    /// Returns any error [`zenoh::open`] surfaces — typically a
    /// transport-bind failure or a malformed default config.
    pub async fn open() -> anyhow::Result<Self> {
        let session = zenoh::open(zenoh::Config::default())
            .await
            .map_err(|e| anyhow::anyhow!("zenoh::open failed: {e}"))?;
        Ok(Self::new(Arc::new(session)))
    }

    /// Immutable handle to the wrapped [`zenoh::Session`] — useful
    /// for embedders that need to also accept inbound streams for
    /// this provider (see the smoke test at `tests/roundtrip.rs`)
    /// or register additional runtime state against the same
    /// session.
    #[must_use]
    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// Parse an ADR-0012 cap-string as an owned [`KeyExpr`], or
    /// return `None` if this provider does not claim the identity.
    /// Public so downstream tests can assert on the parse behavior
    /// without going through [`TransportProvider::dial`].
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<KeyExpr<'static>> {
        let stripped = peer.strip_prefix(ZENOH_URI_SCHEME_WITH_SLASHES)?;
        if stripped.is_empty() {
            return None;
        }
        KeyExpr::try_from(stripped.to_string()).ok()
    }
}

impl TransportProvider for ZenohTransportProvider {
    fn name(&self) -> &str {
        ZENOH_URI_SCHEME
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let base = Self::parse_identity(peer)?;
            let result = async {
                // Sub-keyexprs for the two directions. Both are
                // derived from the base keyexpr the identity
                // decoded to, then wrapped in owned form so the
                // subscriber / publish calls do not borrow from
                // the local `base` binding.
                let base_str: String = base.as_str().to_string();
                let tx_key: KeyExpr<'static> =
                    KeyExpr::try_from(format!("{base_str}/{C2S_SUFFIX}")).map_err(|e| {
                        NetworkError::Transport(format!(
                            "zenoh dial: build c2s keyexpr: {e}"
                        ))
                    })?;
                let rx_key: KeyExpr<'static> =
                    KeyExpr::try_from(format!("{base_str}/{S2C_SUFFIX}")).map_err(|e| {
                        NetworkError::Transport(format!(
                            "zenoh dial: build s2c keyexpr: {e}"
                        ))
                    })?;

                let subscriber = self
                    .session
                    .declare_subscriber(rx_key)
                    .await
                    .map_err(|e| {
                        NetworkError::Transport(format!(
                            "zenoh declare_subscriber: {e}"
                        ))
                    })?;

                let boxed: BoxConnection = Box::new(ZenohConnection::new(
                    self.session.clone(),
                    tx_key,
                    subscriber,
                ));
                Ok::<_, NetworkError>(boxed)
            }
            .await;
            Some(result)
        })
    }
}

/// [`Connection`] impl over a zenoh session's pub/sub pair.
///
/// Holds the outbound key-expression, an owned subscriber on the
/// inbound key-expression, and a shared [`Arc<zenoh::Session>`] so
/// [`Connection::send`] can call [`zenoh::Session::put`] without
/// borrowing from the provider. Dropping the [`ZenohConnection`]
/// undeclares the subscriber (the [`Subscriber`] impl tears down on
/// [`Drop`]).
///
/// The send half is guarded by a [`tokio::sync::Mutex`] purely to
/// serialize concurrent guest-side `send` calls with a well-defined
/// order — zenoh's [`Session::put`] itself takes `&self` and is
/// safe to call concurrently, but the mutex makes the byte-order
/// deterministic under a guest that races two `send`s on the same
/// connection.
pub struct ZenohConnection {
    session: Arc<Session>,
    tx_key: KeyExpr<'static>,
    send_gate: Mutex<()>,
    // `FifoChannelHandler<Sample>` is the concrete handler type
    // [`DefaultHandler`] resolves to — spelled out here so the
    // struct field has a stable name for downstream diagnostics.
    subscriber: Subscriber<FifoChannelHandler<Sample>>,
}

impl ZenohConnection {
    /// Wrap a zenoh session + outbound key-expression + inbound
    /// subscriber. Public so downstream tests / follow-up providers
    /// can re-use the [`Connection`] impl if they open the pub/sub
    /// pair themselves.
    #[must_use]
    pub fn new(
        session: Arc<Session>,
        tx_key: KeyExpr<'static>,
        subscriber: Subscriber<FifoChannelHandler<Sample>>,
    ) -> Self {
        Self {
            session,
            tx_key,
            send_gate: Mutex::new(()),
            subscriber,
        }
    }

    /// Explicit accessor for the outbound keyexpr — useful for
    /// tests that want to assert the c2s / s2c convention holds.
    #[must_use]
    pub fn tx_key(&self) -> &KeyExpr<'static> {
        &self.tx_key
    }

    /// Explicit accessor for the subscriber (which knows its own
    /// inbound keyexpr via [`Subscriber::key_expr`]).
    #[must_use]
    pub fn subscriber(&self) -> &Subscriber<FifoChannelHandler<Sample>> {
        &self.subscriber
    }
}

// [`DefaultHandler`] used at build time so downstream call sites can
// name the resolved handler type without depending on `zenoh`'s
// internal alias graph. The `Subscriber<FifoChannelHandler<Sample>>`
// spelling in the struct field is the concrete result of the default
// handler pipeline.
#[allow(dead_code)]
type _DefaultHandlerCheck = DefaultHandler;

impl Connection for ZenohConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let _guard = self.send_gate.lock().await;
            self.session
                .put(&self.tx_key, data.to_vec())
                .await
                .map_err(|e| NetworkError::Transport(format!("zenoh send: {e}")))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let sample = self
                .subscriber
                .recv_async()
                .await
                .map_err(|_| NetworkError::Closed)?;
            Ok(sample.payload().to_bytes().to_vec())
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Zenoh has no per-channel close verb — a subscriber's
            // undeclare fires on Drop, and Session::close is a
            // whole-session operation we deliberately do NOT invoke
            // here (the session is shared across every connection
            // the provider hands out). The ADR-0025 WIT documents
            // `close` as idempotent + async-nop-tolerant, so a
            // no-op is well-defined; the actual teardown happens
            // when the `ZenohConnection` is dropped and the
            // subscriber's `Drop` impl undeclares.
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declines_non_zenoh_identity() {
        assert!(ZenohTransportProvider::parse_identity("wasmos:actor/x").is_none());
        assert!(ZenohTransportProvider::parse_identity("iroh://abc").is_none());
        assert!(ZenohTransportProvider::parse_identity("http://example.com").is_none());
        assert!(ZenohTransportProvider::parse_identity("").is_none());
    }

    #[test]
    fn declines_empty_keyexpr() {
        assert!(ZenohTransportProvider::parse_identity("zenoh://").is_none());
    }

    #[test]
    fn accepts_well_formed_keyexpr() {
        assert!(ZenohTransportProvider::parse_identity("zenoh://demo/channel/1").is_some());
        assert!(ZenohTransportProvider::parse_identity("zenoh://wasmos-actor-cart-123").is_some());
    }
}
