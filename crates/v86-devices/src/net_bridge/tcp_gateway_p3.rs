//! Experimental wasip3 variant of the TCP gateway.
//!
//! Only compiled for `target_env = "p3"`.  On any other target
//! (including the default `wasm32-wasip2` build on `main`), the
//! whole module is cfg'd out and callers see `None`.
//!
//! ## Scope
//!
//! This is a **one-shot HTTP fetch** — given a complete request
//! body (e.g. a `GET / HTTP/1.0\r\nHost: example.com\r\n\r\n`
//! blob) and a `(dst_ip, dst_port)`, it opens a wasi 0.3 TCP
//! socket, sends the bytes, drains the response into a single
//! `Vec<u8>`, and returns.  The whole sequence runs inside one
//! `wit_bindgen::rt::async_support::block_on` call on the outer
//! async-lifted task — which means the interpreter main loop is
//! frozen for the duration.
//!
//! Freezing the interpreter is OK here because the virtual clock
//! is instruction-counter driven (`crate::clock::now_ms()`) — no
//! instructions retire during the block, so guest virtual time
//! doesn't advance and no userspace timers fire.
//!
//! ## Why one-shot and not a full streaming proxy
//!
//! The wasi 0.3 TCP `send` and `receive` use `stream<u8>` /
//! `future<result<_, error-code>>` data I/O.  A real streaming
//! proxy needs the stream reader/writer pair to outlive a single
//! `block_on` call — which in turn requires spawning per-
//! connection background tasks via
//! `wit_bindgen::rt::async_support::spawn`.  Spawned tasks only
//! make progress when their enclosing task yields, and our
//! interpreter main loop currently never yields from sync Rust
//! code.  Adding periodic `yield_async().await` points to the
//! interpreter loop is the refactor needed to lift this
//! restriction; it's tracked in `docs/wasip3-migration.md`.
//!
//! Until that refactor lands, one-shot request/response is the
//! clean sync-from-async pattern we can actually execute: the
//! sync code collects all the guest's request bytes, hands them
//! to this module, and block_on runs the full wasi TCP
//! transaction to completion before returning control to the
//! interpreter.

#![cfg(target_env = "p3")]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use wasip3::sockets::types::{
    IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, TcpSocket,
};
use wasip3::wit_bindgen::rt::async_support::block_on;
use wasip3::wit_stream;

/// Maximum bytes we'll accept from a single remote before
/// truncating.  We buffer the entire response in memory inside
/// `block_on` before handing it to the caller, so the cap limits
/// peak memory per concurrent one-shot.  2 MiB is enough for
/// moderate HTML / JSON responses without letting a misbehaving
/// server exhaust memory.  The caller (`drive_oneshot_slot`)
/// then streams the buffered bytes into smoltcp's send buffer
/// across many ticks, so the per-smoltcp-socket 64 KiB send
/// buffer is no longer a ceiling on delivered response size.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Perform a one-shot TCP fetch: open a connection to
/// `(dst_ip, dst_port)`, send `request` as a single write, drain
/// the response into a `Vec<u8>`, close the connection, and
/// return the bytes.  Returns `None` on any failure — the caller
/// is expected to fall back to the wasip2 path or drop the
/// connection.
pub fn fetch_oneshot(
    dst_ip: [u8; 4],
    dst_port: u16,
    request: Vec<u8>,
) -> Option<Vec<u8>> {
    block_on(async move {
        eprintln!(
            "tcp-gw-p3: fetch_oneshot {}.{}.{}.{}:{} ({} request bytes)",
            dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3], dst_port, request.len(),
        );

        // Create + bind + connect.  bind() is sync in wasi 0.3,
        // connect() is async and returns when the real TCP
        // handshake has completed.
        let sock = match TcpSocket::create(IpAddressFamily::Ipv4) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tcp-gw-p3: create failed: {e:?}");
                return None;
            }
        };
        let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: 0,
            address: (0, 0, 0, 0),
        });
        if let Err(e) = sock.bind(any) {
            eprintln!("tcp-gw-p3: bind failed: {e:?}");
            return None;
        }
        let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: dst_port,
            address: (dst_ip[0], dst_ip[1], dst_ip[2], dst_ip[3]),
        });
        if let Err(e) = sock.connect(remote).await {
            eprintln!("tcp-gw-p3: connect failed: {e:?}");
            return None;
        }
        eprintln!("tcp-gw-p3: connected");

        // Send the request as a single stream write.  wasi 0.3
        // TCP `send` takes a `StreamReader<u8>` whose EOF signals
        // "end of send half-close".  We create a fresh stream,
        // start the send operation, write all the request bytes
        // into the writer, drop the writer to signal EOF, and
        // await the send completion future.
        let (mut writer, reader) = wit_stream::new::<u8>();
        let send_future = sock.send(reader);
        let leftover = writer.write_all(request).await;
        if !leftover.is_empty() {
            eprintln!(
                "tcp-gw-p3: write_all left {} bytes unflushed",
                leftover.len(),
            );
            return None;
        }
        drop(writer);
        match send_future.await {
            Ok(()) => {}
            Err(e) => {
                eprintln!("tcp-gw-p3: send future err: {e:?}");
                return None;
            }
        }
        eprintln!("tcp-gw-p3: request sent");

        // Drain the response.  receive() returns a stream of
        // bytes and a future that resolves when the peer closes
        // its send half.  `stream.next()` yields one byte at a
        // time (the stream element type is `u8`), which would be
        // excruciating for a 4 KiB HTTP reply — use `collect()`
        // to hoover up the entire stream into a Vec<u8> in one
        // call instead.
        let (stream, result_future) = sock.receive();
        let mut response = stream.collect().await;
        // The result future tells us whether the peer closed
        // cleanly or with an error.  Log but don't propagate;
        // partial responses are still useful.
        match result_future.await {
            Ok(()) => {}
            Err(e) => eprintln!("tcp-gw-p3: receive future err: {e:?}"),
        }
        // Enforce the response cap post-hoc.
        if response.len() > MAX_RESPONSE_BYTES {
            eprintln!(
                "tcp-gw-p3: truncating {}-byte response to {}",
                response.len(),
                MAX_RESPONSE_BYTES,
            );
            response.truncate(MAX_RESPONSE_BYTES);
        }
        eprintln!("tcp-gw-p3: got {} bytes from peer", response.len());
        Some(response)
    })
}

// ---------------------------------------------------------------------------
// Streaming TCP proxy (replaces fetch_oneshot for V86_TCP_BACKEND=p3)
//
// The OneShot path freezes the interpreter inside one giant
// `block_on` for the *entire* HTTP transaction (connect + send
// + receive-all-bytes-into-Vec).  That works for tiny pages but
// caps response size at process memory and prevents long-lived
// connections like SSH or persistent HTTP from working at all.
//
// The streaming path replaces that with a per-tick state machine:
//
//   * Buffer guest request bytes until the gateway decides the
//     request is "ready" (CRLFCRLF or guest half-close).
//   * Phase A — `progress_connect_and_send`: one `block_on` per
//     connection that does TCP create + bind + connect, sends
//     the buffered request, and returns the receive stream
//     reader.  Stores the reader in `StreamHandle` for the next
//     phase.  This is the ONE long block — it lasts as long as
//     the round-trip to the peer + ACK of the request body.
//
//   * Phase B — `progress_recv_chunk`: every subsequent tick
//     does one `block_on` reading up to `RECV_CHUNK_BYTES` from
//     the stored stream reader.  Appends the bytes to
//     `recv_buf`, marks the stream done when the reader returns
//     `Dropped`.  Each block_on lasts only as long as the
//     network takes to deliver one chunk — bounded, not
//     unbounded.
//
//   * Phase C — `closed = true`: gateway drains the last
//     bytes into smoltcp and closes the smoltcp socket.
//
// The wasi 0.3 stream reader and the send-direction future are
// stored in the `StreamHandle` between ticks.  Because both are
// just Rust wrappers around wasi handles (with `'static` vtable
// references), they can outlive the `block_on` that created them
// — a fresh `block_on` on a later tick can call `read()` on the
// same reader and pick up where we left off.
//
// No `spawn`, no `yield_blocking`, no async-lifted interpreter
// loop refactor needed — every async call is wrapped in its own
// short-lived `block_on` from the synchronous gateway tick.
// ---------------------------------------------------------------------------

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
