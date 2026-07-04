//! `wasi:io` exports (`streams`, `poll`, `error`) backed by ZeroFS.
//!
//! The `wasi:filesystem` `*-via-stream` descriptor methods must *return*
//! `input-stream` / `output-stream` resources that the host consumer can drive.
//! A component can only return resources it OWNS, so this component EXPORTS
//! `wasi:io/streams` (plus `error` and `poll`) and implements the resources
//! itself, backed by ZeroFS pread/pwrite.
//!
//! The streams are non-buffered: an `input-stream` reads directly from the file
//! at its cursor on each `read`, and an `output-stream` writes directly at its
//! cursor on each `write`. There is no in-guest buffer, so the wasi:io `flush`
//! (which only means "drain buffered writes to the sink") is a correct no-op.
//! Durability to the object store is a separate concern reached via the
//! descriptor's `sync`/`sync-data` (POSIX fsync), not the stream flush.

use std::cell::Cell;

use bytes::Bytes;
use zerofs::fs::errors::FsError;
use zerofs::fs::inode::InodeId;

use crate::bindings::exports::wasi::io::error as we;
use crate::bindings::exports::wasi::io::poll as wpoll;
use crate::bindings::exports::wasi::io::streams as ws;
use crate::fs_api;
use crate::Component;

// Imported (host) wasi:io types, forwarded to when virtualizing stdio.
use crate::bindings::wasi::io::poll as hpoll;
use crate::bindings::wasi::io::streams as hs;

/// Translate an imported (host) stream error into our exported one. The host's
/// `Error` resource can't be moved into our exported `Error` type, so
/// `last-operation-failed` is surfaced as a fresh `ZfsError` carrying a generic
/// IO code; `closed` maps straight through.
fn host_stream_err(e: hs::StreamError) -> ws::StreamError {
    match e {
        hs::StreamError::Closed => ws::StreamError::Closed,
        hs::StreamError::LastOperationFailed(_) => {
            ws::StreamError::LastOperationFailed(we::Error::new(ZfsError::new(FsError::IoError)))
        }
    }
}

/// An error resource surfaced through `wasi:io/streams`. Carries a human string
/// and the originating ZeroFS error so `wasi:filesystem.filesystem-error-code`
/// can downcast it back to a filesystem `error-code`.
pub struct ZfsError {
    message: String,
    code: FsError,
}

impl ZfsError {
    pub fn new(e: FsError) -> Self {
        ZfsError {
            message: format!("{e:?}"),
            code: e,
        }
    }
    pub fn code(&self) -> FsError {
        self.code
    }
}

/// A pollable exported by this component. File-backed I/O against ZeroFS always
/// runs to completion, so a `File` pollable is unconditionally ready. When we
/// virtualize host stdio, `Host` wraps the host's pollable and forwards to it so
/// stdin readiness stays accurate.
pub enum ZfsPollable {
    /// A ZeroFS file-backed pollable: always ready.
    File,
    /// Wraps a host-imported pollable (e.g. from host stdio).
    Host(hpoll::Pollable),
}

/// A ZeroFS file-backed input source with a moving cursor.
pub struct FileReader {
    inode: InodeId,
    /// Next byte offset to read from.
    offset: Cell<u64>,
    /// Set once the underlying file signalled EOF.
    eof: Cell<bool>,
}

/// An exported `input-stream`. `File` reads a ZeroFS file; `Host` forwards to a
/// host-imported input-stream (used to virtualize stdin), so a std consumer's
/// stdin and its file reads share one exported resource type.
pub enum ZfsInputStream {
    File(FileReader),
    Host(hs::InputStream),
}

impl ZfsInputStream {
    pub fn new(inode: InodeId, offset: u64) -> Self {
        ZfsInputStream::File(FileReader {
            inode,
            offset: Cell::new(offset),
            eof: Cell::new(false),
        })
    }

    /// Wrap a host input-stream (for stdin virtualization).
    pub fn from_host(stream: hs::InputStream) -> Self {
        ZfsInputStream::Host(stream)
    }

    /// Read up to `len` bytes at the cursor, advancing it. Returns `Err(closed)`
    /// once EOF has been reached and all data consumed, matching the wasi:io
    /// contract that a closed stream reports `closed`.
    fn do_read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        let f = match self {
            ZfsInputStream::File(f) => f,
            ZfsInputStream::Host(s) => return s.read(len).map_err(host_stream_err),
        };
        if f.eof.get() {
            return Err(ws::StreamError::Closed);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let inode = f.inode;
        let offset = f.offset.get();
        let count = len.min(u32::MAX as u64) as u32;
        let (data, eof) = fs_api::run(move |fs| async move {
            fs.read_file(&fs_api::auth(), inode, offset, count).await
        })
        .map_err(stream_err)?;
        f.offset.set(offset + data.len() as u64);
        if eof {
            f.eof.set(true);
        }
        Ok(data.to_vec())
    }
}

/// A ZeroFS file-backed output sink with a moving cursor.
pub struct FileWriter {
    inode: InodeId,
    /// Next byte offset to write to.
    offset: Cell<u64>,
    /// Append mode: each write is placed at the current end of file, so the
    /// cursor is refreshed from the file size before writing.
    append: bool,
}

/// An exported `output-stream`. `File` writes a ZeroFS file; `Host` forwards to
/// a host-imported output-stream (used to virtualize stdout/stderr).
pub enum ZfsOutputStream {
    File(FileWriter),
    Host(hs::OutputStream),
}

impl ZfsOutputStream {
    pub fn new(inode: InodeId, offset: u64, append: bool) -> Self {
        ZfsOutputStream::File(FileWriter {
            inode,
            offset: Cell::new(offset),
            append,
        })
    }

    /// Wrap a host output-stream (for stdout/stderr virtualization).
    pub fn from_host(stream: hs::OutputStream) -> Self {
        ZfsOutputStream::Host(stream)
    }

    fn do_write(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        let f = match self {
            ZfsOutputStream::File(f) => f,
            ZfsOutputStream::Host(s) => {
                return s
                    .blocking_write_and_flush(&contents)
                    .map_err(host_stream_err)
            }
        };
        if contents.is_empty() {
            return Ok(());
        }
        let inode = f.inode;
        let append = f.append;
        let start = f.offset.get();
        let len = contents.len() as u64;
        let attr = fs_api::run(move |fs| async move {
            let at = if append {
                // Refresh to current end-of-file so concurrent appends don't clobber.
                fs.setattr(&fs_api::creds(), inode, &Default::default())
                    .await?
                    .size
            } else {
                start
            };
            fs.write(&fs_api::auth(), inode, at, &Bytes::from(contents))
                .await
        })
        .map_err(stream_err)?;
        // Advance the cursor: in append mode the new end is the file size.
        f.offset.set(if append { attr.size } else { start + len });
        Ok(())
    }
}

/// Wrap a ZeroFS error as a wasi:io `stream-error::last-operation-failed`,
/// preserving the code via a `ZfsError` resource for later downcasting.
fn stream_err(e: FsError) -> ws::StreamError {
    ws::StreamError::LastOperationFailed(we::Error::new(ZfsError::new(e)))
}

// A generous single-write permit; std flushes in <=4096 chunks and the ZeroFS
// write path handles arbitrary sizes, so we never need to throttle.
const WRITE_PERMIT: u64 = 1024 * 1024;

impl we::Guest for Component {
    type Error = ZfsError;
}

impl we::GuestError for ZfsError {
    fn to_debug_string(&self) -> String {
        self.message.clone()
    }
}

impl wpoll::Guest for Component {
    type Pollable = ZfsPollable;

    fn poll(_in_: Vec<wpoll::PollableBorrow<'_>>) -> Vec<u32> {
        // Every file-backed pollable is ready immediately, so all indices are ready.
        (0..(_in_.len() as u32)).collect()
    }
}

impl wpoll::GuestPollable for ZfsPollable {
    fn ready(&self) -> bool {
        match self {
            ZfsPollable::File => true,
            ZfsPollable::Host(p) => p.ready(),
        }
    }
    fn block(&self) {
        match self {
            ZfsPollable::File => {} // Already ready; nothing to wait for.
            ZfsPollable::Host(p) => p.block(),
        }
    }
}

impl ws::Guest for Component {
    type InputStream = ZfsInputStream;
    type OutputStream = ZfsOutputStream;
}

impl ws::GuestInputStream for ZfsInputStream {
    fn read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        self.do_read(len)
    }

    fn blocking_read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        // Reads run to completion synchronously, so this is identical to `read`.
        self.do_read(len)
    }

    fn skip(&self, len: u64) -> Result<u64, ws::StreamError> {
        Ok(self.do_read(len)?.len() as u64)
    }

    fn blocking_skip(&self, len: u64) -> Result<u64, ws::StreamError> {
        Ok(self.do_read(len)?.len() as u64)
    }

    fn subscribe(&self) -> wpoll::Pollable {
        match self {
            ZfsInputStream::File(_) => wpoll::Pollable::new(ZfsPollable::File),
            ZfsInputStream::Host(s) => wpoll::Pollable::new(ZfsPollable::Host(s.subscribe())),
        }
    }
}

impl ws::GuestOutputStream for ZfsOutputStream {
    fn check_write(&self) -> Result<u64, ws::StreamError> {
        match self {
            ZfsOutputStream::File(_) => Ok(WRITE_PERMIT),
            ZfsOutputStream::Host(s) => s.check_write().map_err(host_stream_err),
        }
    }

    fn write(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        self.do_write(contents)
    }

    fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        self.do_write(contents)
    }

    fn flush(&self) -> Result<(), ws::StreamError> {
        match self {
            // ZeroFS commits on write; nothing buffered here.
            ZfsOutputStream::File(_) => Ok(()),
            ZfsOutputStream::Host(s) => s.flush().map_err(host_stream_err),
        }
    }

    fn blocking_flush(&self) -> Result<(), ws::StreamError> {
        match self {
            ZfsOutputStream::File(_) => Ok(()),
            ZfsOutputStream::Host(s) => s.blocking_flush().map_err(host_stream_err),
        }
    }

    fn subscribe(&self) -> wpoll::Pollable {
        match self {
            ZfsOutputStream::File(_) => wpoll::Pollable::new(ZfsPollable::File),
            ZfsOutputStream::Host(s) => wpoll::Pollable::new(ZfsPollable::Host(s.subscribe())),
        }
    }

    fn write_zeroes(&self, len: u64) -> Result<(), ws::StreamError> {
        self.do_write(vec![0u8; len.min(WRITE_PERMIT) as usize])
    }

    fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), ws::StreamError> {
        self.do_write(vec![0u8; len.min(WRITE_PERMIT) as usize])
    }

    fn splice(&self, src: ws::InputStreamBorrow<'_>, len: u64) -> Result<u64, ws::StreamError> {
        let data = src.get::<ZfsInputStream>().do_read(len)?;
        let n = data.len() as u64;
        self.do_write(data)?;
        Ok(n)
    }

    fn blocking_splice(
        &self,
        src: ws::InputStreamBorrow<'_>,
        len: u64,
    ) -> Result<u64, ws::StreamError> {
        self.splice(src, len)
    }
}
