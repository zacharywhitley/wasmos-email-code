//! ADR-0025 S1 — identity-addressed transport registry.
//!
//! Runtime-side skeleton for `wasmos:host/network`: the
//! `TransportProvider` trait providers implement, the
//! `TransportRegistry` that consults them in bootstrap-declared
//! order, and a `NullTransport` that always answers `Unresolved` so
//! embedders that never register a real provider still get a
//! well-defined `network-error::unresolved` at connect time rather
//! than a panic.
//!
//! # Scope of S1
//!
//! Pure Rust infrastructure. This module defines the trait objects
//! + registry + error type; it does NOT include the wasmtime
//! `bindgen!` block or the `caps::host_network` linker registration.
//! Those land in a follow-up commit once the resource-shaped
//! `connection` type + async host impl are wired against the WIT.
//!
//! # Provider match order
//!
//! `TransportRegistry::dial` iterates providers in the order they
//! were registered. The first provider whose `dial` returns
//! `Some(_)` claims the identity; a `None` from every provider
//! surfaces as `NetworkError::Unresolved`. This matches the ADR-0025
//! §Decision "first match wins" contract.
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — S3.
//! - Audit emission on connect/close (ADR-0016) — S3.
//! - Real transport provider (iroh) — S2, ships in its own
//!   isolated crate `wasmos-transport-iroh` per ADR-0025 §Decision.

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
};

/// Errors surfaced across the transport primitive. Mirrors the WIT
/// `network-error` variant in `wit/deps/wasmos-host/network.wit`.
#[derive(Debug, Clone)]
pub enum NetworkError {
    /// No registered provider claimed the identity.
    Unresolved,
    /// Grant check failed. Wired in S3.
    Unauthorized,
    /// Provider dialed and failed. String is a diagnostic; callers
    /// SHOULD NOT branch on its content.
    Transport(String),
    /// Connection was closed by the peer or by `Connection::close`.
    Closed,
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unresolved => write!(f, "no transport provider claimed the identity"),
            Self::Unauthorized => write!(f, "invocation lacks a matching network.connect grant"),
            Self::Transport(msg) => write!(f, "transport error: {msg}"),
            Self::Closed => write!(f, "connection closed"),
        }
    }
}

impl std::error::Error for NetworkError {}

/// Bidirectional byte-stream. Backed by whatever concrete type the
/// provider returned; the runtime never inspects it.
///
/// The trait uses `Send + Sync` because the connection handle
/// crosses the wasmtime store boundary (owned by a resource table
/// entry, dispatched on the async runtime).
pub trait Connection: Send + Sync {
    /// Send `data` to the peer. Provider-defined framing.
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>>;

    /// Receive the next chunk of bytes. Blocks until data is
    /// available or the connection closes.
    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>>;

    /// Close the connection. Idempotent.
    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// Boxed connection handle passed back through the registry.
pub type BoxConnection = Box<dyn Connection>;

/// Provider seam. Implementations register themselves in a
/// `TransportRegistry` at bootstrap; embedders that never register
/// any provider still see a `NullTransport` under the hood.
///
/// A provider's `dial` returns `None` to *decline* the identity so
/// the registry falls through to the next provider. Return
/// `Some(Err(_))` for "I claim this identity but dialing failed" —
/// the registry short-circuits in that case rather than trying
/// later providers.
pub trait TransportProvider: Send + Sync + 'static {
    /// Human-readable name; used in logs + audit emissions.
    fn name(&self) -> &str;

    /// Attempt to dial `peer` with `protocol`. `None` = decline;
    /// `Some(Ok(conn))` = success; `Some(Err(e))` = claimed but
    /// failed.
    fn dial<'a>(
        &'a self,
        peer: &'a str,
        protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>;
}

/// Registry consulted from the `wasmos:host/network` host impl.
///
/// Registration is bootstrap-only in S1 — the registry is built
/// once and cloned into `HostState`. A future slice may lift
/// dynamic registration if the deployment surface asks for it.
#[derive(Clone, Default)]
pub struct TransportRegistry {
    inner: Arc<RwLock<Vec<Arc<dyn TransportProvider>>>>,
}

impl TransportRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `provider` at the end of the match order.
    pub fn register(&self, provider: Arc<dyn TransportProvider>) {
        self.inner.write().expect("poisoned").push(provider);
    }

    /// Snapshot of currently-registered provider names, in match
    /// order. Cheap to call — clones the small Vec of &str.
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
/// forget to wire a real one see a well-defined `Unresolved` rather
/// than a silently-empty match loop.
///
/// A `TransportRegistry` populated only with `NullTransport` is
/// functionally identical to an empty one — the null provider
/// returns `None`, so the loop falls through to `Unresolved`. The
/// value of registering it explicitly is a) documentation, and b)
/// `provider_names()` reports it so operators can see the registry
/// is initialized.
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

    /// Test provider that claims every identity with a canned
    /// diagnostic — exercises the "claimed-but-failed" branch.
    struct AlwaysFail;
    impl TransportProvider for AlwaysFail {
        fn name(&self) -> &str {
            "always-fail"
        }
        fn dial<'a>(
            &'a self,
            _peer: &'a str,
            _protocol: &'a str,
        ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
        {
            Box::pin(async { Some(Err(NetworkError::Transport("canned".into()))) })
        }
    }

    fn expect_err(result: Result<BoxConnection, NetworkError>) -> NetworkError {
        match result {
            Ok(_) => panic!("expected Err, got Ok"),
            Err(e) => e,
        }
    }

    #[tokio::test]
    async fn empty_registry_returns_unresolved() {
        let registry = TransportRegistry::new();
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Unresolved));
    }

    #[tokio::test]
    async fn null_only_registry_returns_unresolved() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Unresolved));
    }

    #[tokio::test]
    async fn claimed_failure_short_circuits() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(AlwaysFail));
        registry.register(Arc::new(NullTransport));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        match err {
            NetworkError::Transport(msg) => assert_eq!(msg, "canned"),
            other => panic!("expected Transport(canned), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn null_falls_through_to_next_provider() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        registry.register(Arc::new(AlwaysFail));
        let err = expect_err(registry.dial("wasmos:actor/x", "test/1").await);
        assert!(matches!(err, NetworkError::Transport(_)));
    }

    #[test]
    fn provider_names_reports_registration_order() {
        let registry = TransportRegistry::new();
        registry.register(Arc::new(NullTransport));
        registry.register(Arc::new(AlwaysFail));
        assert_eq!(registry.provider_names(), vec!["null", "always-fail"]);
    }
}
