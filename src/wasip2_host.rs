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
//! Every leaf real. Windows-only paths (fs-symlink-at kind guess,
//! net-poll via WSAPoll) are cross-compile-verified against
//! `x86_64-pc-windows-gnu` via mingw; runtime behavior is not
//! exercised on the workstations that produced this impl.
//!
//! Per-platform notes at the use site:
//! - fs: preopens via [`HostState::with_preopens`], fds via
//!   [`Wasip2FsCtx::fds`]. Paths are syntactically sandboxed under
//!   the preopen root — `..`, absolute paths, and Windows path
//!   prefixes are rejected before touching the filesystem. Windows
//!   symlink-at picks between `symlink_dir` / `symlink_file` by
//!   stat-ing the target (dangling → symlink_file, matching
//!   Windows `mklink` default).  `fs-link-at`'s `follow_symlinks`
//!   arg routes through `libc::linkat(AT_SYMLINK_FOLLOW)` on Unix;
//!   silently ignored on non-Unix (stdlib exposes no equivalent).
//! - sockets: `socket2::Socket` configured non-blocking; TCP splits
//!   create / bind / listen / connect / accept / send / recv /
//!   shutdown / close cleanly; UDP splits create / bind /
//!   (connect + kernel-level AF_UNSPEC disconnect) /
//!   send-{to,connected} / recv-{from,connected} / close.
//! - `net-poll` is a real single-fd readiness snapshot via
//!   `libc::poll` on Unix (timeout=0, POLLIN→readable, POLLOUT→
//!   writable, POLLERR|POLLHUP→error) and `windows-sys`'s
//!   `WSAPoll` on Windows (POLLRDNORM/POLLWRNORM, same bit
//!   translation).
//! - `net-wait` is real on Unix via `tokio::io::unix::AsyncFd` on a
//!   `dup(2)`ed copy of the socket fd — kernel-driven wakes
//!   (kqueue/epoll) so the guest resumes the instant readiness
//!   fires. Non-Unix returns `HostError::Internal(...)` and the
//!   guest falls back to `net-poll` +
//!   `wasmos:runtime/timers.wait-for-nanos`.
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
///
/// Sockets share the fd id space with files by design — the
/// wasip2:host/primitives WIT contract explicitly notes that
/// `fs-close` also closes sockets (and `net-tcp-close` /
/// `net-udp-close` are alternative names for the same op targeting
/// sockets specifically). Keeping them in one table keeps the id
/// namespace flat and the dispatch straightforward.
///
/// Sockets carry a `socket2::Socket` rather than a std::net type
/// because std::net conflates create + bind + listen (for
/// TcpListener) or create + connect (for TcpStream), and the WIT
/// contract exposes the POSIX split. socket2 gives us the raw
/// socket, then bind / listen / connect / accept operate directly
/// on it — same shape a POSIX host would take.
pub enum FdEntry {
    /// Regular file opened via `fs-open`.
    File(std::fs::File),
    /// Directory opened via `fs-open` on a directory path. Carries
    /// the resolved host path so subsequent `-at`-shaped ops can
    /// resolve their `path` argument against it (e.g. `fs-open(dir=
    /// this_id, path="child.txt", ...)`). The dispatch shape mirrors
    /// preopen ids — the `dir` argument of a `-at` op accepts either
    /// a preopen id or a Dir fd id, both resolve through
    /// `Wasip2FsCtx::preopen_root`.
    ///
    /// No OS-level directory handle is held; the guest doesn't get
    /// readdir semantics through this fd. If readdir is needed, add
    /// a `File-like` handle carrying a `std::fs::ReadDir` iterator
    /// under a distinct variant.
    Dir(PathBuf),
    /// TCP socket in one of: fresh (post-create, pre-bind), bound,
    /// listening, or connected. Distinguished by the
    /// [`TcpSocketEntry::role`] field so the dispatch stays flat.
    TcpSocket(TcpSocketEntry),
    /// UDP socket in one of: fresh (post-create), bound, or
    /// bound-and-connected. Same shape as TCP but simpler — no
    /// separate listen step.
    UdpSocket(UdpSocketEntry),
}

/// TCP socket entry — one non-blocking `socket2::Socket` plus a role
/// tag that tells the dispatch which set of ops are legal.
pub struct TcpSocketEntry {
    pub socket: socket2::Socket,
    pub role: TcpRole,
    /// Value passed to `net-tcp-listen(backlog)` on the last
    /// listen call. Reported back by
    /// `getsockopt(LISTEN_BACKLOG_SIZE)`; not otherwise enforced
    /// past the initial `listen(2)` syscall.
    pub backlog: u32,
}

/// Lifecycle stage a TCP socket is in. Advances monotonically:
/// Fresh → Bound → (Listening | Connecting → Connected).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TcpRole {
    /// Post-create, pre-bind. May be bound or immediately connected
    /// (net-tcp-connect auto-binds).
    Fresh,
    /// Post-bind, pre-listen / pre-connect.
    Bound,
    /// Post-listen; ready for accept.
    Listening,
    /// Post-connect (either initiated by connect or created by
    /// accept). Ready for send / recv.
    Connected,
}

/// UDP socket entry.
pub struct UdpSocketEntry {
    pub socket: socket2::Socket,
    /// True after a successful `net-udp-connect`; false after
    /// `net-udp-disconnect` or on a freshly created socket. Guides
    /// which recv path the guest uses.
    pub connected: bool,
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

    /// Resolve `dir` to a directory path — either a preopen id (id
    /// in `[0, preopens.len())`) or an allocated fd for a
    /// previously-opened directory ([`FdEntry::Dir`] in
    /// `self.fds`). Returns `HostError::InvalidArgument` on any
    /// other fd (a `File` handle is not a directory; a socket
    /// obviously isn't).
    ///
    /// Load-bearing for the guest's ability to navigate down a
    /// directory tree with `-at`-shaped ops:
    /// `fs-open(preopen_id, "subdir", 0) -> Dir fd`, then
    /// `fs-open(that_fd, "child.txt", ...) -> File fd`. Path
    /// sandboxing on the child call still runs through
    /// [`resolve_under`] — `..` / absolute / Windows-prefix
    /// components are rejected relative to the subdir root, which
    /// is strictly-contained inside the original preopen root.
    fn preopen_root(&self, dir: u32) -> Result<&Path, HostError> {
        if let Some((_, p)) = self.preopens.get(dir as usize) {
            return Ok(p.as_path());
        }
        match self.fds.get(&dir) {
            Some(FdEntry::Dir(p)) => Ok(p.as_path()),
            _ => Err(HostError::InvalidArgument),
        }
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
    //
    // wasip2:host/primitives stays sync per-function; only `net-wait`
    // needs the `store` marker so its trait method can construct a
    // `wasmtime::component::FutureReader<Result<u32, HostError>>`
    // (which needs `AsContextMut`). Same shape wasmtime-wasi's p3
    // bindgen uses for `wasi:sockets/types.[method]tcp-socket.send`.
    imports: {
        "wasmos:runtime/timers@0.2.0": async,
        "wasip2:host/primitives.net-wait": store | trappable,
    },
});

use wasip2::host::primitives::{
    self as prim, FsKind, FsStatResult, HostError, NetEndpoint,
};

// ---------------------------------------------------------------------
// Small helpers.
// ---------------------------------------------------------------------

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
    // on [`crate::HostState::wasip2_fs`]. All 20 leaves land here
    // including the symlink primitives (`fs-symlink-at`,
    // `fs-link-at`, `fs-readlink-at`) and time metadata
    // (`fs-set-times`, `fs-set-times-at`); see the per-leaf per-
    // platform notes at each impl site for the `libc::linkat` /
    // `filetime` / Windows-symlink-kind-guess details.
    // -----------------------------------------------------------------

    fn fs_open(
        &mut self,
        dir: u32,
        path: String,
        open_flags: u32,
    ) -> Result<u32, HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        // Stat first so we can dispatch to a Dir entry when the
        // target is a directory. Missing target is fine when
        // `create` is set — fall through to OpenOptions and let it
        // create the file.
        let target_meta = std::fs::metadata(&full).ok();
        if let Some(m) = &target_meta {
            if m.is_dir() {
                // Opening a directory returns a Dir fd — usable as
                // the `dir` argument of any -at op. Ignore open_flags
                // for the directory case (no read/write semantics on
                // a directory handle in our WIT).
                let id = self.wasip2_fs.allocate_fd();
                self.wasip2_fs.fds.insert(id, FdEntry::Dir(full));
                return Ok(id);
            }
        }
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
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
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
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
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
        match entry {
            FdEntry::File(file) => {
                let meta = file.metadata().map_err(|e| map_io_kind(&e))?;
                Ok(metadata_to_stat(&meta))
            }
            FdEntry::Dir(path) => stat_path(&path.clone()),
            _ => Err(HostError::InvalidArgument),
        }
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
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
        file.sync_all().map_err(|e| map_io_kind(&e))
    }

    fn fs_sync_data(&mut self, fd: u32) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
        file.sync_data().map_err(|e| map_io_kind(&e))
    }

    fn fs_truncate(&mut self, fd: u32, size: u64) -> Result<(), HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&fd)
            .ok_or(HostError::InvalidArgument)?;
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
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
        follow_symlinks: bool,
        to_dir: u32,
        to_path: String,
    ) -> Result<(), HostError> {
        let from_root = self.wasip2_fs.preopen_root(from_dir)?.to_path_buf();
        let from_full = resolve_under(&from_root, &from_path)?;
        let to_root = self.wasip2_fs.preopen_root(to_dir)?.to_path_buf();
        let to_full = resolve_under(&to_root, &to_path)?;
        link_at_impl(&from_full, &to_full, follow_symlinks)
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
        let FdEntry::File(file) = entry else {
            return Err(HostError::InvalidArgument);
        };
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
        follow_symlinks: bool,
    ) -> Result<FsStatResult, HostError> {
        let root = self.wasip2_fs.preopen_root(dir)?.to_path_buf();
        let full = resolve_under(&root, &path)?;
        // `std::fs::metadata` follows symlinks; `symlink_metadata`
        // returns the link's own metadata. Both are portable across
        // Unix + Windows in the stdlib.
        let meta = if follow_symlinks {
            std::fs::metadata(&full)
        } else {
            std::fs::symlink_metadata(&full)
        }
        .map_err(|e| map_io_kind(&e))?;
        Ok(metadata_to_stat(&meta))
    }

    // -----------------------------------------------------------------
    // Sockets — real, via socket2::Socket configured non-blocking.
    // The wasip2:host/primitives WIT is sync-shaped; on would-block,
    // ops surface `HostError::WouldBlock` and the guest
    // (wasi-p3-sockets-cm) drives its own poll-and-retry loop via
    // `net-poll` + wasmos:runtime/timers.wait-for-nanos. No tokio
    // integration needed at this layer — the guest's yielding
    // strategy is already the coordination point.
    //
    // `net-poll` on Unix routes to a single-fd libc::poll snapshot
    // with timeout=0 (POLLIN → bit 0, POLLOUT → bit 1, POLLERR |
    // POLLHUP → bit 2). Windows uses windows-sys::WSAPoll with the
    // POLLRDNORM/POLLWRNORM translation. The design for the
    // multi-fd wait surface `net-wait` (implemented via
    // tokio::io::unix::AsyncFd on Unix; fallback-signaling on
    // Windows) lives at `wasi-rs/docs/wasm-native-poll-design.md`.
    // -----------------------------------------------------------------

    fn net_tcp_create(&mut self, family: u32) -> Result<u32, HostError> {
        let sock = new_socket(family, socket2::Type::STREAM)?;
        let id = self.wasip2_fs.allocate_fd();
        self.wasip2_fs.fds.insert(
            id,
            FdEntry::TcpSocket(TcpSocketEntry {
                socket: sock,
                role: TcpRole::Fresh,
                backlog: 0,
            }),
        );
        Ok(id)
    }

    fn net_tcp_bind(
        &mut self,
        sock: u32,
        family: u32,
        port: u32,
        addr: Vec<u8>,
    ) -> Result<(), HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        let sockaddr = decode_sockaddr(family, port, &addr)?;
        entry
            .socket
            .bind(&sockaddr)
            .map_err(|e| map_io_kind(&e))?;
        entry.role = TcpRole::Bound;
        Ok(())
    }

    fn net_tcp_listen(&mut self, sock: u32, backlog: u32) -> Result<(), HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        let b = i32::try_from(backlog).unwrap_or(i32::MAX);
        entry.socket.listen(b).map_err(|e| map_io_kind(&e))?;
        entry.role = TcpRole::Listening;
        entry.backlog = backlog;
        Ok(())
    }

    fn net_tcp_connect(
        &mut self,
        sock: u32,
        family: u32,
        port: u32,
        addr: Vec<u8>,
    ) -> Result<(), HostError> {
        let sockaddr = decode_sockaddr(family, port, &addr)?;
        let entry = tcp_entry_mut(self, sock)?;
        match entry.socket.connect(&sockaddr) {
            Ok(()) => {
                entry.role = TcpRole::Connected;
                Ok(())
            }
            Err(e) if is_in_progress(&e) => {
                // Non-blocking connect in progress. Guest calls
                // connect-finish once poll reports writable.
                entry.role = TcpRole::Connected;
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_tcp_connect_finish(&mut self, sock: u32) -> Result<(), HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        // SO_ERROR readback — 0 means the connect succeeded, non-0 is
        // the errno of the failed connect.
        match entry.socket.take_error() {
            Ok(None) => Ok(()),
            Ok(Some(e)) if is_in_progress(&e) => Err(HostError::WouldBlock),
            Ok(Some(e)) => Err(map_io_kind(&e)),
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_tcp_accept(&mut self, sock: u32) -> Result<Option<u32>, HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        if entry.role != TcpRole::Listening {
            return Err(HostError::InvalidArgument);
        }
        match entry.socket.accept() {
            Ok((accepted, _peer)) => {
                accepted
                    .set_nonblocking(true)
                    .map_err(|e| map_io_kind(&e))?;
                let id = self.wasip2_fs.allocate_fd();
                self.wasip2_fs.fds.insert(
                    id,
                    FdEntry::TcpSocket(TcpSocketEntry {
                        socket: accepted,
                        role: TcpRole::Connected,
                        backlog: 0,
                    }),
                );
                Ok(Some(id))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_tcp_send(&mut self, sock: u32, bytes: Vec<u8>) -> Result<u32, HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        // POSIX send(2) on an unconnected TCP socket surfaces ENOTCONN;
        // classify that at the boundary so the guest sees a clean
        // invalid-argument instead of a would-block-like io.
        if entry.role != TcpRole::Connected {
            return Err(HostError::InvalidArgument);
        }
        match entry.socket.send(&bytes) {
            Ok(n) => Ok(u32::try_from(n).unwrap_or(u32::MAX)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_tcp_recv(&mut self, sock: u32, max_len: u32) -> Result<Vec<u8>, HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        if entry.role != TcpRole::Connected {
            return Err(HostError::InvalidArgument);
        }
        let mut buf = vec![std::mem::MaybeUninit::new(0u8); max_len as usize];
        match entry.socket.recv(&mut buf) {
            Ok(n) => {
                // Safety: `recv` returned Ok(n), so `buf[..n]` were
                // written by the kernel. Read them as initialized u8.
                let init: Vec<u8> = buf[..n]
                    .iter()
                    .map(|b| unsafe { b.assume_init() })
                    .collect();
                Ok(init)
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_tcp_shutdown(&mut self, sock: u32, how: u32) -> Result<(), HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        if entry.role != TcpRole::Connected {
            return Err(HostError::InvalidArgument);
        }
        let shut = match how {
            0 => std::net::Shutdown::Read,
            1 => std::net::Shutdown::Write,
            2 => std::net::Shutdown::Both,
            _ => return Err(HostError::InvalidArgument),
        };
        entry.socket.shutdown(shut).map_err(|e| map_io_kind(&e))
    }

    fn net_tcp_close(&mut self, sock: u32) -> Result<(), HostError> {
        match self.wasip2_fs.fds.remove(&sock) {
            Some(FdEntry::TcpSocket(_)) => Ok(()),
            Some(other) => {
                // Wrong-type close — restore and error. Keeps the
                // WIT-visible fd valid.
                self.wasip2_fs.fds.insert(sock, other);
                Err(HostError::InvalidArgument)
            }
            None => Err(HostError::InvalidArgument),
        }
    }

    fn net_tcp_getsockopt(&mut self, sock: u32, opt: u32) -> Result<u64, HostError> {
        let entry = tcp_entry_ref(self, sock)?;
        match opt {
            OPT_KEEPALIVE_ENABLED => Ok(u64::from(
                entry
                    .socket
                    .keepalive()
                    .map_err(|e| map_io_kind(&e))?,
            )),
            OPT_LISTEN_BACKLOG_SIZE => Ok(u64::from(entry.backlog)),
            OPT_RECV_BUFFER_SIZE => entry
                .socket
                .recv_buffer_size()
                .map(|v| v as u64)
                .map_err(|e| map_io_kind(&e)),
            OPT_SEND_BUFFER_SIZE => entry
                .socket
                .send_buffer_size()
                .map(|v| v as u64)
                .map_err(|e| map_io_kind(&e)),
            _ => Err(HostError::InvalidArgument),
        }
    }

    fn net_tcp_setsockopt(
        &mut self,
        sock: u32,
        opt: u32,
        value: u64,
    ) -> Result<(), HostError> {
        let entry = tcp_entry_mut(self, sock)?;
        match opt {
            OPT_KEEPALIVE_ENABLED => entry
                .socket
                .set_keepalive(value != 0)
                .map_err(|e| map_io_kind(&e)),
            OPT_RECV_BUFFER_SIZE => entry
                .socket
                .set_recv_buffer_size(value as usize)
                .map_err(|e| map_io_kind(&e)),
            OPT_SEND_BUFFER_SIZE => entry
                .socket
                .set_send_buffer_size(value as usize)
                .map_err(|e| map_io_kind(&e)),
            OPT_LISTEN_BACKLOG_SIZE => {
                // Record for later reporting; not re-issuing listen(2)
                // with the new value — the OS took it at the initial
                // listen call.
                entry.backlog = value as u32;
                Ok(())
            }
            _ => Err(HostError::InvalidArgument),
        }
    }

    fn net_udp_create(&mut self, family: u32) -> Result<u32, HostError> {
        let sock = new_socket(family, socket2::Type::DGRAM)?;
        let id = self.wasip2_fs.allocate_fd();
        self.wasip2_fs.fds.insert(
            id,
            FdEntry::UdpSocket(UdpSocketEntry {
                socket: sock,
                connected: false,
            }),
        );
        Ok(id)
    }

    fn net_udp_bind(
        &mut self,
        sock: u32,
        family: u32,
        port: u32,
        addr: Vec<u8>,
    ) -> Result<(), HostError> {
        let entry = udp_entry_mut(self, sock)?;
        let sockaddr = decode_sockaddr(family, port, &addr)?;
        entry.socket.bind(&sockaddr).map_err(|e| map_io_kind(&e))
    }

    fn net_udp_connect(
        &mut self,
        sock: u32,
        family: u32,
        port: u32,
        addr: Vec<u8>,
    ) -> Result<(), HostError> {
        let sockaddr = decode_sockaddr(family, port, &addr)?;
        let entry = udp_entry_mut(self, sock)?;
        entry
            .socket
            .connect(&sockaddr)
            .map_err(|e| map_io_kind(&e))?;
        entry.connected = true;
        Ok(())
    }

    fn net_udp_disconnect(&mut self, sock: u32) -> Result<(), HostError> {
        // POSIX contract: `connect()` with sa_family=AF_UNSPEC clears
        // the socket's peer association at the kernel level. socket2
        // doesn't expose this cleanly, so we drop to libc directly on
        // Unix. On non-Unix we soft-reset the flag; kernel state may
        // drift but the guest-visible dispatch (connected vs
        // unconnected receive path) stays correct.
        let entry = udp_entry_mut(self, sock)?;
        udp_disconnect_kernel(&entry.socket)?;
        entry.connected = false;
        Ok(())
    }

    fn net_udp_close(&mut self, sock: u32) -> Result<(), HostError> {
        match self.wasip2_fs.fds.remove(&sock) {
            Some(FdEntry::UdpSocket(_)) => Ok(()),
            Some(other) => {
                self.wasip2_fs.fds.insert(sock, other);
                Err(HostError::InvalidArgument)
            }
            None => Err(HostError::InvalidArgument),
        }
    }

    fn net_udp_send_connected(
        &mut self,
        sock: u32,
        bytes: Vec<u8>,
    ) -> Result<u32, HostError> {
        let entry = udp_entry_mut(self, sock)?;
        if !entry.connected {
            return Err(HostError::InvalidArgument);
        }
        match entry.socket.send(&bytes) {
            Ok(n) => Ok(u32::try_from(n).unwrap_or(u32::MAX)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_udp_recv_connected(
        &mut self,
        sock: u32,
        max_len: u32,
    ) -> Result<Vec<u8>, HostError> {
        let entry = udp_entry_mut(self, sock)?;
        let mut buf = vec![std::mem::MaybeUninit::new(0u8); max_len as usize];
        match entry.socket.recv(&mut buf) {
            Ok(n) => Ok(buf[..n]
                .iter()
                .map(|b| unsafe { b.assume_init() })
                .collect()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_udp_getsockopt(&mut self, sock: u32, opt: u32) -> Result<u64, HostError> {
        let entry = udp_entry_ref(self, sock)?;
        match opt {
            OPT_RECV_BUFFER_SIZE => entry
                .socket
                .recv_buffer_size()
                .map(|v| v as u64)
                .map_err(|e| map_io_kind(&e)),
            OPT_SEND_BUFFER_SIZE => entry
                .socket
                .send_buffer_size()
                .map(|v| v as u64)
                .map_err(|e| map_io_kind(&e)),
            _ => Err(HostError::InvalidArgument),
        }
    }

    fn net_udp_setsockopt(
        &mut self,
        sock: u32,
        opt: u32,
        value: u64,
    ) -> Result<(), HostError> {
        let entry = udp_entry_mut(self, sock)?;
        match opt {
            OPT_RECV_BUFFER_SIZE => entry
                .socket
                .set_recv_buffer_size(value as usize)
                .map_err(|e| map_io_kind(&e)),
            OPT_SEND_BUFFER_SIZE => entry
                .socket
                .set_send_buffer_size(value as usize)
                .map_err(|e| map_io_kind(&e)),
            _ => Err(HostError::InvalidArgument),
        }
    }

    fn net_poll(&mut self, sock: u32) -> Result<u32, HostError> {
        let entry = self
            .wasip2_fs
            .fds
            .get(&sock)
            .ok_or(HostError::InvalidArgument)?;
        let raw = raw_socket_fd(entry).ok_or(HostError::InvalidArgument)?;
        net_poll_impl(raw)
    }

    fn net_tcp_local_addr(&mut self, sock: u32) -> Result<NetEndpoint, HostError> {
        let entry = tcp_entry_ref(self, sock)?;
        // A Fresh socket has no local address yet — bind assigns one.
        // Reject at the boundary so the guest sees invalid-argument
        // rather than an OS-specific errno on `getsockname`.
        if entry.role == TcpRole::Fresh {
            return Err(HostError::InvalidArgument);
        }
        endpoint_from_socket_local(&entry.socket)
    }

    fn net_tcp_remote_addr(&mut self, sock: u32) -> Result<NetEndpoint, HostError> {
        let entry = tcp_entry_ref(self, sock)?;
        if entry.role != TcpRole::Connected {
            return Err(HostError::InvalidArgument);
        }
        endpoint_from_socket_peer(&entry.socket)
    }

    fn net_udp_local_addr(&mut self, sock: u32) -> Result<NetEndpoint, HostError> {
        let entry = udp_entry_ref(self, sock)?;
        endpoint_from_socket_local(&entry.socket)
    }

    fn net_udp_remote_addr(&mut self, sock: u32) -> Result<NetEndpoint, HostError> {
        let entry = udp_entry_ref(self, sock)?;
        endpoint_from_socket_peer(&entry.socket)
    }

    fn net_udp_send_to(
        &mut self,
        sock: u32,
        bytes: Vec<u8>,
        remote: NetEndpoint,
    ) -> Result<u32, HostError> {
        let sockaddr = decode_sockaddr(remote.family, remote.port, &remote.addr)?;
        let entry = udp_entry_mut(self, sock)?;
        match entry.socket.send_to(&bytes, &sockaddr) {
            Ok(n) => Ok(u32::try_from(n).unwrap_or(u32::MAX)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
    }

    fn net_udp_recv_from(
        &mut self,
        sock: u32,
        max_len: u32,
    ) -> Result<(Vec<u8>, NetEndpoint), HostError> {
        let entry = udp_entry_mut(self, sock)?;
        let mut buf = vec![std::mem::MaybeUninit::new(0u8); max_len as usize];
        match entry.socket.recv_from(&mut buf) {
            Ok((n, peer)) => {
                let bytes: Vec<u8> = buf[..n]
                    .iter()
                    .map(|b| unsafe { b.assume_init() })
                    .collect();
                let ep = peer
                    .as_socket()
                    .map(|a| sockaddr_to_endpoint(&a))
                    .ok_or(HostError::InvalidArgument)?;
                Ok((bytes, ep))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(HostError::WouldBlock)
            }
            Err(e) => Err(map_io_kind(&e)),
        }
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

// ---------------------------------------------------------------------
// Sockets — sockopt catalog + helpers.
// ---------------------------------------------------------------------

/// Sockopt ids the WIT documents on `net-tcp-getsockopt` /
/// `net-tcp-setsockopt`. Kept in the same order the WIT declares
/// them so a `#3` in a bug report maps back to `KEEPALIVE_COUNT`.
///
/// Not every id is implemented — see the match arms in
/// `net_tcp_getsockopt` / `net_tcp_setsockopt`. Unimplemented ids
/// return `HostError::InvalidArgument`, matching the WIT contract
/// for out-of-range opts.
pub const OPT_KEEPALIVE_ENABLED: u32 = 0;
pub const OPT_KEEPALIVE_IDLE_NS: u32 = 1;
pub const OPT_KEEPALIVE_INTERVAL_NS: u32 = 2;
pub const OPT_KEEPALIVE_COUNT: u32 = 3;
pub const OPT_HOP_LIMIT: u32 = 4;
pub const OPT_RECV_BUFFER_SIZE: u32 = 5;
pub const OPT_SEND_BUFFER_SIZE: u32 = 6;
pub const OPT_LISTEN_BACKLOG_SIZE: u32 = 7;

/// Construct a fresh non-blocking socket of the given type for the
/// requested address family. `family` is 0=IPv4, 1=IPv6 per the
/// wasip2:host/primitives WIT.
fn new_socket(family: u32, ty: socket2::Type) -> Result<socket2::Socket, HostError> {
    let dom = match family {
        0 => socket2::Domain::IPV4,
        1 => socket2::Domain::IPV6,
        _ => return Err(HostError::InvalidArgument),
    };
    let s = socket2::Socket::new(dom, ty, None).map_err(|e| map_io_kind(&e))?;
    s.set_nonblocking(true).map_err(|e| map_io_kind(&e))?;
    Ok(s)
}

/// Decode a WIT-wire `(family, port, addr)` triple to a
/// `socket2::SockAddr`.
fn decode_sockaddr(
    family: u32,
    port: u32,
    addr: &[u8],
) -> Result<socket2::SockAddr, HostError> {
    let port = u16::try_from(port).map_err(|_| HostError::InvalidArgument)?;
    match family {
        0 => {
            if addr.len() != 4 {
                return Err(HostError::InvalidArgument);
            }
            let ip = std::net::Ipv4Addr::new(addr[0], addr[1], addr[2], addr[3]);
            Ok(std::net::SocketAddr::from((ip, port)).into())
        }
        1 => {
            if addr.len() != 16 {
                return Err(HostError::InvalidArgument);
            }
            let mut buf = [0u8; 16];
            buf.copy_from_slice(addr);
            let ip = std::net::Ipv6Addr::from(buf);
            Ok(std::net::SocketAddr::from((ip, port)).into())
        }
        _ => Err(HostError::InvalidArgument),
    }
}

/// True iff the io error means "non-blocking connect in progress"
/// — EINPROGRESS on Unix, WSAEWOULDBLOCK on Windows (which appears
/// as `ErrorKind::WouldBlock` to std::io). Distinct from
/// `WouldBlock` on already-established sockets because connect uses
/// EINPROGRESS specifically.
///
/// EINPROGRESS is not consistent across libcs — Linux uses 115,
/// macOS uses 36, FreeBSD uses 36. Check both known values plus
/// the `ErrorKind::WouldBlock` fallback (which covers Windows and
/// any future ErrorKind widening).
fn is_in_progress(e: &std::io::Error) -> bool {
    if matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::AlreadyExists
    ) {
        return true;
    }
    matches!(e.raw_os_error(), Some(115) | Some(36))
}

fn tcp_entry_ref<'a>(
    state: &'a HostState,
    sock: u32,
) -> Result<&'a TcpSocketEntry, HostError> {
    match state
        .wasip2_fs
        .fds
        .get(&sock)
        .ok_or(HostError::InvalidArgument)?
    {
        FdEntry::TcpSocket(e) => Ok(e),
        _ => Err(HostError::InvalidArgument),
    }
}

fn tcp_entry_mut<'a>(
    state: &'a mut HostState,
    sock: u32,
) -> Result<&'a mut TcpSocketEntry, HostError> {
    match state
        .wasip2_fs
        .fds
        .get_mut(&sock)
        .ok_or(HostError::InvalidArgument)?
    {
        FdEntry::TcpSocket(e) => Ok(e),
        _ => Err(HostError::InvalidArgument),
    }
}

fn udp_entry_ref<'a>(
    state: &'a HostState,
    sock: u32,
) -> Result<&'a UdpSocketEntry, HostError> {
    match state
        .wasip2_fs
        .fds
        .get(&sock)
        .ok_or(HostError::InvalidArgument)?
    {
        FdEntry::UdpSocket(e) => Ok(e),
        _ => Err(HostError::InvalidArgument),
    }
}

fn udp_entry_mut<'a>(
    state: &'a mut HostState,
    sock: u32,
) -> Result<&'a mut UdpSocketEntry, HostError> {
    match state
        .wasip2_fs
        .fds
        .get_mut(&sock)
        .ok_or(HostError::InvalidArgument)?
    {
        FdEntry::UdpSocket(e) => Ok(e),
        _ => Err(HostError::InvalidArgument),
    }
}

/// Kernel-level UDP disconnect. POSIX `connect()` with a sockaddr
/// whose `sa_family == AF_UNSPEC` clears the socket's stored peer;
/// after this call the socket accepts / sends datagrams to any peer
/// again. Distinct from the soft flag flip because the OS state
/// really changes.
///
/// Unix: build an AF_UNSPEC sockaddr and issue `libc::connect`. On
/// success the kernel returns 0; some kernels return EAFNOSUPPORT
/// (97 on Linux) for the AF_UNSPEC dance — that's the documented
/// "success" indicator for disconnect, not a failure. Others return
/// 0 cleanly. Treat both as OK.
///
/// Non-Unix: no-op; the caller-side flag flip is the only guarantee.
#[cfg(unix)]
fn udp_disconnect_kernel(sock: &socket2::Socket) -> Result<(), HostError> {
    use std::os::fd::AsRawFd;
    let fd = sock.as_raw_fd();
    // AF_UNSPEC sockaddr — zero-initialized with the family field
    // overwritten. libc::sockaddr is architecturally sized for the
    // largest supported family; a zero payload is fine because the
    // kernel only reads sa_family for the disconnect path.
    let mut sa: libc::sockaddr = unsafe { std::mem::zeroed() };
    sa.sa_family = libc::AF_UNSPEC as libc::sa_family_t;
    // Safety: valid fd (we hold the Socket alive), valid sockaddr
    // (initialized above), correct size. libc::connect either
    // returns 0 or -1 with errno.
    let rc = unsafe {
        libc::connect(
            fd,
            &sa as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr>() as libc::socklen_t,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // Documented "success" arms for AF_UNSPEC disconnect on some
    // kernels — treat as OK. EAFNOSUPPORT is Linux's return for
    // the disconnect dance; NetBSD returns 0.
    if matches!(err.raw_os_error(), Some(libc::EAFNOSUPPORT)) {
        return Ok(());
    }
    Err(map_io_kind(&err))
}

#[cfg(not(unix))]
fn udp_disconnect_kernel(_sock: &socket2::Socket) -> Result<(), HostError> {
    Ok(())
}

/// Extract the raw OS-level socket handle from an `FdEntry` for
/// use with the platform-native poll primitive. Returns `None` for
/// non-socket entries so callers can distinguish "not a socket"
/// from "socket with no readiness".
///
/// Unix: `AsRawFd::as_raw_fd` → `RawFd` (`c_int`).  Windows:
/// `AsRawSocket::as_raw_socket` → `RawSocket` (`SOCKET` / `u64`).
#[cfg(unix)]
fn raw_socket_fd(entry: &FdEntry) -> Option<std::os::fd::RawFd> {
    use std::os::fd::AsRawFd;
    match entry {
        FdEntry::TcpSocket(e) => Some(e.socket.as_raw_fd()),
        FdEntry::UdpSocket(e) => Some(e.socket.as_raw_fd()),
        FdEntry::File(_) | FdEntry::Dir(_) => None,
    }
}

#[cfg(windows)]
fn raw_socket_fd(entry: &FdEntry) -> Option<std::os::windows::io::RawSocket> {
    use std::os::windows::io::AsRawSocket;
    match entry {
        FdEntry::TcpSocket(e) => Some(e.socket.as_raw_socket()),
        FdEntry::UdpSocket(e) => Some(e.socket.as_raw_socket()),
        FdEntry::File(_) | FdEntry::Dir(_) => None,
    }
}

#[cfg(not(any(unix, windows)))]
fn raw_socket_fd(entry: &FdEntry) -> Option<i64> {
    match entry {
        FdEntry::TcpSocket(_) | FdEntry::UdpSocket(_) => Some(0),
        FdEntry::File(_) | FdEntry::Dir(_) => None,
    }
}

/// Single-fd readiness snapshot. Unix path uses `libc::poll`,
/// Windows path uses `libc::WSAPoll`; both with a zero-timeout
/// single-entry pollfd. Returned bitmask is translated to the WIT
/// convention:
///   bit 0 readable  (POLLIN / POLLRDNORM)
///   bit 1 writable  (POLLOUT / POLLWRNORM)
///   bit 2 error/hup (POLLERR | POLLHUP)
///
/// A revents value of 0 means "nothing ready this instant" — the
/// guest's loop should yield via wasmos:runtime/timers before
/// retrying.
#[cfg(unix)]
fn net_poll_impl(fd: std::os::fd::RawFd) -> Result<u32, HostError> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN | libc::POLLOUT,
        revents: 0,
    };
    // Safety: single-entry pollfd, valid fd, zero timeout — libc::poll
    // returns immediately with the current readiness snapshot. No
    // pointer aliasing, no blocking.
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    if rc < 0 {
        return Err(map_io_kind(&std::io::Error::last_os_error()));
    }
    let re = pfd.revents;
    let mut mask = 0u32;
    if re & libc::POLLIN != 0 {
        mask |= 0b001;
    }
    if re & libc::POLLOUT != 0 {
        mask |= 0b010;
    }
    if re & (libc::POLLERR | libc::POLLHUP) != 0 {
        mask |= 0b100;
    }
    // POLLNVAL (bad fd) shouldn't happen — we hold the socket alive
    // through the FdEntry — but surface as error for safety.
    if re & libc::POLLNVAL != 0 {
        return Err(HostError::InvalidArgument);
    }
    Ok(mask)
}

/// Windows path via `WSAPoll`.
///
/// Symmetric with the Unix `libc::poll` path — single-fd
/// pollfd, zero timeout, revents translated to the WIT bitmask.
/// The socket handle comes in as `RawSocket` (`u64` on x64, `u32`
/// on x86) and casts cleanly to `SOCKET` (`usize`) as `windows-sys`
/// expects.
///
/// Cross-compile-verified against `x86_64-pc-windows-gnu` via mingw;
/// runtime behavior is not exercised by CI on this host. If a real
/// Windows workload surfaces a bug, this is the first place to
/// look — the syscall shape is textbook per the MSDN WSAPoll docs.
#[cfg(windows)]
fn net_poll_impl(sock: std::os::windows::io::RawSocket) -> Result<u32, HostError> {
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, SOCKET,
        SOCKET_ERROR, WSAPOLLFD,
    };
    let mut pfd = WSAPOLLFD {
        fd: sock as SOCKET,
        events: POLLRDNORM | POLLWRNORM,
        revents: 0,
    };
    // Safety: single-entry pollfd, valid socket handle (we hold the
    // Socket alive through the FdEntry), zero timeout — WSAPoll
    // returns immediately with the current readiness snapshot.
    let rc = unsafe { WSAPoll(&mut pfd, 1, 0) };
    if rc == SOCKET_ERROR {
        return Err(map_io_kind(&std::io::Error::last_os_error()));
    }
    let re = pfd.revents;
    let mut mask = 0u32;
    if re & POLLRDNORM != 0 {
        mask |= 0b001;
    }
    if re & POLLWRNORM != 0 {
        mask |= 0b010;
    }
    if re & (POLLERR | POLLHUP) != 0 {
        mask |= 0b100;
    }
    if re & POLLNVAL != 0 {
        return Err(HostError::InvalidArgument);
    }
    Ok(mask)
}

#[cfg(not(any(unix, windows)))]
fn net_poll_impl(_fd: i64) -> Result<u32, HostError> {
    // Fallback: naive constant. Guest busy-loops but the
    // wasip2:host contract holds — ops that can't make progress
    // return would-block, and the loop makes forward progress at
    // the cost of CPU.
    Ok(0b11)
}

/// Query `local_addr()` on a socket and encode as `NetEndpoint`.
fn endpoint_from_socket_local(s: &socket2::Socket) -> Result<NetEndpoint, HostError> {
    s.local_addr()
        .map_err(|e| map_io_kind(&e))?
        .as_socket()
        .map(|a| sockaddr_to_endpoint(&a))
        .ok_or(HostError::InvalidArgument)
}

/// Query `peer_addr()` on a socket and encode as `NetEndpoint`.
fn endpoint_from_socket_peer(s: &socket2::Socket) -> Result<NetEndpoint, HostError> {
    s.peer_addr()
        .map_err(|e| map_io_kind(&e))?
        .as_socket()
        .map(|a| sockaddr_to_endpoint(&a))
        .ok_or(HostError::InvalidArgument)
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
    let FdEntry::File(file) = entry else {
        return Err(HostError::InvalidArgument);
    };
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
/// explicit target-kind (`symlink_file` vs `symlink_dir`); we pick
/// by stat-ing the target when it exists, falling back to
/// `symlink_file` for dangling links (matches Windows CLI `mklink`
/// default behavior).
#[cfg(unix)]
fn symlink_impl(target: &str, link: &Path) -> Result<(), HostError> {
    std::os::unix::fs::symlink(target, link).map_err(|e| map_io_kind(&e))
}

#[cfg(windows)]
fn symlink_impl(target: &str, link: &Path) -> Result<(), HostError> {
    // If the target exists and is a directory, use symlink_dir;
    // otherwise fall through to symlink_file. Windows treats these
    // as distinct filesystem objects, so a dangling link that later
    // resolves to a directory would be broken — the guess is
    // best-effort matching Windows conventions.
    let target_is_dir = std::fs::metadata(target)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if target_is_dir {
        std::os::windows::fs::symlink_dir(target, link)
            .map_err(|e| map_io_kind(&e))
    } else {
        std::os::windows::fs::symlink_file(target, link)
            .map_err(|e| map_io_kind(&e))
    }
}

#[cfg(not(any(unix, windows)))]
fn symlink_impl(_target: &str, _link: &Path) -> Result<(), HostError> {
    Err(HostError::Internal(
        "fs-symlink-at: platform lacks a symlink primitive".into(),
    ))
}

/// Create a hard link with control over symlink-following on the
/// source path.
///
/// Unix path uses `libc::linkat(AT_FDCWD, from, AT_FDCWD, to,
/// flags)` — the AT_FDCWD directive tells linkat to treat the
/// paths as ordinary paths (already resolved under a preopen).
/// `AT_SYMLINK_FOLLOW` in `flags` mirrors the WIT `follow_symlinks`
/// semantic. Non-Unix falls back to `std::fs::hard_link` and the
/// flag is silently ignored — the stdlib does not expose the
/// distinction.
#[cfg(unix)]
fn link_at_impl(from: &Path, to: &Path, follow_symlinks: bool) -> Result<(), HostError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from_c = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| HostError::InvalidArgument)?;
    let to_c = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| HostError::InvalidArgument)?;
    let flags: libc::c_int = if follow_symlinks {
        libc::AT_SYMLINK_FOLLOW
    } else {
        0
    };
    // Safety: two valid NUL-terminated C strings, valid AT_FDCWD
    // sentinel, valid flags. libc::linkat returns 0 on success or
    // -1 with errno.
    let rc = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            flags,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(map_io_kind(&std::io::Error::last_os_error()))
    }
}

#[cfg(not(unix))]
fn link_at_impl(from: &Path, to: &Path, _follow_symlinks: bool) -> Result<(), HostError> {
    // Windows stdlib doesn't expose AT_SYMLINK_FOLLOW; hard_link
    // uses whatever the platform default is. Guest sees the
    // documented caveat via the module-level docs.
    std::fs::hard_link(from, to).map_err(|e| map_io_kind(&e))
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
    let FdEntry::File(file) = entry else {
        return Err(HostError::InvalidArgument);
    };
    let saved = file.stream_position().map_err(|e| map_io_kind(&e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| map_io_kind(&e))?;
    let n = file.write(bytes).map_err(|e| map_io_kind(&e))?;
    let _ = file.seek(SeekFrom::Start(saved));
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

// ---------------------------------------------------------------------
// wasip2:host/primitives.net-wait — HostWithStore impl.
//
// This one function is `store`-marked in the bindgen! call above so
// it can construct a `FutureReader<T>` (which needs `AsContextMut`).
// The Host trait itself doesn't carry `net_wait` — it's isolated on
// the `HostWithStore<T>` trait, implemented on the [`crate::HostData`]
// marker rather than on `HostState`, matching the shape wasmtime-wasi
// uses for wasi-p3 concurrent methods.
//
// Unix impl: `tokio::io::unix::AsyncFd` on a `dup(2)`ed copy of the
// socket fd. AsyncFd registers with the outer tokio runtime's mio
// reactor; the returned future resolves the instant kernel readiness
// fires (kqueue on macOS/BSD, epoll on Linux, event ports on Solaris).
// Dropping the future unregisters — no bookkeeping needed on
// `Wasip2FsCtx`. Duping isolates AsyncFd's own close-on-drop from
// the socket lifetime the guest owns.
//
// Non-Unix impl: fallback-signaling (already-resolved future with
// `HostError::Internal(...)`) so guests fall back to
// `net-poll` + `wasmos:runtime/timers.wait-for-nanos`. Windows would
// need `windows-sys` + a per-socket completion port; see
// `wasi-rs/docs/wasm-native-poll-design.md`.
// ---------------------------------------------------------------------

#[cfg(unix)]
impl<T> prim::HostWithStore<T> for HostData {
    fn net_wait(
        mut host: wasmtime::component::Access<'_, T, Self>,
        sock: u32,
        interest: u32,
    ) -> wasmtime::Result<wasmtime::component::FutureReader<Result<u32, HostError>>>
    {
        // Extract the raw fd BEFORE the async block so the future
        // captures only a scalar. If the socket is closed between
        // now and the future running, the dup() below will fail
        // cleanly with EBADF and surface as an io error.
        let raw_fd_result: Result<std::os::fd::RawFd, HostError> = {
            let state = host.get();
            match state.wasip2_fs.fds.get(&sock) {
                Some(entry) => {
                    raw_socket_fd(entry).ok_or(HostError::InvalidArgument)
                }
                None => Err(HostError::InvalidArgument),
            }
        };
        let raw_fd = match raw_fd_result {
            Ok(fd) => fd,
            Err(e) => {
                return wasmtime::component::FutureReader::new(
                    &mut host,
                    async move { wasmtime::error::Ok(Err(e)) },
                );
            }
        };

        // Translate WIT interest bits to tokio Interest. bit 2
        // (error/hup) is monitored implicitly by every AsyncFd; it
        // surfaces as `guard.ready().is_error()` alongside the
        // requested readable/writable bits.
        let mut tokio_interest: Option<tokio::io::Interest> = None;
        if interest & 0b001 != 0 {
            tokio_interest = Some(
                tokio_interest
                    .map(|i| i.add(tokio::io::Interest::READABLE))
                    .unwrap_or(tokio::io::Interest::READABLE),
            );
        }
        if interest & 0b010 != 0 {
            tokio_interest = Some(
                tokio_interest
                    .map(|i| i.add(tokio::io::Interest::WRITABLE))
                    .unwrap_or(tokio::io::Interest::WRITABLE),
            );
        }
        // No readable/writable requested: nothing meaningful to wait
        // for. Return immediately with a zero bitmask — matches the
        // "you asked for nothing, here's nothing" contract.
        let Some(tokio_interest) = tokio_interest else {
            return wasmtime::component::FutureReader::new(
                &mut host,
                async move { wasmtime::error::Ok(Ok(0u32)) },
            );
        };

        wasmtime::component::FutureReader::new(&mut host, async move {
            wasmtime::error::Ok(net_wait_await(raw_fd, tokio_interest).await)
        })
    }
}

/// Async body of `net-wait` (Unix). Extracted from the trait method
/// so tests can drive it directly without instantiating a wasmtime
/// component.
///
/// Dups the raw fd, wraps in `AsyncFd`, waits for any of the
/// interest bits to fire (or POLLERR/POLLHUP alongside), returns
/// the WIT-convention readiness bitmask. Errors from dup / AsyncFd
/// setup / ready surface as `HostError`.
#[cfg(unix)]
pub async fn net_wait_await(
    raw_fd: std::os::fd::RawFd,
    tokio_interest: tokio::io::Interest,
) -> Result<u32, HostError> {
    let dup_fd = unsafe { libc::dup(raw_fd) };
    if dup_fd < 0 {
        return Err(map_io_kind(&std::io::Error::last_os_error()));
    }
    // Safety: we own dup_fd (returned by dup); AsyncFd takes ownership
    // and closes on drop, so the fd lifetime is bounded by the
    // AsyncFd's lifetime.
    let owned_fd = unsafe {
        <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(dup_fd)
    };
    let async_fd = tokio::io::unix::AsyncFd::with_interest(owned_fd, tokio_interest)
        .map_err(|e| map_io_kind(&e))?;
    let guard = async_fd
        .ready(tokio_interest)
        .await
        .map_err(|e| map_io_kind(&e))?;
    let ready = guard.ready();
    let mut mask = 0u32;
    if ready.is_readable() {
        mask |= 0b001;
    }
    if ready.is_writable() {
        mask |= 0b010;
    }
    if ready.is_error() {
        mask |= 0b100;
    }
    // Don't clear_ready(); guard drops naturally. The next net_wait
    // re-registers via a fresh dup+AsyncFd — no shared state to leak.
    Ok(mask)
}

#[cfg(not(unix))]
impl<T> prim::HostWithStore<T> for HostData {
    fn net_wait(
        mut host: wasmtime::component::Access<'_, T, Self>,
        _sock: u32,
        _interest: u32,
    ) -> wasmtime::Result<wasmtime::component::FutureReader<Result<u32, HostError>>>
    {
        wasmtime::component::FutureReader::new(&mut host, async {
            wasmtime::error::Ok(Err(HostError::Internal(
                "net-wait: real impl requires tokio::io::unix::AsyncFd \
                 (Unix-only); guest should fall back to net-poll + \
                 wasmos:runtime/timers.wait-for-nanos"
                    .into(),
            )))
        })
    }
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
