//! wasi:io implementor over wasmos:browser/{console, opfs, fetch}.
//!
//! Phase 2.4.  no_std.  The central resource-table owner.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::RefCell;

const HEAP_SIZE: usize = 128 * 1024;
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];

#[global_allocator]
static ALLOCATOR: talc::Talck<spin::Mutex<()>, talc::ClaimOnOom> =
    talc::Talc::new(unsafe {
        talc::ClaimOnOom::new(talc::Span::from_array(core::ptr::addr_of_mut!(HEAP)))
    })
    .lock();

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cabi_realloc(
    old_ptr: *mut u8,
    old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    use alloc::alloc::{alloc, dealloc, realloc};
    if new_size == 0 {
        if !old_ptr.is_null() {
            let layout = Layout::from_size_align_unchecked(old_size, align);
            dealloc(old_ptr, layout);
        }
        return align as *mut u8;
    }
    let new_layout = Layout::from_size_align_unchecked(new_size, align);
    if old_ptr.is_null() {
        return alloc(new_layout);
    }
    let old_layout = Layout::from_size_align_unchecked(old_size, align);
    realloc(old_ptr, old_layout, new_size)
}

wit_bindgen::generate!({
    world: "io",
    path: "wit",
    generate_all,
});

use exports::wasi::io::error::GuestError;
use exports::wasi::io::poll::GuestPollable;
use exports::wasi::io::streams::{
    GuestInputStream, GuestOutputStream, StreamError,
};

use wasmos::browser::console as b_console;
use wasmos::browser::opfs as b_opfs;
use wasmos::browser::fetch as b_fetch;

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
    /// OPFS file-backed read.  The stream owns the file-handle and
    /// closes it on drop.  `offset` advances across reads.
    OpfsFile { handle: b_opfs::FileHandle, offset: u64 },
    /// Fetch response-backed read.  The stream owns the response
    /// handle; drop cancels the fetch if still in flight.
    FetchResponse { handle: b_fetch::ResponseHandle },
}

pub struct InputStreamResource {
    source: RefCell<InputSource>,
}

impl GuestInputStream for InputStreamResource {
    fn read(&self, len: u64) -> Result<Vec<u8>, StreamError> {
        let mut source = self.source.borrow_mut();
        match &mut *source {
            InputSource::ConsoleStdin => {
                let got = b_console::read_stdin(len);
                if got.is_empty() {
                    return Err(StreamError::Closed);
                }
                Ok(got)
            }
            InputSource::OpfsFile { handle, offset } => {
                let got = b_opfs::read(handle, *offset, len).map_err(|_| StreamError::Closed)?;
                if got.is_empty() {
                    return Err(StreamError::Closed);
                }
                *offset += got.len() as u64;
                Ok(got)
            }
            InputSource::FetchResponse { handle } => {
                let got = b_fetch::read_response_chunk(handle, len)
                    .map_err(|_| StreamError::Closed)?;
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
    /// OPFS file-backed write.  Stream owns the file-handle; closes
    /// on drop.  `offset` advances across writes.
    OpfsFile { handle: b_opfs::FileHandle, offset: u64 },
    /// HTTP request-body accumulator.  The stream appends bytes to
    /// an in-memory buffer shared with the stream-factory token
    /// registry; the caller (wasi-browser-http) later drains the
    /// buffer via `drain-http-request-body` to form the fetch body.
    HttpRequestBody(Rc<RefCell<Vec<u8>>>),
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
        let mut sink = self.sink.borrow_mut();
        match &mut *sink {
            OutputSink::ConsoleStdout => {
                b_console::write_stdout(&contents);
                Ok(())
            }
            OutputSink::ConsoleStderr => {
                b_console::write_stderr(&contents);
                Ok(())
            }
            OutputSink::OpfsFile { handle, offset } => {
                let n = b_opfs::write(handle, *offset, &contents)
                    .map_err(|_| StreamError::Closed)?;
                *offset += n;
                Ok(())
            }
            OutputSink::HttpRequestBody(buf) => {
                buf.borrow_mut().extend_from_slice(&contents);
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

// ── wasmos:wasi-browser-internal/stream-factory ──────────────────────
//
// Internal composition seam.  wasi-browser-fs and wasi-browser-http
// import this to create stream resources backed by their own
// resource types (opfs file-handle, fetch response-handle).  The
// returned streams ARE io's own resource type by construction, so
// no cross-component resource unification is needed at compose
// time.

impl exports::wasmos::wasi_browser_internal::stream_factory::Guest for Component {
    fn make_opfs_input_stream(
        handle: b_opfs::FileHandle,
        offset: u64,
    ) -> exports::wasmos::wasi_browser_internal::stream_factory::InputStream {
        exports::wasmos::wasi_browser_internal::stream_factory::InputStream::new(
            InputStreamResource {
                source: RefCell::new(InputSource::OpfsFile { handle, offset }),
            },
        )
    }

    fn make_opfs_output_stream(
        handle: b_opfs::FileHandle,
        offset: u64,
    ) -> exports::wasmos::wasi_browser_internal::stream_factory::OutputStream {
        exports::wasmos::wasi_browser_internal::stream_factory::OutputStream::new(
            OutputStreamResource {
                sink: RefCell::new(OutputSink::OpfsFile { handle, offset }),
            },
        )
    }

    fn make_fetch_input_stream(
        handle: b_fetch::ResponseHandle,
    ) -> exports::wasmos::wasi_browser_internal::stream_factory::InputStream {
        exports::wasmos::wasi_browser_internal::stream_factory::InputStream::new(
            InputStreamResource {
                source: RefCell::new(InputSource::FetchResponse { handle }),
            },
        )
    }

    fn make_http_request_body_stream() -> (
        exports::wasmos::wasi_browser_internal::stream_factory::OutputStream,
        u32,
    ) {
        let buf = Rc::new(RefCell::new(Vec::new()));
        let token = http_body_registry().put(buf.clone());
        (
            exports::wasmos::wasi_browser_internal::stream_factory::OutputStream::new(
                OutputStreamResource {
                    sink: RefCell::new(OutputSink::HttpRequestBody(buf)),
                },
            ),
            token,
        )
    }

    fn drain_http_request_body(token: u32) -> Vec<u8> {
        http_body_registry().drain(token)
    }
}

// Per-component registry of HTTP request-body buffers keyed by u32
// token.  Shared between the output-stream (which appends on each
// write) and the drain call (which the http impl invokes when
// `outgoing-body.finish()` lands).  Single-threaded wasm — static
// mut is safe here; no_std rules out thread_local! / OnceCell.
struct HttpBodyRegistry {
    next: u32,
    bufs: BTreeMap<u32, Rc<RefCell<Vec<u8>>>>,
}

impl HttpBodyRegistry {
    const fn new() -> Self {
        Self { next: 1, bufs: BTreeMap::new() }
    }
    fn put(&mut self, buf: Rc<RefCell<Vec<u8>>>) -> u32 {
        let token = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.bufs.insert(token, buf);
        token
    }
    fn drain(&mut self, token: u32) -> Vec<u8> {
        self.bufs
            .remove(&token)
            .map(|buf| core::mem::take(&mut *buf.borrow_mut()))
            .unwrap_or_default()
    }
}

static mut HTTP_BODY_REGISTRY: HttpBodyRegistry = HttpBodyRegistry::new();

#[allow(static_mut_refs)]
fn http_body_registry() -> &'static mut HttpBodyRegistry {
    // SAFETY: wasm is single-threaded; every caller runs on the one
    // guest thread.  No concurrent access possible.
    unsafe { &mut HTTP_BODY_REGISTRY }
}

export!(Component);
