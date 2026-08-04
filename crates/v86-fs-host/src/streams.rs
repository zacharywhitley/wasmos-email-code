//! Custom `wasi:io` `output-stream` backed by native ZeroFS, plus a re-use of
//! wasmtime-wasi's `MemoryInputPipe` for reads.
//!
//! The whole point: these are wasmtime-wasi's OWN stream resource types
//! (`DynInputStream` / `DynOutputStream` = `Box<dyn InputStream/OutputStream>`),
//! so the `input-stream`/`output-stream` handed back by `read-via-stream` /
//! `write-via-stream` share resource identity with the ones `wasi:http` uses.
//! That identity is exactly what pure `wac` composition cannot provide for an
//! fs+http guest, and what makes this host work.
//!
//! Reads: the descriptor's async `read-via-stream` reads all bytes from ZeroFS
//! at `offset` up front and wraps them in a `MemoryInputPipe`. std::fs then
//! drains the pipe. Writes: this custom `output-stream` persists each `write`
//! straight to ZeroFS at a moving cursor (the sync trait method blocks on the
//! ZeroFS worker via `ZfsHandle`), so there is nothing to lose on flush.

use std::path::PathBuf;

use bytes::Bytes;
use wasmtime_wasi::async_trait;
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError, StreamResult};
use zerofs::fs::inode::InodeId;
use zerofs::fs::permissions::Credentials;
use zerofs::fs::types::{AuthContext, SetAttributes};

use zerofs_host::ZfsHandle;

fn auth() -> AuthContext {
    AuthContext {
        uid: 0,
        gid: 0,
        gids: vec![0],
    }
}

fn creds() -> Credentials {
    Credentials {
        uid: 0,
        gid: 0,
        groups: [0u32; 16],
        groups_count: 1,
    }
}

/// A generous single-write permit; std flushes in <=4096 chunks and ZeroFS
/// handles arbitrary sizes, so we never throttle.
const WRITE_PERMIT: usize = 1024 * 1024;

/// An `output-stream` that writes each chunk straight to ZeroFS at a moving
/// cursor. In append mode the cursor is refreshed to end-of-file before each
/// write so concurrent appends don't clobber.
pub struct ZfsOutputStream {
    handle: ZfsHandle,
    inode: InodeId,
    offset: u64,
    append: bool,
}

impl ZfsOutputStream {
    pub fn new(handle: ZfsHandle, inode: InodeId, offset: u64, append: bool) -> Self {
        ZfsOutputStream {
            handle,
            inode,
            offset,
            append,
        }
    }
}

#[async_trait]
impl Pollable for ZfsOutputStream {
    // Writes run to completion synchronously on the worker, so the stream is
    // always ready to accept more.
    async fn ready(&mut self) {}
}

#[async_trait]
impl OutputStream for ZfsOutputStream {
    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(WRITE_PERMIT)
    }

    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let inode = self.inode;
        let append = self.append;
        let start = self.offset;
        let len = bytes.len() as u64;
        let handle = self.handle.clone();
        let new_size = handle.block(move |fs| async move {
            let at = if append {
                // Refresh to current end-of-file (a no-op setattr returns attrs).
                fs.setattr(&creds(), inode, &SetAttributes::default())
                    .await
                    .map(|a| a.size)
                    .map_err(|e| format!("{e:?}"))?
            } else {
                start
            };
            fs.write(&auth(), inode, at, &bytes)
                .await
                .map(|a| a.size)
                .map_err(|e| format!("{e:?}"))
        });
        match new_size {
            Ok(size) => {
                self.offset = if append { size } else { start + len };
                Ok(())
            }
            Err(msg) => Err(StreamError::LastOperationFailed(wasmtime::format_err!(
                "zerofs write: {msg}"
            ))),
        }
    }

    fn flush(&mut self) -> StreamResult<()> {
        // Each write already persisted into ZeroFS's memtable; durability to the
        // object store is the descriptor's `sync` (fsync), not this flush.
        Ok(())
    }
}

/// An `output-stream` that writes each chunk straight to a real host file at a
/// moving cursor via positioned writes (`write_at`), so a Host-backed
/// `write-via-stream` never touches ZeroFS. In append mode the cursor is
/// refreshed to end-of-file before each write.
pub struct HostOutputStream {
    path: PathBuf,
    offset: u64,
    append: bool,
}

impl HostOutputStream {
    pub fn new(path: PathBuf, offset: u64, append: bool) -> Self {
        HostOutputStream {
            path,
            offset,
            append,
        }
    }
}

#[async_trait]
impl Pollable for HostOutputStream {
    async fn ready(&mut self) {}
}

#[async_trait]
impl OutputStream for HostOutputStream {
    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(WRITE_PERMIT)
    }

    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        use std::os::unix::fs::FileExt;
        if bytes.is_empty() {
            return Ok(());
        }
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(|e| {
                StreamError::LastOperationFailed(wasmtime::format_err!("host open: {e}"))
            })?;
        let at = if self.append {
            f.metadata()
                .map(|m| m.len())
                .map_err(|e| StreamError::LastOperationFailed(wasmtime::format_err!("stat: {e}")))?
        } else {
            self.offset
        };
        let n = bytes.len() as u64;
        f.write_all_at(&bytes, at).map_err(|e| {
            StreamError::LastOperationFailed(wasmtime::format_err!("host write: {e}"))
        })?;
        self.offset = at + n;
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }
}
