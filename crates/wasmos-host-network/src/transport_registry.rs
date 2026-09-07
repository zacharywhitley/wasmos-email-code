//! [`crate::NetworkBackend`] backed by
//! [`wasmos_transport_trait::TransportRegistry`].
//!
//! Bridges the sync `#[host_iface(sync)]` handler surface
//! ([`crate::NetworkBackend`] is a sync trait — `connect` /
//! `send` / `recv` / `close` all block) to the async
//! `TransportRegistry::dial`, `Connection::send`, `recv`, `close`
//! via `tokio::runtime::Handle::current().block_on(...)`.
//!
//! ## Blocking-thread contract
//!
//! `wasmos-runtime-wasmtime-v48`'s sync-bridge dispatches sync
//! handlers on the currently-active tokio worker (via
//! `func_new_async`'s inner `Ready(...)` return), NOT on a
//! blocking-pool thread. `Handle::current().block_on()` from a
//! worker panics with "cannot start a runtime from within a
//! runtime". The correct pattern is
//! [`tokio::task::block_in_place`], which pauses the current
//! worker so it doesn't count toward the pool budget and unblocks
//! nested `block_on` — legal on a `multi_thread` tokio runtime
//! and the standard pattern for sync-in-async bridges.
//!
//! Consumers who install this backend on a `current_thread`
//! runtime, or outside a tokio runtime entirely (a CLI test
//! harness on `std::thread::spawn`, for example), will see
//! `connect`, `send`, `recv` panic. The two shipped consumers
//! — `wdp-runtime-wasmos` and any `-wasmos-linked` binary —
//! host wasmos inside a `multi_thread` tokio runtime, so this
//! is the correct default. Embedders on the other runtime shapes
//! build their own `NetworkBackend` (loopback or a bespoke
//! non-tokio provider).

use std::sync::{Arc, Mutex};

use tokio::runtime::Handle;
use wasmos_transport_trait::{BoxConnection, TransportRegistry};

use crate::{NetworkBackend, NetworkConnection, NetworkError};

/// [`NetworkBackend`] wrapper around
/// [`wasmos_transport_trait::TransportRegistry`]. `connect(peer,
/// protocol)` calls `registry.dial(peer, protocol).await` on
/// the enclosing tokio runtime; the returned
/// [`TransportConnection`] blocks each `send` / `recv` / `close`
/// on that same runtime.
///
/// Register providers on the wrapped registry BEFORE handing it
/// here — the registry is snapshot-cloned into every returned
/// connection, so late `register` calls are still picked up on
/// subsequent `connect`s (the trait keeps a cheap `Arc<RwLock<...>>`
/// internally) but a connection already handed to a guest sees
/// the provider set that existed at dial time.
#[derive(Debug, Clone)]
pub struct TransportRegistryBackend {
    registry: TransportRegistry,
}

impl TransportRegistryBackend {
    /// Wrap `registry`. Cheap; the registry itself is an
    /// `Arc<RwLock<...>>` under the hood.
    pub fn new(registry: TransportRegistry) -> Self {
        Self { registry }
    }
}

impl NetworkBackend for TransportRegistryBackend {
    fn connect(
        &self,
        peer: &str,
        protocol: &str,
    ) -> Result<Box<dyn NetworkConnection>, NetworkError> {
        let handle = Handle::try_current().map_err(|_| {
            NetworkError::Transport(
                "TransportRegistryBackend requires an enclosing tokio runtime".to_string(),
            )
        })?;
        // Registry error variant is wasmos_transport_trait::NetworkError,
        // which shares the same shape as our WIT mirror; map by arm.
        // `block_in_place` pauses the current worker so nested
        // `block_on` doesn't panic with "cannot start a runtime
        // from within a runtime" — required because the wasmtime
        // v48 sync-bridge dispatches handlers on a live worker.
        let boxed = tokio::task::block_in_place(|| handle.block_on(self.registry.dial(peer, protocol)))
            .map_err(map_transport_err)?;
        Ok(Box::new(TransportConnection {
            inner: Arc::new(Mutex::new(Some(boxed))),
        }))
    }
}

/// Bridge from a boxed async
/// [`wasmos_transport_trait::Connection`] to the sync
/// [`crate::NetworkConnection`] the handler expects.
///
/// The `Arc<Mutex<Option<...>>>` shape lets `close` `take()` the
/// inner connection (calling its async close) while `send` and
/// `recv` see `None` on subsequent calls and return
/// [`NetworkError::Closed`], matching the trait contract.
pub struct TransportConnection {
    inner: Arc<Mutex<Option<BoxConnection>>>,
}

impl NetworkConnection for TransportConnection {
    fn send(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        let handle = Handle::try_current().map_err(|_| {
            NetworkError::Transport(
                "TransportConnection::send requires an enclosing tokio runtime".to_string(),
            )
        })?;
        let g = self.inner.lock().unwrap();
        let conn = g.as_ref().ok_or(NetworkError::Closed)?;
        tokio::task::block_in_place(|| handle.block_on(conn.send(data)))
            .map_err(map_transport_err)
    }

    fn recv(&mut self) -> Result<Vec<u8>, NetworkError> {
        let handle = Handle::try_current().map_err(|_| {
            NetworkError::Transport(
                "TransportConnection::recv requires an enclosing tokio runtime".to_string(),
            )
        })?;
        let g = self.inner.lock().unwrap();
        let conn = g.as_ref().ok_or(NetworkError::Closed)?;
        tokio::task::block_in_place(|| handle.block_on(conn.recv()))
            .map_err(map_transport_err)
    }

    fn close(&mut self) {
        let Ok(handle) = Handle::try_current() else {
            // No runtime — just drop the underlying connection.
            let _ = self.inner.lock().unwrap().take();
            return;
        };
        let taken = self.inner.lock().unwrap().take();
        if let Some(conn) = taken {
            tokio::task::block_in_place(|| handle.block_on(conn.close()));
        }
    }
}

/// Map `wasmos_transport_trait::NetworkError` → the crate's
/// mirror. Arm-for-arm identical shape (Unresolved / Unauthorized
/// / Transport(String) / Closed), so the mapping is total and
/// obvious; kept as an explicit fn so a future arm addition in
/// either enum trips a compile error rather than a silent widen.
fn map_transport_err(e: wasmos_transport_trait::NetworkError) -> NetworkError {
    match e {
        wasmos_transport_trait::NetworkError::Unresolved => NetworkError::Unresolved,
        wasmos_transport_trait::NetworkError::Unauthorized => NetworkError::Unauthorized,
        wasmos_transport_trait::NetworkError::Transport(msg) => NetworkError::Transport(msg),
        wasmos_transport_trait::NetworkError::Closed => NetworkError::Closed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wasmos_transport_trait::{Connection, TransportProvider};

    /// Mock provider: every dial succeeds, returns a
    /// [`MockConnection`] whose `send` bytes come back out of
    /// `recv` in FIFO order.
    struct MockProvider {
        dials: Arc<AtomicUsize>,
    }

    impl TransportProvider for MockProvider {
        fn name(&self) -> &str {
            "mock"
        }
        fn dial<'a>(
            &'a self,
            _peer: &'a str,
            _protocol: &'a str,
        ) -> Pin<
            Box<
                dyn std::future::Future<
                        Output = Option<
                            Result<BoxConnection, wasmos_transport_trait::NetworkError>,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            self.dials.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Some(Ok(Box::new(MockConnection {
                    queue: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
                }) as BoxConnection))
            })
        }
    }

    struct MockConnection {
        queue: tokio::sync::Mutex<std::collections::VecDeque<Vec<u8>>>,
    }

    impl Connection for MockConnection {
        fn send<'a>(
            &'a self,
            data: &'a [u8],
        ) -> Pin<
            Box<
                dyn std::future::Future<Output = Result<(), wasmos_transport_trait::NetworkError>>
                    + Send
                    + 'a,
            >,
        > {
            let bytes = data.to_vec();
            Box::pin(async move {
                self.queue.lock().await.push_back(bytes);
                Ok(())
            })
        }
        fn recv<'a>(
            &'a self,
        ) -> Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<Vec<u8>, wasmos_transport_trait::NetworkError>,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                let mut q = self.queue.lock().await;
                q.pop_front()
                    .ok_or(wasmos_transport_trait::NetworkError::Closed)
            })
        }
        fn close<'a>(
            &'a self,
        ) -> Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
            Box::pin(async {})
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_dials_through_registry_and_roundtrips_bytes() {
        let dials = Arc::new(AtomicUsize::new(0));
        let registry = TransportRegistry::new();
        registry.register(Arc::new(MockProvider {
            dials: Arc::clone(&dials),
        }));
        let backend = TransportRegistryBackend::new(registry);

        // Run the (sync) backend calls on a blocking thread so
        // `Handle::current()` inside them succeeds — mirrors
        // exactly what the sync-bridge does at runtime.
        let mut conn = tokio::task::spawn_blocking(move || {
            backend.connect("mock://peer", "mock.echo/1")
        })
        .await
        .unwrap()
        .expect("connect");
        assert_eq!(dials.load(Ordering::SeqCst), 1);

        let recv = tokio::task::spawn_blocking(move || {
            conn.send(b"hello").expect("send");
            conn.recv().expect("recv")
        })
        .await
        .unwrap();
        assert_eq!(recv, b"hello");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn empty_registry_returns_unresolved() {
        let backend = TransportRegistryBackend::new(TransportRegistry::new());
        let r =
            tokio::task::spawn_blocking(move || backend.connect("mock://peer", "mock.echo/1"))
                .await
                .unwrap();
        assert!(matches!(r, Err(NetworkError::Unresolved)));
    }
}
