//! `WasiIo` — the bridge from `hyper::rt::{Read, Write}` down to the
//! raw `wasi:io/streams` resources handed in by the host as arguments
//! to `wasmos:http-duplex/server.serve`.
//!
//! Adapted from `wasmos-spike-case2a`'s adapter (see
//! `crates/spike-case2a/src/wasi_io.rs`). The readiness pattern is
//! identical — `OnceLock<AsyncPollable>` wraps `stream.subscribe()`
//! lazily, `Mutex<Option<Pin<Box<WaitFor>>>>` holds the ongoing
//! readiness future across `Poll::Pending` returns. `WaitFor::poll`
//! re-inserts hyper's waker into wstd's reactor on each poll, so we
//! don't need a custom waker adapter.
//!
//! The only structural change from case-2a is what we *don't* own:
//! there is no `TcpSocket` field. In case-2a the guest opened the
//! socket via wasi:sockets and had to `shutdown(Send)` on close; in
//! case-2b the host owns the TCP endpoint, so `poll_shutdown` is
//! effectively a no-op — dropping the `OutputStream` (when `WasiIo`
//! itself drops) is sufficient to signal end-of-write to the host,
//! which then does the underlying TCP `shutdown` on its side.
//!
//! Field-drop order still matters: the `WaitFor` / `AsyncPollable`
//! references must drop before the underlying `InputStream` /
//! `OutputStream` resources; field declaration order encodes that.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};

use hyper::rt::{Read, ReadBufCursor, Write};
use wasip2::io::streams::{InputStream, OutputStream, StreamError};
use wstd::runtime::{AsyncPollable, WaitFor};

/// A hyper-shaped I/O handle over one duplex pair of `wasi:io/streams`
/// resources supplied by the host per accepted connection.
pub struct WasiIo {
    // Field-drop order: input's readiness state (WaitFor +
    // AsyncPollable) drops before the InputStream itself; same for
    // output. No TcpSocket field — the host owns the socket.
    input: InputHalf,
    output: OutputHalf,
}

impl WasiIo {
    pub fn new(input: InputStream, output: OutputStream) -> Self {
        Self {
            input: InputHalf::new(input),
            output: OutputHalf::new(output),
        }
    }

    /// Consume the adapter and return the underlying `wasi:io/streams`
    /// resources back to the caller. Used by the WebSocket upgrade path
    /// in `lib.rs`: once hyper is done with HTTP and returns the
    /// `Upgraded` handle downcast to `WasiIo`, the WS echo loop wants
    /// bare `InputStream` / `OutputStream` handles it can drive with
    /// `blocking_read` / `blocking_write` via the `std::io::{Read,
    /// Write}` impls wasip2 provides.
    ///
    /// Drop order matters: the readiness state (`WaitFor` +
    /// `AsyncPollable`) references pollables that were subscribed from
    /// the streams, so they must be released before the streams
    /// themselves are handed out — otherwise a WaitFor could try to
    /// deregister a pollable whose source stream has already moved
    /// out. We drop the pin/subscription slots explicitly here to make
    /// that ordering unambiguous rather than relying on end-of-scope
    /// reverse declaration order after destructuring.
    pub fn into_streams(self) -> (InputStream, OutputStream) {
        let WasiIo { input, output } = self;
        let InputHalf {
            wait_for: iw,
            subscription: isub,
            stream: istream,
        } = input;
        let OutputHalf {
            wait_for: ow,
            subscription: osub,
            stream: ostream,
        } = output;
        drop(iw);
        drop(isub);
        drop(ow);
        drop(osub);
        (istream, ostream)
    }
}

impl Read for WasiIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        // WasiIo has no self-referential state, so projecting through
        // the pin is safe.
        let this = self.get_mut();

        let cap = buf.remaining();
        if cap == 0 {
            return Poll::Ready(Ok(()));
        }
        // Cap read size to what wasi:io/streams' u64 length can
        // sensibly encode. Hyper hands us ~8k in practice, well below
        // any limit.
        let want = cap.min(u32::MAX as usize) as u64;

        // Follow wstd's `AsyncInputStream::read` loop shape: wait on
        // readiness, try one read; empty on Ok means spurious wake —
        // ask the reactor to notify us again.
        loop {
            match this.input.poll_ready(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => {}
            }
            match this.input.stream.read(want) {
                Ok(bytes) if bytes.is_empty() => {
                    // Spurious ready — retry. `poll_ready` cleared its
                    // WaitFor slot on Ready, so the next iteration
                    // subscribes afresh.
                    continue;
                }
                Ok(bytes) => {
                    buf.put_slice(&bytes);
                    return Poll::Ready(Ok(()));
                }
                Err(StreamError::Closed) => {
                    // Hyper's Read contract: unchanged cursor +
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
                Ok(0) => match this.output.poll_ready(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(()) => continue,
                },
                Ok(permit) => {
                    let writable = (permit.try_into().unwrap_or(usize::MAX)).min(buf.len());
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
        // wasi:io/streams' `flush` is nonblocking — it only initiates
        // a flush; completion is signalled via the pollable. For a
        // TCP-backed stream (what the host wires up) any real
        // backpressure is already handled by `check_write` inside
        // `poll_write`; kicking off a best-effort flush is enough
        // here.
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
        // No TCP socket to shut down from inside the guest — the host
        // owns the transport. Dropping the output stream when WasiIo
        // itself drops signals end-of-write to the host, which then
        // shuts the underlying TCP send half.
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
