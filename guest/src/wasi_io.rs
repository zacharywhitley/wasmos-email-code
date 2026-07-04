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

/// A pollable for a file-backed stream. File I/O against ZeroFS is always
/// promptly ready here (each op runs to completion on the held runtime), so the
/// pollable is unconditionally ready.
pub struct ZfsPollable;

/// An `input-stream` reading a ZeroFS file from a moving cursor.
pub struct ZfsInputStream {
    inode: InodeId,
    /// Next byte offset to read from.
    offset: Cell<u64>,
    /// Set once the underlying file signalled EOF.
    eof: Cell<bool>,
}

impl ZfsInputStream {
    pub fn new(inode: InodeId, offset: u64) -> Self {
        ZfsInputStream {
            inode,
            offset: Cell::new(offset),
            eof: Cell::new(false),
        }
    }

    /// Read up to `len` bytes at the cursor, advancing it. Returns `Err(closed)`
    /// once EOF has been reached and all data consumed, matching the wasi:io
    /// contract that a closed stream reports `closed`.
    fn do_read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        if self.eof.get() {
            return Err(ws::StreamError::Closed);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let inode = self.inode;
        let offset = self.offset.get();
        let count = len.min(u32::MAX as u64) as u32;
        let (data, eof) = fs_api::run(move |fs| async move {
            fs.read_file(&fs_api::auth(), inode, offset, count).await
        })
        .map_err(stream_err)?;
        self.offset.set(offset + data.len() as u64);
        if eof {
            self.eof.set(true);
        }
        Ok(data.to_vec())
    }
}

/// An `output-stream` writing a ZeroFS file at a moving cursor.
pub struct ZfsOutputStream {
    inode: InodeId,
    /// Next byte offset to write to.
    offset: Cell<u64>,
    /// Append mode: each write is placed at the current end of file, so the
    /// cursor is refreshed from the file size before writing.
    append: bool,
}

impl ZfsOutputStream {
    pub fn new(inode: InodeId, offset: u64, append: bool) -> Self {
        ZfsOutputStream {
            inode,
            offset: Cell::new(offset),
            append,
        }
    }

    fn do_write(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        if contents.is_empty() {
            return Ok(());
        }
        let inode = self.inode;
        let append = self.append;
        let start = self.offset.get();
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
        self.offset
            .set(if append { attr.size } else { start + len });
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
        true
    }
    fn block(&self) {
        // Already ready; nothing to wait for.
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
        wpoll::Pollable::new(ZfsPollable)
    }
}

impl ws::GuestOutputStream for ZfsOutputStream {
    fn check_write(&self) -> Result<u64, ws::StreamError> {
        Ok(WRITE_PERMIT)
    }

    fn write(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        self.do_write(contents)
    }

    fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        self.do_write(contents)
    }

    fn flush(&self) -> Result<(), ws::StreamError> {
        // ZeroFS commits on write; nothing buffered here.
        Ok(())
    }

    fn blocking_flush(&self) -> Result<(), ws::StreamError> {
        Ok(())
    }

    fn subscribe(&self) -> wpoll::Pollable {
        wpoll::Pollable::new(ZfsPollable)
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
