//! The custom `wasi:filesystem/types.{descriptor, directory-entry-stream}`
//! host impl backing v86-fs-host's routed filesystem.
//!
//! Every method dispatches on the descriptor's backend: `Backend::Host` goes
//! through `std::fs` against the real host root (fast, and never touches
//! ZeroFS), `Backend::Zerofs` goes through the native ZeroFS worker via
//! `ZfsHandle`. Path-relative ops (`open-at`, `stat-at`, `create-directory-at`,
//! ...) recompute the child's guest-absolute path and re-route: a host
//! descriptor crossing INTO the ZeroFS subtree prefix switches to a Zerofs
//! descriptor, and vice-versa.
//!
//! Extracted from `main.rs` for locality -- the impl block is cohesive, but
//! its ~700 lines dominated the file.

use std::path::Path as StdPath;

use bytes::Bytes;
use wasmtime::component::Resource;
use wasmtime_wasi_io::streams::{DynInputStream, DynOutputStream};

use zerofs::fs::errors::FsError;
use zerofs::fs::inode::{Inode, InodeId};
use zerofs::fs::types::{SetAttributes, SetSize, Timestamp};

use crate::preload::ensure_dir;
use crate::router::resolve;
use crate::streams::{HostOutputStream, ZfsOutputStream};
use crate::{
    auth, creds, dtype, ec, getattr, host_dtype, host_stat, ioc, to_stat, walk,
    wt, Backend, DescKind, FsDescriptor, HostState, ZfsDirStream, ROOT,
};

impl wt::HostDescriptor for HostState {
    async fn get_type(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<wt::DescriptorType, wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => std::fs::symlink_metadata(&p)
                .map(|m| host_dtype(m.file_type()))
                .map_err(|e| ioc(&e)),
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(
                    move |fs| async move { getattr(&fs, inode).await.map(|a| dtype(a.file_type)) },
                )
                .map_err(ec),
        }
    }

    async fn stat(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => std::fs::symlink_metadata(&p)
                .map(|m| host_stat(&m))
                .map_err(|e| ioc(&e)),
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move { getattr(&fs, inode).await.map(|a| to_stat(&a)) })
                .map_err(ec),
        }
    }

    async fn stat_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        let follow = path_flags.contains(wt::PathFlags::SYMLINK_FOLLOW);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            self.zfs()
                .block(move |fs| async move {
                    let id = walk(&fs, root, &sub).await?;
                    getattr(&fs, id).await.map(|a| to_stat(&a))
                })
                .map_err(ec)
        } else {
            let p = self.router.host_os_path(&target);
            let md = if follow {
                std::fs::metadata(&p)
            } else {
                std::fs::symlink_metadata(&p)
            };
            md.map(|m| host_stat(&m)).map_err(|e| ioc(&e))
        }
    }

    async fn get_flags(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<wt::DescriptorFlags, wt::ErrorCode> {
        self.desc(&fd)?;
        Ok(wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE)
    }

    async fn set_size(
        &mut self,
        fd: Resource<FsDescriptor>,
        size: u64,
    ) -> Result<(), wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => std::fs::OpenOptions::new()
                .write(true)
                .open(&p)
                .and_then(|f| f.set_len(size))
                .map_err(|e| ioc(&e)),
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move {
                    let sa = SetAttributes {
                        size: SetSize::Set(size),
                        ..Default::default()
                    };
                    fs.setattr(&creds(), inode, &sa).await.map(|_| ())
                })
                .map_err(ec),
        }
    }

    async fn read(
        &mut self,
        fd: Resource<FsDescriptor>,
        length: u64,
        offset: u64,
    ) -> Result<(Vec<u8>, bool), wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => {
                use std::os::unix::fs::FileExt;
                let f = std::fs::File::open(&p).map_err(|e| ioc(&e))?;
                let len = length.min(1 << 20) as usize;
                let mut buf = vec![0u8; len];
                let n = f.read_at(&mut buf, offset).map_err(|e| ioc(&e))?;
                buf.truncate(n);
                let eof = n < len
                    || f.metadata()
                        .map(|m| offset + n as u64 >= m.len())
                        .unwrap_or(true);
                Ok((buf, eof))
            }
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move {
                    let count = length.min(u32::MAX as u64) as u32;
                    let (data, eof) = fs.read_file(&auth(), inode, offset, count).await?;
                    Ok((data.to_vec(), eof))
                })
                .map_err(ec),
        }
    }

    async fn write(
        &mut self,
        fd: Resource<FsDescriptor>,
        buffer: Vec<u8>,
        offset: u64,
    ) -> Result<u64, wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => {
                use std::os::unix::fs::FileExt;
                let f = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&p)
                    .map_err(|e| ioc(&e))?;
                let n = f.write_at(&buffer, offset).map_err(|e| ioc(&e))?;
                Ok(n as u64)
            }
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move {
                    let n = buffer.len() as u64;
                    fs.write(&auth(), inode, offset, &Bytes::from(buffer))
                        .await?;
                    Ok(n)
                })
                .map_err(ec),
        }
    }

    async fn open_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
        open_flags: wt::OpenFlags,
        _flags: wt::DescriptorFlags,
    ) -> Result<Resource<FsDescriptor>, wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);

        if self.router.is_zerofs(&target) {
            // Route into (or within) the ZeroFS subtree: walk from the ZeroFS
            // subtree root using the prefix-stripped remainder.
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            let inode = self
                .zfs()
                .block(move |fs| async move {
                    let Some((name, parents)) = sub.split_last() else {
                        return Ok(root); // the subtree root itself
                    };
                    let c = creds();
                    let dir = walk(&fs, root, parents).await?;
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
            return self
                .table
                .push(FsDescriptor {
                    guest_path: target,
                    backend: Backend::Zerofs(inode),
                })
                .map_err(|_| wt::ErrorCode::Io);
        }

        // Host-backed open.
        let p = self.router.host_os_path(&target);
        let exists = p.symlink_metadata().is_ok();
        if open_flags.contains(wt::OpenFlags::EXCLUSIVE) && exists {
            return Err(wt::ErrorCode::Exist);
        }
        if open_flags.contains(wt::OpenFlags::DIRECTORY) {
            if open_flags.contains(wt::OpenFlags::CREATE) && !exists {
                std::fs::create_dir(&p).map_err(|e| ioc(&e))?;
            } else if !exists {
                return Err(wt::ErrorCode::NoEntry);
            }
        } else if open_flags.contains(wt::OpenFlags::CREATE) {
            let mut oo = std::fs::OpenOptions::new();
            oo.write(true).create(true);
            if open_flags.contains(wt::OpenFlags::TRUNCATE) {
                oo.truncate(true);
            }
            oo.open(&p).map_err(|e| ioc(&e))?;
        } else if !exists {
            return Err(wt::ErrorCode::NoEntry);
        } else if open_flags.contains(wt::OpenFlags::TRUNCATE) {
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&p)
                .map_err(|e| ioc(&e))?;
        }
        self.table
            .push(FsDescriptor {
                guest_path: target,
                backend: Backend::Host(p),
            })
            .map_err(|_| wt::ErrorCode::Io)
    }

    async fn create_directory_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        path: String,
    ) -> Result<(), wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            // Creating the subtree root itself: it is pre-created at startup, so
            // report EEXIST (which `create_dir_all` treats as success).
            if sub.is_empty() {
                return Err(wt::ErrorCode::Exist);
            }
            let root = self.zerofs_root()?;
            self.zfs()
                .block(move |fs| async move {
                    let (name, parents) = sub.split_last().ok_or(FsError::InvalidArgument)?;
                    let dir = walk(&fs, root, parents).await?;
                    fs.mkdir(&creds(), dir, name.as_bytes(), &SetAttributes::default())
                        .await
                        .map(|_| ())
                })
                .map_err(ec)
        } else {
            std::fs::create_dir(self.router.host_os_path(&target)).map_err(|e| ioc(&e))
        }
    }

    async fn read_directory(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<Resource<ZfsDirStream>, wt::ErrorCode> {
        let entries = match self.desc(&fd)?.1 {
            DescKind::Host(p) => {
                let mut out = Vec::new();
                for e in std::fs::read_dir(&p).map_err(|e| ioc(&e))? {
                    let e = e.map_err(|e| ioc(&e))?;
                    let ft = e.file_type().map_err(|e| ioc(&e))?;
                    out.push(wt::DirectoryEntry {
                        type_: host_dtype(ft),
                        name: e.file_name().to_string_lossy().into_owned(),
                    });
                }
                out
            }
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move {
                    let listing = fs.readdir(&auth(), inode, 0, 4096).await?;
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
                    Ok::<_, FsError>(out)
                })
                .map_err(ec)?,
        };
        self.table
            .push(ZfsDirStream {
                entries: std::cell::RefCell::new(entries.into()),
            })
            .map_err(|_| wt::ErrorCode::Io)
    }

    async fn unlink_file_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        path: String,
    ) -> Result<(), wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            self.zerofs_remove(&target)
        } else {
            std::fs::remove_file(self.router.host_os_path(&target)).map_err(|e| ioc(&e))
        }
    }

    async fn remove_directory_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        path: String,
    ) -> Result<(), wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            self.zerofs_remove(&target)
        } else {
            std::fs::remove_dir(self.router.host_os_path(&target)).map_err(|e| ioc(&e))
        }
    }

    async fn rename_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        old_path: String,
        new_fd: Resource<FsDescriptor>,
        new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        let (obase, _) = self.desc(&fd)?;
        let (nbase, _) = self.desc(&new_fd)?;
        let old = resolve(&obase, &old_path);
        let new = resolve(&nbase, &new_path);
        match (self.router.is_zerofs(&old), self.router.is_zerofs(&new)) {
            (true, true) => {
                let os: Vec<String> = self.router.zerofs_subpath(&old).to_vec();
                let ns: Vec<String> = self.router.zerofs_subpath(&new).to_vec();
                let root = self.zerofs_root()?;
                self.zfs()
                    .block(move |fs| async move {
                        let (oname, op) = os.split_last().ok_or(FsError::InvalidArgument)?;
                        let (nname, np) = ns.split_last().ok_or(FsError::InvalidArgument)?;
                        let odir = walk(&fs, root, op).await?;
                        let ndir = walk(&fs, root, np).await?;
                        fs.rename(&auth(), odir, oname.as_bytes(), ndir, nname.as_bytes())
                            .await
                    })
                    .map_err(ec)
            }
            (false, false) => std::fs::rename(
                self.router.host_os_path(&old),
                self.router.host_os_path(&new),
            )
            .map_err(|e| ioc(&e)),
            // Cross-backend rename (host<->zerofs) would require a copy; not
            // supported by a plain rename. Report cross-device.
            _ => Err(wt::ErrorCode::CrossDevice),
        }
    }

    async fn sync(&mut self, fd: Resource<FsDescriptor>) -> Result<(), wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            // fsync the real file; durability is the OS's job for host paths.
            DescKind::Host(p) => match std::fs::File::open(&p) {
                Ok(f) => f.sync_all().map_err(|e| ioc(&e)),
                Err(e) => Err(ioc(&e)),
            },
            // ZeroFS: a client fsync flushes the memtable to the object store.
            DescKind::Zerofs(_) => self
                .zfs()
                .block(move |fs| async move { fs.client_fsync().await })
                .map_err(ec),
        }
    }

    async fn sync_data(&mut self, fd: Resource<FsDescriptor>) -> Result<(), wt::ErrorCode> {
        self.sync(fd).await
    }

    async fn is_same_object(
        &mut self,
        a: Resource<FsDescriptor>,
        b: Resource<FsDescriptor>,
    ) -> bool {
        match (self.desc(&a), self.desc(&b)) {
            (Ok((_, DescKind::Zerofs(ia))), Ok((_, DescKind::Zerofs(ib)))) => ia == ib,
            (Ok((_, DescKind::Host(pa))), Ok((_, DescKind::Host(pb)))) => pa == pb,
            _ => false,
        }
    }

    async fn metadata_hash(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Zerofs(inode) => Ok(wt::MetadataHashValue {
                lower: inode,
                upper: 0,
            }),
            DescKind::Host(p) => {
                use std::os::unix::fs::MetadataExt;
                let md = std::fs::symlink_metadata(&p).map_err(|e| ioc(&e))?;
                Ok(wt::MetadataHashValue {
                    lower: md.ino(),
                    upper: md.dev(),
                })
            }
        }
    }

    async fn metadata_hash_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            let id = self
                .zfs()
                .block(move |fs| async move { walk(&fs, root, &sub).await })
                .map_err(ec)?;
            Ok(wt::MetadataHashValue {
                lower: id,
                upper: 0,
            })
        } else {
            use std::os::unix::fs::MetadataExt;
            let md = std::fs::symlink_metadata(self.router.host_os_path(&target))
                .map_err(|e| ioc(&e))?;
            Ok(wt::MetadataHashValue {
                lower: md.ino(),
                upper: md.dev(),
            })
        }
    }

    async fn advise(
        &mut self,
        fd: Resource<FsDescriptor>,
        _offset: u64,
        _len: u64,
        _advice: wt::Advice,
    ) -> Result<(), wt::ErrorCode> {
        // Advisory-only; a no-op is a valid implementation for both backends.
        self.desc(&fd)?;
        Ok(())
    }

    async fn set_times(
        &mut self,
        fd: Resource<FsDescriptor>,
        atim: wt::NewTimestamp,
        mtim: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        match self.desc(&fd)?.1 {
            DescKind::Host(p) => host_set_times(&p, atim, mtim),
            DescKind::Zerofs(inode) => {
                let sa = SetAttributes {
                    atime: to_settime(atim),
                    mtime: to_settime(mtim),
                    ..Default::default()
                };
                self.zfs()
                    .block(
                        move |fs| async move { fs.setattr(&creds(), inode, &sa).await.map(|_| ()) },
                    )
                    .map_err(ec)
            }
        }
    }

    async fn set_times_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
        atim: wt::NewTimestamp,
        mtim: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            let sa = SetAttributes {
                atime: to_settime(atim),
                mtime: to_settime(mtim),
                ..Default::default()
            };
            self.zfs()
                .block(move |fs| async move {
                    let id = walk(&fs, root, &sub).await?;
                    fs.setattr(&creds(), id, &sa).await.map(|_| ())
                })
                .map_err(ec)
        } else {
            host_set_times(&self.router.host_os_path(&target), atim, mtim)
        }
    }

    async fn link_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        _old_path_flags: wt::PathFlags,
        old_path: String,
        new_descriptor: Resource<FsDescriptor>,
        new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        let (obase, _) = self.desc(&fd)?;
        let (nbase, _) = self.desc(&new_descriptor)?;
        let old = resolve(&obase, &old_path);
        let new = resolve(&nbase, &new_path);
        match (self.router.is_zerofs(&old), self.router.is_zerofs(&new)) {
            (true, true) => {
                let os: Vec<String> = self.router.zerofs_subpath(&old).to_vec();
                let ns: Vec<String> = self.router.zerofs_subpath(&new).to_vec();
                let root = self.zerofs_root()?;
                self.zfs()
                    .block(move |fs| async move {
                        let fileid = walk(&fs, root, &os).await?;
                        let (nname, np) = ns.split_last().ok_or(FsError::InvalidArgument)?;
                        let ndir = walk(&fs, root, np).await?;
                        fs.link(&auth(), fileid, ndir, nname.as_bytes()).await
                    })
                    .map_err(ec)
            }
            (false, false) => std::fs::hard_link(
                self.router.host_os_path(&old),
                self.router.host_os_path(&new),
            )
            .map_err(|e| ioc(&e)),
            _ => Err(wt::ErrorCode::CrossDevice),
        }
    }

    // symlink/readlink ARE needed for a real rootfs boot: busybox's default
    // init does `busybox --install -s` (creates /bin/sh -> busybox symlinks),
    // and `exec sh` then resolves that symlink.
    async fn symlink_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        old_path: String,
        new_path: String,
    ) -> Result<(), wt::ErrorCode> {
        // WASI `symlink-at(old-path, new-path)`: create a symlink at `new-path`
        // (relative to `fd`) whose target contents are `old-path`.
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &new_path);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            self.zfs()
                .block(move |fs| async move {
                    let (name, parents) = sub.split_last().ok_or(FsError::InvalidArgument)?;
                    let dir = walk(&fs, root, parents).await?;
                    fs.symlink(
                        &creds(),
                        dir,
                        name.as_bytes(),
                        old_path.as_bytes(),
                        &SetAttributes::default(),
                    )
                    .await
                    .map(|_| ())
                })
                .map_err(ec)
        } else {
            std::os::unix::fs::symlink(&old_path, self.router.host_os_path(&target))
                .map_err(|e| ioc(&e))
        }
    }

    async fn readlink_at(
        &mut self,
        fd: Resource<FsDescriptor>,
        path: String,
    ) -> Result<String, wt::ErrorCode> {
        let (base, _) = self.desc(&fd)?;
        let target = resolve(&base, &path);
        if self.router.is_zerofs(&target) {
            let sub: Vec<String> = self.router.zerofs_subpath(&target).to_vec();
            let root = self.zerofs_root()?;
            self.zfs()
                .block(move |fs| async move {
                    let id = walk(&fs, root, &sub).await?;
                    match fs.inode_store.get(id).await? {
                        Inode::Symlink(s) => Ok(String::from_utf8_lossy(&s.target).into_owned()),
                        _ => Err(FsError::InvalidArgument),
                    }
                })
                .map_err(ec)
        } else {
            std::fs::read_link(self.router.host_os_path(&target))
                .map(|p| p.to_string_lossy().into_owned())
                .map_err(|e| ioc(&e))
        }
    }

    // ---- streams: the whole point. These return wasmtime-wasi's OWN
    // DynInputStream/DynOutputStream resources, shared with wasi:http. ----
    async fn read_via_stream(
        &mut self,
        fd: Resource<FsDescriptor>,
        offset: u64,
    ) -> Result<Resource<DynInputStream>, wt::ErrorCode> {
        // Read all bytes from `offset` up front and hand back a MemoryInputPipe
        // (a wasmtime-wasi InputStream), so the returned resource IS a
        // wasmtime-wasi io/streams input-stream (shared with wasi:http).
        let bytes = match self.desc(&fd)?.1 {
            DescKind::Host(p) => {
                use std::os::unix::fs::FileExt;
                let f = std::fs::File::open(&p).map_err(|e| ioc(&e))?;
                let total = f.metadata().map_err(|e| ioc(&e))?.len();
                let start = offset.min(total);
                let mut buf = vec![0u8; (total - start) as usize];
                f.read_exact_at(&mut buf, start).map_err(|e| ioc(&e))?;
                buf
            }
            DescKind::Zerofs(inode) => self
                .zfs()
                .block(move |fs| async move {
                    let mut buf = Vec::new();
                    let mut off = offset;
                    loop {
                        let (data, eof) = fs.read_file(&auth(), inode, off, 65536).await?;
                        off += data.len() as u64;
                        let empty = data.is_empty();
                        buf.extend_from_slice(&data);
                        if eof || empty {
                            break;
                        }
                    }
                    Ok::<_, FsError>(buf)
                })
                .map_err(ec)?,
        };
        let reader: DynInputStream = Box::new(wasmtime_wasi::p2::pipe::MemoryInputPipe::new(bytes));
        self.table.push(reader).map_err(|_| wt::ErrorCode::Io)
    }

    async fn write_via_stream(
        &mut self,
        fd: Resource<FsDescriptor>,
        offset: u64,
    ) -> Result<Resource<DynOutputStream>, wt::ErrorCode> {
        let writer: DynOutputStream = match self.desc(&fd)?.1 {
            DescKind::Host(p) => Box::new(HostOutputStream::new(p, offset, false)),
            DescKind::Zerofs(inode) => {
                Box::new(ZfsOutputStream::new(self.zfs(), inode, offset, false))
            }
        };
        self.table.push(writer).map_err(|_| wt::ErrorCode::Io)
    }

    async fn append_via_stream(
        &mut self,
        fd: Resource<FsDescriptor>,
    ) -> Result<Resource<DynOutputStream>, wt::ErrorCode> {
        let writer: DynOutputStream = match self.desc(&fd)?.1 {
            DescKind::Host(p) => Box::new(HostOutputStream::new(p, 0, true)),
            DescKind::Zerofs(inode) => Box::new(ZfsOutputStream::new(self.zfs(), inode, 0, true)),
        };
        self.table.push(writer).map_err(|_| wt::ErrorCode::Io)
    }

    async fn drop(&mut self, fd: Resource<FsDescriptor>) -> wasmtime::Result<()> {
        self.table.delete(fd)?;
        Ok(())
    }
}

impl HostState {
    /// The ZeroFS inode of the subtree root (the inode corresponding to the
    /// guest path `zerofs_prefix`). In legacy mode this is ZeroFS root inode 0.
    /// Created on first use if absent.
    ///
    /// NOT `async`: it only drives the synchronous `ZfsHandle::block` (which
    /// blocks the calling thread on the worker), so keeping it sync avoids
    /// holding a `&HostState` borrow across an await point -- which would make
    /// the enclosing `HostDescriptor` futures non-`Send` (they must be `Send`).
    fn zerofs_root(&self) -> Result<InodeId, wt::ErrorCode> {
        if self.router.host_root.is_none() {
            return Ok(ROOT);
        }
        let prefix = self.router.zerofs_prefix.clone();
        self.zfs()
            .block(move |fs| async move {
                let path = format!("/{}", prefix.join("/"));
                ensure_dir(&fs, &path).await
            })
            .map_err(ec)
    }

    /// Remove a file or directory entry under the ZeroFS subtree. Sync for the
    /// same `Send` reason as [`Self::zerofs_root`].
    fn zerofs_remove(&self, target: &[String]) -> Result<(), wt::ErrorCode> {
        let sub: Vec<String> = self.router.zerofs_subpath(target).to_vec();
        let root = self.zerofs_root()?;
        self.zfs()
            .block(move |fs| async move {
                let (name, parents) = sub.split_last().ok_or(FsError::InvalidArgument)?;
                let dir = walk(&fs, root, parents).await?;
                fs.remove(&auth(), dir, name.as_bytes()).await
            })
            .map_err(ec)
    }
}

/// Convert a WASI `new-timestamp` to a ZeroFS `SetTime`.
pub(crate) fn to_settime(t: wt::NewTimestamp) -> zerofs::fs::types::SetTime {
    use zerofs::fs::types::SetTime;
    match t {
        wt::NewTimestamp::NoChange => SetTime::NoChange,
        wt::NewTimestamp::Now => SetTime::SetToServerTime,
        wt::NewTimestamp::Timestamp(dt) => SetTime::SetToClientTime(Timestamp {
            seconds: dt.seconds,
            nanoseconds: dt.nanoseconds,
        }),
    }
}

/// Apply `set-times` to a real host path via `utimensat` (through the `libc`
/// crate); `now`/`no-change` map to the UTIME_NOW/UTIME_OMIT sentinels.
pub(crate) fn host_set_times(
    path: &StdPath,
    atim: wt::NewTimestamp,
    mtim: wt::NewTimestamp,
) -> Result<(), wt::ErrorCode> {
    use std::os::unix::ffi::OsStrExt;
    fn spec(t: wt::NewTimestamp) -> libc::timespec {
        match t {
            wt::NewTimestamp::NoChange => libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            wt::NewTimestamp::Now => libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_NOW,
            },
            wt::NewTimestamp::Timestamp(dt) => libc::timespec {
                tv_sec: dt.seconds as libc::time_t,
                tv_nsec: dt.nanoseconds as _,
            },
        }
    }
    let times = [spec(atim), spec(mtim)];
    let c =
        std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| wt::ErrorCode::Invalid)?;
    // SAFETY: `c` is a valid NUL-terminated path; `times` is a 2-element array.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c.as_ptr(),
            times.as_ptr(),
            0, // follow symlinks (WASI set-times follows by default)
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(ioc(&std::io::Error::last_os_error()))
    }
}

// ---- directory-entry-stream ----
impl wt::HostDirectoryEntryStream for HostState {
    async fn read_directory_entry(
        &mut self,
        s: Resource<ZfsDirStream>,
    ) -> Result<Option<wt::DirectoryEntry>, wt::ErrorCode> {
        let s = self.table.get(&s).map_err(|_| wt::ErrorCode::Io)?;
        Ok(s.entries.borrow_mut().pop_front())
    }

    async fn drop(&mut self, s: Resource<ZfsDirStream>) -> wasmtime::Result<()> {
        self.table.delete(s)?;
        Ok(())
    }
}
