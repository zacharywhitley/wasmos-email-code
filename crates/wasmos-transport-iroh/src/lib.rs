//! `wasmos-transport-iroh` — ADR-0025 §Rollout **S2 landing**.
//!
//! First non-HTTP implementation of the runtime-side
//! [`TransportProvider`] trait (defined in
//! `wasmos-runtime::host_network`) behind the identity-addressed
//! `wasmos:host/network` Layer-1 host capability. Guests never see
//! iroh vocabulary — the `NodeId`, ALPN, and QUIC stream types stay
//! host-side per ADR-0004's Layer-1 uniform discipline.
//!
//! # Public surface
//!
//! - [`IrohTransportProvider`] — owns an [`iroh::Endpoint`] and
//!   implements [`wasmos_runtime::host_network::TransportProvider`].
//!   Constructors:
//!     - [`IrohTransportProvider::new`] wraps a pre-built endpoint an
//!       embedder has already configured (crypto provider, relays,
//!       DNS address-lookup, custom ALPNs).
//!     - [`IrohTransportProvider::bind`] is a convenience that binds
//!       with `iroh::endpoint::presets::N0` (the standard n0 relays +
//!       DNS address-lookup) — suitable for a native embedder that
//!       just wants to be dialable.
//! - [`IROH_URI_SCHEME`] — the cap-string prefix this provider
//!   claims. Any identity that does not start with `iroh://` is
//!   declined so the [`TransportRegistry`] can fall through to the
//!   next provider (zenoh, wireguard, http-tunnel-fallback, ...).
//! - [`IROH_URI_SCHEME_WITH_SLASHES`] — same as [`IROH_URI_SCHEME`],
//!   kept as a `const` so downstream tests can build the canonical
//!   identity without depending on formatting.
//!
//! [`TransportRegistry`]: wasmos_runtime::host_network::TransportRegistry
//!
//! # Identity mapping (S2)
//!
//! The cap-string grammar (ADR-0012) is transport-agnostic;
//! individual providers pick a URI-scheme sub-space they own. This
//! crate claims `iroh://`:
//!
//! ```text
//! iroh://<endpoint-id>          # dialed via EndpointId (hex or
//!                               #   z-base-32; whatever
//!                               #   `iroh::EndpointId::from_str`
//!                               #   accepts)
//! iroh://<endpoint-id>/<path>   # `<path>` is ignored at S2 — the
//!                               #   protocol argument covers the
//!                               #   sub-resource dimension. Reserved
//!                               #   for a multi-stream follow-up
//!                               #   (see ADR-0025 §Open questions).
//! ```
//!
//! Anything that does not parse (missing `iroh://` prefix, malformed
//! endpoint id) returns `None` from [`TransportProvider::dial`] so
//! the [`TransportRegistry`] falls through to the next registered
//! provider. A well-formed identity that iroh then fails to reach
//! surfaces as `NetworkError::Transport(<diagnostic>)` — the
//! registry short-circuits at that point per ADR-0025 §Decision.
//!
//! # Protocol argument (ALPN mapping)
//!
//! The `protocol` argument to
//! [`wasmos::host::network::connect`](../../wit/deps/wasmos-host/network.wit)
//! is a free-form label the guest and its peer agree on
//! (`"chronos.replay/1"`, `"kv.stream/1"`, ...). This provider maps
//! it directly to iroh's ALPN — the bytes of the string become the
//! ALPN wire value. Peers using this provider on both sides therefore
//! see the guest's protocol label as-is.
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — S3. The
//!   provider is called only after the runtime-side grant check
//!   passes, so grant semantics are enforced above this crate.
//! - Audit emission (ADR-0016) — S3. Similarly emitted from the
//!   runtime, not this provider.
//! - Multi-stream framing per `connection`. S2 uses a single
//!   `open_bi` stream per dial; the ADR-0025 §Open questions
//!   follow-up (`stream` sub-resource) lifts multi-stream to the
//!   WIT once a real consumer needs it.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{fmt, future::Future, pin::Pin, str::FromStr};

use iroh::{
    endpoint::{presets, RecvStream, SendStream},
    Endpoint, EndpointAddr, EndpointId,
};
use tokio::sync::Mutex;
use wasmos_runtime::host_network::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// URI scheme this provider claims — `iroh://` (without the trailing
/// path). Every identity handed to [`TransportProvider::dial`] that
/// does not start with this prefix is declined so the registry can
/// fall through to the next provider.
pub const IROH_URI_SCHEME: &str = "iroh";

/// Full `"iroh://"` marker string — the scheme plus the URI's
/// authority separator. Callers embedding this in a formatted
/// identity can use this constant so a rename cascades in one place.
pub const IROH_URI_SCHEME_WITH_SLASHES: &str = "iroh://";

/// Chunk size for a single `recv` call. iroh's `RecvStream::read`
/// returns whatever is currently buffered up to the caller's slice
/// size — the ADR-0025 WIT explicitly documents that chunk
/// boundaries are provider-defined and MAY NOT correspond to peer
/// `send` boundaries, so this cap is a policy choice about how much
/// memory the runtime pins per `recv` call, not a semantic one.
const RECV_CHUNK_BYTES: usize = 64 * 1024;

/// iroh-backed [`TransportProvider`]. Owns an [`iroh::Endpoint`] and
/// dials peers whose identity string decodes as
/// `iroh://<endpoint-id>`.
///
/// Construction is decoupled from configuration deliberately: the
/// caller decides which iroh preset, relays, address-lookup service,
/// and ALPN list to use, then hands the built endpoint to
/// [`IrohTransportProvider::new`]. The
/// [`IrohTransportProvider::bind`] convenience covers the "just make
/// it work with n0 defaults" case.
///
/// The provider is `Send + Sync + 'static` because
/// [`TransportProvider`] requires it — [`iroh::Endpoint`] is itself
/// clonable and internally reference-counted.
pub struct IrohTransportProvider {
    endpoint: Endpoint,
}

impl fmt::Debug for IrohTransportProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrohTransportProvider")
            .field("endpoint_id", &self.endpoint.id())
            .finish()
    }
}

impl IrohTransportProvider {
    /// Wrap an already-configured [`iroh::Endpoint`]. Preferred
    /// entry point — the embedder is responsible for the endpoint's
    /// bind address, crypto provider, address-lookup wiring, and
    /// (if it also intends to accept inbound peer streams for this
    /// provider) the ALPN list it advertises.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    /// Bind a fresh endpoint with the standard n0 preset (relay
    /// mode + pkarr address-lookup + tls-ring crypto provider) and
    /// return the wrapped provider. Suitable for a native embedder
    /// that just wants to be dialable by identity through iroh's
    /// default discovery mesh.
    ///
    /// # Errors
    /// Returns any error [`iroh::Endpoint::bind`] surfaces —
    /// typically a socket bind failure or a missing crypto provider.
    pub async fn bind() -> anyhow::Result<Self> {
        let endpoint = Endpoint::bind(presets::N0).await?;
        Ok(Self::new(endpoint))
    }

    /// This provider's local [`iroh::EndpointId`]. Downstream
    /// embedders publish this via whatever discovery mechanism they
    /// prefer so remote peers can dial back with the ADR-0012
    /// cap-string `iroh://<endpoint-id>`.
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Canonical cap-string identity for this provider — the value
    /// a remote peer would use as the `peer` argument to
    /// `wasmos:host/network.connect`. Convenience for tests and
    /// embedder-side wiring; the actual grammar policing lives in
    /// the capability authority.
    #[must_use]
    pub fn identity(&self) -> String {
        format!("{IROH_URI_SCHEME_WITH_SLASHES}{}", self.endpoint.id())
    }

    /// Immutable handle to the wrapped [`iroh::Endpoint`] — useful
    /// for embedders that need to also accept inbound peer streams
    /// (see the smoke test at `tests/roundtrip.rs`) or register
    /// additional runtime state against the same endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Parse an ADR-0012 cap-string as an [`iroh::EndpointId`], or
    /// return `None` if this provider does not claim the identity.
    /// Public so downstream tests can assert on the parse behavior
    /// without going through [`TransportProvider::dial`].
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<EndpointId> {
        let stripped = peer.strip_prefix(IROH_URI_SCHEME_WITH_SLASHES)?;
        // The path segment (if any) is reserved for a multi-stream
        // follow-up; at S2 we only address by EndpointId.
        let head = stripped.split('/').next().unwrap_or("");
        EndpointId::from_str(head).ok()
    }
}

impl TransportProvider for IrohTransportProvider {
    fn name(&self) -> &str {
        IROH_URI_SCHEME
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let endpoint_id = Self::parse_identity(peer)?;
            let alpn = protocol.as_bytes().to_vec();
            let result = async {
                let addr: EndpointAddr = endpoint_id.into();
                let conn = self
                    .endpoint
                    .connect(addr, &alpn)
                    .await
                    .map_err(|e| NetworkError::Transport(format!("iroh connect: {e}")))?;
                let (send, recv) = conn
                    .open_bi()
                    .await
                    .map_err(|e| NetworkError::Transport(format!("iroh open_bi: {e}")))?;
                let boxed: BoxConnection = Box::new(IrohConnection::new(conn, send, recv));
                Ok::<_, NetworkError>(boxed)
            }
            .await;
            Some(result)
        })
    }
}

/// [`Connection`] impl over a single iroh bidirectional QUIC stream.
///
/// The underlying [`iroh::endpoint::Connection`] is kept alive
/// alongside its streams so dropping the [`IrohConnection`] tears
/// down the QUIC connection (send / recv streams borrow from the
/// connection's lifetime).
///
/// The two stream halves are guarded by [`tokio::sync::Mutex`]es
/// because the [`Connection`] trait's methods take `&self` — the
/// runtime resource-table stores the connection behind a shared
/// reference so a guest calling `send` and `recv` concurrently is
/// well-defined. iroh's `SendStream::write_all` and
/// `RecvStream::read` take `&mut self`; the mutex is the minimum
/// synchronization needed. Contention on either half is
/// application-controlled — a guest that issues sequential
/// send/recv pairs sees no lock overhead beyond the uncontended
/// acquire.
pub struct IrohConnection {
    // Held so `close` can queue the QUIC-level close message and so
    // dropping the struct tears down the underlying connection —
    // the send/recv halves borrow from this.
    conn: iroh::endpoint::Connection,
    send: Mutex<SendStream>,
    recv: Mutex<RecvStream>,
}

impl IrohConnection {
    /// Application-level error code emitted on the peer when
    /// [`Connection::close`] queues the QUIC-level close. Value is
    /// arbitrary but non-zero-adjacent so a log-scraping operator
    /// can distinguish a wasmos-driven close from a peer- or
    /// transport-driven one.
    pub const CLOSE_CODE: u32 = 0;

    /// Reason string emitted on the peer's `connection.closed()`
    /// wake — matches the diagnostics an ADR-0016 audit consumer
    /// would want to see when correlating a `network.close` audit
    /// record with a peer's transport-side view.
    pub const CLOSE_REASON: &'static [u8] = b"wasmos-transport-iroh: connection closed";

    /// Wrap the three halves of an established iroh bidirectional
    /// stream. Public so downstream tests / follow-up providers can
    /// re-use the [`Connection`] impl if they open the streams
    /// themselves.
    #[must_use]
    pub fn new(
        conn: iroh::endpoint::Connection,
        send: SendStream,
        recv: RecvStream,
    ) -> Self {
        Self {
            conn,
            send: Mutex::new(send),
            recv: Mutex::new(recv),
        }
    }
}

impl Connection for IrohConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut guard = self.send.lock().await;
            guard
                .write_all(data)
                .await
                .map_err(|e| NetworkError::Transport(format!("iroh send: {e}")))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut guard = self.recv.lock().await;
            let mut buf = vec![0u8; RECV_CHUNK_BYTES];
            // iroh's `RecvStream::read` returns `Ok(None)` when the
            // peer has finished the stream — surface that as the
            // shared `Closed` variant so guests can distinguish it
            // from a mid-stream transport failure.
            let n = guard
                .read(&mut buf)
                .await
                .map_err(|e| NetworkError::Transport(format!("iroh recv: {e}")))?
                .ok_or(NetworkError::Closed)?;
            if n == 0 {
                return Err(NetworkError::Closed);
            }
            buf.truncate(n);
            Ok(buf)
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Queue FIN on the send half so the peer's `recv` sees
            // an end-of-stream, then queue a QUIC-level connection
            // close so the peer's `connection.closed()` wake fires.
            // Both calls are sync-only in iroh's API (they enqueue
            // the frame; the socket task actually transmits it), so
            // there is nothing to `await` here beyond the mutex
            // acquire. The ADR-0025 WIT explicitly documents
            // `close` as idempotent + async-nop-tolerant — a
            // second call (or one on an already-closed stream) is
            // fine to swallow.
            {
                let mut guard = self.send.lock().await;
                let _ = guard.finish();
            }
            self.conn.close(
                Self::CLOSE_CODE.into(),
                Self::CLOSE_REASON,
            );
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declines_non_iroh_identity() {
        assert!(IrohTransportProvider::parse_identity("wasmos:actor/x").is_none());
        assert!(IrohTransportProvider::parse_identity("http://example.com").is_none());
        assert!(IrohTransportProvider::parse_identity("").is_none());
    }

    #[test]
    fn declines_malformed_endpoint_id() {
        assert!(IrohTransportProvider::parse_identity("iroh://not-a-real-key").is_none());
        assert!(IrohTransportProvider::parse_identity("iroh://").is_none());
    }
}
