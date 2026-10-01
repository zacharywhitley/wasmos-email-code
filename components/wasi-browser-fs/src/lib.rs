//! wasi:filesystem implementor over wasmos:browser/opfs.
//!
//! Phase 2.5 — SCAFFOLD.  Every exported method is wired through
//! the Guest traits so the component builds, but the method bodies
//! are `unimplemented!()`.  Fleshing out requires:
//!
//!  * `descriptor` resource backed by `(preopen-index, path, flags)`.
//!    Reads/writes dispatch to wasmos:browser/opfs.
//!  * Mapping wasi's `error-code` enum (~30 variants) to the small
//!    `wasmos:browser/opfs.error-code` set.
//!  * `read-via-stream` + `write-via-stream` returning stream
//!    resources that satisfy wasi-browser-io's resource type at
//!    compose time.  Phase 2.4's io component owns the stream
//!    resource type; fs's streams need to be nominally compatible,
//!    which is a composition-time concern (`wac compose --wire …`).
//!  * `path-flags` / `open-flags` / `descriptor-flags` arithmetic.
//!
//! Rough size estimate: 400-600 LOC when complete.  Each method
//! below has a TODO marker naming the backing primitive call.

wit_bindgen::generate!({
    world: "fs",
    path: "wit",
    generate_all,
});

use exports::wasi::filesystem::{preopens, types};
use types::{
    Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry,
    ErrorCode, Filesize, GuestDescriptor, GuestDirectoryEntryStream,
    MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
};

pub struct DescriptorResource {
    // TODO(2.5): preopen_index: u32, path_segments: Vec<String>, flags: DescriptorFlags
}

pub struct DirectoryEntryStreamResource;

impl GuestDescriptor for DescriptorResource {
    fn read_via_stream(&self, _offset: Filesize) -> Result<types::InputStream, ErrorCode> {
        // TODO(2.5): wrap opfs file-handle as an InputStream.  See
        // wasi-browser-io's InputSource::OpfsFile variant.
        unimplemented!("wasi-browser-fs: read-via-stream (Phase 2.5)")
    }
    fn write_via_stream(&self, _offset: Filesize) -> Result<types::OutputStream, ErrorCode> {
        unimplemented!("wasi-browser-fs: write-via-stream (Phase 2.5)")
    }
    fn append_via_stream(&self) -> Result<types::OutputStream, ErrorCode> {
        unimplemented!("wasi-browser-fs: append-via-stream (Phase 2.5)")
    }
    fn advise(&self, _offset: Filesize, _length: Filesize, _advice: Advice) -> Result<(), ErrorCode> {
        Ok(())  // Advisory — safe to no-op.
    }
    fn sync_data(&self) -> Result<(), ErrorCode> {
        Ok(())  // OPFS writes are durable on close.
    }
    fn get_flags(&self) -> Result<DescriptorFlags, ErrorCode> {
        unimplemented!("wasi-browser-fs: get-flags (Phase 2.5)")
    }
    fn get_type(&self) -> Result<DescriptorType, ErrorCode> {
        unimplemented!("wasi-browser-fs: get-type (Phase 2.5)")
    }
    fn set_size(&self, _size: Filesize) -> Result<(), ErrorCode> {
        unimplemented!("wasi-browser-fs: set-size (Phase 2.5)")
    }
    fn set_times(&self, _ats: NewTimestamp, _mts: NewTimestamp) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn read(&self, _length: Filesize, _offset: Filesize) -> Result<(Vec<u8>, bool), ErrorCode> {
        unimplemented!("wasi-browser-fs: read (Phase 2.5)")
    }
    fn write(&self, _buffer: Vec<u8>, _offset: Filesize) -> Result<Filesize, ErrorCode> {
        unimplemented!("wasi-browser-fs: write (Phase 2.5)")
    }
    fn read_directory(&self) -> Result<types::DirectoryEntryStream, ErrorCode> {
        unimplemented!("wasi-browser-fs: read-directory (Phase 2.5)")
    }
    fn sync(&self) -> Result<(), ErrorCode> {
        Ok(())
    }
    fn create_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
        unimplemented!("wasi-browser-fs: create-directory-at (Phase 2.5)")
    }
    fn stat(&self) -> Result<DescriptorStat, ErrorCode> {
        unimplemented!("wasi-browser-fs: stat (Phase 2.5)")
    }
    fn stat_at(&self, _pf: PathFlags, _path: String) -> Result<DescriptorStat, ErrorCode> {
        unimplemented!("wasi-browser-fs: stat-at (Phase 2.5)")
    }
    fn set_times_at(&self, _pf: PathFlags, _path: String, _ats: NewTimestamp, _mts: NewTimestamp) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn link_at(&self, _opf: PathFlags, _op: String, _nd: types::DescriptorBorrow<'_>, _np: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn open_at(&self, _pf: PathFlags, _path: String, _of: OpenFlags, _df: DescriptorFlags) -> Result<types::Descriptor, ErrorCode> {
        unimplemented!("wasi-browser-fs: open-at (Phase 2.5)")
    }
    fn readlink_at(&self, _path: String) -> Result<String, ErrorCode> {
        Err(ErrorCode::Unsupported)  // OPFS has no symlinks.
    }
    fn remove_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
        unimplemented!("wasi-browser-fs: remove-directory-at (Phase 2.5)")
    }
    fn rename_at(&self, _op: String, _nd: types::DescriptorBorrow<'_>, _np: String) -> Result<(), ErrorCode> {
        unimplemented!("wasi-browser-fs: rename-at (Phase 2.5)")
    }
    fn symlink_at(&self, _op: String, _np: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn unlink_file_at(&self, _path: String) -> Result<(), ErrorCode> {
        unimplemented!("wasi-browser-fs: unlink-file-at (Phase 2.5)")
    }
    fn is_same_object(&self, _other: types::DescriptorBorrow<'_>) -> bool {
        false
    }
    fn metadata_hash(&self) -> Result<MetadataHashValue, ErrorCode> {
        unimplemented!("wasi-browser-fs: metadata-hash (Phase 2.5)")
    }
    fn metadata_hash_at(&self, _pf: PathFlags, _path: String) -> Result<MetadataHashValue, ErrorCode> {
        unimplemented!("wasi-browser-fs: metadata-hash-at (Phase 2.5)")
    }
}

impl GuestDirectoryEntryStream for DirectoryEntryStreamResource {
    fn read_directory_entry(&self) -> Result<Option<DirectoryEntry>, ErrorCode> {
        Ok(None)  // Empty stream.
    }
}

struct Component;

impl types::Guest for Component {
    type Descriptor = DescriptorResource;
    type DirectoryEntryStream = DirectoryEntryStreamResource;

    fn filesystem_error_code(_err: &wasi::io::error::Error) -> Option<ErrorCode> {
        None  // We don't route I/O errors through wasi:io/error.
    }
}

impl preopens::Guest for Component {
    fn get_directories() -> Vec<(preopens::Descriptor, String)> {
        // TODO(2.5): wasmos::browser::opfs::list_preopens() returns the
        // path labels; build one descriptor per label pointing at the
        // corresponding preopen index.
        Vec::new()
    }
}

export!(Component);
