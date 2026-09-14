//! `WasiIo` — the bridge from `hyper::rt::{Read, Write}` down to the
//! raw `wasi:io/streams` resources produced by
//! `wasi:sockets/tcp.accept`.
//!
//! Shape mirrors `wstd::io::AsyncInputStream`/`AsyncOutputStream`'s
//! internal readiness pattern (see
//! `wstd-0.6.8/src/io/streams.rs:29 poll_ready`): each half owns an
//! `OnceLock<AsyncPollable>` that lazily wraps the stream's `.subscribe()`
//! pollable, and a `Mutex<Option<Pin<Box<WaitFor>>>>` that stores the
//! ongoing readiness future across `Poll::Pending` returns. Because
//! `WaitFor::poll` re-inserts the current waker into the reactor's
//! wakers map on each call, the reactor happily accepts whichever
//! waker hyper hands us through `cx.waker()` — no custom waker
//! adapter needed.
//!
//! `WasiIo` owns the connection's `TcpSocket` alongside its input +
//! output streams so it can shut the send half in `poll_shutdown`. Field
//! drop order is important: the WaitFor / AsyncPollable references must
//! drop before the underlying `InputStream` / `OutputStream`, which in
//! turn must drop before the `TcpSocket`. Field declaration order
//! encodes that.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};

use hyper::rt::{Read, ReadBufCursor, Write};
use wasip2::io::streams::{InputStream, OutputStream, StreamError};
use wasip2::sockets::tcp::{ShutdownType, TcpSocket};
use wstd::runtime::{AsyncPollable, WaitFor};

use crate::tcp::AcceptedConnection;

/// A hyper-shaped I/O handle over one `wasi:sockets/tcp` connection.
pub struct WasiIo {
    // Field-drop order: input's readiness state (WaitFor +
    // AsyncPollable) drops before the InputStream itself; ditto
    // output; the TcpSocket drops last so the streams stay valid
    // through their own teardown.
    input: InputHalf,
    output: OutputHalf,
    socket: TcpSocket,
}

impl WasiIo {
    pub fn new(conn: AcceptedConnection) -> Self {
        Self {
            input: InputHalf::new(conn.input),
            output: OutputHalf::new(conn.output),
            socket: conn.socket,
        }
    }
}

impl Read for WasiIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // WasiIo has no self-referential state, so it's safe to
        // project out through the pin.
        let this = self.get_mut();

        let cap = buf.remaining();
        if cap == 0 {
            return Poll::Ready(Ok(()));
        }
        // Cap request size to what wasi:io/streams' u64 length can
        // sensibly encode — in practice the buffer hyper gives us is
        // 8k, well below any limit.
        let want = cap.min(u32::MAX as usize) as u64;

        // Follow wstd's `AsyncInputStream::read` loop shape: wait
        // for readiness, then try one read; empty result means the
        // pollable fired spuriously (or "byte available soon but not
        // yet"), so we ask the reactor to wake us again.
        loop {
            match this.input.poll_ready(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => {}
            }
            match this.input.stream.read(want) {
                Ok(bytes) if bytes.is_empty() => {
                    // Spurious ready — retry. `poll_ready` cleared the
                    // WaitFor slot on Ready, so the next iteration
                    // subscribes afresh.
                    continue;
                }
                Ok(bytes) => {
                    buf.put_slice(&bytes);
                    return Poll::Ready(Ok(()));
                }
                Err(StreamError::Closed) => {
                    // Hyper's Read contract: an unchanged cursor +
                    // Ready(Ok) signals EOF.
                    return Poll::Ready(Ok(()));
                }
                Err(StreamError::LastOperationFailed(err)) => {
                    return Poll::Ready(Err(io::Error::other(err.to_debug_string())));
                }
            }
        }
    }
}

impl Write for WasiIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        // Mirror of wstd's `AsyncOutputStream::write`: check_write
        // first; if it says 0 available, wait on the pollable; else
        // do one write of the permitted length.
        loop {
            match this.output.stream.check_write() {
                Ok(0) => {
                    match this.output.poll_ready(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(()) => continue,
                    }
                }
                Ok(permit) => {
                    let writable =
                        (permit.try_into().unwrap_or(usize::MAX)).min(buf.len());
                    match this.output.stream.write(&buf[..writable]) {
                        Ok(()) => return Poll::Ready(Ok(writable)),
                        Err(StreamError::Closed) => {
                            return Poll::Ready(Err(io::Error::from(
                                io::ErrorKind::ConnectionReset,
                            )));
                        }
                        Err(StreamError::LastOperationFailed(err)) => {
                            return Poll::Ready(Err(io::Error::other(err.to_debug_string())));
                        }
                    }
                }
                Err(StreamError::Closed) => {
                    return Poll::Ready(Err(io::Error::from(io::ErrorKind::ConnectionReset)));
                }
                Err(StreamError::LastOperationFailed(err)) => {
                    return Poll::Ready(Err(io::Error::other(err.to_debug_string())));
                }
            }
        }
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        // wasi:io/streams's `flush` is nonblocking — it only *initiates*
        // a flush; completion is signalled via the pollable. Hyper's
        // poll_flush is typically called between writes to shove data
        // through; for a TCP stream this initiate-then-continue
        // behaviour is enough. Any real backpressure is already handled
        // by check_write in poll_write above.
        let this = self.get_mut();
        match this.output.stream.flush() {
            Ok(()) => Poll::Ready(Ok(())),
            Err(StreamError::Closed) => {
                Poll::Ready(Err(io::Error::from(io::ErrorKind::ConnectionReset)))
            }
            Err(StreamError::LastOperationFailed(err)) => {
                Poll::Ready(Err(io::Error::other(err.to_debug_string())))
            }
        }
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        // Shut down the send half — mirrors what tokio's `AsyncWrite`
        // does for TCP. Read half stays open until the peer closes.
        let this = self.get_mut();
        let _ = this.socket.shutdown(ShutdownType::Send);
        Poll::Ready(Ok(()))
    }
}

// ---- input half ----------------------------------------------------

struct InputHalf {
    // Drop order: WaitFor drops first (releases the reactor waker
    // slot), then the subscription (deregisters the pollable), then
    // the stream itself.
    wait_for: Mutex<Option<Pin<Box<WaitFor>>>>,
    subscription: OnceLock<AsyncPollable>,
    stream: InputStream,
}

impl InputHalf {
    fn new(stream: InputStream) -> Self {
        Self {
            wait_for: Mutex::new(None),
            subscription: OnceLock::new(),
            stream,
        }
    }

    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<()> {
        // Same shape as `wstd::io::AsyncInputStream::poll_ready`.
        let subscription = self
            .subscription
            .get_or_init(|| AsyncPollable::new(self.stream.subscribe()));
        let mut slot = self.wait_for.lock().unwrap();
        let wait_for = slot.get_or_insert_with(|| Box::pin(subscription.wait_for()));
        match wait_for.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(()) => {
                let _ = slot.take();
                Poll::Ready(())
            }
        }
    }
}

// ---- output half ---------------------------------------------------

struct OutputHalf {
    wait_for: Mutex<Option<Pin<Box<WaitFor>>>>,
    subscription: OnceLock<AsyncPollable>,
    stream: OutputStream,
}

impl OutputHalf {
    fn new(stream: OutputStream) -> Self {
        Self {
            wait_for: Mutex::new(None),
            subscription: OnceLock::new(),
            stream,
        }
    }

    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<()> {
        let subscription = self
            .subscription
            .get_or_init(|| AsyncPollable::new(self.stream.subscribe()));
        let mut slot = self.wait_for.lock().unwrap();
        let wait_for = slot.get_or_insert_with(|| Box::pin(subscription.wait_for()));
        match wait_for.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(()) => {
                let _ = slot.take();
                Poll::Ready(())
            }
        }
    }
}
