//! wasi:io implementor over wasmos:browser/{console, opfs, fetch}.
//!
//! Phase 2.4.  The central resource-table owner: input-stream,
//! output-stream, pollable, error.
//!
//! Stream backing is a tagged enum per resource — one of:
//!   * `StreamSource::Console(Which)` — stdin reads / stdout+stderr writes
//!   * `StreamSource::OpfsFile {...}` — reads/writes via wasmos:browser/opfs
//!   * `StreamSource::FetchResponse {...}` — chunked reads via wasmos:browser/fetch
//!
//! The impl is deliberately conservative: our browser primitives
//! are all synchronous (no real async), so pollables are always
//! ready and `blocking-*` ops are equivalent to the non-blocking
//! ones.

wit_bindgen::generate!({
    world: "io",
    path: "wit",
    generate_all,
});

use std::cell::RefCell;

use exports::wasi::io::error::GuestError;
use exports::wasi::io::poll::GuestPollable;
use exports::wasi::io::streams::{
    GuestInputStream, GuestOutputStream, StreamError,
};

use wasmos::browser::console as b_console;

// ── Resource types ──────────────────────────────────────────────────

/// Opaque error resource.  WIT exposes only `to-debug-string`; the
/// backing is a stored `String`.
pub struct ErrorResource {
    message: RefCell<String>,
}

impl GuestError for ErrorResource {
    fn to_debug_string(&self) -> String {
        self.message.borrow().clone()
    }
}

/// Pollable resource.  All our sources are synchronous; a pollable
/// is always ready.  `block()` returns immediately.
pub struct PollableResource;

impl GuestPollable for PollableResource {
    fn ready(&self) -> bool {
        true
    }
    fn block(&self) {}
}

/// Input-stream source — tagged enum of where bytes come from.
pub enum InputSource {
    /// stdin — always EOF unless `wasmos:browser/console.read-stdin`
    /// has a non-default implementor wired on the host side.
    ConsoleStdin,
    // TODO(2.5): OpfsFile { handle: u32, offset: u64 }
    // TODO(2.6): FetchResponse { handle: u32 }
}

pub struct InputStreamResource {
    source: RefCell<InputSource>,
}

impl GuestInputStream for InputStreamResource {
    fn read(&self, len: u64) -> Result<Vec<u8>, StreamError> {
        match &*self.source.borrow() {
            InputSource::ConsoleStdin => {
                let got = b_console::read_stdin(len);
                // Default host behaviour: empty return → EOF closed.
                if got.is_empty() {
                    return Err(StreamError::Closed);
                }
                Ok(got)
            }
        }
    }

    fn blocking_read(&self, len: u64) -> Result<Vec<u8>, StreamError> {
        self.read(len)
    }

    fn skip(&self, len: u64) -> Result<u64, StreamError> {
        let got = self.read(len)?;
        Ok(got.len() as u64)
    }

    fn blocking_skip(&self, len: u64) -> Result<u64, StreamError> {
        self.skip(len)
    }

    fn subscribe(&self) -> exports::wasi::io::streams::Pollable {
        exports::wasi::io::streams::Pollable::new(PollableResource)
    }
}

/// Output-stream sink — tagged enum of where bytes go.
pub enum OutputSink {
    ConsoleStdout,
    ConsoleStderr,
    // TODO(2.5): OpfsFile { handle: u32, offset: u64 }
}

pub struct OutputStreamResource {
    sink: RefCell<OutputSink>,
}

impl GuestOutputStream for OutputStreamResource {
    fn check_write(&self) -> Result<u64, StreamError> {
        // Our sinks never block — report a generous writable budget.
        Ok(u64::from(u32::MAX))
    }

    fn write(&self, contents: Vec<u8>) -> Result<(), StreamError> {
        match &*self.sink.borrow() {
            OutputSink::ConsoleStdout => {
                b_console::write_stdout(&contents);
                Ok(())
            }
            OutputSink::ConsoleStderr => {
                b_console::write_stderr(&contents);
                Ok(())
            }
        }
    }

    fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), StreamError> {
        self.write(contents)?;
        self.flush()
    }

    fn flush(&self) -> Result<(), StreamError> {
        Ok(())
    }

    fn blocking_flush(&self) -> Result<(), StreamError> {
        Ok(())
    }

    fn subscribe(&self) -> exports::wasi::io::streams::Pollable {
        exports::wasi::io::streams::Pollable::new(PollableResource)
    }

    fn write_zeroes(&self, len: u64) -> Result<(), StreamError> {
        self.write(vec![0u8; len as usize])
    }

    fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), StreamError> {
        self.write_zeroes(len)?;
        self.flush()
    }

    fn splice(
        &self,
        _src: exports::wasi::io::streams::InputStreamBorrow<'_>,
        _len: u64,
    ) -> Result<u64, StreamError> {
        // Minimal impl — real splice would read-then-write.  Not
        // used by any current cognition workload.
        Err(StreamError::Closed)
    }

    fn blocking_splice(
        &self,
        src: exports::wasi::io::streams::InputStreamBorrow<'_>,
        len: u64,
    ) -> Result<u64, StreamError> {
        self.splice(src, len)
    }
}

// ── Guest struct that wit-bindgen's export macro ties resources to ──

struct Component;

impl exports::wasi::io::error::Guest for Component {
    type Error = ErrorResource;
}

impl exports::wasi::io::poll::Guest for Component {
    type Pollable = PollableResource;

    fn poll(_in_: Vec<exports::wasi::io::poll::PollableBorrow<'_>>) -> Vec<u32> {
        // All pollables are ready; return every index.
        (0.._in_.len() as u32).collect()
    }
}

impl exports::wasi::io::streams::Guest for Component {
    type InputStream = InputStreamResource;
    type OutputStream = OutputStreamResource;
}

// wasi:cli/stdin/stdout/stderr live here because the streams they
// return are io's own resources — co-locating keeps the resource
// type identity trivially unified.

impl exports::wasi::cli::stdin::Guest for Component {
    fn get_stdin() -> exports::wasi::cli::stdin::InputStream {
        exports::wasi::cli::stdin::InputStream::new(InputStreamResource {
            source: RefCell::new(InputSource::ConsoleStdin),
        })
    }
}

impl exports::wasi::cli::stdout::Guest for Component {
    fn get_stdout() -> exports::wasi::cli::stdout::OutputStream {
        exports::wasi::cli::stdout::OutputStream::new(OutputStreamResource {
            sink: RefCell::new(OutputSink::ConsoleStdout),
        })
    }
}

impl exports::wasi::cli::stderr::Guest for Component {
    fn get_stderr() -> exports::wasi::cli::stderr::OutputStream {
        exports::wasi::cli::stderr::OutputStream::new(OutputStreamResource {
            sink: RefCell::new(OutputSink::ConsoleStderr),
        })
    }
}

export!(Component);
