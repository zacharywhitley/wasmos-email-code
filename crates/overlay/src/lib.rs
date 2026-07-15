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
//! Skeleton. Every exported method exists and satisfies the bindgen
//! contract, but non-trivial paths return `error-code::unsupported`.
//! Follow-up commits fill in whiteouts, copy-up, and the merged
//! readdir.

#[allow(warnings)]
mod bindings;

use std::cell::RefCell;

use bindings::exports::wasi::filesystem::preopens as wp;
use bindings::exports::wasi::filesystem::types as wt;
use bindings::exports::wasi::io::error as we;
use bindings::exports::wasi::io::poll as wpoll;
use bindings::exports::wasi::io::streams as ws;

/// The component's top-level `Guest` marker. Every exported interface
/// gets a `Guest` impl that binds its resource associated types to
/// our concrete implementations below.
pub struct Component;

// -----------------------------------------------------------------------------
// wasi:filesystem/preopens
// -----------------------------------------------------------------------------

impl wp::Guest for Component {
    /// Return the union view as a single preopen at path `/`. The
    /// consumer sees one directory descriptor; every operation
    /// through it consults both backings and resolves per union-
    /// mount rules.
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

    /// Downcast a `wasi:io` error to a filesystem `error-code` when
    /// it originated in this component. Streams we return carry an
    /// `OverlayError` payload; anything else returns `None` and the
    /// consumer treats it as opaque.
    fn filesystem_error_code(err: wt::ErrorBorrow<'_>) -> Option<wt::ErrorCode> {
        err.get::<OverlayError>().code
    }
}

/// A descriptor in the merged view. The path is normalized (no
/// leading `/`, no `.` or `..`) and refers to a location in the
/// union — resolution happens per operation.
pub struct OverlayDescriptor {
    /// Path relative to the merged root. Empty string is the root
    /// directory itself.
    path: String,
    /// Descriptor's expected kind. Fixed at open time so read /
    /// write / list-dir can early-reject cross-kind operations.
    kind: DescriptorKind,
}

/// Kind flag captured at open time. Not an authoritative source —
/// the backing is — but useful for quick early-reject.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DescriptorKind {
    Directory,
    File,
    /// Kind not yet known — `stat` will resolve. Applied to the
    /// root preopen and to `open-at` calls before we've probed the
    /// backing.
    Unknown,
}

impl OverlayDescriptor {
    fn new_root() -> OverlayDescriptor {
        OverlayDescriptor {
            path: String::new(),
            kind: DescriptorKind::Directory,
        }
    }
}

impl wt::GuestDescriptor for OverlayDescriptor {
    fn read_via_stream(&self, _offset: wt::Filesize) -> Result<ws::InputStream, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn write_via_stream(&self, _offset: wt::Filesize) -> Result<ws::OutputStream, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn append_via_stream(&self) -> Result<ws::OutputStream, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn advise(
        &self,
        _offset: wt::Filesize,
        _length: wt::Filesize,
        _advice: wt::Advice,
    ) -> Result<(), wt::ErrorCode> {
        Ok(())
    }

    fn sync_data(&self) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn get_flags(&self) -> Result<wt::DescriptorFlags, wt::ErrorCode> {
        Ok(wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE)
    }

    fn get_type(&self) -> Result<wt::DescriptorType, wt::ErrorCode> {
        Ok(match self.kind {
            DescriptorKind::Directory => wt::DescriptorType::Directory,
            DescriptorKind::File => wt::DescriptorType::RegularFile,
            DescriptorKind::Unknown => wt::DescriptorType::Unknown,
        })
    }

    fn set_size(&self, _size: wt::Filesize) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn set_times(
        &self,
        _data_access_timestamp: wt::NewTimestamp,
        _data_modification_timestamp: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn read(
        &self,
        _length: wt::Filesize,
        _offset: wt::Filesize,
    ) -> Result<(Vec<u8>, bool), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn write(&self, _buffer: Vec<u8>, _offset: wt::Filesize) -> Result<wt::Filesize, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn read_directory(&self) -> Result<wt::DirectoryEntryStream, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn sync(&self) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn create_directory_at(&self, _path: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn stat(&self) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn stat_at(
        &self,
        _path_flags: wt::PathFlags,
        _path: String,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn set_times_at(
        &self,
        _path_flags: wt::PathFlags,
        _path: String,
        _data_access_timestamp: wt::NewTimestamp,
        _data_modification_timestamp: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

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
        _path: String,
        _open_flags: wt::OpenFlags,
        _flags: wt::DescriptorFlags,
    ) -> Result<wt::Descriptor, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn readlink_at(&self, _path: String) -> Result<String, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn remove_directory_at(&self, _path: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn rename_at(
        &self,
        _old_path: String,
        _new_descriptor: wt::DescriptorBorrow<'_>,
        _new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn symlink_at(&self, _old_path: String, _new_path: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn unlink_file_at(&self, _path: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn is_same_object(&self, other: wt::DescriptorBorrow<'_>) -> bool {
        // Two descriptors point at the same union-view path.
        self.path == other.get::<OverlayDescriptor>().path
    }

    fn metadata_hash(&self) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }

    fn metadata_hash_at(
        &self,
        _path_flags: wt::PathFlags,
        _path: String,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }
}

/// A snapshot of a directory's merged entries, consumed one at a
/// time by the guest. Real filling of this comes in the readdir
/// implementation commit.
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
// wasi:io/error
// -----------------------------------------------------------------------------

impl we::Guest for Component {
    type Error = OverlayError;
}

/// Error resource returned through `wasi:io/streams`. Carries an
/// optional filesystem `error-code` so `wasi:filesystem.
/// filesystem-error-code` can downcast a stream error back to its
/// originating cause.
pub struct OverlayError {
    /// Human-readable diagnostic. Not machine-parseable.
    message: String,
    /// Original error-code, if this came from a filesystem call.
    code: Option<wt::ErrorCode>,
}

impl we::GuestError for OverlayError {
    fn to_debug_string(&self) -> String {
        self.message.clone()
    }
}

// -----------------------------------------------------------------------------
// wasi:io/poll
// -----------------------------------------------------------------------------

impl wpoll::Guest for Component {
    type Pollable = OverlayPollable;

    /// Every stream we return is synchronous — `subscribe` returns
    /// an always-ready pollable. `poll` immediately reports every
    /// input as ready.
    fn poll(in_: Vec<wpoll::PollableBorrow<'_>>) -> Vec<u32> {
        (0..in_.len() as u32).collect()
    }
}

/// A pollable that's always ready. Every stream this component
/// returns is synchronous, so the pollable never has anything
/// interesting to say.
pub struct OverlayPollable;

impl wpoll::GuestPollable for OverlayPollable {
    fn ready(&self) -> bool {
        true
    }

    fn block(&self) {
        // Always ready — nothing to wait for.
    }
}

// -----------------------------------------------------------------------------
// wasi:io/streams
// -----------------------------------------------------------------------------

impl ws::Guest for Component {
    type InputStream = OverlayInputStream;
    type OutputStream = OverlayOutputStream;
}

/// Stub — no descriptor path currently returns one.
pub struct OverlayInputStream;

impl ws::GuestInputStream for OverlayInputStream {
    fn read(&self, _len: u64) -> Result<Vec<u8>, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn blocking_read(&self, _len: u64) -> Result<Vec<u8>, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn skip(&self, _len: u64) -> Result<u64, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn blocking_skip(&self, _len: u64) -> Result<u64, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn subscribe(&self) -> wpoll::Pollable {
        wpoll::Pollable::new(OverlayPollable)
    }
}

/// Stub — no descriptor path currently returns one.
pub struct OverlayOutputStream;

impl ws::GuestOutputStream for OverlayOutputStream {
    fn check_write(&self) -> Result<u64, ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn write(&self, _contents: Vec<u8>) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn blocking_write_and_flush(&self, _contents: Vec<u8>) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn flush(&self) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn blocking_flush(&self) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn subscribe(&self) -> wpoll::Pollable {
        wpoll::Pollable::new(OverlayPollable)
    }

    fn write_zeroes(&self, _len: u64) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn blocking_write_zeroes_and_flush(&self, _len: u64) -> Result<(), ws::StreamError> {
        Err(ws::StreamError::Closed)
    }

    fn splice(&self, _src: ws::InputStreamBorrow<'_>, _len: u64) -> Result<u64, ws::StreamError> {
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

// Cargo-component generates the `bindings::export!` macro invocation
// that ties the top-level `Component` to every export impl above.
bindings::export!(Component with_types_in bindings);
