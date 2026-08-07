//! ADR-0025 S1 — identity-addressed transport registry + Layer-1
//! host wiring for `wasmos:host/network`.
//!
//! # Split-brain overview
//!
//! - The **registry** ([`TransportRegistry`], [`TransportProvider`],
//!   [`NullTransport`]) is pure Rust infrastructure — no wasmtime
//!   dependency. Downstream `wasmos-transport-*` provider crates (per
//!   ADR-0025 §Decision) depend on this module only for the trait.
//! - The **wasmtime bindgen** + [`Host`] / [`HostConnection`] impls
//!   translate between the guest-visible `wasmos:host/network` WIT
//!   surface and the registry. This is the S1c wiring landed on top
//!   of the S1 skeleton.
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — S3.
//! - Audit emission on connect/close (ADR-0016) — S3.
//! - `GuestStoreState` (nested wasmtime-store lane) impl. The current
//!   surface targets the outer store only. A nested-store consumer
//!   surfaces the mirror impl in a follow-up, matching the pattern
//!   `HostWsConnection for GuestStoreState` uses in `lib.rs`.
//! - Real transport providers (iroh, zenoh, wireguard) — S2+. Each
//!   ships as its own isolated crate implementing [`TransportProvider`].

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, RwLock},
};

use wasmtime::component::{Linker, Resource};

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:host-network-bindings@0.1.0;
        world host-network {
            import wasmos:host/network@0.1.0;
        }
    "#,
    path: "wit",
    // Every op on the interface can block on transport I/O.
    imports: { "wasmos:host/network@0.1.0": async },
    with: {
        "wasmos:host/network.connection": HostNetworkConnection,
    },
});

pub use wasmos::host::network as network_wit;
pub use wasmos::host::network::NetworkError;

/// Bidirectional byte-stream. Backed by whatever concrete type the
/// provider returned; the runtime never inspects it. The trait
/// uses `Send + Sync` because the connection handle crosses the
/// wasmtime store boundary (owned by a resource table entry,
/// dispatched on the async runtime).
pub trait Connection: Send + Sync {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>>;

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>>;

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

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
    fn name(&self) -> &str;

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
/// forget to wire a real one see a well-defined `Unresolved` rather
/// than a silently-empty match loop.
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

/// Per-embedder network context surfaced through `wasmos:host/
/// network`. Kept in its own struct so a `HostState` that does not
/// want the transport primitive (embedders that never load an
/// adapter importing `wasmos:host/network`) can leave the field
/// `None`. The linker registration in [`crate::caps::host_network`]
/// still succeeds — a guest that calls `connect` before the
/// embedder attaches an [`HostNetworkCtx`] sees
/// [`NetworkError::Unresolved`] (the registry is empty, no provider
/// claims the identity).
#[derive(Clone, Debug, Default)]
pub struct HostNetworkCtx {
    pub registry: TransportRegistry,
}

impl HostNetworkCtx {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_registry(registry: TransportRegistry) -> Self {
        Self { registry }
    }
}

/// Resource-table entry backing the `wasmos:host/network.connection`
/// resource. Wraps a [`BoxConnection`] the provider returned; the
/// runtime never inspects it.
pub struct HostNetworkConnection {
    inner: BoxConnection,
}

impl HostNetworkConnection {
    pub fn new(inner: BoxConnection) -> Self {
        Self { inner }
    }
}

fn table_err(kind: &'static str, err: wasmtime::component::ResourceTableError) -> NetworkError {
    NetworkError::Transport(format!("network resource table {kind}: {err}"))
}

impl network_wit::Host for HostState {
    async fn connect(
        &mut self,
        peer: String,
        protocol: String,
    ) -> std::result::Result<Resource<HostNetworkConnection>, NetworkError> {
        let registry = match &self.host_network {
            Some(ctx) => ctx.registry.clone(),
            None => return Err(NetworkError::Unresolved),
        };
        let conn = registry.dial(&peer, &protocol).await?;
        self.table
            .push(HostNetworkConnection::new(conn))
            .map_err(|e| table_err("push", e))
    }
}

impl network_wit::HostConnection for HostState {
    async fn send(
        &mut self,
        self_: Resource<HostNetworkConnection>,
        data: Vec<u8>,
    ) -> std::result::Result<(), NetworkError> {
        let conn = self.table.get(&self_).map_err(|e| table_err("get", e))?;
        conn.inner.send(&data).await
    }

    async fn recv(
        &mut self,
        self_: Resource<HostNetworkConnection>,
    ) -> std::result::Result<Vec<u8>, NetworkError> {
        let conn = self.table.get(&self_).map_err(|e| table_err("get", e))?;
        conn.inner.recv().await
    }

    async fn close(&mut self, self_: Resource<HostNetworkConnection>) {
        if let Ok(conn) = self.table.get(&self_) {
            conn.inner.close().await;
        }
    }

    async fn drop(
        &mut self,
        rep: Resource<HostNetworkConnection>,
    ) -> wasmtime::Result<()> {
        self.table
            .delete(rep)
            .map(|_| ())
            .map_err(wasmtime::Error::from)
    }
}

/// Register `wasmos:host/network` on `linker`. Called from
/// [`crate::caps::host_network`]. Safe to call on any embedder;
/// guests that call `connect` before the embedder attaches an
/// [`HostNetworkCtx`] via [`HostState::with_host_network`] see
/// [`NetworkError::Unresolved`].
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    network_wit::add_to_linker::<T, HostData>(linker, getter)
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
