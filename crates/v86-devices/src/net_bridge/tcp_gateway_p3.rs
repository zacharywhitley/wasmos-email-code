//! Experimental wasip3 variant of the TCP gateway — streaming
//! proxy over `wasi:sockets/types@0.3`.
//!
//! Only compiled for `target_env = "p3"`.  On any other target
//! (including the default `wasm32-wasip2` build on `main`), the
//! whole module is cfg'd out.
//!
//! ## Design
//!
//! The wasi 0.3 TCP surface uses stream-based data I/O:
//!
//! ```text
//! send: func(data: stream<u8>) -> future<result<_, error-code>>;
//! receive: func() -> tuple<stream<u8>, future<result<_, error-code>>>;
//! ```
//!
//! A single `block_on(async { connect + send + receive.collect })`
//! technically works but freezes the interpreter for the entire
//! transaction and caps response size at process memory.
//!
//! Instead this module exposes a phased state machine that the
//! sync gateway tick drives one chunk at a time:
//!
//! 1. `start_send` is called once per connection.  It runs one
//!    short `block_on` that does TCP create + bind + connect +
//!    writes the buffered request body + stashes the receive
//!    stream reader in the handle for later ticks.
//! 2. `progress_recv_chunk` is called once per gateway tick.
//!    Each call wraps a single `StreamReader::read(buf)` in its
//!    own `block_on`, bounded by network latency for one chunk.
//! 3. When the reader returns `Dropped`, the connection's recv
//!    side is done and `closed` flips to `true`.
//!
//! The wasi `StreamReader<u8>` and the `TcpSocket` live in
//! `StreamInner` across ticks — both are Rust wrappers around
//! wasi handles with `'static` vtable references, so a fresh
//! `block_on` on a later tick can pick up the same reader and
//! keep draining.  The stream's seek state lives in the wasi
//! host, not in our Rust wrapper.

#![cfg(target_env = "p3")]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use wasip3::sockets::types::{
    IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, TcpSocket,
};
use wasip3::wit_bindgen::rt::async_support::block_on;
use wasip3::wit_stream;

/// How many bytes to read from the wasi receive stream per
/// `read()` call.  Larger reads amortize the canonical-ABI poll
/// cost; smaller reads bound how long one tick can freeze the
/// interpreter waiting for chunk-sized data to arrive.  8 KiB
/// is a comfortable middle ground for HTTP-shaped traffic.
const RECV_CHUNK_BYTES: usize = 8 * 1024;

/// Phase the streaming connection is currently in.
enum StreamPhase {
    /// Gateway is still buffering guest request bytes; nothing has
    /// happened on the wasi side yet.  Transition to
    /// `ConnectingAndSending` once the gateway calls
    /// `start_send` with the full request body.
    NotStarted,
    /// `progress_connect_and_send` is mid-flight — connect failed
    /// or hasn't been attempted yet.  Currently only used as a
    /// transient state; the function either succeeds (→ Receiving)
    /// or fails (→ Failed).
    #[allow(dead_code)]
    ConnectingAndSending,
    /// Connection established and request sent; reading response
    /// chunks into `recv_buf` one block_on at a time.
    Receiving,
    /// Peer closed the receive side; nothing more to do on the
    /// wasi side.  Gateway drains `recv_buf` and closes its
    /// smoltcp socket.
    PeerClosed,
    /// Setup or read error; gateway should abort the smoltcp
    /// socket so the guest sees RST.
    Failed,
}

/// Per-connection state passed back to the gateway by
/// `open_streaming`.  All wasi-side mutable state lives behind a
/// single `Mutex<StreamInner>` so the gateway can call into the
/// helpers from the sync interpreter context without juggling
/// borrows across `block_on` calls.
pub struct StreamHandle {
    inner: Mutex<StreamInner>,
    /// Bytes received from the peer, waiting to be drained into
    /// smoltcp.  Behind its own lock so the gateway can drain it
    /// without holding the inner-state lock during a smoltcp
    /// `send_slice` call.
    pub recv_buf: Arc<Mutex<VecDeque<u8>>>,
    /// Set when `inner.phase` reaches `PeerClosed` *and*
    /// `recv_buf` is empty — i.e. we have nothing left to give
    /// the guest and the gateway can FIN the smoltcp socket.
    pub closed: AtomicBool,
}

/// Inner state held under the StreamHandle's mutex.
///
/// `wasip3::sockets::types::TcpSocket` and the wit-bindgen
/// stream reader are not `Send`, but wasm32 is single-threaded,
/// so the `Send` bound on `Mutex` is satisfied vacuously by our
/// runtime.  We hand-roll an `unsafe impl Send` to silence the
/// compiler — wasm has no real threads so there is no actual
/// data race risk here.
struct StreamInner {
    phase: StreamPhase,
    dst_ip: [u8; 4],
    dst_port: u16,
    /// Buffered guest request body waiting for `start_send` /
    /// the connect+send block_on.  Once consumed it's empty.
    request: Vec<u8>,
    /// Set after `progress_connect_and_send` succeeds.  The
    /// reader is what `progress_recv_chunk` calls `.read()` on
    /// each tick.  Wrapped in `Option` so we can `take()` it
    /// during phase transitions and `drop` cleanly on Failed.
    recv_reader: Option<wasip3::wit_bindgen::rt::async_support::StreamReader<u8>>,
    /// We hold the TcpSocket alive for the duration of the
    /// connection.  Dropping it drops the wasi handle, which
    /// closes the connection on the host side.
    sock: Option<TcpSocket>,
    /// Total bytes received from the peer — diagnostics only.
    bytes_received: usize,
}

// SAFETY: wasm32 is single-threaded; the `!Send` types we hold
// (TcpSocket, StreamReader) are only ever accessed from the same
// component instance which has no real concurrency.
unsafe impl Send for StreamInner {}

impl StreamHandle {
    fn new(dst_ip: [u8; 4], dst_port: u16) -> Self {
        Self {
            inner: Mutex::new(StreamInner {
                phase: StreamPhase::NotStarted,
                dst_ip,
                dst_port,
                request: Vec::new(),
                recv_reader: None,
                sock: None,
                bytes_received: 0,
            }),
            recv_buf: Arc::new(Mutex::new(VecDeque::new())),
            closed: AtomicBool::new(false),
        }
    }

    /// Append guest request bytes.  Buffered until `start_send`
    /// is called, at which point they're sent as a single write.
    pub fn append_request(&self, bytes: &[u8]) {
        let mut inner = self.inner.lock().unwrap();
        inner.request.extend_from_slice(bytes);
    }

    /// Phase A: open the wasi-tcp connection, send the buffered
    /// request body, and stash the receive stream reader for
    /// future ticks.  Blocks the interpreter for the duration of
    /// the round-trip — for a local server that's microseconds,
    /// for a real internet host typically 50-200 ms.  Returns
    /// `true` on success, `false` on failure (state transitions
    /// to `Failed` in that case).
    pub fn start_send(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.phase, StreamPhase::NotStarted) {
            return true; // already started
        }
        let dst_ip = inner.dst_ip;
        let dst_port = inner.dst_port;
        let request = std::mem::take(&mut inner.request);
        // Drop the lock before block_on so the future can call
        // back into our methods if needed (it doesn't today, but
        // future proofing).
        drop(inner);

        eprintln!(
            "tcp-gw-p3: streaming start {}.{}.{}.{}:{} ({} request bytes)",
            dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port, request.len(),
        );

        let result = block_on(async move {
            let sock = TcpSocket::create(IpAddressFamily::Ipv4)
                .map_err(|e| format!("create: {e:?}"))?;
            let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: 0,
                address: (0, 0, 0, 0),
            });
            sock.bind(any).map_err(|e| format!("bind: {e:?}"))?;
            let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: dst_port,
                address: (dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3]),
            });
            sock.connect(remote)
                .await
                .map_err(|e| format!("connect: {e:?}"))?;

            // Send the request body as a single stream write.
            let (mut writer, reader) = wit_stream::new::<u8>();
            let send_future = sock.send(reader);
            let leftover = writer.write_all(request).await;
            if !leftover.is_empty() {
                return Err(format!("write_all left {} bytes", leftover.len()));
            }
            drop(writer);
            send_future
                .await
                .map_err(|e| format!("send_future: {e:?}"))?;

            // Hand back the receive reader for subsequent
            // `read()` calls in `progress_recv_chunk`.
            let (recv_reader, _recv_done) = sock.receive();
            Ok::<_, String>((sock, recv_reader))
        });

        let mut inner = self.inner.lock().unwrap();
        match result {
            Ok((sock, recv_reader)) => {
                eprintln!("tcp-gw-p3: streaming connected and request sent");
                inner.sock = Some(sock);
                inner.recv_reader = Some(recv_reader);
                inner.phase = StreamPhase::Receiving;
                true
            }
            Err(e) => {
                eprintln!("tcp-gw-p3: streaming setup failed: {e}");
                inner.phase = StreamPhase::Failed;
                false
            }
        }
    }

    /// Phase B: read up to one chunk from the stored stream
    /// reader and append it to `recv_buf`.  Returns the number
    /// of bytes pushed into `recv_buf` (0 if the stream had
    /// nothing for us this tick or has closed).
    ///
    /// Each call wraps a single `read()` in its own `block_on`,
    /// so the interpreter only freezes for as long as one chunk
    /// takes to arrive on the wire — bounded by network latency,
    /// not by total response size.
    pub fn progress_recv_chunk(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.phase, StreamPhase::Receiving) {
            return 0;
        }
        let mut reader = match inner.recv_reader.take() {
            Some(r) => r,
            None => {
                inner.phase = StreamPhase::Failed;
                return 0;
            }
        };
        drop(inner);

        use wasip3::wit_bindgen::rt::async_support::StreamResult;
        let buf = Vec::with_capacity(RECV_CHUNK_BYTES);
        let (status, buf, reader) = block_on(async move {
            let (status, buf) = reader.read(buf).await;
            (status, buf, reader)
        });

        let n = buf.len();
        let mut inner = self.inner.lock().unwrap();
        if n > 0 {
            inner.bytes_received += n;
            self.recv_buf.lock().unwrap().extend(buf.iter());
        }
        match status {
            StreamResult::Complete(_) => {
                inner.recv_reader = Some(reader);
            }
            StreamResult::Dropped | StreamResult::Cancelled => {
                eprintln!(
                    "tcp-gw-p3: streaming recv done ({} bytes total)",
                    inner.bytes_received,
                );
                inner.phase = StreamPhase::PeerClosed;
                self.closed.store(true, Ordering::Relaxed);
                drop(reader);
            }
        }
        n
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.inner.lock().unwrap().phase, StreamPhase::Failed)
    }

    pub fn is_peer_closed(&self) -> bool {
        matches!(
            self.inner.lock().unwrap().phase,
            StreamPhase::PeerClosed
        )
    }

    pub fn needs_start(&self) -> bool {
        matches!(self.inner.lock().unwrap().phase, StreamPhase::NotStarted)
    }
}

/// Open a streaming TCP connection to `(dst_ip, dst_port)`.
/// Returns a handle immediately — no wasi work happens until the
/// gateway calls `start_send` (after collecting the request body)
/// and then `progress_recv_chunk` repeatedly.
pub fn open_streaming(dst_ip: [u8; 4], dst_port: u16) -> StreamHandle {
    StreamHandle::new(dst_ip, dst_port)
}
