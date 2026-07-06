//! Host that attaches ZeroFS to a wasip2 guest via HOST-provided
//! `wasi:filesystem`, so a guest that ALSO uses `wasi:http` works -- which pure
//! `wac` composition cannot do.
//!
//! The host provides:
//!   * ALL of wasmtime-wasi EXCEPT `wasi:filesystem` (io/streams/cli/clocks/
//!     random are host-owned), added per-interface so we can skip filesystem;
//!   * `wasi:http` via wasmtime-wasi-http;
//!   * a CUSTOM `wasi:filesystem/{types,preopens}` backed by NATIVE ZeroFS.
//!
//! The custom filesystem's stream types ARE wasmtime-wasi's io/streams (via
//! bindgen `with`), so the `input-stream`/`output-stream` returned by
//! `read/write-via-stream` share resource identity with `wasi:http`'s streams.
//! That shared identity is precisely what blocks `wac` composition and what this
//! host resolves.
//!
//! Object store: in-memory by default, real S3 (AmazonS3) when `ZEROFS_S3_*`
//! env is set -- same wiring as `host/src/main.rs`.

mod streams;
mod zfs;

use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::bindings::Command;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::{WasiHttpCtxView, WasiHttpView};
use wasmtime_wasi_http::WasiHttpCtx;

use wasmtime_wasi_io::streams::{DynInputStream, DynOutputStream};

use zerofs::fs::errors::FsError;
use zerofs::fs::inode::{Inode, InodeId};
use zerofs::fs::permissions::Credentials;
use zerofs::fs::types::{AuthContext, FileType, SetAttributes, SetSize, Timestamp};

use crate::streams::{HostOutputStream, ZfsOutputStream};
use crate::zfs::ZfsHandle;

// Custom wasi:filesystem host bindings. The `with` mapping ties the filesystem's
// io/streams + clocks types to wasmtime-wasi's, so returned streams share
// resource identity with wasi:http. Descriptor / directory-entry-stream are our
// own host resource types.
wasmtime::component::bindgen!({
    path: "wit",
    world: "fs-provider",
    imports: { default: async },
    require_store_data_send: true,
    with: {
        "wasi:io/error": wasmtime_wasi::p2::bindings::io::error,
        "wasi:io/poll": wasmtime_wasi::p2::bindings::io::poll,
        "wasi:io/streams": wasmtime_wasi::p2::bindings::io::streams,
        "wasi:clocks/wall-clock": wasmtime_wasi::p2::bindings::clocks::wall_clock,
        "wasi:filesystem/types.descriptor": FsDescriptor,
        "wasi:filesystem/types.directory-entry-stream": ZfsDirStream,
    },
});

use wasi::filesystem::preopens as wp;
use wasi::filesystem::types as wt;

const ROOT: InodeId = 0;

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

fn components(path: &str) -> Vec<&str> {
    path.split('/').filter(|c| !c.is_empty()).collect()
}

/// Map a ZeroFS `FsError` to a wasi `error-code`.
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
    fs.setattr(&creds(), inode, &SetAttributes::default()).await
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
    parents: &[String],
) -> Result<InodeId, FsError> {
    let c = creds();
    let mut dir = base;
    for p in parents {
        dir = fs.lookup(&c, dir, p.as_bytes()).await?;
    }
    Ok(dir)
}

/// Which backend a descriptor is served from.
///
/// A routing descriptor carries both its guest-absolute path (used to re-route
/// path-relative ops like `open-at` when they cross into the ZeroFS subtree) and
/// the concrete backend handle it currently resolves to.
pub enum Backend {
    /// Served from the real host filesystem at this absolute OS path.
    Host(PathBuf),
    /// Served from native ZeroFS at this inode.
    Zerofs(InodeId),
}

/// A descriptor is a handle onto EITHER a real host path or a ZeroFS inode,
/// plus the guest-absolute path it represents (so children can be re-routed).
pub struct FsDescriptor {
    /// Guest-absolute path components (normalized, no `.`/`..`/empty), e.g.
    /// `["workspace", "out.txt"]`. Empty means the guest root `/`.
    guest_path: Vec<String>,
    backend: Backend,
}

/// A snapshot of a directory's entries, consumed one at a time.
pub struct ZfsDirStream {
    entries: std::cell::RefCell<std::collections::VecDeque<wt::DirectoryEntry>>,
}

/// Routing policy: a fast host-backed base, with one guest-path subtree served
/// from ZeroFS.
#[derive(Clone)]
struct Router {
    /// The real host directory serving everything OUTSIDE the ZeroFS subtree.
    /// `None` = legacy all-ZeroFS mode (`V86_FS_HOST_ROOT` unset): every path is
    /// ZeroFS-backed and the guest root maps to ZeroFS inode 0.
    host_root: Option<PathBuf>,
    /// Guest-path components of the ZeroFS-backed subtree prefix (e.g.
    /// `["workspace"]`). Only meaningful when `host_root` is `Some`.
    zerofs_prefix: Vec<String>,
}

impl Router {
    /// True if `guest_path` is at or below the ZeroFS subtree prefix.
    fn is_zerofs(&self, guest_path: &[String]) -> bool {
        if self.host_root.is_none() {
            return true; // legacy: everything is ZeroFS
        }
        let p = &self.zerofs_prefix;
        guest_path.len() >= p.len() && guest_path[..p.len()] == p[..]
    }

    /// The ZeroFS-relative path of `guest_path` (strips the subtree prefix). In
    /// legacy mode there is no prefix, so the whole guest path is returned.
    fn zerofs_subpath<'a>(&self, guest_path: &'a [String]) -> &'a [String] {
        if self.host_root.is_none() {
            guest_path
        } else {
            &guest_path[self.zerofs_prefix.len()..]
        }
    }

    /// The real OS path for a host-backed `guest_path`.
    fn host_os_path(&self, guest_path: &[String]) -> PathBuf {
        let mut p = self.host_root.clone().unwrap_or_default();
        for c in guest_path {
            p.push(c);
        }
        p
    }
}

/// Normalize a base guest path + a relative path into guest-absolute
/// components, resolving `.`/`..` (`..` cannot escape the guest root).
fn resolve(base: &[String], path: &str) -> Vec<String> {
    let mut out: Vec<String> = if path.starts_with('/') {
        Vec::new()
    } else {
        base.to_vec()
    };
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c.to_string()),
        }
    }
    out
}

struct HostState {
    wasi: WasiCtx,
    http: WasiHttpCtx,
    hooks: DefaultHooks,
    table: ResourceTable,
    zfs: ZfsHandle,
    router: Router,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wasmtime_wasi_io::IoView for HostState {
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

impl WasiHttpView for HostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.hooks,
        }
    }
}

/// Stateless default `wasi:http` hooks (the crate's default behavior).
struct DefaultHooks;
impl wasmtime_wasi_http::p2::WasiHttpHooks for DefaultHooks {}

impl HostState {
    fn zfs(&self) -> ZfsHandle {
        self.zfs.clone()
    }

    /// Resolve a descriptor resource, cloning the fields we need. Maps a
    /// stale/invalid handle to `bad-descriptor` (these methods return the WIT
    /// `result<_, error-code>`, so table errors can't `?`-propagate as traps).
    fn desc(&self, fd: &Resource<FsDescriptor>) -> Result<(Vec<String>, DescKind), wt::ErrorCode> {
        let d = self
            .table
            .get(fd)
            .map_err(|_| wt::ErrorCode::BadDescriptor)?;
        let kind = match &d.backend {
            Backend::Host(p) => DescKind::Host(p.clone()),
            Backend::Zerofs(i) => DescKind::Zerofs(*i),
        };
        Ok((d.guest_path.clone(), kind))
    }
}

/// A cloned, table-independent view of a descriptor's backend.
#[derive(Clone)]
enum DescKind {
    Host(PathBuf),
    Zerofs(InodeId),
}

/// Map a `std::io::Error` to a wasi `error-code`.
fn ioc(e: &std::io::Error) -> wt::ErrorCode {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => wt::ErrorCode::NoEntry,
        AlreadyExists => wt::ErrorCode::Exist,
        PermissionDenied => wt::ErrorCode::NotPermitted,
        _ => match e.raw_os_error() {
            Some(libc::ENOTDIR) => wt::ErrorCode::NotDirectory,
            Some(libc::EISDIR) => wt::ErrorCode::IsDirectory,
            Some(libc::ENOTEMPTY) => wt::ErrorCode::NotEmpty,
            Some(libc::ENOSPC) => wt::ErrorCode::InsufficientSpace,
            Some(libc::ENAMETOOLONG) => wt::ErrorCode::NameTooLong,
            _ => wt::ErrorCode::Io,
        },
    }
}

/// Map host `std::fs::FileType` to a wasi `descriptor-type`.
fn host_dtype(ft: std::fs::FileType) -> wt::DescriptorType {
    if ft.is_dir() {
        wt::DescriptorType::Directory
    } else if ft.is_symlink() {
        wt::DescriptorType::SymbolicLink
    } else if ft.is_file() {
        wt::DescriptorType::RegularFile
    } else {
        wt::DescriptorType::Unknown
    }
}

fn host_stat(md: &std::fs::Metadata) -> wt::DescriptorStat {
    use std::os::unix::fs::MetadataExt;
    let dt = |s: i64, n: i64| wt::Datetime {
        seconds: s.max(0) as u64,
        nanoseconds: n.max(0) as u32,
    };
    wt::DescriptorStat {
        type_: host_dtype(md.file_type()),
        link_count: md.nlink(),
        size: md.len(),
        data_access_timestamp: Some(dt(md.atime(), md.atime_nsec())),
        data_modification_timestamp: Some(dt(md.mtime(), md.mtime_nsec())),
        status_change_timestamp: Some(dt(md.ctime(), md.ctime_nsec())),
    }
}

// ---- preopens ----
impl wp::Host for HostState {
    async fn get_directories(&mut self) -> Vec<(Resource<FsDescriptor>, String)> {
        // The guest root "/" maps to the host root when one is configured (fast
        // path serving kernel/rootfs), else to ZeroFS inode 0 (legacy mode).
        let backend = match &self.router.host_root {
            Some(root) => Backend::Host(root.clone()),
            None => Backend::Zerofs(ROOT),
        };
        let fd = self
            .table
            .push(FsDescriptor {
                guest_path: Vec::new(),
                backend,
            })
            .expect("push root descriptor");
        vec![(fd, "/".to_string())]
    }
}

// ---- types (top-level) ----
impl wt::Host for HostState {
    async fn filesystem_error_code(
        &mut self,
        _err: Resource<wasmtime::Error>,
    ) -> Option<wt::ErrorCode> {
        // Our stream errors are plain `wasmtime::Error`; we don't carry a
        // structured FsError through them, so report none (the guest treats the
        // originating stream error as a generic failure).
        None
    }
}

// ---- descriptor ----
//
// Every method dispatches on the descriptor's backend: Host ops go through
// `std::fs` against the real host root (fast, and never touch ZeroFS), Zerofs
// ops go through the native ZeroFS worker. Path-relative ops (`open-at`,
// `stat-at`, `create-directory-at`, `*-at`, ...) recompute the child's
// guest-absolute path and re-route: a Host descriptor crossing INTO the ZeroFS
// subtree prefix switches to a Zerofs descriptor, and vice-versa.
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
fn to_settime(t: wt::NewTimestamp) -> zerofs::fs::types::SetTime {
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
fn host_set_times(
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

/// Pick the object store backend: real S3 if `ZEROFS_S3_BUCKET` is set, else
/// in-memory. (Same wiring as host/src/main.rs.)
fn make_store() -> Result<(Arc<dyn object_store::ObjectStore>, String)> {
    if let Ok(bucket) = std::env::var("ZEROFS_S3_BUCKET") {
        let mut b = object_store::aws::AmazonS3Builder::new()
            .with_bucket_name(&bucket)
            .with_virtual_hosted_style_request(false); // path-style (MinIO)
        if let Ok(ep) = std::env::var("ZEROFS_S3_ENDPOINT") {
            b = b.with_endpoint(ep).with_allow_http(true);
        }
        if let Ok(r) = std::env::var("ZEROFS_S3_REGION") {
            b = b.with_region(r);
        }
        if let Ok(k) = std::env::var("AWS_ACCESS_KEY_ID") {
            b = b.with_access_key_id(k);
        }
        if let Ok(s) = std::env::var("AWS_SECRET_ACCESS_KEY") {
            b = b.with_secret_access_key(s);
        }
        Ok((Arc::new(b.build()?), format!("S3 bucket {bucket:?}")))
    } else {
        Ok((
            Arc::new(object_store::memory::InMemory::new()),
            "in-memory".to_string(),
        ))
    }
}

/// Add all of wasmtime-wasi's p2 interfaces EXCEPT `wasi:filesystem`
/// (io/streams/cli/clocks/random are host-owned; filesystem is our custom one).
/// Mirrors wasmtime-wasi's own `add_to_linker_async` minus the two
/// `filesystem::{types,preopens}` adds, so nothing else provides filesystem and
/// there is exactly ONE `input-stream`/`output-stream` resource type across
/// io/streams, http, and our custom filesystem.
fn add_wasi_except_filesystem(linker: &mut Linker<HostState>) -> Result<()> {
    use wasmtime_wasi::cli::{WasiCli, WasiCliView};
    use wasmtime_wasi::clocks::{WasiClocks, WasiClocksView};
    use wasmtime_wasi::p2::bindings::{cli, clocks, random, sockets};
    use wasmtime_wasi::random::{WasiRandom, WasiRandomView};
    use wasmtime_wasi::sockets::{WasiSockets, WasiSocketsView};

    // io/error, io/poll, io/streams (host-owned; shared with http + our fs).
    wasmtime_wasi_io::add_to_linker_async(linker)
        .map_err(anyhow::Error::from)
        .context("add wasi:io")?;

    let l = linker;
    // clocks
    clocks::wall_clock::add_to_linker::<_, WasiClocks>(l, <HostState as WasiClocksView>::clocks)?;
    clocks::monotonic_clock::add_to_linker::<_, WasiClocks>(
        l,
        <HostState as WasiClocksView>::clocks,
    )?;
    // random
    random::random::add_to_linker::<_, WasiRandom>(l, <HostState as WasiRandomView>::random)?;
    random::insecure::add_to_linker::<_, WasiRandom>(l, <HostState as WasiRandomView>::random)?;
    random::insecure_seed::add_to_linker::<_, WasiRandom>(
        l,
        <HostState as WasiRandomView>::random,
    )?;
    // cli (stdio/env/exit/terminal)
    cli::exit::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::environment::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::stdin::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::stdout::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::stderr::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::terminal_input::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::terminal_output::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::terminal_stdin::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::terminal_stdout::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    cli::terminal_stderr::add_to_linker::<_, WasiCli>(l, <HostState as WasiCliView>::cli)?;
    // sockets (network/instance-network/tcp{,-create-socket}/udp{,-create-socket}).
    // v86 imports these @0.2.9; without them the guest won't instantiate. The
    // tcp/udp add_to_linker calls are the async ones (start-bind/connect/send).
    // We do NOT add ip-name-lookup: this v86 build does not import it, and the
    // default WasiSocketsCtx leaves name lookup disabled anyway.
    let net_opts = sockets::network::LinkOptions::default();
    sockets::network::add_to_linker::<_, WasiSockets>(
        l,
        &net_opts,
        <HostState as WasiSocketsView>::sockets,
    )?;
    sockets::instance_network::add_to_linker::<_, WasiSockets>(
        l,
        <HostState as WasiSocketsView>::sockets,
    )?;
    sockets::tcp_create_socket::add_to_linker::<_, WasiSockets>(
        l,
        <HostState as WasiSocketsView>::sockets,
    )?;
    sockets::tcp::add_to_linker::<_, WasiSockets>(l, <HostState as WasiSocketsView>::sockets)?;
    sockets::udp_create_socket::add_to_linker::<_, WasiSockets>(
        l,
        <HostState as WasiSocketsView>::sockets,
    )?;
    sockets::udp::add_to_linker::<_, WasiSockets>(l, <HostState as WasiSocketsView>::sockets)?;
    Ok(())
}

/// Ensure a directory exists at `path` (guest-absolute), creating every missing
/// component. Returns the directory's inode. Idempotent.
async fn ensure_dir(fs: &zerofs::fs::ZeroFS, path: &str) -> Result<InodeId, FsError> {
    let c = creds();
    let mut dir = ROOT;
    for comp in components(path) {
        dir = match fs.lookup(&c, dir, comp.as_bytes()).await {
            Ok(id) => id,
            Err(_) => {
                fs.mkdir(&c, dir, comp.as_bytes(), &SetAttributes::default())
                    .await?
                    .0
            }
        };
    }
    Ok(dir)
}

/// Write `data` to the guest-absolute file `path`, creating parent directories
/// and the file as needed, then truncating+overwriting. Used to seed ZeroFS with
/// the kernel bzImage + busybox before booting v86.
async fn write_file(fs: &zerofs::fs::ZeroFS, path: &str, data: &[u8]) -> Result<(), FsError> {
    let c = creds();
    let comps: Vec<String> = components(path).into_iter().map(String::from).collect();
    let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
    let parent_path = format!("/{}", parents.join("/"));
    let dir = ensure_dir(fs, &parent_path).await?;
    let inode = match fs.lookup(&c, dir, name.as_bytes()).await {
        Ok(id) => {
            let sa = SetAttributes {
                size: SetSize::Set(0),
                ..Default::default()
            };
            fs.setattr(&c, id, &sa).await?;
            id
        }
        Err(_) => {
            fs.create(&c, dir, name.as_bytes(), &SetAttributes::default())
                .await?
                .0
        }
    };
    // Write in chunks; ZeroFS buffers until fsync.
    let mut off = 0u64;
    for chunk in data.chunks(1 << 20) {
        fs.write(&auth(), inode, off, &Bytes::copy_from_slice(chunk))
            .await?;
        off += chunk.len() as u64;
    }
    Ok(())
}

/// Create a symlink at guest-absolute `link` pointing to `target` (the link's
/// text contents), creating parent directories as needed. Idempotent-ish:
/// replaces an existing entry of the same name.
async fn make_symlink(fs: &zerofs::fs::ZeroFS, link: &str, target: &str) -> Result<(), FsError> {
    let c = creds();
    let comps: Vec<String> = components(link).into_iter().map(String::from).collect();
    let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
    let parent_path = format!("/{}", parents.join("/"));
    let dir = ensure_dir(fs, &parent_path).await?;
    if fs.lookup(&c, dir, name.as_bytes()).await.is_ok() {
        let _ = fs.remove(&auth(), dir, name.as_bytes()).await;
    }
    fs.symlink(
        &c,
        dir,
        name.as_bytes(),
        target.as_bytes(),
        &SetAttributes::default(),
    )
    .await
    .map(|_| ())
}

/// Seed ZeroFS with busybox symlinks under `V86_FS_SYMLINK`, a `;`-separated
/// list of `link->target` pairs. v86's virtio-fs device does NOT implement the
/// FUSE_SYMLINK opcode, so `busybox --install -s` inside the guest silently
/// fails to create /bin/sh etc.; we must pre-seed them host-side (ZeroFS DOES
/// support symlinks) so init's `exec sh` resolves.
fn preload_symlinks(zfs: &ZfsHandle, spec: &str) -> Result<()> {
    let mut links: Vec<(String, String)> = Vec::new();
    for pair in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (link, target) = pair
            .split_once("->")
            .with_context(|| format!("bad V86_FS_SYMLINK entry {pair:?} (want link->target)"))?;
        links.push((link.trim().to_string(), target.trim().to_string()));
    }
    if links.is_empty() {
        return Ok(());
    }
    let n = links.len();
    zfs.block(move |fs| async move {
        for (link, target) in &links {
            make_symlink(&fs, link, target)
                .await
                .map_err(|e| format!("symlink {link} -> {target}: {e:?}"))?;
        }
        fs.client_fsync()
            .await
            .map_err(|e| format!("fsync: {e:?}"))?;
        Ok::<(), String>(())
    })
    .map_err(|e| anyhow::anyhow!("preload symlinks into ZeroFS failed: {e}"))?;
    println!("[v86-fs-host] preloaded {n} symlink(s) + fsynced");
    Ok(())
}

/// Copy native host files into ZeroFS at the paths v86 will read them from, then
/// fsync so everything is durable in the object store. Spec is a `;`-separated
/// list of `host_path=guest_path` pairs from `V86_FS_PRELOAD`.
fn preload(zfs: &ZfsHandle, spec: &str) -> Result<()> {
    let mut jobs: Vec<(String, Vec<u8>)> = Vec::new();
    for pair in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (host, guest) = pair
            .split_once('=')
            .with_context(|| format!("bad V86_FS_PRELOAD entry {pair:?} (want host=guest)"))?;
        let data = std::fs::read(host).with_context(|| format!("reading preload file {host}"))?;
        println!(
            "[v86-fs-host] preload {} -> {} ({} bytes)",
            host,
            guest,
            data.len()
        );
        jobs.push((guest.to_string(), data));
    }
    if jobs.is_empty() {
        return Ok(());
    }
    zfs.block(move |fs| async move {
        for (guest, data) in &jobs {
            write_file(&fs, guest, data)
                .await
                .map_err(|e| format!("write {guest}: {e:?}"))?;
        }
        fs.client_fsync()
            .await
            .map_err(|e| format!("fsync: {e:?}"))?;
        Ok::<(), String>(())
    })
    .map_err(|e| anyhow::anyhow!("preload into ZeroFS failed: {e}"))?;
    println!("[v86-fs-host] preload complete + fsynced");
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .context("usage: v86-fs-host <consumer.wasm>")?;

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {wasm_path}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_wasi_except_filesystem(&mut linker)?;
    // Our custom wasi:filesystem, backed by native ZeroFS. Add ONLY the two
    // filesystem interfaces (NOT the whole `FsProvider` world, which would also
    // try to re-add io/clocks -- those are already host-owned via wasmtime-wasi).
    wasi::filesystem::types::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding wasi:filesystem/types")?;
    wasi::filesystem::preopens::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding wasi:filesystem/preopens")?;
    // wasi:http (needs the async linker); add ONLY the http interfaces since we
    // already added the rest of wasi above.
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi:http")?;

    let (store, backend) = make_store()?;
    println!("[v86-fs-host] object-store backend: {backend}");
    let zfs = ZfsHandle::spawn(store).context("spawn ZeroFS")?;

    // Build the routing policy from env.
    //   V86_FS_HOST_ROOT   -- a real host directory serving everything OUTSIDE
    //                         the ZeroFS subtree (fast; holds kernel/rootfs).
    //                         Unset => legacy all-ZeroFS mode (unchanged).
    //   V86_FS_ZEROFS_SUBTREE -- guest-path prefix served from ZeroFS
    //                            (default "/workspace"). Created if absent.
    let router = match std::env::var("V86_FS_HOST_ROOT") {
        Ok(root) if !root.is_empty() => {
            let host_root = PathBuf::from(&root);
            if !host_root.is_dir() {
                anyhow::bail!("V86_FS_HOST_ROOT {root:?} is not an existing directory");
            }
            let subtree =
                std::env::var("V86_FS_ZEROFS_SUBTREE").unwrap_or_else(|_| "/workspace".to_string());
            let zerofs_prefix: Vec<String> =
                components(&subtree).into_iter().map(String::from).collect();
            if zerofs_prefix.is_empty() {
                anyhow::bail!(
                    "V86_FS_ZEROFS_SUBTREE must be a non-root guest path (e.g. /workspace)"
                );
            }
            // Create the ZeroFS subtree so opens under it always find a dir.
            let prefix_for_init = zerofs_prefix.clone();
            zfs.block(move |fs| async move {
                let path = format!("/{}", prefix_for_init.join("/"));
                ensure_dir(&fs, &path).await.map(|_| ()).ok();
                fs.client_fsync().await.ok();
            });
            println!(
                "[v86-fs-host] routing: host-root {root:?} (fast) + ZeroFS subtree /{}",
                zerofs_prefix.join("/")
            );
            Router {
                host_root: Some(host_root),
                zerofs_prefix,
            }
        }
        _ => {
            println!("[v86-fs-host] routing: all-ZeroFS (V86_FS_HOST_ROOT unset)");
            Router {
                host_root: None,
                zerofs_prefix: Vec::new(),
            }
        }
    };

    // Seed ZeroFS with the kernel + rootfs bits v86 reads (bzImage, busybox),
    // before we boot it. In all-ZeroFS mode our custom wasi:filesystem is v86's
    // ONLY filesystem, so everything the guest reads must already live in ZeroFS.
    // (In routing mode kernel/rootfs come from V86_FS_HOST_ROOT instead, and
    // preload targets the ZeroFS subtree only.)
    if let Ok(spec) = std::env::var("V86_FS_PRELOAD") {
        preload(&zfs, &spec)?;
    }
    if let Ok(spec) = std::env::var("V86_FS_SYMLINK") {
        preload_symlinks(&zfs, &spec)?;
    }

    // Keep a handle so we can fsync ZeroFS after the guest exits. v86's virtio-fs
    // device answers FUSE_FSYNC/FLUSH/SYNCFS with a bare OK -- it does NOT forward
    // them to the host filesystem -- so a guest `sync` never reaches ZeroFS. To
    // make guest-written data durable in the object store (the persistence proof),
    // the host must fsync on exit when asked.
    let zfs_for_sync = zfs.clone();

    let state = HostState {
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .inherit_stdin()
            .inherit_env()
            // Grant TCP+UDP to the guest (mirrors v86 run.sh `-S inherit-network`).
            // ip-name-lookup stays denied (this v86 build doesn't import it).
            .inherit_network()
            .args(&["fshost-consumer"])
            .build(),
        http: WasiHttpCtx::new(),
        hooks: DefaultHooks,
        table: ResourceTable::new(),
        zfs,
        router,
    };
    let mut store_cell = Store::new(&engine, state);

    // Instantiate the consumer as a wasi:cli command and run it. If this
    // instantiation succeeds, the custom wasi:filesystem + wasi:http coexist
    // WITHOUT a resource-type conflict -- the critical validation.
    let command = Command::instantiate_async(&mut store_cell, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating fs+http command component")?;
    println!(
        "[v86-fs-host] instantiated OK: custom wasi:filesystem + wasi:http coexist \
         (no io/streams resource conflict)"
    );

    let run = command
        .wasi_cli_run()
        .call_run(&mut store_cell)
        .await
        .map_err(anyhow::Error::from)
        .context("calling wasi:cli/run")?;
    match run {
        Ok(()) => println!("[v86-fs-host] guest wasi:cli/run returned Ok"),
        Err(()) => anyhow::bail!("guest wasi:cli/run returned Err"),
    }

    // Flush ZeroFS so anything the guest wrote is durable in the object store
    // before we exit (see comment where `zfs_for_sync` is created).
    if std::env::var("V86_FS_SYNC_ON_EXIT").is_ok() {
        zfs_for_sync.block(|fs| async move { fs.client_fsync().await.ok() });
        println!("[v86-fs-host] fsynced ZeroFS on exit (guest writes now durable)");
    }

    println!("[v86-fs-host] OK ({backend})");
    Ok(())
}
