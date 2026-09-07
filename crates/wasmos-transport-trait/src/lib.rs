//! ADR-0025 identity-addressed transport trait, extracted from
//! `wasmos-runtime::host_network` per §Consequences.
//!
//! # Why a standalone crate
//!
//! `wasmos-runtime` transitively pulls wasmtime, tokio-net, duckdb,
//! object_store, reqwest, tungstenite, and a full native WASI
//! runtime. `wasmos-transport-*` provider crates + downstream
//! embedders only need the trait shape, not the runtime. Splitting
//! the trait into this crate is what ADR-0025 §Consequences
//! contemplates when it says "provider crates depend on this module
//! only for the trait".
//!
//! # ABI contract with `wasmos-runtime::host_network`
//!
//! The [`NetworkError`] variants below mirror the WIT-generated
//! enum in `wit/deps/wasmos-host/network.wit` one-to-one. A
//! `From`-based bridge between this crate's `NetworkError` and the
//! wasmtime-bindgen'd `wasmos::host::network::NetworkError` lives in
//! `wasmos-runtime::host_network`. Changing the variant order or
//! adding a variant here is a coordinated change with the WIT file
//! and that bridge — never edit in isolation.
//!
//! # Wasm lane
//!
//! `wasmos-transport-iroh/src/wasm_shim.rs` previously vendored a
//! byte-for-byte copy of these types because it couldn't depend on
//! `wasmos-runtime` from a `wasm32-unknown-unknown` build. This
//! crate is the shared home the shim's leading paragraph flagged as
//! future work. The native trait requires `Send + Sync`; the wasm
//! shim deliberately does not (browser main-thread event loop is
//! single-threaded, and many wasm-only handles are `!Send`), so the
//! wasm shim continues to specialise until a follow-up unifies the
//! bounds behind a target-cfg. Extraction here is behaviour-neutral.

#![deny(missing_docs)]

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
};

/// Errors surfaced by the transport layer. Variants mirror the WIT
/// `network-error` variant in `wit/deps/wasmos-host/network.wit`
/// one-to-one; `wasmos-runtime::host_network` provides `From`
/// bridges in both directions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    /// No registered provider claimed the identity.
    Unresolved,
    /// The caller does not hold a matching `network.connect` grant.
    Unauthorized,
    /// The claiming provider dialed but the transport rejected the
    /// attempt (address unreachable, TLS failure, protocol
    /// rejection, ...). The message is a provider-internal
    /// diagnostic per ADR-0025 §Audit.
    Transport(
        /// Provider-internal diagnostic; never displayed to the guest.
        String,
    ),
    /// The peer or the local side closed the connection cleanly.
    Closed,
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unresolved => f.write_str("unresolved"),
            Self::Unauthorized => f.write_str("unauthorized"),
            Self::Transport(msg) => write!(f, "transport: {msg}"),
            Self::Closed => f.write_str("closed"),
        }
    }
}

impl std::error::Error for NetworkError {}

/// Bidirectional byte-stream. Backed by whatever concrete type the
/// provider returned; the runtime never inspects it. The trait uses
/// `Send + Sync` because the connection handle crosses the wasmtime
/// store boundary (owned by a resource table entry, dispatched on
/// the async runtime).
pub trait Connection: Send + Sync {
    /// Send `data` to the peer. Buffering + framing are
    /// provider-defined; callers MUST NOT assume the write is
    /// atomic across arbitrarily-sized `data`.
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>>;

    /// Receive the next chunk of bytes from the peer. Blocks until
    /// data is available or the connection closes. Chunk boundaries
    /// are provider-defined and MAY NOT correspond to peer `send`
    /// boundaries.
    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>>;

    /// Signal an orderly close. Idempotent — a `close` following an
    /// earlier `close` is a no-op.
    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// Boxed `Connection` — what `TransportProvider::dial` returns.
pub type BoxConnection = Box<dyn Connection>;

/// Provider seam. Implementations register themselves in a
/// [`TransportRegistry`] at bootstrap; embedders that never register
/// any provider still see a [`NullTransport`] under the hood.
///
/// A provider's `dial` returns `None` to *decline* the identity so
/// the registry falls through to the next provider. Return
/// `Some(Err(_))` for "I claim this identity but dialing failed" —
/// the registry short-circuits in that case rather than trying
/// later providers.
pub trait TransportProvider: Send + Sync + 'static {
    /// Short name used in `TransportRegistry::provider_names` and
    /// in audit records — provider-defined, no uniqueness contract.
    fn name(&self) -> &str;

    /// Attempt to dial `peer` under `protocol`. See the trait-level
    /// doc for the `Option<Result<_,_>>` semantics.
    fn dial<'a>(
        &'a self,
        peer: &'a str,
        protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>;
}

/// Registry consulted by whatever host wiring (e.g. the
/// `wasmos:host/network` linker in `wasmos-runtime`) is dispatching
/// dials.
///
/// Registration is bootstrap-only in S1 — the registry is built
/// once and cloned into `HostState`. A future slice may lift dynamic
/// registration if the deployment surface asks for it.
#[derive(Clone, Default)]
pub struct TransportRegistry {
    inner: Arc<RwLock<Vec<Arc<dyn TransportProvider>>>>,
}

impl TransportRegistry {
    /// Empty registry — an immediately-used registry that has no
    /// providers registered returns [`NetworkError::Unresolved`] on
    /// every dial.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `provider` at the end of the match order.
    pub fn register(&self, provider: Arc<dyn TransportProvider>) {
        self.inner.write().expect("poisoned").push(provider);
    }

    /// Snapshot of currently-registered provider names, in match
    /// order.
    pub fn provider_names(&self) -> Vec<String> {
        self.inner
            .read()
            .expect("poisoned")
            .iter()
            .map(|p| p.name().to_string())
            .collect()
    }

    /// Dial `peer` with `protocol`, consulting providers in
    /// registration order. First match wins per ADR-0025 §Decision.
    pub async fn dial(&self, peer: &str, protocol: &str) -> Result<BoxConnection, NetworkError> {
        let providers: Vec<_> = self.inner.read().expect("poisoned").clone();
        for provider in providers {
            if let Some(result) = provider.dial(peer, protocol).await {
                return result;
            }
        }
        Err(NetworkError::Unresolved)
    }
}

impl fmt::Debug for TransportRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportRegistry")
            .field("providers", &self.provider_names())
            .finish()
    }
}

/// Default provider that declines every identity. Present so the
/// registry always has *some* provider registered and embedders that
/// forget to wire a real one see a well-defined
/// [`NetworkError::Unresolved`] rather than a silently-empty match
/// loop.
pub struct NullTransport;

impl TransportProvider for NullTransport {
    fn name(&self) -> &str {
        "null"
    }

    fn dial<'a>(
        &'a self,
        _peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async { None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_registry_returns_unresolved() {
        let reg = TransportRegistry::new();
        assert!(matches!(
            reg.dial("any://peer", "any").await,
            Err(NetworkError::Unresolved)
        ));
    }

    #[tokio::test]
    async fn null_transport_declines_everything() {
        let reg = TransportRegistry::new();
        reg.register(Arc::new(NullTransport));
        assert!(matches!(
            reg.dial("iroh://xyz", "wasmos/echo").await,
            Err(NetworkError::Unresolved)
        ));
        assert_eq!(reg.provider_names(), vec!["null".to_string()]);
    }

    struct AcceptEverythingProvider;
    struct ImmediatelyClosedConn;

    impl Connection for ImmediatelyClosedConn {
        fn send<'a>(
            &'a self,
            _: &'a [u8],
        ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
            Box::pin(async { Err(NetworkError::Closed) })
        }
        fn recv<'a>(
            &'a self,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
            Box::pin(async { Err(NetworkError::Closed) })
        }
        fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            Box::pin(async {})
        }
    }

    impl TransportProvider for AcceptEverythingProvider {
        fn name(&self) -> &str {
            "accept-everything"
        }
        fn dial<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> Pin<
            Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>,
        > {
            Box::pin(async { Some(Ok(Box::new(ImmediatelyClosedConn) as BoxConnection)) })
        }
    }

    #[tokio::test]
    async fn first_match_wins() {
        let reg = TransportRegistry::new();
        reg.register(Arc::new(NullTransport));
        reg.register(Arc::new(AcceptEverythingProvider));
        let conn = reg.dial("anything", "anyprotocol").await.expect("dial");
        assert!(matches!(conn.send(b"x").await, Err(NetworkError::Closed)));
    }
}
