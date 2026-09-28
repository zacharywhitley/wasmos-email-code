// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// wasm32-wasip2-only implementation of the Link trait over the
// WASI Preview 2 TCP surface. Reached from src/lib.rs behind
// `cfg(all(target_family = "wasm", target_os = "wasi"))`; the rest of
// the crate is empty on non-wasip2 targets.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

use async_lock::Mutex;
use async_trait::async_trait;
use zenoh_wasm_link::{Link, LinkError};

// MTU advertised by TCP-shaped links. Matches upstream Zenoh's
// `BatchSize::MAX` for unicast (u16::MAX) — TCP has no meaningful
// MTU visible to the guest through wasi:sockets, so we advertise
// the trait's own maximum. See docs/milestone-2-link-abstraction.md
// sec 5.1 for the same choice on the memory impl.
const WASI_TCP_LINK_MTU: u16 = u16::MAX;

/// Single-connection TCP link backed by `wasi:sockets/tcp`.
///
/// Construct with [`WasiTcpLink::connect`] (client) or
/// [`WasiTcpListener::accept`] (server). Both sides implement the
/// symmetric [`Link`] trait — there is no directional bit at the API
/// level, and either endpoint may `write` / `read` / `close`
/// independently.
///
/// See the crate-level doc for the sync-inside-async trade-off. In
/// short: `read` and `write` block the wasm executor for the duration
/// of the underlying syscall.
pub struct WasiTcpLink {
    // The TcpStream is stored by value. wasi:sockets/tcp resources
    // are single-owner in the component model, so std's
    // `TcpStream::try_clone` returns Unsupported on wasip2 — we
    // therefore never clone the socket handle. Concurrent read+write
    // is expressed via the `impl Read/Write for &TcpStream` blanket
    // impls, which do the borrow checking without needing a clone.
    stream: TcpStream,

    // Two locks so a caller can hold a concurrent read + write
    // outstanding without one starving the other. The lock guards
    // nothing (unit) — the actual reference is `&self.stream`,
    // conjured under the lock. TcpStream is Send+Sync on wasip2,
    // so &TcpStream is Send, so the resulting futures satisfy the
    // `send` feature's Send-ness requirement.
    read_lock: Mutex<()>,
    write_lock: Mutex<()>,

    // Idempotency guard for `close()`. wasi:sockets/tcp's shutdown()
    // may error on a double-shutdown; the trait requires `close()`
    // to be legal to call more than once, so we swallow subsequent
    // calls.
    closed: AtomicBool,

    // Human-readable addresses. Cached at construction so the trait's
    // `&str`-returning accessors do not need to reissue a syscall on
    // every call.
    local: String,
    remote: String,
}

impl WasiTcpLink {
    /// Connect to `addr` (e.g. `"127.0.0.1:7447"`) and return the
    /// resulting link.
    ///
    /// This call is blocking: on wasip2 the underlying
    /// `wasi:sockets/tcp` connect returns once the three-way handshake
    /// completes (or fails). The `async fn` shape is deliberately
    /// avoided on the constructor because `connect` cannot return a
    /// `Self` from an `async` body without a runtime; callers wanting
    /// non-blocking connect should wrap this in whatever their
    /// executor exposes.
    pub fn connect(addr: &str) -> Result<Self, LinkError> {
        let stream = TcpStream::connect(addr).map_err(io_err)?;
        Self::from_stream(stream)
    }

    // Build a link from an already-established TcpStream. Shared by
    // both `connect` and `WasiTcpListener::accept` — the two paths
    // differ only in how they get their initial socket.
    fn from_stream(stream: TcpStream) -> Result<Self, LinkError> {
        // Cache the addresses up front. Both syscalls are cheap and
        // failing here surfaces a broken socket sooner than at first
        // read.
        let local = stream.local_addr().map_err(io_err)?.to_string();
        let remote = stream.peer_addr().map_err(io_err)?.to_string();

        Ok(Self {
            stream,
            read_lock: Mutex::new(()),
            write_lock: Mutex::new(()),
            closed: AtomicBool::new(false),
            local,
            remote,
        })
    }
}

// Map a std::io::Error into our LinkError. The trait's `LinkError`
// carries a String rather than a boxed dyn Error (see
// docs/milestone-2-link-abstraction.md sec 3.4). `to_string()` is
// what tokio's own adapters land on, and it preserves the OS-level
// error message that operators need for diagnostics.
fn io_err(e: std::io::Error) -> LinkError {
    // Peer-closed on a stream socket surfaces as any of a small set
    // of ErrorKinds depending on which side closed and when —
    // normalize them all to Closed so the caller can treat
    // end-of-stream uniformly, matching the memory impl's contract
    // (sec 5.1 of the design).
    use std::io::ErrorKind::*;
    match e.kind() {
        BrokenPipe | ConnectionReset | ConnectionAborted | NotConnected => LinkError::Closed,
        _ => LinkError::Io(e.to_string()),
    }
}

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Link for WasiTcpLink {
    fn mtu(&self) -> u16 {
        WASI_TCP_LINK_MTU
    }

    fn local_addr(&self) -> &str {
        &self.local
    }

    fn remote_addr(&self) -> &str {
        &self.remote
    }

    fn is_reliable(&self) -> bool {
        // TCP is reliable and ordered. No datagram flavor here.
        true
    }

    fn is_streamed(&self) -> bool {
        // TCP is a byte stream — one write may split across multiple
        // reads on the peer, or two writes may be coalesced into one
        // read. Callers building a framed protocol add their own
        // length prefixes.
        true
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let _guard = self.write_lock.lock().await;
        // &TcpStream impls Write, so we can go through the shared
        // socket without try_clone. Blocking inside an async body:
        // see the crate-level "Sync-vs-async trade-off" note.
        let mut w: &TcpStream = &self.stream;
        let n = Write::write(&mut w, buf).map_err(io_err)?;
        // A zero return from write on a blocking socket is unusual
        // but conventionally means "the peer will accept no more" —
        // treat it as Closed rather than a hang-inducing retry loop
        // higher up.
        if n == 0 {
            return Err(LinkError::Closed);
        }
        Ok(n)
    }

    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError> {
        if buf.is_empty() {
            return Ok(());
        }
        let _guard = self.write_lock.lock().await;
        let mut w: &TcpStream = &self.stream;
        // std::io::Write::write_all handles the short-write loop for
        // us and normalizes ErrorKind::Interrupted retries. Using it
        // means our behavior matches every other Write consumer,
        // including tokio's after-adapter.
        Write::write_all(&mut w, buf).map_err(io_err)?;
        Ok(())
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let _guard = self.read_lock.lock().await;
        let mut r: &TcpStream = &self.stream;
        let n = Read::read(&mut r, buf).map_err(io_err)?;
        // A zero-length read on a blocking TCP stream is the
        // convention for clean EOF. Surface it as Closed so callers
        // can distinguish from an I/O error, matching MemoryLink.
        if n == 0 {
            return Err(LinkError::Closed);
        }
        Ok(n)
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        if buf.is_empty() {
            return Ok(());
        }
        let _guard = self.read_lock.lock().await;
        let mut r: &TcpStream = &self.stream;
        // std::io::Read::read_exact returns UnexpectedEof if the peer
        // closes with fewer bytes than requested. Map that to Closed
        // so the caller sees the same variant they would from a
        // straight read() at end-of-stream.
        match Read::read_exact(&mut r, buf) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(LinkError::Closed),
            Err(e) => Err(io_err(e)),
        }
    }

    async fn close(&self) -> Result<(), LinkError> {
        // Idempotent per the trait contract. First call performs the
        // shutdown; every subsequent call is a no-op success.
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        // shutdown(Both) wakes any in-flight blocking read/write on
        // the peer with EOF / EPIPE respectively — exactly the
        // "peer's next read sees Closed" contract from the trait
        // doc. `Shutdown::Both` because upstream Zenoh's `close` also
        // does not attempt half-close.
        //
        // NotConnected on shutdown means the peer beat us to it —
        // that is not an error from the trait's point of view.
        //
        // shutdown takes &self (not &mut), so we do not need either
        // lock — it is safe to call concurrently with an in-flight
        // read or write on the same socket. The wasip2 semantics
        // (calling shutdown while another wasi:io/streams operation
        // is in progress) match the POSIX semantics we mirror.
        match self.stream.shutdown(Shutdown::Both) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(()),
            Err(e) => Err(io_err(e)),
        }
    }
}

// ---------------------------------------------------------------------------
// Listener
// ---------------------------------------------------------------------------

/// Passive endpoint that accepts inbound TCP connections and returns
/// each as a [`WasiTcpLink`].
///
/// Construction is [`WasiTcpListener::bind`], acceptance is
/// [`WasiTcpListener::accept`]. There is no `close()` — dropping the
/// listener releases the underlying WASI TCP socket resource.
pub struct WasiTcpListener {
    inner: TcpListener,
    local: String,
}

impl WasiTcpListener {
    /// Bind to `addr` (e.g. `"127.0.0.1:0"` for an ephemeral port)
    /// and start listening. Blocking.
    pub fn bind(addr: &str) -> Result<Self, LinkError> {
        let inner = TcpListener::bind(addr).map_err(io_err)?;
        let local = inner.local_addr().map_err(io_err)?.to_string();
        Ok(Self { inner, local })
    }

    /// The address this listener bound to. Useful when the caller
    /// passed a port of 0 and needs to learn the ephemeral port the
    /// kernel assigned.
    pub fn local_addr(&self) -> &str {
        &self.local
    }

    /// Accept the next inbound connection.
    ///
    /// Blocking on the underlying `wasi:sockets/tcp.accept`. The
    /// `async fn` shape is convenience only — the future resolves
    /// on first poll, and while it's pending nothing else can make
    /// progress on this task. See the crate-level trade-off note.
    pub async fn accept(&self) -> Result<WasiTcpLink, LinkError> {
        let (stream, _peer) = self.inner.accept().map_err(io_err)?;
        WasiTcpLink::from_stream(stream)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
//
// These tests require a wasip2 runtime with wasi:sockets/tcp enabled
// (wasmtime: `-S inherit-network -S tcp`). The crate-local
// .cargo/config.toml wires that up as the `runner` for `cargo test
// --target wasm32-wasip2`. On non-wasip2 targets this whole module
// is cfg'd out along with the rest of wasi_impl.

#[cfg(test)]
mod tests {
    use futures_executor::block_on;
    use zenoh_wasm_link::{Link, LinkError};

    use super::*;

    // Standard test topology: bind a listener on loopback with an
    // ephemeral port, connect to it, accept the incoming connection,
    // return both endpoints. Every test uses this; centralized so
    // the wasmtime networking grant is exercised once per test in
    // the same shape.
    //
    // async fn (not plain fn) because `accept` is async and calling
    // it via a nested `block_on` inside a test that already runs
    // under `block_on` trips futures-executor's re-entry guard. All
    // callers are already inside `block_on(async { ... })`, so awaiting
    // here is free.
    async fn make_pair() -> (WasiTcpLink, WasiTcpLink) {
        let listener = WasiTcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().to_owned();
        // Connect before accept: on wasip2 with a single-threaded
        // wasm instance, connect blocks the whole guest, so accept
        // cannot run "concurrently". But the kernel completes the
        // three-way handshake on the host side while the guest is
        // blocked in connect, so by the time connect returns the
        // pending connection is already queued on the listen socket
        // and accept returns without blocking.
        let client = WasiTcpLink::connect(&addr).expect("connect");
        let server = listener.accept().await.expect("accept");
        (client, server)
    }

    #[test]
    fn round_trip_both_directions() {
        block_on(async {
            let (a, b) = make_pair().await;

            a.write_all(b"ping").await.unwrap();
            let mut buf = [0u8; 4];
            b.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");

            b.write_all(b"pong").await.unwrap();
            let mut buf = [0u8; 4];
            a.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"pong");
        });
    }

    #[test]
    fn metadata_advertised_reliable_streamed() {
        let (a, b) = block_on(make_pair());
        assert!(a.is_reliable());
        assert!(a.is_streamed());
        assert!(b.is_reliable());
        assert!(b.is_streamed());
        assert_eq!(a.mtu(), u16::MAX);
        // Local and remote strings must be non-empty; exact form
        // depends on the OS but on wasip2 loopback they look like
        // "127.0.0.1:<port>". We don't hard-code the port because
        // the ephemeral port is kernel-chosen.
        assert!(!a.local_addr().is_empty());
        assert!(!a.remote_addr().is_empty());
        assert_ne!(a.local_addr(), a.remote_addr());
        // Symmetry: my local == peer's remote and vice versa. This
        // holds on real TCP (both sides see the same 4-tuple) and
        // is what the trait doc for local_addr / remote_addr
        // implies.
        assert_eq!(a.local_addr(), b.remote_addr());
        assert_eq!(a.remote_addr(), b.local_addr());
    }

    #[test]
    fn close_causes_peer_read_to_signal_closed() {
        block_on(async {
            let (a, b) = make_pair().await;
            a.write_all(b"tail").await.unwrap();
            a.close().await.unwrap();

            // Peer should still drain queued bytes.
            let mut buf = [0u8; 4];
            b.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"tail");

            // Now the sender has shut down and the queue is empty —
            // next read must signal Closed (mapped from EOF).
            let mut buf = [0u8; 1];
            let err = b.read(&mut buf).await.unwrap_err();
            assert_eq!(err, LinkError::Closed);
        });
    }

    #[test]
    fn close_is_idempotent() {
        block_on(async {
            let (a, _b) = make_pair().await;
            a.close().await.unwrap();
            // Second and third close must succeed per the trait contract.
            a.close().await.unwrap();
            a.close().await.unwrap();
        });
    }

    #[test]
    fn empty_buffers_are_no_op() {
        block_on(async {
            let (a, b) = make_pair().await;
            assert_eq!(a.write(&[]).await.unwrap(), 0);
            a.write_all(&[]).await.unwrap();
            let mut buf: [u8; 0] = [];
            assert_eq!(b.read(&mut buf).await.unwrap(), 0);
            b.read_exact(&mut buf).await.unwrap();
        });
    }

    // Object-safety: this compiles iff the trait is dyn-safe under
    // this impl. Mirrors the memory impl's identically-named test.
    #[test]
    fn link_is_object_safe() {
        let (a, _b) = block_on(make_pair());
        let _dyn_link: &dyn Link = &a;
    }
}
