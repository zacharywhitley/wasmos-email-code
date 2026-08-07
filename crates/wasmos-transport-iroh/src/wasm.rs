//! Browser (`wasm32-unknown-unknown`) lane — the ADR-0025 §Rollout
//! **S5** iroh-backed transport provider for browser-hosted wasmos
//! instances.
//!
//! # Shape parity with the native lane
//!
//! The public struct names ([`IrohTransportProvider`],
//! [`IrohConnection`]) and constructor signatures mirror the
//! native lane at [`crate::native`] so a downstream embedder's
//! bootstrap code can wire the same provider under both targets
//! with `#[cfg(target_family = "wasm")]` swaps around the trait
//! objects it registers. The trait these types implement here
//! comes from [`crate::wasm_shim`] rather than
//! `wasmos_runtime::host_network` — the latter does not compile
//! for wasm — but the shim is a byte-for-byte mirror of the
//! native trait's signatures.
//!
//! # DERP-only relay
//!
//! Browsers cannot bind UDP sockets. iroh 1.x handles this via the
//! `wasm_browser` cfg alias its build.rs sets — inside iroh,
//! `presets::N0` on wasm swaps the native direct-QUIC path for a
//! PkarrResolver + n0 relay mesh (DERP-only), and the underlying
//! socket transport uses WebSocket to reach the relay. The wasm
//! lane here does not need to touch any of that plumbing — it
//! just calls `Endpoint::builder(presets::N0).bind()` the same way
//! the native lane does. iroh's own gates handle the swap.
//!
//! # Runtime driver
//!
//! iroh's browser code path drives futures under
//! `wasm-bindgen-futures::spawn_local` — the browser embedder
//! provides no external tokio runtime, but iroh does not require
//! one. `Endpoint::connect` / `Connection::open_bi` / `SendStream::
//! write_all` / `RecvStream::read` are all `async fn`s the caller
//! can `.await` from any wasm-side executor (typically
//! `wasm_bindgen_futures::spawn_local` for the top-level task).

use std::{cell::RefCell, fmt, future::Future, pin::Pin, str::FromStr};

use iroh::{
    endpoint::{presets, RecvStream, SendStream},
    Endpoint, EndpointAddr, EndpointId,
};

use crate::wasm_shim::{BoxConnection, Connection, NetworkError, TransportProvider};
use crate::{IROH_URI_SCHEME, IROH_URI_SCHEME_WITH_SLASHES, RECV_CHUNK_BYTES};

/// iroh-backed `TransportProvider` for browser-hosted wasmos
/// instances. Owns an [`iroh::Endpoint`] configured for DERP-only
/// relay (browsers cannot bind UDP sockets) and dials peers whose
/// identity string decodes as `iroh://<endpoint-id>`.
///
/// See the module-level docstring for the DERP-only rationale and
/// the shape-parity contract with the native lane at
/// [`crate::native::IrohTransportProvider`].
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
    /// entry point — the browser embedder is responsible for the
    /// endpoint's crypto provider, relay list, address-lookup
    /// wiring, and (if it also intends to accept inbound peer
    /// streams for this provider) the ALPN list it advertises.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    /// Bind a fresh endpoint with the standard n0 preset. On wasm,
    /// this configures PkarrResolver + n0 relay mesh (DERP-only) —
    /// iroh's own `wasm_browser` cfg gates swap the direct-QUIC
    /// path for a relay-only shape automatically.
    ///
    /// # Errors
    /// Returns any error [`iroh::Endpoint::bind`] surfaces —
    /// typically a crypto-provider misconfiguration or a relay
    /// handshake failure.
    pub async fn bind() -> anyhow::Result<Self> {
        let endpoint = Endpoint::bind(presets::N0)
            .await
            .map_err(|e| anyhow::anyhow!("iroh browser-lane bind: {e}"))?;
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
    /// or register additional runtime state against the same
    /// endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Parse an ADR-0012 cap-string as an [`iroh::EndpointId`], or
    /// return `None` if this provider does not claim the identity.
    /// Mirrors [`crate::native::IrohTransportProvider::parse_identity`].
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<EndpointId> {
        let stripped = peer.strip_prefix(IROH_URI_SCHEME_WITH_SLASHES)?;
        // The path segment (if any) is reserved for a multi-stream
        // follow-up; at S5 we only address by EndpointId (same as
        // the native S2 shape).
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
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + 'a>> {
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

/// [`Connection`] impl over a single iroh bidirectional QUIC stream,
/// browser-lane variant. Uses [`RefCell`] rather than
/// [`tokio::sync::Mutex`] because wasm32-unknown-unknown is
/// single-threaded (no cross-thread contention is possible in the
/// browser main-thread event loop) and pulling tokio into the wasm
/// graph would drag in its net/rt machinery for no benefit. The
/// wasm-lane [`Connection`] trait accordingly drops the
/// `Send + Sync` bound (see [`crate::wasm_shim::Connection`] docs).
///
/// The stream halves are held for the lifetime of the future via
/// `RefCell::borrow_mut` — the assumption is that a single
/// `send` / `recv` call is in flight at a time on each half (a
/// concurrent overlapping call panics via `already borrowed`).
/// That matches the runtime resource-table's serialization model —
/// per ADR-0025 §Rationale, WIT resources are dispatched
/// sequentially; concurrent async ops on the same resource
/// happen only if the guest explicitly races them, in which case
/// a panic is the correct diagnostic.
pub struct IrohConnection {
    // Held so `close` can queue the QUIC-level close message and so
    // dropping the struct tears down the underlying connection —
    // the send/recv halves borrow from this.
    conn: iroh::endpoint::Connection,
    send: RefCell<SendStream>,
    recv: RefCell<RecvStream>,
}

impl IrohConnection {
    /// Application-level error code emitted on the peer when
    /// [`Connection::close`] queues the QUIC-level close. Mirrors
    /// [`crate::native::IrohConnection::CLOSE_CODE`].
    pub const CLOSE_CODE: u32 = 0;

    /// Reason string emitted on the peer's `connection.closed()`
    /// wake. Mirrors [`crate::native::IrohConnection::CLOSE_REASON`]
    /// but includes the `browser` sub-tag so an audit consumer can
    /// distinguish a browser-side close from a native-side close.
    pub const CLOSE_REASON: &'static [u8] =
        b"wasmos-transport-iroh (browser): connection closed";

    /// Wrap the three halves of an established iroh bidirectional
    /// stream.
    #[must_use]
    pub fn new(
        conn: iroh::endpoint::Connection,
        send: SendStream,
        recv: RecvStream,
    ) -> Self {
        Self {
            conn,
            send: RefCell::new(send),
            recv: RefCell::new(recv),
        }
    }
}

impl Connection for IrohConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + 'a>> {
        Box::pin(async move {
            let mut guard = self.send.borrow_mut();
            guard
                .write_all(data)
                .await
                .map_err(|e| NetworkError::Transport(format!("iroh send: {e}")))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + 'a>> {
        Box::pin(async move {
            let mut guard = self.recv.borrow_mut();
            let mut buf = vec![0u8; RECV_CHUNK_BYTES];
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

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        Box::pin(async move {
            {
                let mut guard = self.send.borrow_mut();
                let _ = guard.finish();
            }
            self.conn
                .close(Self::CLOSE_CODE.into(), Self::CLOSE_REASON);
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
