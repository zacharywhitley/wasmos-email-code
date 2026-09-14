//! `wasi:io/streams@0.2.6` + `wasi:io/error@0.2.6` implemented over
//! `wasip2:host/primitives`.
//!
//! ## Shape
//!
//! `wasip2:host/primitives` exposes exactly three baseline byte streams
//! — `stdin`, `stdout`, `stderr` — as scalar, sync primitives. This
//! crate wraps them in a portable Rust surface whose data types mirror
//! the wasi:io/streams / wasi:io/error resources: [`StdStream`] names
//! the three stdio kinds, [`IoError`] carries a debug string
//! translatable to `wasi:io/error.error.to-debug-string`, and
//! [`StreamError`] mirrors the WIT `stream-error` variant.
//!
//! The companion `wasi-p2-io-cm` crate is the wit-bindgen componentization
//! layer that binds these safe wrappers into the actual
//! `wasi:io/streams` / `wasi:io/error` / `wasi:io/poll` exports.
//!
//! ## What is real and what traps
//!
//! * `read` / `blocking-read` / `skip` / `blocking-skip` on the stdin
//!   stream — real, via `stream-stdin-read`.
//! * `write` / `blocking-write-and-flush` / `write-zeroes` /
//!   `blocking-write-zeroes-and-flush` on stdout & stderr — real, via
//!   `stream-{stdout,stderr}-write`.
//! * `flush` / `blocking-flush` — no-ops. The host primitives are
//!   unbuffered.
//! * `check-write` — synthesises a fixed [`CHECK_WRITE_CHUNK`] budget;
//!   the host has no back-pressure channel.
//! * `splice` / `blocking-splice` — real, implemented as read+write.
//! * `subscribe` / poll — deferred. There is no pollable runtime on
//!   either side of the sandwich yet. The `-cm` layer traps on those.

use wasi_p2_common::{host_primitives, HostError};

/// The three baseline streams the `wasip2:host/primitives` surface
/// exposes.
///
/// An `-cm` layer exports one `input-stream` (backed by
/// [`StdStream::Stdin`]) and two `output-stream`s (backed by
/// [`StdStream::Stdout`] / [`StdStream::Stderr`]). The safe wrappers
/// here take an explicit `StdStream` so a single implementation can
/// serve all three resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdStream {
    /// Standard input — the only readable stream.
    Stdin,
    /// Standard output — write-only.
    Stdout,
    /// Standard error — write-only.
    Stderr,
}

/// Portable representation of `wasi:io/error.error`.
///
/// The `-cm` layer wraps this in a resource type and forwards
/// [`Self::to_debug_string`] as `to-debug-string`.
#[derive(Debug, Clone)]
pub struct IoError {
    inner: HostError,
}

impl IoError {
    /// Construct an [`IoError`] from the underlying
    /// [`HostError`] returned by a `wasip2:host/primitives` call.
    #[must_use]
    pub fn from_host(err: HostError) -> Self {
        Self { inner: err }
    }

    /// Human-readable diagnostic string. Contract mirrors
    /// `wasi:io/error.error.to-debug-string`: the caller must not parse
    /// the returned string.
    #[must_use]
    pub fn to_debug_string(&self) -> String {
        match &self.inner {
            HostError::NotFound => String::from("wasi-p2-io: not-found"),
            HostError::PermissionDenied => String::from("wasi-p2-io: permission-denied"),
            HostError::InvalidArgument => String::from("wasi-p2-io: invalid-argument"),
            HostError::Io(msg) => {
                if msg.is_empty() {
                    String::from("wasi-p2-io: io")
                } else {
                    format!("wasi-p2-io: io: {msg}")
                }
            }
            HostError::Internal(msg) => {
                if msg.is_empty() {
                    String::from("wasi-p2-io: other")
                } else {
                    format!("wasi-p2-io: other: {msg}")
                }
            }
            HostError::WouldBlock => String::from("wasi-p2-io: would-block"),
        }
    }

    /// Access the wrapped [`HostError`]. Useful for
    /// downcasting in higher-level crates (e.g. wasi:filesystem
    /// error-code translation).
    #[must_use]
    pub fn as_host(&self) -> &HostError {
        &self.inner
    }
}

/// Portable mirror of `wasi:io/streams.stream-error`.
#[derive(Debug, Clone)]
pub enum StreamError {
    /// The last operation failed. Carries the underlying [`IoError`],
    /// which the `-cm` layer surfaces as the WIT `last-operation-failed`
    /// arm.
    LastOperationFailed(IoError),
    /// The stream is closed. Returned when a write is attempted on
    /// [`StdStream::Stdin`], a read on [`StdStream::Stdout`] /
    /// [`StdStream::Stderr`], or the host reports EOF.
    Closed,
}

/// Fixed write budget returned by [`stream_check_write`].
///
/// The `wasip2:host/primitives` stdio surface has no back-pressure
/// signal, so `check-write` synthesises a chunk-sized budget. Callers
/// that respect this contract can drive `write` in chunks of at most
/// `CHECK_WRITE_CHUNK` bytes without ever tripping the WIT-mandated
/// "wrote more than check-write permitted → trap" precondition.
///
/// 4096 mirrors the "up to 4096 bytes" chunking the WIT itself uses
/// in the pseudocode for `blocking-write-and-flush`.
pub const CHECK_WRITE_CHUNK: u64 = 4096;

// --------------------------------------------------------------------
// Reads
// --------------------------------------------------------------------

/// Non-blocking read of up to `len` bytes from `stream`.
///
/// Empty `Ok(Vec::new())` means "no bytes right now" — callers that
/// want to wait for data should call [`stream_blocking_read`] instead.
///
/// A read from [`StdStream::Stdout`] or [`StdStream::Stderr`] returns
/// [`StreamError::Closed`]; those streams are write-only.
pub fn stream_read(stream: StdStream, len: u64) -> Result<Vec<u8>, StreamError> {
    match stream {
        StdStream::Stdin => {}
        StdStream::Stdout | StdStream::Stderr => return Err(StreamError::Closed),
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    // Cap the request at u32::MAX — the host primitive's out_cap is
    // u32. Larger reads are the caller's responsibility (loop on the
    // returned length).
    let cap = len.min(u64::from(u32::MAX)) as u32;
    let mut buf: Vec<u8> = vec![0u8; cap as usize];
    // SAFETY: buf holds cap writable bytes; the host primitive is
    // documented to write no more than out_cap bytes and returns the
    // number actually written (or a negative HostError code).
    let rc = unsafe { host_primitives::stream_stdin_read(buf.as_mut_ptr(), cap) };
    if rc < 0 {
        return Err(StreamError::LastOperationFailed(IoError::from_host(
            HostError::from_c_code(rc),
        )));
    }
    let written = rc as usize;
    buf.truncate(written);
    Ok(buf)
}

/// Blocking read.
///
/// The `wasip2:host/primitives` surface is synchronous — every call
/// already blocks the underlying host thread until data is available
/// — so this delegates to [`stream_read`] unchanged. When a real
/// pollable runtime lands on the host, this is the place that grows an
/// explicit wait loop.
pub fn stream_blocking_read(stream: StdStream, len: u64) -> Result<Vec<u8>, StreamError> {
    stream_read(stream, len)
}

/// Non-blocking skip of up to `len` bytes.
///
/// Implemented as a discarding [`stream_read`]. Returns the number of
/// bytes actually consumed.
pub fn stream_skip(stream: StdStream, len: u64) -> Result<u64, StreamError> {
    let bytes = stream_read(stream, len)?;
    Ok(bytes.len() as u64)
}

/// Blocking skip. See [`stream_blocking_read`] for the "already
/// blocking" caveat.
pub fn stream_blocking_skip(stream: StdStream, len: u64) -> Result<u64, StreamError> {
    stream_blocking_read(stream, len).map(|b| b.len() as u64)
}

// --------------------------------------------------------------------
// Writes
// --------------------------------------------------------------------

/// `output-stream.check-write` — the number of bytes the next
/// [`stream_write`] on `stream` is guaranteed to accept.
///
/// Always returns [`CHECK_WRITE_CHUNK`] for `Stdout` / `Stderr`; the
/// host has no back-pressure signal. Returns [`StreamError::Closed`]
/// for `Stdin` (which is read-only).
pub fn stream_check_write(stream: StdStream) -> Result<u64, StreamError> {
    match stream {
        StdStream::Stdin => Err(StreamError::Closed),
        StdStream::Stdout | StdStream::Stderr => Ok(CHECK_WRITE_CHUNK),
    }
}

/// Non-blocking write.
///
/// A write to [`StdStream::Stdin`] is [`StreamError::Closed`]. A short
/// accept from the host primitive (fewer bytes taken than passed) is
/// surfaced as [`StreamError::LastOperationFailed`] rather than
/// silently truncating, matching the WIT's "write consumes exactly
/// what check-write permitted" precondition.
pub fn stream_write(stream: StdStream, bytes: &[u8]) -> Result<(), StreamError> {
    let rc = match stream {
        StdStream::Stdin => return Err(StreamError::Closed),
        // SAFETY: bytes is a valid slice, len fits u32 unless the
        // caller violated the check-write contract (max 4096) or is
        // writing an implausibly large buffer.
        StdStream::Stdout => unsafe {
            host_primitives::stream_stdout_write(bytes.as_ptr(), bytes.len() as u32)
        },
        StdStream::Stderr => unsafe {
            host_primitives::stream_stderr_write(bytes.as_ptr(), bytes.len() as u32)
        },
    };
    if rc < 0 {
        return Err(StreamError::LastOperationFailed(IoError::from_host(
            HostError::from_c_code(rc),
        )));
    }
    let accepted = rc as usize;
    if accepted < bytes.len() {
        return Err(StreamError::LastOperationFailed(IoError::from_host(
            HostError::Io(format!("short write: {accepted}/{}", bytes.len())),
        )));
    }
    Ok(())
}

/// Write `len` zero bytes to `stream`. Implemented as a zero-filled
/// [`stream_write`].
pub fn stream_write_zeroes(stream: StdStream, len: u64) -> Result<(), StreamError> {
    let cap = len.min(u64::from(u32::MAX)) as usize;
    let zeros = vec![0u8; cap];
    stream_write(stream, &zeros)
}

/// `output-stream.flush` — no-op. The `wasip2:host/primitives` stdio
/// surface is unbuffered; every accepted write reaches the underlying
/// OS immediately.
#[allow(clippy::unnecessary_wraps)]
pub fn stream_flush(_stream: StdStream) -> Result<(), StreamError> {
    Ok(())
}

/// Blocking flush. See [`stream_flush`] — always Ok.
#[allow(clippy::unnecessary_wraps)]
pub fn stream_blocking_flush(_stream: StdStream) -> Result<(), StreamError> {
    Ok(())
}

/// `output-stream.blocking-write-and-flush`. Since the host has no
/// buffered layer, this reduces to a synchronous [`stream_write`].
pub fn stream_blocking_write_and_flush(stream: StdStream, bytes: &[u8]) -> Result<(), StreamError> {
    stream_write(stream, bytes)?;
    stream_blocking_flush(stream)
}

/// `output-stream.blocking-write-zeroes-and-flush`. Same shape as
/// [`stream_blocking_write_and_flush`] with a zero-filled payload.
pub fn stream_blocking_write_zeroes_and_flush(
    stream: StdStream,
    len: u64,
) -> Result<(), StreamError> {
    stream_write_zeroes(stream, len)?;
    stream_blocking_flush(stream)
}

/// `output-stream.splice` — copy up to `len` bytes from `src` into
/// `dest`. Implemented as read+write; the returned count is whatever
/// the read gave us.
pub fn stream_splice(dest: StdStream, src: StdStream, len: u64) -> Result<u64, StreamError> {
    let bytes = stream_read(src, len)?;
    let n = bytes.len();
    stream_write(dest, &bytes)?;
    Ok(n as u64)
}

/// Blocking form of [`stream_splice`]. Delegates because the host
/// primitives are already synchronous.
pub fn stream_blocking_splice(
    dest: StdStream,
    src: StdStream,
    len: u64,
) -> Result<u64, StreamError> {
    stream_splice(dest, src, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_debug_string_is_stable() {
        let e = IoError::from_host(HostError::NotFound);
        assert_eq!(e.to_debug_string(), "wasi-p2-io: not-found");
        let e = IoError::from_host(HostError::Io(String::from("disk on fire")));
        assert_eq!(e.to_debug_string(), "wasi-p2-io: io: disk on fire");
        let e = IoError::from_host(HostError::Internal(String::new()));
        assert_eq!(e.to_debug_string(), "wasi-p2-io: other");
    }

    #[test]
    fn check_write_shape() {
        assert!(matches!(
            stream_check_write(StdStream::Stdin),
            Err(StreamError::Closed)
        ));
        assert_eq!(
            stream_check_write(StdStream::Stdout).unwrap(),
            CHECK_WRITE_CHUNK
        );
        assert_eq!(
            stream_check_write(StdStream::Stderr).unwrap(),
            CHECK_WRITE_CHUNK
        );
    }

    #[test]
    fn flush_is_ok() {
        assert!(stream_flush(StdStream::Stdout).is_ok());
        assert!(stream_blocking_flush(StdStream::Stderr).is_ok());
    }

    // Zero-length reads are the one host-visible operation we can
    // exercise on native targets — they short-circuit before hitting
    // the host primitive, so the stubbed unimplemented!() never fires.
    #[test]
    fn zero_len_read_short_circuits() {
        assert!(stream_read(StdStream::Stdin, 0).unwrap().is_empty());
        assert_eq!(stream_skip(StdStream::Stdin, 0).unwrap(), 0);
    }

    // Stdout/Stderr reads must fail with Closed without touching the
    // host primitive.
    #[test]
    fn output_streams_are_read_closed() {
        assert!(matches!(
            stream_read(StdStream::Stdout, 8),
            Err(StreamError::Closed)
        ));
        assert!(matches!(
            stream_blocking_read(StdStream::Stderr, 8),
            Err(StreamError::Closed)
        ));
    }

    // And stdin refuses writes symmetrically.
    #[test]
    fn stdin_is_write_closed() {
        assert!(matches!(
            stream_write(StdStream::Stdin, b"hi"),
            Err(StreamError::Closed)
        ));
    }
}
