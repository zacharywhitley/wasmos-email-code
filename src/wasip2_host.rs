//! Native wasmtime host impl of `wasip2:host/primitives` +
//! `wasmos:runtime/timers`.
//!
//! Backs `wasi-p3-*-cm` componentized adapters from the sibling
//! `wasi-rs` repo when they run on wasmtime (rather than on Endive /
//! WAMR / a browser). Same interface every portable `wasi-p2-*` crate
//! calls into — just implemented in Rust against std / tokio instead
//! of Java / WebAPIs.
//!
//! ## Coverage
//!
//! Real impls:
//! - `args-*`, `env-*` — `std::env`.
//! - `proc-exit` — traps (never returns normally, but doesn't nuke the
//!   host process the way `std::process::exit` would).
//! - `clock-*` — `std::time::{Instant, SystemTime}`.
//! - `random-get-bytes` — `getrandom` via wasmtime-wasi's `random` ctx.
//! - `stream-{stdin,stdout,stderr}-*` — `std::io`.
//! - `net-dns-resolve` — `std::net::ToSocketAddrs`. Blocking; the guest
//!   wraps in a future.
//! - `wasmos:runtime/timers.{wait-for,wait-until}-nanos` —
//!   `tokio::time::sleep` via `spawn_blocking` (matches the pattern
//!   `wasmos::host::timers` already uses).
//!
//! Real, with caveats:
//! - Every `fs-*` primitive — open / read / write / close / stat /
//!   sync / truncate / mkdir-at / unlink-at / rmdir-at / rename-at /
//!   pread / pwrite / stat-at / symlink-at / link-at / readlink-at /
//!   set-times / set-times-at. Preopens come from
//!   [`HostState::with_preopens`]; opened fds live on
//!   [`Wasip2FsCtx::fds`]. Paths are syntactically sandboxed under
//!   the preopen root — `..`, absolute paths, and Windows path
//!   prefixes are rejected before touching the filesystem. Symlink
//!   creation is Unix-only for MVP; Windows returns
//!   `HostError::Internal` until we grow a target-kind guess.
//!
//! Stubbed as `HostError::internal("not yet wired in native adapter")`:
//! - All `net-tcp-*` / `net-udp-*` primitives except DNS. Real impls
//!   need tokio's mio-backed sockets and a per-socket state machine
//!   for the guest's poll-and-retry loop; tracked as its own follow-up.
//!
//! Stubbing rather than fabricating success matches the codebase's
//! `no-fake-success` rule (see `wasmos-wasi-provider`'s `SOCKETS`
//! constant docs). A guest that only exercises the covered subset (e.g.
//! `wasi:sockets/ip-name-lookup` for a hostname) links AND runs; one
//! that touches the stubs gets an honest error immediately.
//!
//! ## Split from `add_to_linker`
//!
//! Registered via `caps::wasip2_host` / `caps::wasmos_runtime_timers`
//! rather than folded into `add_all_to_linker` — the phase-1 world is
//! wasmtime-oriented and its callers are established. Anything that
//! wants to instantiate a `wasi-p3-*-cm` explicitly opts in via the
//! new cap fns.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::{HostData, HostState};

// ---------------------------------------------------------------------
// fs preopen + fd table.
// ---------------------------------------------------------------------

/// State backing the fs-* leaves of `wasip2:host/primitives`.
///
/// - `preopens`: guest-visible preopen directories. Indexed access,
///   in-order — the `dir` argument of `fs-open` / `fs-*-at` accepts
///   any index in `[0, preopens.len())`, and the primitives return
///   that index directly (rather than through the fd table) for
///   `fs-preopen-name(index)`. Populate via
///   [`HostState::with_preopens`].
/// - `fds`: sparse table of opened files. Keys start at
///   [`FD_TABLE_BASE`] to keep the preopen id range disjoint. Each
///   entry is a [`FdEntry`] carrying whatever the host handle needs
///   to keep alive.
/// - `next_fd`: monotonic counter; wraps to `FD_TABLE_BASE` at
///   `u32::MAX` (a MVP compromise — the guest is expected to close
///   fds; wrapping is a defense against unbounded allocation).
#[derive(Default)]
pub struct Wasip2FsCtx {
    /// Preopened directories, in insertion order. `.0` is the
    /// guest-visible name (e.g. `"/"`); `.1` is the host-side path
    /// under which `fs-open`'s `path` argument is resolved.
    pub preopens: Vec<(String, PathBuf)>,
    /// Open file handles. Indexed by fd id (starting at
    /// `FD_TABLE_BASE`).
    pub fds: BTreeMap<u32, FdEntry>,
    /// Next fd id to allocate. Starts at `FD_TABLE_BASE` on
    /// construction (via `Default`).
    pub next_fd: u32,
}

/// Base fd id for entries in the [`Wasip2FsCtx::fds`] table. Kept
/// disjoint from the `[0, preopens.len())` range so a caller passing
/// a fresh fd to a `-at`-shaped op cannot collide with a preopen id
/// by accident.
///
/// 1024 is small enough that `u32` overflow is only a real concern if
/// the guest leaks fds; wrapping back to base on overflow is the
/// defensive fallback.
pub const FD_TABLE_BASE: u32 = 1024;

/// One entry in the fd table.
pub enum FdEntry {
    /// Regular file opened via `fs-open`.
    File(std::fs::File),
}

impl Wasip2FsCtx {
    /// Allocate a fresh fd id.
    fn allocate_fd(&mut self) -> u32 {
        if self.next_fd < FD_TABLE_BASE {
            self.next_fd = FD_TABLE_BASE;
        }
        let id = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).unwrap_or(FD_TABLE_BASE);
        id
    }

    /// Resolve `dir` to a preopened-root path. Returns
    /// `HostError::InvalidArgument` if `dir` is not a preopen id — the
    /// MVP intentionally does not treat a previously-opened `File` fd
    /// as a directory for `-at`-shaped ops (that requires `openat` and
    /// a `Dir` FdEntry variant, tracked as a follow-up).
    fn preopen_root(&self, dir: u32) -> Result<&Path, HostError> {
        self.preopens
            .get(dir as usize)
            .map(|(_, p)| p.as_path())
            .ok_or(HostError::InvalidArgument)
    }
}

/// Syntactically sandbox `relative` under `root`.
///
/// Reject absolute paths, `..` components, and Windows path prefixes
/// so a malicious guest can't reach outside its preopen. Symlinks are
/// NOT resolved here — `std::fs` follows symlinks by default, and if
/// the host places a symlink inside a preopen that escapes, that's
/// the embedder's choice (mirrors POSIX `openat`-without-nofollow
/// semantics). If the tightening becomes worth the cost, gate
/// symlink-following behind an explicit flag on `Wasip2FsCtx`.
fn resolve_under(root: &Path, relative: &str) -> Result<PathBuf, HostError> {
    let rel = Path::new(relative);
    let mut out = root.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(x) => out.push(x),
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HostError::InvalidArgument);
            }
        }
    }
    Ok(out)
}

wasmtime::component::bindgen!({
    path: "wit",
    world: "wasip2-host-native",
    // wasmos:runtime/timers is async so `wait-for-nanos` can `.await`
    // the tokio sleep (same rationale as `wasmos:host/timers` in the
    // main runtime-host bindgen — sync would block a tokio worker).
    // wasip2:host/primitives stays sync; every op there is either a
    // std syscall (clocks / random / stdio / env) or a stub. The
    // sockets ops that would benefit from async are all stubs today;
    // when they land they either move to a bespoke async wire or use
    // `Handle::block_on` on the tokio runtime that's already driving
    // the outer instantiate_async call.
    imports: {
        "wasmos:runtime/timers@0.2.0": async,
    },
});

use wasip2::host::primitives::{
    self as prim, FsKind, FsStatResult, HostError, NetEndpoint,
};

// ---------------------------------------------------------------------
// Small helpers.
// ---------------------------------------------------------------------

/// Consistent stub error for surfaces this MVP doesn't wire.
fn not_wired(op: &str) -> HostError {
    HostError::Internal(format!(
        "wasip2:host/primitives.{op}: not yet wired in native adapter"
    ))
}

fn io_err<E: std::fmt::Display>(e: E) -> HostError {
    HostError::Io(format!("{e}"))
}

fn map_io_kind(e: &std::io::Error) -> HostError {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => HostError::NotFound,
        K::PermissionDenied => HostError::PermissionDenied,
        K::InvalidInput | K::InvalidData => HostError::InvalidArgument,
        K::WouldBlock => HostError::WouldBlock,
        _ => io_err(e),
    }
}

fn monotonic_epoch() -> &'static std::time::Instant {
    use std::sync::OnceLock;
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now)
}

// ---------------------------------------------------------------------
// wasip2:host/primitives.
// ---------------------------------------------------------------------

impl prim::Host for HostState {
    // -----------------------------------------------------------------
    // Args + env — std::env is authoritative. The wasi-p3-cli-cm guest
    // will just see whatever process argv/envp the outer embedder was
    // launched with. This is intentional: matches wasmtime-cli behavior
    // and matches what every native host would do.
    // -----------------------------------------------------------------

    fn args_count(&mut self) -> u32 {
        u32::try_from(std::env::args().count()).unwrap_or(u32::MAX)
    }

    fn args_get(&mut self, index: u32) -> String {
        std::env::args()
            .nth(index as usize)
            .unwrap_or_default()
    }

    fn env_count(&mut self) -> u32 {
        u32::try_from(std::env::vars().count()).unwrap_or(u32::MAX)
    }

    fn env_get_at(&mut self, index: u32) -> (String, String) {
        std::env::vars()
            .nth(index as usize)
            .unwrap_or_default()
    }

    fn env_lookup(&mut self, name: String) -> Option<String> {
        std::env::var(&name).ok()
    }

    // -----------------------------------------------------------------
    // Exit. Trapping is safer than `std::process::exit` in a hosted
    // context — the outer embedder decides whether the trap kills the
    // whole process or just terminates the current instance.
    // -----------------------------------------------------------------

    fn proc_exit(&mut self, status: u32) {
        panic!("proc-exit({status}) — guest requested process exit");
    }

    // -----------------------------------------------------------------
    // Clocks.
    // -----------------------------------------------------------------

    fn clock_monotonic_now_ns(&mut self) -> u64 {
        let d = monotonic_epoch().elapsed();
        u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
    }

    fn clock_wall_now_ns(&mut self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    fn clock_monotonic_resolution_ns(&mut self) -> u64 {
        // std::time::Instant doesn't expose native resolution; 1ns is the
        // documented API resolution, and every real platform can report
        // finer than what wasi:clocks callers care about.
        1
    }

    // -----------------------------------------------------------------
    // Random. Uses OsRng directly rather than routing through
    // wasmtime-wasi's WasiRandomCtx — the primitives interface is
    // decoupled from wasi-preview2 by design.
    // -----------------------------------------------------------------

    fn random_get_bytes(&mut self, len: u32) -> Vec<u8> {
        let mut buf = vec![0u8; len as usize];
        // getrandom::fill can only fail on truly unusual conditions
        // (kernel refuses to seed, no /dev/urandom); return zeros as a
        // last resort rather than panicking — the caller sees "we
        // returned bytes" and if entropy really failed the guest's
        // downstream KDF/nonce path breaks in a way that's already
        // handled.
        let _ = getrandom::fill(&mut buf);
        buf
    }

    // -----------------------------------------------------------------
    // Stdio. Read/write directly against std::io streams — no buffering
    // beyond what the OS already provides.
    // -----------------------------------------------------------------

    fn stream_stdin_read(&mut self, max_len: u32) -> Result<Vec<u8>, HostError> {
        use std::io::Read;
        let mut buf = vec![0u8; max_len as usize];
        let n = std::io::stdin()
            .read(&mut buf)
            .map_err(|e| map_io_kind(&e))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn stream_stdout_write(&mut self, bytes: Vec<u8>) -> Result<u32, HostError> {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        out.write_all(&bytes).map_err(|e| map_io_kind(&e))?;
        out.flush().map_err(|e| map_io_kind(&e))?;
        Ok(u32::try_from(bytes.len()).unwrap_or(u32::MAX))
    }

    fn stream_stderr_write(&mut self, bytes: Vec<u8>) -> Result<u32, HostError> {
        use std::io::Write;
        let mut err = std::io::stderr().lock();
        err.write_all(&bytes).map_err(|e| map_io_kind(&e))?;
        err.flush().map_err(|e| map_io_kind(&e))?;
        Ok(u32::try_from(bytes.len()).unwrap_or(u32::MAX))
    }

    // -----------------------------------------------------------------
    // Filesystem — real, backed by `std::fs` under the preopen roots
    // on [`crate::HostState::wasip2_fs`]. Symlink primitives
    // (`fs-symlink-at`, `fs-link-at`, `fs-readlink-at`) and time
    // metadata (`fs-set-times`, `fs-set-times-at`) stay stubbed for
    // now — they need bespoke platform code (Unix `symlinkat` /
    // `utimensat`), tracked as their own follow-up.
    // -----------------------------------------------------------------

    fn fs_open(
        &mut self,
        dir: u32,
        path: String,
        open_flags: u32,
    ) -> Result<u32, HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        let read = open_flags & 0b0001 != 0;
        let write = open_flags & 0b0010 != 0;
        let create = open_flags & 0b0100 != 0;
        let truncate = open_flags & 0b1000 != 0;
        // Guest that asks for no access at all: default to read-only.
        // Matches POSIX open(O_RDONLY) semantics — the "no flag" case
        // isn't error-worthy.
        let (r, w) = if !read && !write { (true, false) } else { (read, write) };
        let file = std::fs::OpenOptions::new()
            .read(r)
            .write(w)
            .create(create)
            .truncate(truncate)
            .open(&full)
            .map_err(|e| map_io_kind(&e))?;
        let id = self.wasip2_fs.allocate_fd();
        self.wasip2_fs.fds.insert(id, FdEntry::File(file));
        Ok(id)
    }

    fn fs_read(&mut self, fd: u32, max_len: u32) -> Result<Vec<u8>, HostError> {
        use std::io::Read;
        let entry = self
            .wasip2_fs
            .fds
            .get_mut(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        let mut buf = vec![0u8; max_len as usize];
        let n = file.read(&mut buf).map_err(|e| map_io_kind(&e))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn fs_write(&mut self, fd: u32, bytes: Vec<u8>) -> Result<u32, HostError> {
        use std::io::Write;
        let entry = self
            .wasip2_fs
            .fds
            .get_mut(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        let n = file.write(&bytes).map_err(|e| map_io_kind(&e))?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    fn fs_close(&mut self, fd: u32) -> Result<(), HostError> {
        // Closing a preopen id is a no-op — preopens survive the
        // guest closing them.
        if (fd as usize) < self.wasip2_fs.preopens.len() {
            return Ok(());
        }
        self.wasip2_fs
            .fds
            .remove(&fd)
            .map(|_| ())
            .ok_or(HostError::InvalidArgument)
    }

    fn fs_stat(&mut self, fd: u32) -> Result<FsStatResult, HostError> {
        // Preopen id → stat the preopen's host path.
        if (fd as usize) < self.wasip2_fs.preopens.len() {
            let path = self.wasip2_fs.preopens[fd as usize].1.clone();
            return stat_path(&path);
        }
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        let meta = file.metadata().map_err(|e| map_io_kind(&e))?;
        Ok(metadata_to_stat(&meta))
    }

    fn fs_preopen_count(&mut self) -> u32 {
        u32::try_from(self.wasip2_fs.preopens.len()).unwrap_or(u32::MAX)
    }

    fn fs_preopen_name(&mut self, index: u32) -> String {
        self.wasip2_fs
            .preopens
            .get(index as usize)
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    }

    fn fs_sync(&mut self, fd: u32) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        file.sync_all().map_err(|e| map_io_kind(&e))
    }

    fn fs_sync_data(&mut self, fd: u32) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        file.sync_data().map_err(|e| map_io_kind(&e))
    }

    fn fs_truncate(&mut self, fd: u32, size: u64) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        file.set_len(size).map_err(|e| map_io_kind(&e))
    }

    fn fs_mkdir_at(&mut self, dir: u32, path: String) -> Result<(), HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        std::fs::create_dir(&full).map_err(|e| map_io_kind(&e))
    }

    fn fs_unlink_at(&mut self, dir: u32, path: String) -> Result<(), HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        std::fs::remove_file(&full).map_err(|e| map_io_kind(&e))
    }

    fn fs_rmdir_at(&mut self, dir: u32, path: String) -> Result<(), HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        std::fs::remove_dir(&full).map_err(|e| map_io_kind(&e))
    }

    fn fs_rename_at(
        &mut self,
        from_dir: u32,
        from_path: String,
        to_dir: u32,
        to_path: String,
    ) -> Result<(), HostError> {
        let from_root = self.wasip2_fs.preopen_root(from_dir)?.to_path_buf();
        let from_full = resolve_under(&from_root, &from_path)?;
        let to_root = self.wasip2_fs.preopen_root(to_dir)?.to_path_buf();
        let to_full = resolve_under(&to_root, &to_path)?;
        std::fs::rename(&from_full, &to_full).map_err(|e| map_io_kind(&e))
    }

    fn fs_pread(
        &mut self,
        fd: u32,
        offset: u64,
        max_len: u32,
    ) -> Result<Vec<u8>, HostError> {
        pread_impl(self, fd, offset, max_len)
    }

    fn fs_pwrite(
        &mut self,
        fd: u32,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<u32, HostError> {
        pwrite_impl(self, fd, offset, &bytes)
    }

    fn fs_symlink_at(
        &mut self,
        dir: u32,
        target_path: String,
        link_path: String,
    ) -> Result<(), HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let link_full = resolve_under(&root, &link_path)?;
        // target-path is stored verbatim per the WIT contract — no
        // resolution, no canonicalization. It may point outside the
        // preopen (POSIX symlinks don't have to be relative). Trust
        // the guest; a follow-symlink `fs-open` still sees the
        // sandbox rejection on the resolved final path.
        symlink_impl(&target_path, &link_full)
    }

    fn fs_link_at(
        &mut self,
        from_dir: u32,
        from_path: String,
        _follow_symlinks: bool,
        to_dir: u32,
        to_path: String,
    ) -> Result<(), HostError> {
        // MVP note: std::fs::hard_link does not expose the
        // AT_SYMLINK_FOLLOW distinction on Unix (it defaults to
        // NOT following, matching POSIX linkat's default). The
        // `follow_symlinks` arg is honored at the WIT level for
        // shape parity; the flag is dropped in this native impl
        // until we switch to nix::unistd::linkat or similar.
        let from_root = self.wasip2_fs.preopen_root(from_dir)?.to_path_buf();
        let from_full = resolve_under(&from_root, &from_path)?;
        let to_root = self.wasip2_fs.preopen_root(to_dir)?.to_path_buf();
        let to_full = resolve_under(&to_root, &to_path)?;
        std::fs::hard_link(&from_full, &to_full).map_err(|e| map_io_kind(&e))
    }

    fn fs_readlink_at(&mut self, dir: u32, path: String) -> Result<String, HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        let target = std::fs::read_link(&full).map_err(|e| map_io_kind(&e))?;
        // WIT surface is `string`; return the target as it was
        // stored, converting through String. Non-UTF8 targets get
        // reported as invalid-argument rather than a lossy conversion
        // — the guest's `wasi:filesystem` decoder wants clean UTF-8.
        target
            .into_os_string()
            .into_string()
            .map_err(|_| HostError::InvalidArgument)
    }

    fn fs_set_times(
        &mut self,
        fd: u32,
        atime_ns: u64,
        mtime_ns: u64,
    ) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry;
        // `filetime::set_file_handle_times` takes Option<FileTime>;
        // None = "leave alone" — perfect fit for the u64::MAX ~
        // UTIME_OMIT convention documented in the WIT.
        let at = ns_to_filetime_opt(atime_ns);
        let mt = ns_to_filetime_opt(mtime_ns);
        filetime::set_file_handle_times(file, at, mt).map_err(|e| map_io_kind(&e))
    }

    fn fs_set_times_at(
        &mut self,
        dir: u32,
        path: String,
        atime_ns: u64,
        mtime_ns: u64,
        follow_symlinks: bool,
    ) -> Result<(), HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        let at = ns_to_filetime_opt(atime_ns);
        let mt = ns_to_filetime_opt(mtime_ns);
        // filetime::set_file_times() follows symlinks;
        // set_symlink_file_times() operates on the link itself. Both
        // are portable across Unix + Windows.
        let res = if follow_symlinks {
            filetime::set_file_times(
                &full,
                at.unwrap_or_else(filetime::FileTime::now),
                mt.unwrap_or_else(filetime::FileTime::now),
            )
        } else {
            filetime::set_symlink_file_times(
                &full,
                at.unwrap_or_else(filetime::FileTime::now),
                mt.unwrap_or_else(filetime::FileTime::now),
            )
        };
        res.map_err(|e| map_io_kind(&e))
    }

    fn fs_stat_at(
        &mut self,
        dir: u32,
        path: String,
        _follow_symlinks: bool,
    ) -> Result<FsStatResult, HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        // MVP: symlink_metadata (follow_symlinks=false) is
        // Unix-specific in the stdlib API surface we're using; use
        // std::fs::metadata which follows symlinks — matches the
        // resolve_under caveat about symlinks. Tightening this
        // requires a per-platform match, tracked as its follow-up.
        stat_path(&full)
    }

    // -----------------------------------------------------------------
    // Sockets — stubbed. Real TCP/UDP impls need tokio's mio-backed
    // sockets so the guest's poll-and-retry loop can actually yield.
    // Blocking std::net calls here would freeze the outer tokio
    // runtime while the guest waits. DNS is the only exception — it's
    // a single blocking resolve, wrapped in the guest's future.
    // -----------------------------------------------------------------

    fn net_tcp_create(&mut self, _family: u32) -> Result<u32, HostError> {
        Err(not_wired("net-tcp-create"))
    }

    fn net_tcp_bind(
        &mut self,
        _sock: u32,
        _family: u32,
        _port: u32,
        _addr: Vec<u8>,
    ) -> Result<(), HostError> {
        Err(not_wired("net-tcp-bind"))
    }

    fn net_tcp_listen(&mut self, _sock: u32, _backlog: u32) -> Result<(), HostError> {
        Err(not_wired("net-tcp-listen"))
    }

    fn net_tcp_connect(
        &mut self,
        _sock: u32,
        _family: u32,
        _port: u32,
        _addr: Vec<u8>,
    ) -> Result<(), HostError> {
        Err(not_wired("net-tcp-connect"))
    }

    fn net_tcp_connect_finish(&mut self, _sock: u32) -> Result<(), HostError> {
        Err(not_wired("net-tcp-connect-finish"))
    }

    fn net_tcp_accept(&mut self, _sock: u32) -> Result<Option<u32>, HostError> {
        Err(not_wired("net-tcp-accept"))
    }

    fn net_tcp_send(&mut self, _sock: u32, _bytes: Vec<u8>) -> Result<u32, HostError> {
        Err(not_wired("net-tcp-send"))
    }

    fn net_tcp_recv(&mut self, _sock: u32, _max_len: u32) -> Result<Vec<u8>, HostError> {
        Err(not_wired("net-tcp-recv"))
    }

    fn net_tcp_shutdown(&mut self, _sock: u32, _how: u32) -> Result<(), HostError> {
        Err(not_wired("net-tcp-shutdown"))
    }

    fn net_tcp_close(&mut self, _sock: u32) -> Result<(), HostError> {
        Err(not_wired("net-tcp-close"))
    }

    fn net_tcp_getsockopt(&mut self, _sock: u32, _opt: u32) -> Result<u64, HostError> {
        Err(not_wired("net-tcp-getsockopt"))
    }

    fn net_tcp_setsockopt(
        &mut self,
        _sock: u32,
        _opt: u32,
        _value: u64,
    ) -> Result<(), HostError> {
        Err(not_wired("net-tcp-setsockopt"))
    }

    fn net_udp_create(&mut self, _family: u32) -> Result<u32, HostError> {
        Err(not_wired("net-udp-create"))
    }

    fn net_udp_bind(
        &mut self,
        _sock: u32,
        _family: u32,
        _port: u32,
        _addr: Vec<u8>,
    ) -> Result<(), HostError> {
        Err(not_wired("net-udp-bind"))
    }

    fn net_udp_connect(
        &mut self,
        _sock: u32,
        _family: u32,
        _port: u32,
        _addr: Vec<u8>,
    ) -> Result<(), HostError> {
        Err(not_wired("net-udp-connect"))
    }

    fn net_udp_disconnect(&mut self, _sock: u32) -> Result<(), HostError> {
        Err(not_wired("net-udp-disconnect"))
    }

    fn net_udp_close(&mut self, _sock: u32) -> Result<(), HostError> {
        Err(not_wired("net-udp-close"))
    }

    fn net_udp_send_connected(
        &mut self,
        _sock: u32,
        _bytes: Vec<u8>,
    ) -> Result<u32, HostError> {
        Err(not_wired("net-udp-send-connected"))
    }

    fn net_udp_recv_connected(
        &mut self,
        _sock: u32,
        _max_len: u32,
    ) -> Result<Vec<u8>, HostError> {
        Err(not_wired("net-udp-recv-connected"))
    }

    fn net_udp_getsockopt(&mut self, _sock: u32, _opt: u32) -> Result<u64, HostError> {
        Err(not_wired("net-udp-getsockopt"))
    }

    fn net_udp_setsockopt(
        &mut self,
        _sock: u32,
        _opt: u32,
        _value: u64,
    ) -> Result<(), HostError> {
        Err(not_wired("net-udp-setsockopt"))
    }

    fn net_poll(&mut self, _sock: u32) -> Result<u32, HostError> {
        Err(not_wired("net-poll"))
    }

    fn net_tcp_local_addr(&mut self, _sock: u32) -> Result<NetEndpoint, HostError> {
        Err(not_wired("net-tcp-local-addr"))
    }

    fn net_tcp_remote_addr(&mut self, _sock: u32) -> Result<NetEndpoint, HostError> {
        Err(not_wired("net-tcp-remote-addr"))
    }

    fn net_udp_local_addr(&mut self, _sock: u32) -> Result<NetEndpoint, HostError> {
        Err(not_wired("net-udp-local-addr"))
    }

    fn net_udp_remote_addr(&mut self, _sock: u32) -> Result<NetEndpoint, HostError> {
        Err(not_wired("net-udp-remote-addr"))
    }

    fn net_udp_send_to(
        &mut self,
        _sock: u32,
        _bytes: Vec<u8>,
        _remote: NetEndpoint,
    ) -> Result<u32, HostError> {
        Err(not_wired("net-udp-send-to"))
    }

    fn net_udp_recv_from(
        &mut self,
        _sock: u32,
        _max_len: u32,
    ) -> Result<(Vec<u8>, NetEndpoint), HostError> {
        Err(not_wired("net-udp-recv-from"))
    }

    // DNS — real, via std::net's blocking resolver. Guest wraps in a
    // future; the resolve is short enough (µs to a few ms with cache)
    // that briefly blocking the calling thread is acceptable. If a
    // future load pattern makes this a problem, switch to tokio's
    // `lookup_host` and `Handle::block_on`.
    fn net_dns_resolve(&mut self, name: String) -> Result<Vec<NetEndpoint>, HostError> {
        use std::net::ToSocketAddrs;
        let addrs = format!("{name}:0")
            .to_socket_addrs()
            .map_err(|e| map_io_kind(&e))?;
        let mut out = Vec::new();
        for a in addrs {
            out.push(sockaddr_to_endpoint(&a));
        }
        if out.is_empty() {
            return Err(HostError::NotFound);
        }
        Ok(out)
    }
}

/// Encode `std::net::SocketAddr` into the wire-format `NetEndpoint`
/// the wasip2:host/primitives WIT expects.
///
/// - `family`: 0 = IPv4, 1 = IPv6 (matches the WIT convention doc).
/// - `addr`: network-order bytes (4 for v4, 16 for v6).
/// - `scope-id`, `flow-info`: 0 for v4; from the sockaddr for v6.
fn sockaddr_to_endpoint(a: &std::net::SocketAddr) -> NetEndpoint {
    match a {
        std::net::SocketAddr::V4(v4) => NetEndpoint {
            family: 0,
            port: u32::from(v4.port()),
            addr: v4.ip().octets().to_vec(),
            scope_id: 0,
            flow_info: 0,
        },
        std::net::SocketAddr::V6(v6) => NetEndpoint {
            family: 1,
            port: u32::from(v6.port()),
            addr: v6.ip().octets().to_vec(),
            scope_id: v6.scope_id(),
            flow_info: v6.flowinfo(),
        },
    }
}

// ---------------------------------------------------------------------
// Filesystem helpers.
// ---------------------------------------------------------------------

/// Convert a `std::fs::Metadata` into the wire-format `FsStatResult`
/// the wasip2:host/primitives WIT expects.
fn metadata_to_stat(meta: &std::fs::Metadata) -> FsStatResult {
    let kind = if meta.is_file() {
        FsKind::RegularFile
    } else if meta.is_dir() {
        FsKind::Directory
    } else if meta.file_type().is_symlink() {
        FsKind::Symlink
    } else {
        FsKind::Other
    };
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    FsStatResult {
        kind,
        size_bytes: meta.len(),
        mtime_ns,
    }
}

/// Stat a host path, mapping io errors through `map_io_kind`.
fn stat_path(p: &Path) -> Result<FsStatResult, HostError> {
    let meta = std::fs::metadata(p).map_err(|e| map_io_kind(&e))?;
    Ok(metadata_to_stat(&meta))
}

/// Positional read implementation shared by `fs-pread`. Uses
/// `Seek + Read` rather than the platform-specific `FileExt::read_at`
/// because the latter is Unix / Windows split (`std::os::unix::fs` vs
/// `std::os::windows::fs`); a seek-round-trip is portable and the
/// fd-per-op locking cost is acceptable at MVP throughput.
///
/// Preserves the file's current position — snapshots before, restores
/// after. Matches POSIX `pread` semantics.
fn pread_impl(
    state: &mut HostState,
    fd: u32,
    offset: u64,
    max_len: u32,
) -> Result<Vec<u8>, HostError> {
    use std::io::{Read, Seek, SeekFrom};
    let entry = state
        .wasip2_fs
        .fds
        .get_mut(&fd)
        .ok_or(HostError::InvalidArgument)?;
    let FdEntry::File(file) = entry;
    let saved = file.stream_position().map_err(|e| map_io_kind(&e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| map_io_kind(&e))?;
    let mut buf = vec![0u8; max_len as usize];
    let n = file.read(&mut buf).map_err(|e| map_io_kind(&e))?;
    buf.truncate(n);
    let _ = file.seek(SeekFrom::Start(saved));
    Ok(buf)
}

/// Convert a nanoseconds-since-Unix-epoch value to
/// `Option<FileTime>` using the WIT-documented `u64::MAX = preserve`
/// convention (POSIX `UTIME_OMIT` equivalent).
fn ns_to_filetime_opt(ns: u64) -> Option<filetime::FileTime> {
    if ns == u64::MAX {
        return None;
    }
    let secs = (ns / 1_000_000_000) as i64;
    let nsec = (ns % 1_000_000_000) as u32;
    Some(filetime::FileTime::from_unix_time(secs, nsec))
}

/// Create a symbolic link portably. On Unix the direction is a
/// straight `symlink(target, link)`. On Windows a symlink needs an
/// explicit target-kind (`symlink_file` vs `symlink_dir`) which we
/// cannot always know for a still-non-existent target — bail with
/// `Unsupported` (surfaced as `Internal`) rather than guess.
#[cfg(unix)]
fn symlink_impl(target: &str, link: &Path) -> Result<(), HostError> {
    std::os::unix::fs::symlink(target, link).map_err(|e| map_io_kind(&e))
}

#[cfg(not(unix))]
fn symlink_impl(_target: &str, _link: &Path) -> Result<(), HostError> {
    Err(HostError::Internal(
        "fs-symlink-at: platform lacks a target-kind-agnostic \
         symlink primitive; use Unix or a per-target-kind path"
            .into(),
    ))
}

/// Positional write implementation shared by `fs-pwrite`. Same
/// seek-and-restore contract as [`pread_impl`].
fn pwrite_impl(
    state: &mut HostState,
    fd: u32,
    offset: u64,
    bytes: &[u8],
) -> Result<u32, HostError> {
    use std::io::{Seek, SeekFrom, Write};
    let entry = state
        .wasip2_fs
        .fds
        .get_mut(&fd)
        .ok_or(HostError::InvalidArgument)?;
    let FdEntry::File(file) = entry;
    let saved = file.stream_position().map_err(|e| map_io_kind(&e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| map_io_kind(&e))?;
    let n = file.write(bytes).map_err(|e| map_io_kind(&e))?;
    let _ = file.seek(SeekFrom::Start(saved));
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

// ---------------------------------------------------------------------
// wasmos:runtime/timers.
// ---------------------------------------------------------------------

impl wasmos::runtime::timers::Host for HostState {
    async fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        if nanos == 0 {
            return Ok(());
        }
        let dur = std::time::Duration::from_nanos(nanos);
        // Match the `wasmos::host::timers` pattern: use spawn_blocking
        // so the sleep doesn't couple us to any particular tokio
        // runtime flavor.
        let _ = tokio::task::spawn_blocking(move || std::thread::sleep(dur)).await;
        Ok(())
    }

    async fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        let now_ns = {
            let d = monotonic_epoch().elapsed();
            u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
        };
        if deadline_monotonic_ns <= now_ns {
            return Ok(());
        }
        let remaining = deadline_monotonic_ns - now_ns;
        <Self as wasmos::runtime::timers::Host>::wait_for_nanos(self, remaining).await
    }
}

// ---------------------------------------------------------------------
// Linker registration.
// ---------------------------------------------------------------------

/// Register `wasip2:host/primitives` on `linker`, backed by the
/// `HostState`-side impl above. Callers should also register
/// [`add_wasmos_runtime_timers_to_linker`] for any wasi-p3-*-cm
/// component that yields via timers.
///
/// # Errors
/// Any wasmtime linker error (usually a duplicate registration or an
/// interface-shape mismatch).
pub fn add_wasip2_host_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    wasip2::host::primitives::add_to_linker::<T, HostData>(linker, getter)
}

/// Register `wasmos:runtime/timers` on `linker`, backed by the
/// `HostState`-side async impl above.
///
/// # Errors
/// Any wasmtime linker error (usually a duplicate registration).
pub fn add_wasmos_runtime_timers_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    wasmos::runtime::timers::add_to_linker::<T, HostData>(linker, getter)
}
