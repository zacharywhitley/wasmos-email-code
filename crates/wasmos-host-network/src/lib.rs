//! Abstraction-side satisfier for `wasmos:host/network@0.1.0`.
//!
//! A guest that imports the WIT interface at
//! `wit/deps/wasmos-host/network.wit` calls
//! `connect(peer, protocol) -> result<connection, network-error>`
//! to hand the host an ADR-0012 cap-string identity plus a
//! free-form protocol label; the host resolves the identity
//! through its registered [`NetworkBackend`] and returns a
//! bidirectional byte-stream handle the guest uses for `send` /
//! `recv` / `close`.
//!
//! ## Wire shape
//!
//! Mirrors `wasmos-artifact-service-host` /
//! `wasmos-host-terminal`:
//!
//!   * WIT-variant Rust mirror ([`NetworkError`]) at the crate
//!     root, `derive(WitVariant)` letting the
//!     `#[host_iface(sync)]` classifier lift and lower it.
//!   * A trait ([`NetworkBackend`] + [`NetworkConnection`]) so
//!     embedders can substitute the underlying transport
//!     resolution.
//!   * A handler ([`abstraction::HostNetworkService`]) that
//!     owns a backend, mints `connection` resources per
//!     successful `connect`, and dispatches
//!     `[method]connection.*` / `[resource-drop]connection`
//!     against the side table.
//!
//! ## Resource lifecycle
//!
//! Each successful `connect()` allocates a fresh 32-bit `rep`,
//! stashes the [`NetworkConnection`] under `rep` in a per-
//! instance `HashMap`, and hands the guest a
//! `Resource<ConnectionResource>`. `[method]connection.send` /
//! `[method]connection.recv` / `[method]connection.close`
//! look the connection back up by `rep`;
//! `[resource-drop]connection` removes it.
//!
//! ## Blocking discipline
//!
//! `NetworkConnection::recv` blocks until a chunk arrives or
//! the connection closes. The sync-bridge runs it on a
//! blocking thread; one thread per open connection during a
//! `recv`, matching the pattern
//! `wasmos-artifact-service-host`'s I/O uses.

#![deny(missing_docs)]

pub mod abstraction;
pub mod loopback;
pub mod transport_registry;

pub use abstraction::{install_matching, HostNetworkService, NetworkServiceInstallation};
pub use loopback::LoopbackBackend;
pub use transport_registry::TransportRegistryBackend;

use wasmos_runtime_api::WitVariant;

/// Mirror of the WIT `wasmos:host/network.network-error`
/// variant. Four arms per the WIT — `unresolved` (no provider
/// claimed the identity), `unauthorized` (grant missing),
/// `transport(string)` (provider failed), `closed` (peer or
/// local close).
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum NetworkError {
    /// No registered provider claimed the identity. Terminal
    /// for this identity until the provider registry changes.
    Unresolved,
    /// Invocation lacks a matching grant, or the grant was
    /// revoked. Caller SHOULD NOT retry without re-obtaining
    /// a grant.
    Unauthorized,
    /// Provider dialed and failed, or a post-dial I/O op
    /// failed. String is a diagnostic; callers SHOULD NOT
    /// branch on its content.
    Transport(String),
    /// The connection was closed by the peer or by an explicit
    /// `close` call. In-flight `recv` calls resolve here.
    Closed,
}

/// A backend that satisfies `wasmos:host/network`. Embedders
/// compose one from a real transport-provider registry (iroh,
/// zenoh, http-tunnel); tests use [`LoopbackBackend`].
///
/// The handler ([`abstraction::HostNetworkService`]) wraps the
/// backend and exposes it through a `SyncHostCall` dispatcher.
pub trait NetworkBackend: Send + Sync {
    /// Resolve `peer` through the backend's provider registry
    /// and dial. `protocol` is opaque; providers MAY map it
    /// (iroh ALPN, zenoh key expression) or ignore it.
    ///
    /// `Unresolved` MUST be returned when no provider claims
    /// the identity — the guest treats it as terminal.
    /// `Unauthorized` is for grant-missing (embedders that
    /// don't do grant enforcement never return it).
    fn connect(
        &self,
        peer: &str,
        protocol: &str,
    ) -> Result<Box<dyn NetworkConnection>, NetworkError>;
}

/// A live bidirectional byte-stream. Methods correspond one-
/// for-one to the WIT `connection` resource methods.
/// Implementations MUST be `Send + 'static` — connections are
/// stored in a `Mutex<Box<dyn NetworkConnection>>` inside a
/// `HashMap` and moved across handler invocations that may
/// land on different threads.
///
/// After [`Self::close`], subsequent [`Self::send`] /
/// [`Self::recv`] calls MUST return [`NetworkError::Closed`].
pub trait NetworkConnection: Send + 'static {
    /// Send `data` to the peer. Buffering + framing are
    /// provider-defined; callers MUST NOT assume the write is
    /// atomic across arbitrarily-sized `data`.
    fn send(&mut self, data: &[u8]) -> Result<(), NetworkError>;

    /// Receive the next chunk of bytes. Blocks until data is
    /// available or the connection closes. Chunk boundaries
    /// are provider-defined and MAY NOT correspond to peer
    /// `send` boundaries.
    fn recv(&mut self) -> Result<Vec<u8>, NetworkError>;

    /// Close the connection. Idempotent; a second close is a
    /// no-op. In-flight `recv` calls resolve with
    /// [`NetworkError::Closed`].
    fn close(&mut self);
}
