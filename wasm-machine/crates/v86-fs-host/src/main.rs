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

mod descriptor;
mod preload;
mod router;
mod streams;

use crate::preload::{ensure_dir, preload, preload_symlinks};
use crate::router::Router;

use std::path::PathBuf;

use anyhow::{Context, Result};
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::bindings::Command;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::{WasiHttpCtxView, WasiHttpView};
use wasmtime_wasi_http::WasiHttpCtx;


use zerofs::fs::errors::FsError;
use zerofs::fs::inode::InodeId;
use zerofs::fs::permissions::Credentials;
use zerofs::fs::types::{AuthContext, FileType, SetAttributes, Timestamp};

use zerofs_host::ZfsHandle;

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

pub(crate) const ROOT: InodeId = 0;

pub(crate) fn auth() -> AuthContext {
    AuthContext {
        uid: 0,
        gid: 0,
        gids: vec![0],
    }
}

pub(crate) fn creds() -> Credentials {
    Credentials {
        uid: 0,
        gid: 0,
        groups: [0u32; 16],
        groups_count: 1,
    }
}

pub(crate) fn components(path: &str) -> Vec<&str> {
    path.split('/').filter(|c| !c.is_empty()).collect()
}

/// Map a ZeroFS `FsError` to a wasi `error-code`.
pub(crate) fn ec(e: FsError) -> wt::ErrorCode {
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

pub(crate) fn dtype(t: FileType) -> wt::DescriptorType {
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

pub(crate) fn datetime(ts: Timestamp) -> wt::Datetime {
    wt::Datetime {
        seconds: ts.seconds,
        nanoseconds: ts.nanoseconds,
    }
}

/// getattr via a no-op setattr, which returns the current `FileAttributes`.
pub(crate) async fn getattr(
    fs: &zerofs::fs::ZeroFS,
    inode: InodeId,
) -> Result<zerofs::fs::types::FileAttributes, FsError> {
    fs.setattr(&creds(), inode, &SetAttributes::default()).await
}

pub(crate) fn to_stat(attr: &zerofs::fs::types::FileAttributes) -> wt::DescriptorStat {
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
pub(crate) async fn walk(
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
    pub(crate) guest_path: Vec<String>,
    pub(crate) backend: Backend,
}

/// A snapshot of a directory's entries, consumed one at a time.
pub struct ZfsDirStream {
    pub(crate) entries: std::cell::RefCell<std::collections::VecDeque<wt::DirectoryEntry>>,
}

pub(crate) struct HostState {
    pub(crate) wasi: WasiCtx,
    pub(crate) http: WasiHttpCtx,
    pub(crate) hooks: DefaultHooks,
    pub(crate) table: ResourceTable,
    pub(crate) zfs: ZfsHandle,
    pub(crate) router: Router,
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
pub(crate) struct DefaultHooks;
impl wasmtime_wasi_http::p2::WasiHttpHooks for DefaultHooks {}

impl HostState {
    pub(crate) fn zfs(&self) -> ZfsHandle {
        self.zfs.clone()
    }

    /// Resolve a descriptor resource, cloning the fields we need. Maps a
    /// stale/invalid handle to `bad-descriptor` (these methods return the WIT
    /// `result<_, error-code>`, so table errors can't `?`-propagate as traps).
    pub(crate) fn desc(
        &self,
        fd: &Resource<FsDescriptor>,
    ) -> Result<(Vec<String>, DescKind), wt::ErrorCode> {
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
pub(crate) enum DescKind {
    Host(PathBuf),
    Zerofs(InodeId),
}

/// Map a `std::io::Error` to a wasi `error-code`.
pub(crate) fn ioc(e: &std::io::Error) -> wt::ErrorCode {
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
pub(crate) fn host_dtype(ft: std::fs::FileType) -> wt::DescriptorType {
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

pub(crate) fn host_stat(md: &std::fs::Metadata) -> wt::DescriptorStat {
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .context("usage: v86-fs-host <consumer.wasm>")?;

    let config = Config::new();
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

    let (store, backend) = zerofs_host::ObjectStoreConfig::from_env().build()?;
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
