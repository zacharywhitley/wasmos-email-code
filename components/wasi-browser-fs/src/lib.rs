//! wasi:filesystem implementor over wasmos:browser/opfs.
//!
//! no_std.  Full hot-path impl plus stream-returning methods via
//! the wasmos:wasi-browser-internal/stream-factory seam.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::cell::RefCell;
use bitflags::Flags as _;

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

use wasmos::browser::opfs as b_opfs;
use wasmos::wasi_browser_internal::stream_factory as factory;

// Nanoseconds-since-Unix-epoch convention for timestamps.
fn ns_to_datetime(ns: u64) -> types::Datetime {
    types::Datetime {
        seconds: ns / 1_000_000_000,
        nanoseconds: (ns % 1_000_000_000) as u32,
    }
}

/// Map the small opfs error enum into wasi:filesystem's bigger set.
fn map_opfs_error(e: &b_opfs::ErrorCode) -> ErrorCode {
    match e {
        b_opfs::ErrorCode::NotFound => ErrorCode::NoEntry,
        b_opfs::ErrorCode::PermissionDenied => ErrorCode::NotPermitted,
        b_opfs::ErrorCode::InvalidArg => ErrorCode::Invalid,
        b_opfs::ErrorCode::IoError(_) => ErrorCode::Io,
        b_opfs::ErrorCode::BadHandle => ErrorCode::BadDescriptor,
    }
}

fn map_opfs_stat(s: b_opfs::StatRecord) -> DescriptorStat {
    DescriptorStat {
        type_: match s.kind {
            b_opfs::NodeKind::RegularFile => DescriptorType::RegularFile,
            b_opfs::NodeKind::Directory => DescriptorType::Directory,
        },
        link_count: 1,
        size: s.size,
        data_access_timestamp: None,
        data_modification_timestamp: Some(ns_to_datetime(s.mtime_ns)),
        status_change_timestamp: None,
    }
}

/// A descriptor is either a preopen (directory) with a given index
/// + label, or a file opened under some preopen.  File descriptors
/// capture the (preopen-index, path, writable) tuple so that
/// read-via-stream / write-via-stream can open fresh opfs handles
/// for their streams (OPFS open is cheap; this sidesteps the
/// resource-ownership question).
enum DescriptorInner {
    Preopen {
        index: u32,
        label: String,
    },
    File {
        handle: b_opfs::FileHandle,
        preopen_index: u32,
        path: String,
        writable: bool,
    },
}

pub struct DescriptorResource {
    inner: RefCell<DescriptorInner>,
}

impl GuestDescriptor for DescriptorResource {
    fn read_via_stream(&self, offset: Filesize) -> Result<types::InputStream, ErrorCode> {
        // Open a fresh opfs handle for the stream (OPFS open is
        // cheap).  The stream consumes the handle and closes it
        // on drop.  See wasmos:wasi-browser-internal/stream-factory
        // for the composition rationale.
        let inner = self.inner.borrow();
        let (preopen_index, path) = match &*inner {
            DescriptorInner::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            DescriptorInner::File { preopen_index, path, .. } => (*preopen_index, path.clone()),
        };
        let fresh = b_opfs::open(preopen_index, &path, false).map_err(|e| map_opfs_error(&e))?;
        Ok(factory::make_opfs_input_stream(fresh, offset))
    }

    fn write_via_stream(&self, offset: Filesize) -> Result<types::OutputStream, ErrorCode> {
        let inner = self.inner.borrow();
        let (preopen_index, path, writable) = match &*inner {
            DescriptorInner::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            DescriptorInner::File { preopen_index, path, writable, .. } => {
                (*preopen_index, path.clone(), *writable)
            }
        };
        if !writable {
            return Err(ErrorCode::NotPermitted);
        }
        let fresh = b_opfs::open(preopen_index, &path, true).map_err(|e| map_opfs_error(&e))?;
        Ok(factory::make_opfs_output_stream(fresh, offset))
    }

    fn append_via_stream(&self) -> Result<types::OutputStream, ErrorCode> {
        // Append = write-via-stream starting at current size.
        let inner = self.inner.borrow();
        let (preopen_index, path, writable, handle) = match &*inner {
            DescriptorInner::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            DescriptorInner::File { preopen_index, path, writable, handle } => {
                (*preopen_index, path.clone(), *writable, handle)
            }
        };
        if !writable {
            return Err(ErrorCode::NotPermitted);
        }
        let size = b_opfs::stat(handle).map(|s| s.size).map_err(|e| map_opfs_error(&e))?;
        let fresh = b_opfs::open(preopen_index, &path, true).map_err(|e| map_opfs_error(&e))?;
        Ok(factory::make_opfs_output_stream(fresh, size))
    }

    fn advise(&self, _offset: Filesize, _length: Filesize, _advice: Advice) -> Result<(), ErrorCode> {
        Ok(())
    }

    fn sync_data(&self) -> Result<(), ErrorCode> {
        Ok(())
    }

    fn get_flags(&self) -> Result<DescriptorFlags, ErrorCode> {
        match &*self.inner.borrow() {
            DescriptorInner::Preopen { .. } => Ok(DescriptorFlags::READ),
            DescriptorInner::File { writable: true, .. } => {
                Ok(DescriptorFlags::READ | DescriptorFlags::WRITE)
            }
            DescriptorInner::File { writable: false, .. } => Ok(DescriptorFlags::READ),
        }
    }

    fn get_type(&self) -> Result<DescriptorType, ErrorCode> {
        match &*self.inner.borrow() {
            DescriptorInner::Preopen { .. } => Ok(DescriptorType::Directory),
            DescriptorInner::File { .. } => Ok(DescriptorType::RegularFile),
        }
    }

    fn set_size(&self, _size: Filesize) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn set_times(&self, _ats: NewTimestamp, _mts: NewTimestamp) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn read(&self, length: Filesize, offset: Filesize) -> Result<(Vec<u8>, bool), ErrorCode> {
        let inner = self.inner.borrow();
        let DescriptorInner::File { handle, .. } = &*inner else {
            return Err(ErrorCode::IsDirectory);
        };
        let bytes = b_opfs::read(handle, offset, length).map_err(|e| map_opfs_error(&e))?;
        let eof = (bytes.len() as u64) < length;
        Ok((bytes, eof))
    }

    fn write(&self, buffer: Vec<u8>, offset: Filesize) -> Result<Filesize, ErrorCode> {
        let inner = self.inner.borrow();
        let DescriptorInner::File { handle, writable, .. } = &*inner else {
            return Err(ErrorCode::IsDirectory);
        };
        if !*writable {
            return Err(ErrorCode::NotPermitted);
        }
        b_opfs::write(handle, offset, &buffer).map_err(|e| map_opfs_error(&e))
    }

    fn read_directory(&self) -> Result<types::DirectoryEntryStream, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn sync(&self) -> Result<(), ErrorCode> {
        Ok(())
    }

    fn create_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn stat(&self) -> Result<DescriptorStat, ErrorCode> {
        let inner = self.inner.borrow();
        match &*inner {
            DescriptorInner::Preopen { .. } => Ok(DescriptorStat {
                type_: DescriptorType::Directory,
                link_count: 1,
                size: 0,
                data_access_timestamp: None,
                data_modification_timestamp: None,
                status_change_timestamp: None,
            }),
            DescriptorInner::File { handle, .. } => {
                let s = b_opfs::stat(handle).map_err(|e| map_opfs_error(&e))?;
                Ok(map_opfs_stat(s))
            }
        }
    }

    fn stat_at(&self, _pf: PathFlags, path: String) -> Result<DescriptorStat, ErrorCode> {
        let inner = self.inner.borrow();
        let DescriptorInner::Preopen { index, .. } = &*inner else {
            // stat-at on a file descriptor doesn't make semantic sense
            // under our preopen+path model.
            return Err(ErrorCode::NotDirectory);
        };
        let handle = b_opfs::open(*index, &path, false).map_err(|e| map_opfs_error(&e))?;
        let s = b_opfs::stat(&handle).map_err(|e| map_opfs_error(&e))?;
        Ok(map_opfs_stat(s))
    }

    fn set_times_at(
        &self,
        _pf: PathFlags,
        _path: String,
        _ats: NewTimestamp,
        _mts: NewTimestamp,
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn link_at(
        &self,
        _opf: PathFlags,
        _op: String,
        _nd: types::DescriptorBorrow<'_>,
        _np: String,
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn open_at(
        &self,
        _pf: PathFlags,
        path: String,
        open_flags: OpenFlags,
        descriptor_flags: DescriptorFlags,
    ) -> Result<types::Descriptor, ErrorCode> {
        let inner = self.inner.borrow();
        let DescriptorInner::Preopen { index, .. } = &*inner else {
            return Err(ErrorCode::NotDirectory);
        };
        let writable = descriptor_flags.contains(DescriptorFlags::WRITE)
            || open_flags.contains(OpenFlags::CREATE)
            || open_flags.contains(OpenFlags::TRUNCATE);
        let handle = b_opfs::open(*index, &path, writable).map_err(|e| map_opfs_error(&e))?;
        Ok(types::Descriptor::new(DescriptorResource {
            inner: RefCell::new(DescriptorInner::File {
                handle,
                preopen_index: *index,
                path,
                writable,
            }),
        }))
    }

    fn readlink_at(&self, _path: String) -> Result<String, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn remove_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn rename_at(
        &self,
        _op: String,
        _nd: types::DescriptorBorrow<'_>,
        _np: String,
    ) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn symlink_at(&self, _op: String, _np: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn unlink_file_at(&self, _path: String) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    fn is_same_object(&self, _other: types::DescriptorBorrow<'_>) -> bool {
        false
    }

    fn metadata_hash(&self) -> Result<MetadataHashValue, ErrorCode> {
        // Deterministic from stat.  Lower = size, upper = mtime-ns.
        let s = self.stat()?;
        Ok(MetadataHashValue {
            lower: s.size,
            upper: s
                .data_modification_timestamp
                .map(|dt| dt.seconds)
                .unwrap_or(0),
        })
    }

    fn metadata_hash_at(
        &self,
        pf: PathFlags,
        path: String,
    ) -> Result<MetadataHashValue, ErrorCode> {
        let s = self.stat_at(pf, path)?;
        Ok(MetadataHashValue {
            lower: s.size,
            upper: s
                .data_modification_timestamp
                .map(|dt| dt.seconds)
                .unwrap_or(0),
        })
    }
}

pub struct DirectoryEntryStreamResource;

impl GuestDirectoryEntryStream for DirectoryEntryStreamResource {
    fn read_directory_entry(&self) -> Result<Option<DirectoryEntry>, ErrorCode> {
        Ok(None)
    }
}

struct Component;

impl types::Guest for Component {
    type Descriptor = DescriptorResource;
    type DirectoryEntryStream = DirectoryEntryStreamResource;

    fn filesystem_error_code(_err: &wasi::io::error::Error) -> Option<ErrorCode> {
        None
    }
}

impl preopens::Guest for Component {
    fn get_directories() -> Vec<(preopens::Descriptor, String)> {
        let labels = b_opfs::list_preopens();
        labels
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                let desc = preopens::Descriptor::new(DescriptorResource {
                    inner: RefCell::new(DescriptorInner::Preopen {
                        index: i as u32,
                        label: label.clone(),
                    }),
                });
                (desc, label)
            })
            .collect()
    }
}

export!(Component);
