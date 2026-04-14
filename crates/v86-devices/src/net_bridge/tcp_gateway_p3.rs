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

/// How many bytes to write to the wasi send stream per tick.
/// Matches RECV_CHUNK_BYTES for symmetry and keeps each per-tick
/// block_on bounded.
const SEND_CHUNK_BYTES: usize = 8 * 1024;

/// Soft cap on the gateway-side `send_buf` size.  If the wasi
/// writer can't keep up (slow peer, tight flow control) the
/// gateway stops draining smoltcp's recv buffer once this limit
/// is hit — smoltcp in turn advertises a smaller window to the
/// guest, so back-pressure flows all the way to the emulated
/// TCP stack.  64 KiB is enough to amortize bursts without
/// risking OOM on misbehaving peers.
pub const SEND_BUF_SOFT_CAP: usize = 64 * 1024;

/// Phase the streaming connection is currently in.
enum StreamPhase {
    /// Gateway hasn't yet asked us to connect.  Set by `new`
    /// and flipped to `Streaming` by `start_send`.
    NotStarted,
    /// Both send and receive halves are active.  `progress_send_
    /// chunk` drains `send_buf` into the wasi writer; `progress_
    /// recv_chunk` pulls chunks from the wasi reader into
    /// `recv_buf`.  Transition to `PeerClosed` when the reader
    /// returns `Dropped`, or to `Failed` on any error.
    Streaming,
    /// Peer closed the receive side.  The writer may still be
    /// live if the gateway has more bytes to send, but once the
    /// guest FINs we drop the writer and await the send future.
    PeerClosed,
    /// Setup or I/O error; gateway should abort the smoltcp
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
    /// Bytes the guest has written, waiting to be forwarded to
    /// the peer.  The gateway appends from smoltcp recv; the
    /// `progress_send_chunk` helper drains into the wasi writer.
    /// Soft-capped at `SEND_BUF_SOFT_CAP`.
    pub send_buf: Arc<Mutex<VecDeque<u8>>>,
    /// Set when `inner.phase` reaches `PeerClosed` *and*
    /// `recv_buf` is empty — i.e. we have nothing left to give
    /// the guest and the gateway can FIN the smoltcp socket.
    pub closed: AtomicBool,
}

/// Inner state held under the StreamHandle's mutex.
///
/// `wasip3::sockets::types::TcpSocket`, the wit-bindgen stream
/// reader, the stream writer, and the send future are not
/// `Send`, but wasm32 is single-threaded so the `Send` bound on
/// `Mutex` is satisfied vacuously by our runtime.  We hand-roll
/// an `unsafe impl Send` to silence the compiler — wasm has no
/// real threads so there is no actual data race risk here.
struct StreamInner {
    phase: StreamPhase,
    dst_ip: [u8; 4],
    dst_port: u16,
    /// Buffered guest request bytes that arrived BEFORE
    /// `start_send` was called.  Fed into the writer as the
    /// first write after connect.
    initial_request: Vec<u8>,
    /// The wasi stream reader for the peer's send half.
    /// Consumed one chunk per tick by `progress_recv_chunk`.
    /// Option so we can `take()` it across block_on boundaries.
    recv_reader: Option<wasip3::wit_bindgen::rt::async_support::StreamReader<u8>>,
    /// The wasi stream writer for our send half.  Kept alive
    /// across ticks so `progress_send_chunk` can feed more
    /// bytes into it.  Dropped by `signal_guest_closed` when
    /// the guest FINs.
    send_writer: Option<wasip3::wit_bindgen::rt::async_support::StreamWriter<u8>>,
    /// Future that resolves when the wasi host has finished
    /// draining the send stream (i.e. when the writer is
    /// dropped and all queued bytes have been flushed).
    /// Awaited by `signal_guest_closed`.
    send_future: Option<
        wasip3::wit_bindgen::rt::async_support::FutureReader<
            Result<(), wasip3::sockets::types::ErrorCode>,
        >,
    >,
    /// True once the gateway has called `signal_guest_closed`.
    /// The next `progress_send_chunk` drops the writer and
    /// awaits the send future.
    guest_half_closed: bool,
    /// We hold the TcpSocket alive for the duration of the
    /// connection.  Dropping it drops the wasi handle, which
    /// closes the connection on the host side.
    sock: Option<TcpSocket>,
    /// Total bytes forwarded each direction — diagnostic only.
    bytes_received: usize,
    bytes_sent: usize,
}

// SAFETY: wasm32 is single-threaded; the `!Send` types we hold
// (TcpSocket, StreamReader, StreamWriter, FutureReader) are
// only ever accessed from the same component instance which has
// no real concurrency.
unsafe impl Send for StreamInner {}

impl StreamHandle {
    fn new(dst_ip: [u8; 4], dst_port: u16) -> Self {
        Self {
            inner: Mutex::new(StreamInner {
                phase: StreamPhase::NotStarted,
                dst_ip,
                dst_port,
                initial_request: Vec::new(),
                recv_reader: None,
                send_writer: None,
                send_future: None,
                guest_half_closed: false,
                sock: None,
                bytes_received: 0,
                bytes_sent: 0,
            }),
            recv_buf: Arc::new(Mutex::new(VecDeque::new())),
            send_buf: Arc::new(Mutex::new(VecDeque::new())),
            closed: AtomicBool::new(false),
        }
    }

    /// Append guest request bytes to the pre-start buffer.
    /// Gateway calls this while collecting the initial request
    /// body (CRLFCRLF / Content-Length window).  After
    /// `start_send` has been called, further guest bytes should
    /// go into `send_buf` instead.
    pub fn append_request(&self, bytes: &[u8]) {
        let mut inner = self.inner.lock().unwrap();
        inner.initial_request.extend_from_slice(bytes);
    }

    /// Phase A: open the wasi-tcp connection only, and move the
    /// buffered initial request bytes into `send_buf` so the
    /// gateway's regular `progress_send_chunk` loop drains them
    /// in SEND_CHUNK_BYTES-sized writes.
    ///
    /// The earlier version of this function called `write_all`
    /// on the entire buffered request inside this `block_on`,
    /// which worked for small POSTs (<30 KiB) but left the
    /// interpreter frozen for the full duration of a large write.
    /// That long freeze somehow desynchronized the guest's Linux
    /// TCP stack from smoltcp's view of the connection: the
    /// guest would stop ACKing response segments after
    /// ~50 KiB uploads even though ne2k IRQs were still firing.
    /// Splitting the initial write into per-tick chunks keeps
    /// each `block_on` short and eliminates the race.
    ///
    /// Returns `true` on success; transitions to `Failed` on
    /// TCP create/bind/connect error.
    pub fn start_send(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.phase, StreamPhase::NotStarted) {
            return true;
        }
        let dst_ip = inner.dst_ip;
        let dst_port = inner.dst_port;
        let initial_request = std::mem::take(&mut inner.initial_request);
        drop(inner);

        eprintln!(
            "tcp-gw-p3: streaming start {}.{}.{}.{}:{} ({} initial request bytes)",
            dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port, initial_request.len(),
        );

        // Short block_on: just TCP create + bind + connect.  The
        // actual request body bytes go into `send_buf` where they
        // flow out through regular per-tick `progress_send_chunk`
        // calls.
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

            // Attach a writer + reader pair for the send half.
            // The writer stays alive in StreamInner and is fed
            // on each tick by `progress_send_chunk`.
            let (writer, reader) = wit_stream::new::<u8>();
            let send_future = sock.send(reader);

            // Receive reader for subsequent `read()` calls.
            let (recv_reader, _recv_done) = sock.receive();
            Ok::<_, String>((sock, writer, send_future, recv_reader))
        });

        let mut inner = self.inner.lock().unwrap();
        match result {
            Ok((sock, writer, send_future, recv_reader)) => {
                eprintln!("tcp-gw-p3: streaming connected, ready to stream");
                inner.sock = Some(sock);
                inner.send_writer = Some(writer);
                inner.send_future = Some(send_future);
                inner.recv_reader = Some(recv_reader);
                inner.phase = StreamPhase::Streaming;
                drop(inner);
                // Seed the send buffer with the buffered request
                // body.  `progress_send_chunk` will flush it in
                // chunks over subsequent ticks.
                if !initial_request.is_empty() {
                    self.send_buf
                        .lock()
                        .unwrap()
                        .extend(initial_request.into_iter());
                }
                true
            }
            Err(e) => {
                eprintln!("tcp-gw-p3: streaming setup failed: {e}");
                inner.phase = StreamPhase::Failed;
                false
            }
        }
    }

    /// Phase B (recv): read up to one chunk from the stored
    /// stream reader and append it to `recv_buf`.  Each call
    /// wraps a single `read()` in its own `block_on`, so the
    /// interpreter only freezes for one chunk's worth of
    /// network latency.
    pub fn progress_recv_chunk(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.phase, StreamPhase::Streaming) {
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

    /// Phase B (send): drain up to SEND_CHUNK_BYTES from
    /// `send_buf` and write them through the stored stream
    /// writer.  Does nothing if the gateway hasn't queued any
    /// bytes yet, or if we're past Streaming.  If
    /// `guest_half_closed` is set and `send_buf` is empty, this
    /// is also where we drop the writer and await the send
    /// future — that's the clean send half-close.
    pub fn progress_send_chunk(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        if !matches!(inner.phase, StreamPhase::Streaming | StreamPhase::PeerClosed) {
            return 0;
        }
        // Drain up to SEND_CHUNK_BYTES from send_buf.
        let chunk: Vec<u8> = {
            let mut q = self.send_buf.lock().unwrap();
            if q.is_empty() {
                Vec::new()
            } else {
                let n = q.len().min(SEND_CHUNK_BYTES);
                q.drain(..n).collect()
            }
        };

        let should_half_close = inner.guest_half_closed && chunk.is_empty();
        let writer_opt = inner.send_writer.take();
        drop(inner);

        let (writer_opt, written) = if let Some(mut writer) = writer_opt {
            if !chunk.is_empty() {
                let n = chunk.len();
                let leftover = block_on(async move {
                    let leftover = writer.write_all(chunk).await;
                    (writer, leftover)
                });
                let (writer, leftover) = leftover;
                if !leftover.is_empty() {
                    eprintln!(
                        "tcp-gw-p3: streaming write_all left {} bytes",
                        leftover.len(),
                    );
                }
                (Some(writer), n - leftover.len())
            } else if should_half_close {
                // Guest closed and we've drained everything:
                // drop the writer to signal EOF and await the
                // send future to confirm the flush.
                let send_future_opt = {
                    let mut inner = self.inner.lock().unwrap();
                    inner.send_future.take()
                };
                drop(writer);
                if let Some(send_future) = send_future_opt {
                    let res = block_on(async move { send_future.await });
                    match res {
                        Ok(()) => {
                            eprintln!("tcp-gw-p3: streaming send half closed cleanly");
                        }
                        Err(e) => {
                            eprintln!("tcp-gw-p3: streaming send future err: {e:?}");
                        }
                    }
                }
                (None, 0)
            } else {
                (Some(writer), 0)
            }
        } else {
            (None, 0)
        };

        let mut inner = self.inner.lock().unwrap();
        inner.send_writer = writer_opt;
        inner.bytes_sent += written;
        written
    }

    /// Tell the handle that the guest has closed its send half.
    /// The next `progress_send_chunk` that finds `send_buf`
    /// empty will drop the writer and await the send future.
    pub fn signal_guest_closed(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.guest_half_closed = true;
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
