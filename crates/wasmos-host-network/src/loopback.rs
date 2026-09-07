//! In-process loopback backend for tests and local dev.
//!
//! Every `connect(peer, protocol)` succeeds and returns a
//! [`LoopbackConnection`] whose `send` bytes come back out of
//! `recv` in order. No OS sockets, no threads — a bounded
//! `VecDeque<Vec<u8>>` behind a mutex is enough for the test
//! shape.
//!
//! This is the minimum backend needed so a component that
//! imports `wasmos:host/network` compiles + runs against a real
//! [`crate::HostNetworkService`] handler in unit tests. Real
//! deployments compose a [`crate::NetworkBackend`] over a
//! `TransportProvider` registry (iroh, zenoh, http-tunnel).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

use crate::{NetworkBackend, NetworkConnection, NetworkError};

/// Loopback [`NetworkBackend`]. Every `connect` succeeds and
/// returns a fresh in-process [`LoopbackConnection`].
#[derive(Debug, Default)]
pub struct LoopbackBackend {
    _priv: (),
}

impl LoopbackBackend {
    /// Construct a fresh loopback backend.
    pub fn new() -> Self {
        Self { _priv: () }
    }
}

impl NetworkBackend for LoopbackBackend {
    fn connect(
        &self,
        _peer: &str,
        _protocol: &str,
    ) -> Result<Box<dyn NetworkConnection>, NetworkError> {
        Ok(Box::new(LoopbackConnection::new()))
    }
}

/// Bounded shared state between `send` and `recv`. `send`
/// pushes; `recv` blocks on the condvar until a chunk is
/// available or the connection closes.
struct Shared {
    queue: VecDeque<Vec<u8>>,
    closed: bool,
}

/// A loopback connection. `send(bytes)` pushes onto an internal
/// queue; `recv()` pops in FIFO order, blocking until a chunk is
/// available.
pub struct LoopbackConnection {
    inner: Arc<(Mutex<Shared>, Condvar)>,
}

impl LoopbackConnection {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(Shared {
                    queue: VecDeque::new(),
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }
}

impl NetworkConnection for LoopbackConnection {
    fn send(&mut self, data: &[u8]) -> Result<(), NetworkError> {
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        if g.closed {
            return Err(NetworkError::Closed);
        }
        g.queue.push_back(data.to_vec());
        cv.notify_one();
        Ok(())
    }

    fn recv(&mut self) -> Result<Vec<u8>, NetworkError> {
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        loop {
            if let Some(bytes) = g.queue.pop_front() {
                return Ok(bytes);
            }
            if g.closed {
                return Err(NetworkError::Closed);
            }
            g = cv.wait(g).unwrap();
        }
    }

    fn close(&mut self) {
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        g.closed = true;
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_recv_roundtrip() {
        let backend = LoopbackBackend::new();
        let mut conn = backend.connect("test://peer", "test.echo/1").unwrap();
        conn.send(b"hello").unwrap();
        let got = conn.recv().unwrap();
        assert_eq!(got, b"hello");
    }

    #[test]
    fn close_returns_closed_on_next_recv() {
        let backend = LoopbackBackend::new();
        let mut conn = backend.connect("test://peer", "test.echo/1").unwrap();
        conn.close();
        assert!(matches!(conn.recv(), Err(NetworkError::Closed)));
        assert!(matches!(conn.send(b"x"), Err(NetworkError::Closed)));
    }
}
