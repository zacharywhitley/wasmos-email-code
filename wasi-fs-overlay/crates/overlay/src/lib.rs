//! WASI Preview 2 filesystem overlay decorator.
//!
//! Union-mount semantics over a `base` + `overlay` pair of
//! [`overlay-fs:backing`] providers. Reads fall through from overlay
//! to base; writes always land in the overlay (with copy-up when the
//! path only exists in the base); deletions leave whiteout markers
//! in the overlay so the base entry stops leaking through the merged
//! view.
//!
//! This crate is a `wasm32-wasip2` component. Build with
//! `cargo component build --release`. Compose against a wasip2
//! consumer with `wac plug`.
//!
//! ## Status
//!
//! Essentials implemented: `stat`, `stat-at`, `open-at`, `read`,
//! `write`, `read-directory` (merged, whiteout-aware),
//! `create-directory-at`, `unlink-file-at` (with whiteout),
//! `remove-directory-at` (with recursive strip + opaque markers),
//! `sync`, `get-type`, `set-size` (with copy-up), `rename-at`
//! (same-root), `metadata-hash{,-at}`, `read-via-stream`,
//! `write-via-stream`, `append-via-stream` (real, non-buffered
//! streams backed by the paired backings). `link-at`, `symlink-at`,
//! `readlink-at`, and `set-times{,-at}` return `unsupported` — the
//! backing interface deliberately lacks the primitives each one
//! would need; see the per-method comments.

#[allow(warnings)]
mod bindings;
mod backing;
mod path;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use bindings::exports::wasi::filesystem::preopens as wp;
use bindings::exports::wasi::filesystem::types as wt;
use bindings::exports::wasi::io::error as we;
use bindings::exports::wasi::io::poll as wpoll;
use bindings::exports::wasi::io::streams as ws;
use bindings::overlay_fs::backing::types as bt;

/// The component's top-level `Guest` marker. Every exported interface
/// gets a `Guest` impl that binds its resource associated types to
/// our concrete implementations below.
pub struct Component;

// -----------------------------------------------------------------------------
// wasi:filesystem/preopens
// -----------------------------------------------------------------------------

impl wp::Guest for Component {
    /// Return the union view as a single preopen at path `/`.
    fn get_directories() -> Vec<(wt::Descriptor, String)> {
        let root = OverlayDescriptor::new_root();
        vec![(wt::Descriptor::new(root), "/".to_string())]
    }
}

// -----------------------------------------------------------------------------
// wasi:filesystem/types
// -----------------------------------------------------------------------------

impl wt::Guest for Component {
    type Descriptor = OverlayDescriptor;
    type DirectoryEntryStream = OverlayDirStream;

    fn filesystem_error_code(err: wt::ErrorBorrow<'_>) -> Option<wt::ErrorCode> {
        err.get::<OverlayError>().code
    }
}

/// A descriptor in the merged view. The path is normalized (no
/// leading `/`, no `.` or `..`) relative to the root preopen and
/// refers to a location in the union — resolution happens per
/// operation. Descriptors are just paths + a kind hint; there's no
/// per-descriptor mutable state.
pub struct OverlayDescriptor {
    /// Path relative to the merged root. Empty string is the root
    /// directory itself.
    path: String,
    /// Descriptor's expected kind. Fixed at open time so read /
    /// write / list-dir can early-reject cross-kind operations.
    kind: DescriptorKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DescriptorKind {
    Directory,
    File,
    /// Kind not yet known — `stat` will resolve. Applied by open
    /// paths where we haven't probed yet.
    #[allow(dead_code)]
    Unknown,
}

impl OverlayDescriptor {
    fn new_root() -> OverlayDescriptor {
        OverlayDescriptor {
            path: String::new(),
            kind: DescriptorKind::Directory,
        }
    }

    /// Resolve `sub` against this descriptor's path, returning the
    /// normalized union-view path.
    fn resolve(&self, sub: &str) -> Result<String, wt::ErrorCode> {
        let n = path::normalize(sub)?;
        if self.path.is_empty() {
            Ok(n)
        } else if n.is_empty() {
            Ok(self.path.clone())
        } else {
            Ok(path::join(&self.path, &n))
        }
    }
}

impl wt::GuestDescriptor for OverlayDescriptor {
    fn read_via_stream(&self, offset: wt::Filesize) -> Result<ws::InputStream, wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        Ok(ws::InputStream::new(OverlayInputStream::new(
            self.path.clone(),
            offset,
        )))
    }

    fn write_via_stream(&self, offset: wt::Filesize) -> Result<ws::OutputStream, wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        Ok(ws::OutputStream::new(OverlayOutputStream::new(
            self.path.clone(),
            offset,
        )))
    }

    fn append_via_stream(&self) -> Result<ws::OutputStream, wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        // Append semantics: cursor starts at the current end-of-file.
        // We stat through the merged view so appending to a base-only
        // file starts at its real length; copy-up happens lazily on
        // the first actual write.
        let start = match backing::resolve(&self.path).stat {
            Some(s) => s.size,
            None => 0,
        };
        Ok(ws::OutputStream::new(OverlayOutputStream::new(
            self.path.clone(),
            start,
        )))
    }

    fn advise(
        &self,
        _offset: wt::Filesize,
        _length: wt::Filesize,
        _advice: wt::Advice,
    ) -> Result<(), wt::ErrorCode> {
        // Advisory — safe to ignore.
        Ok(())
    }

    fn sync_data(&self) -> Result<(), wt::ErrorCode> {
        backing::sync_all().map_err(map_backing_err)
    }

    fn get_flags(&self) -> Result<wt::DescriptorFlags, wt::ErrorCode> {
        Ok(wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE)
    }

    fn get_type(&self) -> Result<wt::DescriptorType, wt::ErrorCode> {
        // Trust the kind captured at open time when we have it;
        // otherwise resolve.
        match self.kind {
            DescriptorKind::Directory => Ok(wt::DescriptorType::Directory),
            DescriptorKind::File => Ok(wt::DescriptorType::RegularFile),
            DescriptorKind::Unknown => {
                let r = backing::resolve(&self.path);
                Ok(kind_to_wt(r.stat.map(|s| s.kind)))
            }
        }
    }

    fn set_size(&self, size: wt::Filesize) -> Result<(), wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        backing::truncate_merged(&self.path, size).map_err(map_backing_err)
    }

    /// `set-times` is unsupported because the overlay's backing
    /// interface (`overlay-fs:backing/{base-store,overlay-store}`)
    /// deliberately exposes no set-times primitive — extending it is
    /// a wire change that also affects the sibling adapter shims,
    /// left for a follow-up.
    fn set_times(
        &self,
        _data_access_timestamp: wt::NewTimestamp,
        _data_modification_timestamp: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn read(
        &self,
        length: wt::Filesize,
        offset: wt::Filesize,
    ) -> Result<(Vec<u8>, bool), wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        let len = length.min(u32::MAX as u64) as u32;
        let data = backing::read_at(&self.path, offset, len).map_err(map_backing_err)?;
        let eof = (data.len() as u32) < len;
        Ok((data, eof))
    }

    fn write(&self, buffer: Vec<u8>, offset: wt::Filesize) -> Result<wt::Filesize, wt::ErrorCode> {
        if self.kind == DescriptorKind::Directory {
            return Err(wt::ErrorCode::IsDirectory);
        }
        // A single backing write may be short; loop until every
        // byte is committed. Overlay backings are usually not
        // partial, but the wire contract allows it.
        let mut written: u32 = 0;
        while (written as usize) < buffer.len() {
            let n = backing::write_at(
                &self.path,
                offset + written as u64,
                &buffer[written as usize..],
            )
            .map_err(map_backing_err)?;
            if n == 0 {
                break;
            }
            written += n;
        }
        Ok(written as u64)
    }

    fn read_directory(&self) -> Result<wt::DirectoryEntryStream, wt::ErrorCode> {
        if self.kind == DescriptorKind::File {
            return Err(wt::ErrorCode::NotDirectory);
        }
        let raw = backing::merged_list_dir(&self.path).map_err(map_backing_err)?;
        let entries: Vec<wt::DirectoryEntry> = raw
            .into_iter()
            .map(|e| wt::DirectoryEntry {
                type_: kind_to_wt(Some(e.kind)),
                name: e.name,
            })
            .collect();
        Ok(wt::DirectoryEntryStream::new(OverlayDirStream {
            entries: RefCell::new(entries),
        }))
    }

    fn sync(&self) -> Result<(), wt::ErrorCode> {
        backing::sync_all().map_err(map_backing_err)
    }

    fn create_directory_at(&self, path_arg: String) -> Result<(), wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        backing::create_dir_merged(&path).map_err(map_backing_err)
    }

    fn stat(&self) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let r = backing::resolve(&self.path);
        if r.whited_out || r.location == backing::Location::Missing {
            return Err(wt::ErrorCode::NoEntry);
        }
        Ok(stat_to_wt(&r.stat.expect("resolve invariant: some")))
    }

    fn stat_at(
        &self,
        _path_flags: wt::PathFlags,
        path_arg: String,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        let r = backing::resolve(&path);
        if r.whited_out || r.location == backing::Location::Missing {
            return Err(wt::ErrorCode::NoEntry);
        }
        Ok(stat_to_wt(&r.stat.expect("resolve invariant: some")))
    }

    /// See `set_times` — no backing primitive for setting times, so
    /// the path-based variant is unsupported for the same reason.
    fn set_times_at(
        &self,
        _path_flags: wt::PathFlags,
        _path: String,
        _data_access_timestamp: wt::NewTimestamp,
        _data_modification_timestamp: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    /// Hard links are unsupported: the backing interface exposes no
    /// `link` primitive and the overlay can't fake one without an
    /// inode-level notion of identity, which the merged view lacks.
    fn link_at(
        &self,
        _old_path_flags: wt::PathFlags,
        _old_path: String,
        _new_descriptor: wt::DescriptorBorrow<'_>,
        _new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn open_at(
        &self,
        _path_flags: wt::PathFlags,
        path_arg: String,
        open_flags: wt::OpenFlags,
        _flags: wt::DescriptorFlags,
    ) -> Result<wt::Descriptor, wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        let r = backing::resolve(&path);

        // Handle create / exclusive combinations up front.
        let exists = !r.whited_out && r.location != backing::Location::Missing;
        if exists && open_flags.contains(wt::OpenFlags::EXCLUSIVE) {
            return Err(wt::ErrorCode::Exist);
        }
        if !exists && !open_flags.contains(wt::OpenFlags::CREATE) {
            return Err(wt::ErrorCode::NoEntry);
        }

        // If we're creating, decide file vs directory.
        if !exists {
            if open_flags.contains(wt::OpenFlags::DIRECTORY) {
                backing::create_dir_merged(&path).map_err(map_backing_err)?;
            } else {
                // Zero-byte create by writing an empty buffer —
                // this also lifts any whiteout that was here.
                backing::write_at(&path, 0, &[]).map_err(map_backing_err)?;
            }
        } else if open_flags.contains(wt::OpenFlags::TRUNCATE) {
            // Truncate = copy-up + set-size(0). We don't have
            // set-size on the backing yet; instead, unlink +
            // rewrite empty. Loses the file's metadata but is
            // correct for the "erase and start over" case that
            // TRUNCATE names.
            let _ = backing::unlink_merged(&path);
            backing::write_at(&path, 0, &[]).map_err(map_backing_err)?;
        }

        // Fresh probe to lock in the kind.
        let final_kind = match backing::resolve(&path).stat {
            Some(s) => match s.kind {
                bt::EntryKind::Directory => DescriptorKind::Directory,
                bt::EntryKind::RegularFile => DescriptorKind::File,
                _ => DescriptorKind::Unknown,
            },
            None => return Err(wt::ErrorCode::NoEntry),
        };
        // DIRECTORY was requested but we opened a file — reject.
        if open_flags.contains(wt::OpenFlags::DIRECTORY) && final_kind != DescriptorKind::Directory
        {
            return Err(wt::ErrorCode::NotDirectory);
        }
        Ok(wt::Descriptor::new(OverlayDescriptor {
            path,
            kind: final_kind,
        }))
    }

    /// Reading a symlink target requires a backing primitive for
    /// symlinks (`read-link`) that we haven't wired. `EntryKind` has
    /// a `SymbolicLink` variant but neither `base-store` nor
    /// `overlay-store` can produce or consume the target string.
    fn readlink_at(&self, _path: String) -> Result<String, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn remove_directory_at(&self, path_arg: String) -> Result<(), wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        backing::remove_dir_merged(&path).map_err(map_backing_err)
    }

    fn rename_at(
        &self,
        old_path: String,
        new_descriptor: wt::DescriptorBorrow<'_>,
        new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        // Both endpoints live in the same merged view — resolve each
        // to an absolute-in-root path and hand off. Cross-mount
        // renames (a hypothetical multi-overlay world) would need a
        // handshake to prove the two descriptors share a root; we
        // haven't shipped a mount abstraction, so every descriptor
        // is by construction in the same view. TODO: revisit when /
        // if multiple mounted overlays land.
        let src = self.resolve(&old_path)?;
        let new_desc = new_descriptor.get::<OverlayDescriptor>();
        let dest = new_desc.resolve(&new_path)?;
        backing::rename_merged(&src, &dest).map_err(map_backing_err)
    }

    /// Symlinks are unsupported: creating one needs a backing
    /// primitive (`symlink`) that neither store exposes. The
    /// `EntryKind::SymbolicLink` variant is passive — we surface it
    /// in stat results when a backing produces it but can't write
    /// one back through the interface.
    fn symlink_at(&self, _old_path: String, _new_path: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn unlink_file_at(&self, path_arg: String) -> Result<(), wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        backing::unlink_merged(&path).map_err(map_backing_err)
    }

    fn is_same_object(&self, other: wt::DescriptorBorrow<'_>) -> bool {
        self.path == other.get::<OverlayDescriptor>().path
    }

    fn metadata_hash(&self) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let r = backing::resolve(&self.path);
        if r.whited_out || r.location == backing::Location::Missing {
            return Err(wt::ErrorCode::NoEntry);
        }
        Ok(metadata_hash_of(&self.path, r.stat.as_ref().expect("resolve invariant")))
    }

    fn metadata_hash_at(
        &self,
        _path_flags: wt::PathFlags,
        path_arg: String,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let path = self.resolve(&path_arg)?;
        let r = backing::resolve(&path);
        if r.whited_out || r.location == backing::Location::Missing {
            return Err(wt::ErrorCode::NoEntry);
        }
        Ok(metadata_hash_of(&path, r.stat.as_ref().expect("resolve invariant")))
    }
}

/// Hash of the merged-view identity of an entry: normalized path,
/// kind, size, and mtime. Blake3 (pure-Rust build) is deterministic
/// across runs so two `stat`s of the same entry yield the same
/// value, and modifying either the bytes (which changes `size`) or
/// the file (which the backing surfaces as a new `mtime_ns`) shifts
/// the hash. wasi:filesystem asks for 128 bits — we truncate blake3's
/// 256-bit output.
fn metadata_hash_of(path: &str, stat: &bt::EntryStat) -> wt::MetadataHashValue {
    let kind_tag: u8 = match stat.kind {
        bt::EntryKind::RegularFile => 1,
        bt::EntryKind::Directory => 2,
        bt::EntryKind::SymbolicLink => 3,
        bt::EntryKind::Unknown => 0,
    };
    let mut hasher = blake3::Hasher::new();
    // Length-prefix the path so `"a" + "bc"` and `"ab" + "c"` don't
    // collide on the concatenated input.
    hasher.update(&(path.len() as u64).to_le_bytes());
    hasher.update(path.as_bytes());
    hasher.update(&[kind_tag]);
    hasher.update(&stat.size.to_le_bytes());
    hasher.update(&stat.mtime_ns.to_le_bytes());
    let digest = hasher.finalize();
    let bytes = digest.as_bytes();
    let lower = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let upper = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    wt::MetadataHashValue { lower, upper }
}

/// A snapshot of a directory's merged entries, drained one entry
/// per `read-directory-entry` call.
pub struct OverlayDirStream {
    entries: RefCell<Vec<wt::DirectoryEntry>>,
}

impl wt::GuestDirectoryEntryStream for OverlayDirStream {
    fn read_directory_entry(&self) -> Result<Option<wt::DirectoryEntry>, wt::ErrorCode> {
        let mut e = self.entries.borrow_mut();
        Ok(if e.is_empty() { None } else { Some(e.remove(0)) })
    }
}

// -----------------------------------------------------------------------------
// wasi:io/{error, poll, streams} — stubbed. Descriptor stream methods
// currently return Unsupported so we never actually construct streams.
// -----------------------------------------------------------------------------

impl we::Guest for Component {
    type Error = OverlayError;
}

pub struct OverlayError {
    message: String,
    code: Option<wt::ErrorCode>,
}

impl OverlayError {
    /// Wrap a backing error for surfacing through `wasi:io`. The
    /// backing's narrow taxonomy is mapped onto the wider WASI
    /// `error-code` so `filesystem-error-code` downcasts recover a
    /// meaningful code from a stream failure.
    fn from_backing(e: bt::Error) -> OverlayError {
        let message = format!("backing error: {e:?}");
        OverlayError {
            message,
            code: Some(map_backing_err(e)),
        }
    }
}

impl we::GuestError for OverlayError {
    fn to_debug_string(&self) -> String {
        self.message.clone()
    }
}

impl wpoll::Guest for Component {
    type Pollable = OverlayPollable;

    fn poll(in_: Vec<wpoll::PollableBorrow<'_>>) -> Vec<u32> {
        (0..in_.len() as u32).collect()
    }
}

pub struct OverlayPollable;

impl wpoll::GuestPollable for OverlayPollable {
    fn ready(&self) -> bool {
        true
    }
    fn block(&self) {}
}

impl ws::Guest for Component {
    type InputStream = OverlayInputStream;
    type OutputStream = OverlayOutputStream;
}

/// Non-buffered input stream backed by the merged view. Every `read`
/// dispatches to `backing::read_at` at the current cursor. The
/// underlying path is captured at construction — the descriptor that
/// spawned this stream can be dropped or reopened without affecting
/// the read cursor. Cursor state is per-stream, so two concurrent
/// `read-via-stream` calls on the same descriptor get independent
/// cursors.
pub struct OverlayInputStream {
    path: String,
    cursor: Cell<u64>,
    /// Latched last error. Stashed here so `filesystem-error-code`
    /// can recover the WASI error code from the `wasi:io` error
    /// resource surfaced through `stream-error::last-operation-failed`.
    error_slot: RefCell<Option<Rc<OverlayError>>>,
}

impl OverlayInputStream {
    pub fn new(path: String, offset: u64) -> Self {
        OverlayInputStream {
            path,
            cursor: Cell::new(offset),
            error_slot: RefCell::new(None),
        }
    }

    /// Common read path used by `read`, `blocking_read`, and `skip`.
    fn do_read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let count = len.min(u32::MAX as u64) as u32;
        let offset = self.cursor.get();
        match backing::read_at(&self.path, offset, count) {
            Ok(data) => {
                if data.is_empty() {
                    // EOF — wasi:io spec: a closed stream reports
                    // `closed`. Our sink is one-shot: once empty we
                    // stay empty.
                    return Err(ws::StreamError::Closed);
                }
                self.cursor.set(offset + data.len() as u64);
                Ok(data)
            }
            Err(e) => Err(stash_and_wrap(&self.error_slot, e)),
        }
    }
}

impl ws::GuestInputStream for OverlayInputStream {
    fn read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        self.do_read(len)
    }
    fn blocking_read(&self, len: u64) -> Result<Vec<u8>, ws::StreamError> {
        // Backing reads run to completion; no true blocking path.
        self.do_read(len)
    }
    fn skip(&self, len: u64) -> Result<u64, ws::StreamError> {
        Ok(self.do_read(len)?.len() as u64)
    }
    fn blocking_skip(&self, len: u64) -> Result<u64, ws::StreamError> {
        Ok(self.do_read(len)?.len() as u64)
    }
    fn subscribe(&self) -> wpoll::Pollable {
        wpoll::Pollable::new(OverlayPollable)
    }
}

/// Non-buffered output stream backed by the merged view. Every
/// `write` dispatches to `backing::write_at` (which handles copy-up)
/// at the current cursor, and the cursor advances by exactly the
/// bytes committed. `flush` is a no-op because there's no in-guest
/// buffer — durability is a separate concern reached through the
/// descriptor's `sync` / `sync-data`.
pub struct OverlayOutputStream {
    path: String,
    cursor: Cell<u64>,
    /// See `OverlayInputStream::error_slot`.
    error_slot: RefCell<Option<Rc<OverlayError>>>,
}

impl OverlayOutputStream {
    pub fn new(path: String, offset: u64) -> Self {
        OverlayOutputStream {
            path,
            cursor: Cell::new(offset),
            error_slot: RefCell::new(None),
        }
    }

    fn do_write(&self, contents: &[u8]) -> Result<(), ws::StreamError> {
        if contents.is_empty() {
            return Ok(());
        }
        let mut written: usize = 0;
        while written < contents.len() {
            let offset = self.cursor.get() + written as u64;
            let n = backing::write_at(&self.path, offset, &contents[written..])
                .map_err(|e| stash_and_wrap(&self.error_slot, e))?;
            if n == 0 {
                // Backing accepted zero bytes with no error. Treat as
                // stream closed rather than spin.
                return Err(ws::StreamError::Closed);
            }
            written += n as usize;
        }
        self.cursor.set(self.cursor.get() + written as u64);
        Ok(())
    }
}

/// Non-buffered write permit. Bytes are sent straight to the backing,
/// so we accept any reasonable size. 1 MiB matches zerofs-wasm.
const WRITE_PERMIT: u64 = 1024 * 1024;

impl ws::GuestOutputStream for OverlayOutputStream {
    fn check_write(&self) -> Result<u64, ws::StreamError> {
        Ok(WRITE_PERMIT)
    }
    fn write(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        self.do_write(&contents)
    }
    fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), ws::StreamError> {
        // "flush" here is a no-op — we don't buffer. Durability is
        // the descriptor `sync` / `sync-data` job, not this method's.
        self.do_write(&contents)
    }
    fn flush(&self) -> Result<(), ws::StreamError> {
        Ok(())
    }
    fn blocking_flush(&self) -> Result<(), ws::StreamError> {
        Ok(())
    }
    fn subscribe(&self) -> wpoll::Pollable {
        wpoll::Pollable::new(OverlayPollable)
    }
    fn write_zeroes(&self, len: u64) -> Result<(), ws::StreamError> {
        self.do_write(&vec![0u8; len.min(WRITE_PERMIT) as usize])
    }
    fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), ws::StreamError> {
        self.do_write(&vec![0u8; len.min(WRITE_PERMIT) as usize])
    }
    fn splice(&self, _src: ws::InputStreamBorrow<'_>, _len: u64) -> Result<u64, ws::StreamError> {
        // TODO: implement by downcasting `src` to `OverlayInputStream`
        // and pipelining `do_read` → `do_write`. Requires plumbing
        // that isn't needed by anything driving this component today.
        Err(ws::StreamError::Closed)
    }
    fn blocking_splice(
        &self,
        _src: ws::InputStreamBorrow<'_>,
        _len: u64,
    ) -> Result<u64, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }
}

/// Stash a backing error into the stream's error slot and return the
/// matching `stream-error::last-operation-failed`. The `Error`
/// resource we hand back carries the code so a caller can downcast
/// it via `filesystem-error-code` later.
fn stash_and_wrap(
    slot: &RefCell<Option<Rc<OverlayError>>>,
    e: bt::Error,
) -> ws::StreamError {
    let err = Rc::new(OverlayError::from_backing(e));
    *slot.borrow_mut() = Some(err.clone());
    // The exported `Error` resource takes ownership of an
    // `OverlayError` value. We hand it a fresh clone of the fields
    // (Rc is cheap; the message clones once) so the resource is a
    // standalone owner independent of our slot.
    let owned = OverlayError {
        message: err.message.clone(),
        code: err.code,
    };
    ws::StreamError::LastOperationFailed(we::Error::new(owned))
}

// -----------------------------------------------------------------------------
// backing ↔ wasi type conversions
// -----------------------------------------------------------------------------

fn kind_to_wt(k: Option<bt::EntryKind>) -> wt::DescriptorType {
    match k {
        Some(bt::EntryKind::RegularFile) => wt::DescriptorType::RegularFile,
        Some(bt::EntryKind::Directory) => wt::DescriptorType::Directory,
        Some(bt::EntryKind::SymbolicLink) => wt::DescriptorType::SymbolicLink,
        Some(bt::EntryKind::Unknown) | None => wt::DescriptorType::Unknown,
    }
}

fn stat_to_wt(s: &bt::EntryStat) -> wt::DescriptorStat {
    // Absent-metadata timestamps come out as `None` — WASI's
    // `option<datetime>` distinguishes "not tracked" from "zero".
    let mtime = if s.mtime_ns == 0 {
        None
    } else {
        Some(wt::Datetime {
            seconds: s.mtime_ns / 1_000_000_000,
            nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
        })
    };
    wt::DescriptorStat {
        type_: kind_to_wt(Some(s.kind)),
        // Backing doesn't track hard-link count today.
        link_count: 1,
        size: s.size,
        data_access_timestamp: mtime,
        data_modification_timestamp: mtime,
        status_change_timestamp: mtime,
    }
}

fn map_backing_err(e: bt::Error) -> wt::ErrorCode {
    match e {
        bt::Error::NotFound => wt::ErrorCode::NoEntry,
        bt::Error::AccessDenied => wt::ErrorCode::Access,
        bt::Error::IsADirectory => wt::ErrorCode::IsDirectory,
        bt::Error::NotADirectory => wt::ErrorCode::NotDirectory,
        bt::Error::AlreadyExists => wt::ErrorCode::Exist,
        bt::Error::Other(_) => wt::ErrorCode::Io,
    }
}

bindings::export!(Component with_types_in bindings);
