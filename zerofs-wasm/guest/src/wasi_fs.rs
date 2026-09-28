//! `wasi:filesystem` export backed by ZeroFS.
//!
//! Implements the standard WASI filesystem `descriptor` + `directory-entry-stream`
//! resources and the `preopens` interface, so any wasip2 guest doing file I/O can
//! be composed onto ZeroFS. A descriptor is just a ZeroFS inode id; paths are
//! resolved relative to it. The `*-via-stream` methods return guest-owned
//! `wasi:io` streams (implemented in `wasi_io`, which this component also
//! exports), so consumers that use the stream path (e.g. `std::fs`) work too.

use std::cell::RefCell;
use std::collections::VecDeque;

use bytes::Bytes;
use zerofs::fs::errors::FsError;
use zerofs::fs::inode::InodeId;
use zerofs::fs::types::{FileType, SetAttributes, SetSize, Timestamp};

use crate::bindings::exports::wasi::filesystem::preopens as wp;
use crate::bindings::exports::wasi::filesystem::types as wt;
use crate::fs_api;
use crate::wasi_io::{ZfsError, ZfsInputStream, ZfsOutputStream};
use crate::Component;

/// A descriptor is a handle onto a ZeroFS inode.
pub struct ZfsDescriptor {
    inode: InodeId,
}

/// A snapshot of a directory's entries, consumed one at a time.
pub struct ZfsDirStream {
    entries: RefCell<VecDeque<wt::DirectoryEntry>>,
}

const ROOT: InodeId = 0;

fn ec(e: FsError) -> wt::ErrorCode {
    match e {
        FsError::NotFound => wt::ErrorCode::NoEntry,
        FsError::Exists => wt::ErrorCode::Exist,
        FsError::IsDirectory => wt::ErrorCode::IsDirectory,
        FsError::NotDirectory => wt::ErrorCode::NotDirectory,
        FsError::NotEmpty => wt::ErrorCode::NotEmpty,
        FsError::PermissionDenied | FsError::OperationNotPermitted => wt::ErrorCode::NotPermitted,
        FsError::InvalidArgument | FsError::InvalidData => wt::ErrorCode::Invalid,
        FsError::NameTooLong => wt::ErrorCode::NameTooLong,
        FsError::NoSpace => wt::ErrorCode::InsufficientSpace,
        FsError::NotSupported => wt::ErrorCode::Unsupported,
        _ => wt::ErrorCode::Io,
    }
}

fn dtype(t: FileType) -> wt::DescriptorType {
    match t {
        FileType::Regular => wt::DescriptorType::RegularFile,
        FileType::Directory => wt::DescriptorType::Directory,
        FileType::Symlink => wt::DescriptorType::SymbolicLink,
        FileType::Fifo => wt::DescriptorType::Fifo,
        FileType::Socket => wt::DescriptorType::Socket,
        FileType::CharDevice => wt::DescriptorType::CharacterDevice,
        FileType::BlockDevice => wt::DescriptorType::BlockDevice,
    }
}

fn datetime(ts: Timestamp) -> wt::Datetime {
    wt::Datetime {
        seconds: ts.seconds,
        nanoseconds: ts.nanoseconds,
    }
}

/// getattr via a no-op setattr, which returns the current `FileAttributes`.
async fn getattr(
    fs: &zerofs::fs::ZeroFS,
    inode: InodeId,
) -> Result<zerofs::fs::types::FileAttributes, FsError> {
    fs.setattr(&fs_api::creds(), inode, &SetAttributes::default())
        .await
}

fn to_stat(attr: &zerofs::fs::types::FileAttributes) -> wt::DescriptorStat {
    wt::DescriptorStat {
        type_: dtype(attr.file_type),
        link_count: attr.nlink as u64,
        size: attr.size,
        data_access_timestamp: Some(datetime(attr.atime)),
        data_modification_timestamp: Some(datetime(attr.mtime)),
        status_change_timestamp: Some(datetime(attr.ctime)),
    }
}

/// Walk `parents` from `base`, returning the directory inode.
async fn walk(
    fs: &zerofs::fs::ZeroFS,
    base: InodeId,
    parents: &[&str],
) -> Result<InodeId, FsError> {
    let c = fs_api::creds();
    let mut dir = base;
    for p in parents {
        dir = fs.lookup(&c, dir, p.as_bytes()).await?;
    }
    Ok(dir)
}

impl wt::Guest for Component {
    type Descriptor = ZfsDescriptor;
    type DirectoryEntryStream = ZfsDirStream;

    // Downcast a wasi:io error surfaced by our own stream ops back to a
    // filesystem error-code. Our stream errors carry a `ZfsError` resource, so we
    // can recover the originating `FsError`.
    fn filesystem_error_code(err: wt::ErrorBorrow<'_>) -> Option<wt::ErrorCode> {
        Some(ec(err.get::<ZfsError>().code()))
    }
}

impl wt::GuestDescriptor for ZfsDescriptor {
    fn get_type(&self) -> Result<wt::DescriptorType, wt::ErrorCode> {
        let inode = self.inode;
        fs_api::run(move |fs| async move { Ok(dtype(getattr(&fs, inode).await?.file_type)) })
            .map_err(ec)
    }

    fn stat(&self) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let inode = self.inode;
        fs_api::run(move |fs| async move { Ok(to_stat(&getattr(&fs, inode).await?)) }).map_err(ec)
    }

    fn stat_at(
        &self,
        _path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let base = self.inode;
        fs_api::run(move |fs| async move {
            let comps = fs_api::components(&path);
            let id = walk(&fs, base, &comps).await?;
            Ok(to_stat(&getattr(&fs, id).await?))
        })
        .map_err(ec)
    }

    fn read(&self, length: u64, offset: u64) -> Result<(Vec<u8>, bool), wt::ErrorCode> {
        let inode = self.inode;
        fs_api::run(move |fs| async move {
            let count = length.min(u32::MAX as u64) as u32;
            let (data, eof) = fs.read_file(&fs_api::auth(), inode, offset, count).await?;
            Ok((data.to_vec(), eof))
        })
        .map_err(ec)
    }

    fn write(&self, buffer: Vec<u8>, offset: u64) -> Result<u64, wt::ErrorCode> {
        let inode = self.inode;
        fs_api::run(move |fs| async move {
            let n = buffer.len() as u64;
            fs.write(&fs_api::auth(), inode, offset, &Bytes::from(buffer))
                .await?;
            Ok(n)
        })
        .map_err(ec)
    }

    fn open_at(
        &self,
        _path_flags: wt::PathFlags,
        path: String,
        open_flags: wt::OpenFlags,
        _flags: wt::DescriptorFlags,
    ) -> Result<wt::Descriptor, wt::ErrorCode> {
        let base = self.inode;
        let inode = fs_api::run(move |fs| async move {
            let comps = fs_api::components(&path);
            let Some((name, parents)) = comps.split_last() else {
                return Ok(base); // reopen self
            };
            let c = fs_api::creds();
            let dir = walk(&fs, base, parents).await?;
            match fs.lookup(&c, dir, name.as_bytes()).await {
                Ok(id) => {
                    if open_flags.contains(wt::OpenFlags::EXCLUSIVE) {
                        return Err(FsError::Exists);
                    }
                    if open_flags.contains(wt::OpenFlags::TRUNCATE) {
                        let sa = SetAttributes {
                            size: SetSize::Set(0),
                            ..Default::default()
                        };
                        fs.setattr(&c, id, &sa).await?;
                    }
                    Ok(id)
                }
                Err(_) if open_flags.contains(wt::OpenFlags::CREATE) => {
                    if open_flags.contains(wt::OpenFlags::DIRECTORY) {
                        Ok(fs
                            .mkdir(&c, dir, name.as_bytes(), &SetAttributes::default())
                            .await?
                            .0)
                    } else {
                        Ok(fs
                            .create(&c, dir, name.as_bytes(), &SetAttributes::default())
                            .await?
                            .0)
                    }
                }
                Err(e) => Err(e),
            }
        })
        .map_err(ec)?;
        Ok(wt::Descriptor::new(ZfsDescriptor { inode }))
    }

    fn create_directory_at(&self, path: String) -> Result<(), wt::ErrorCode> {
        let base = self.inode;
        fs_api::run(move |fs| async move {
            let comps = fs_api::components(&path);
            let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
            let dir = walk(&fs, base, parents).await?;
            fs.mkdir(
                &fs_api::creds(),
                dir,
                name.as_bytes(),
                &SetAttributes::default(),
            )
            .await?;
            Ok(())
        })
        .map_err(ec)
    }

    fn unlink_file_at(&self, path: String) -> Result<(), wt::ErrorCode> {
        self.remove(path)
    }

    fn remove_directory_at(&self, path: String) -> Result<(), wt::ErrorCode> {
        self.remove(path)
    }

    fn read_directory(&self) -> Result<wt::DirectoryEntryStream, wt::ErrorCode> {
        let inode = self.inode;
        let entries = fs_api::run(move |fs| async move {
            let listing = fs.readdir(&fs_api::auth(), inode, 0, 4096).await?;
            let mut out = Vec::new();
            for e in &listing.entries {
                let name = String::from_utf8_lossy(&e.name).into_owned();
                if name == "." || name == ".." {
                    continue;
                }
                out.push(wt::DirectoryEntry {
                    type_: dtype(e.attr.file_type),
                    name,
                });
            }
            Ok(out)
        })
        .map_err(ec)?;
        Ok(wt::DirectoryEntryStream::new(ZfsDirStream {
            entries: RefCell::new(entries.into()),
        }))
    }

    fn set_size(&self, size: u64) -> Result<(), wt::ErrorCode> {
        let inode = self.inode;
        fs_api::run(move |fs| async move {
            let sa = SetAttributes {
                size: SetSize::Set(size),
                ..Default::default()
            };
            fs.setattr(&fs_api::creds(), inode, &sa).await?;
            Ok(())
        })
        .map_err(ec)
    }

    fn get_flags(&self) -> Result<wt::DescriptorFlags, wt::ErrorCode> {
        Ok(wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE)
    }

    fn is_same_object(&self, other: wt::DescriptorBorrow<'_>) -> bool {
        self.inode == other.get::<ZfsDescriptor>().inode
    }

    fn metadata_hash(&self) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        Ok(wt::MetadataHashValue {
            lower: self.inode,
            upper: 0,
        })
    }

    fn metadata_hash_at(
        &self,
        _path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let base = self.inode;
        let id = fs_api::run(move |fs| async move {
            let comps = fs_api::components(&path);
            walk(&fs, base, &comps).await
        })
        .map_err(ec)?;
        Ok(wt::MetadataHashValue {
            lower: id,
            upper: 0,
        })
    }

    // POSIX durability: `write` buffers in ZeroFS/slatedb; `sync`/`sync-data` are
    // the client's durability barrier. Both map to `client_fsync`, which seals the
    // open data segment (PUT) and commits the slatedb manifest, so data survives a
    // process restart. `sync-data` (fdatasync) has the same effect here — ZeroFS
    // has no separately-flushable metadata journal.
    fn sync(&self) -> Result<(), wt::ErrorCode> {
        fs_api::fsync().map_err(ec)
    }
    fn sync_data(&self) -> Result<(), wt::ErrorCode> {
        fs_api::fsync().map_err(ec)
    }
    fn advise(&self, _: u64, _: u64, _: wt::Advice) -> Result<(), wt::ErrorCode> {
        Ok(())
    }
    // Timestamps aren't settable via the wasm path yet; accept and ignore.
    fn set_times(&self, _: wt::NewTimestamp, _: wt::NewTimestamp) -> Result<(), wt::ErrorCode> {
        Ok(())
    }
    fn set_times_at(
        &self,
        _: wt::PathFlags,
        _: String,
        _: wt::NewTimestamp,
        _: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Ok(())
    }

    // Stream I/O: return guest-owned wasi:io streams (which this component also
    // exports) backed by ZeroFS pread/pwrite at a moving cursor. This is the path
    // std::fs uses (read-via-stream / write-via-stream).
    fn read_via_stream(&self, offset: u64) -> Result<wt::InputStream, wt::ErrorCode> {
        Ok(wt::InputStream::new(ZfsInputStream::new(
            self.inode, offset,
        )))
    }
    fn write_via_stream(&self, offset: u64) -> Result<wt::OutputStream, wt::ErrorCode> {
        Ok(wt::OutputStream::new(ZfsOutputStream::new(
            self.inode, offset, false,
        )))
    }
    fn append_via_stream(&self) -> Result<wt::OutputStream, wt::ErrorCode> {
        Ok(wt::OutputStream::new(ZfsOutputStream::new(
            self.inode, 0, true,
        )))
    }
    fn link_at(
        &self,
        _: wt::PathFlags,
        _: String,
        _: wt::DescriptorBorrow<'_>,
        _: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }
    fn symlink_at(&self, _: String, _: String) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }
    fn readlink_at(&self, _: String) -> Result<String, wt::ErrorCode> {
        Err(wt::ErrorCode::Unsupported)
    }
    fn rename_at(
        &self,
        old_path: String,
        _new: wt::DescriptorBorrow<'_>,
        new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        // Same-descriptor rename only (cross-descriptor needs the target inode).
        let base = self.inode;
        fs_api::run(move |fs| async move {
            let oc = fs_api::components(&old_path);
            let nc = fs_api::components(&new_path);
            let (oname, op) = oc.split_last().ok_or(FsError::InvalidArgument)?;
            let (nname, np) = nc.split_last().ok_or(FsError::InvalidArgument)?;
            let odir = walk(&fs, base, op).await?;
            let ndir = walk(&fs, base, np).await?;
            fs.rename(
                &fs_api::auth(),
                odir,
                oname.as_bytes(),
                ndir,
                nname.as_bytes(),
            )
            .await
        })
        .map_err(ec)
    }
}

impl ZfsDescriptor {
    fn remove(&self, path: String) -> Result<(), wt::ErrorCode> {
        let base = self.inode;
        fs_api::run(move |fs| async move {
            let comps = fs_api::components(&path);
            let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
            let dir = walk(&fs, base, parents).await?;
            fs.remove(&fs_api::auth(), dir, name.as_bytes()).await
        })
        .map_err(ec)
    }
}

impl wt::GuestDirectoryEntryStream for ZfsDirStream {
    fn read_directory_entry(&self) -> Result<Option<wt::DirectoryEntry>, wt::ErrorCode> {
        Ok(self.entries.borrow_mut().pop_front())
    }
}

impl wp::Guest for Component {
    fn get_directories() -> Vec<(wt::Descriptor, String)> {
        vec![(
            wt::Descriptor::new(ZfsDescriptor { inode: ROOT }),
            "/".to_string(),
        )]
    }
}
