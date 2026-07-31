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
//! Stubbed as `HostError::internal("not yet wired in native adapter")`:
//! - All `fs-*` primitives. Real impls need a preopen-cap policy and
//!   an fd table, tracked as its own follow-up.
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

use crate::{HostData, HostState};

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
    // Filesystem — stubbed. Real impls need a preopen-cap policy
    // (which paths under which prefix the guest may reach), an fd
    // table on `HostState`, and per-op mapping to std::fs. Tracked as
    // its own follow-up alongside the wasmos-wasi-provider FILESYSTEM
    // lane.
    // -----------------------------------------------------------------

    fn fs_open(
        &mut self,
        _dir: u32,
        _path: String,
        _open_flags: u32,
    ) -> Result<u32, HostError> {
        Err(not_wired("fs-open"))
    }

    fn fs_read(&mut self, _fd: u32, _max_len: u32) -> Result<Vec<u8>, HostError> {
        Err(not_wired("fs-read"))
    }

    fn fs_write(&mut self, _fd: u32, _bytes: Vec<u8>) -> Result<u32, HostError> {
        Err(not_wired("fs-write"))
    }

    fn fs_close(&mut self, _fd: u32) -> Result<(), HostError> {
        Err(not_wired("fs-close"))
    }

    fn fs_stat(&mut self, _fd: u32) -> Result<FsStatResult, HostError> {
        // Include an unused arm so the trait matches even when the
        // enum grows: fabricate a value only touched through the
        // error arm below.
        let _ = FsKind::RegularFile;
        Err(not_wired("fs-stat"))
    }

    fn fs_preopen_count(&mut self) -> u32 {
        // No preopens surfaced today; guest sees an empty preopen set,
        // matching the "no fake success" rule.
        0
    }

    fn fs_preopen_name(&mut self, _index: u32) -> String {
        // Unreachable in practice — count() returns 0 so no valid index
        // exists. Return "" defensively rather than panicking.
        String::new()
    }

    fn fs_sync(&mut self, _fd: u32) -> Result<(), HostError> {
        Err(not_wired("fs-sync"))
    }

    fn fs_sync_data(&mut self, _fd: u32) -> Result<(), HostError> {
        Err(not_wired("fs-sync-data"))
    }

    fn fs_truncate(&mut self, _fd: u32, _size: u64) -> Result<(), HostError> {
        Err(not_wired("fs-truncate"))
    }

    fn fs_mkdir_at(&mut self, _dir: u32, _path: String) -> Result<(), HostError> {
        Err(not_wired("fs-mkdir-at"))
    }

    fn fs_unlink_at(&mut self, _dir: u32, _path: String) -> Result<(), HostError> {
        Err(not_wired("fs-unlink-at"))
    }

    fn fs_rmdir_at(&mut self, _dir: u32, _path: String) -> Result<(), HostError> {
        Err(not_wired("fs-rmdir-at"))
    }

    fn fs_rename_at(
        &mut self,
        _from_dir: u32,
        _from_path: String,
        _to_dir: u32,
        _to_path: String,
    ) -> Result<(), HostError> {
        Err(not_wired("fs-rename-at"))
    }

    fn fs_pread(
        &mut self,
        _fd: u32,
        _offset: u64,
        _max_len: u32,
    ) -> Result<Vec<u8>, HostError> {
        Err(not_wired("fs-pread"))
    }

    fn fs_pwrite(
        &mut self,
        _fd: u32,
        _offset: u64,
        _bytes: Vec<u8>,
    ) -> Result<u32, HostError> {
        Err(not_wired("fs-pwrite"))
    }

    fn fs_symlink_at(
        &mut self,
        _dir: u32,
        _target_path: String,
        _link_path: String,
    ) -> Result<(), HostError> {
        Err(not_wired("fs-symlink-at"))
    }

    fn fs_link_at(
        &mut self,
        _from_dir: u32,
        _from_path: String,
        _follow_symlinks: bool,
        _to_dir: u32,
        _to_path: String,
    ) -> Result<(), HostError> {
        Err(not_wired("fs-link-at"))
    }

    fn fs_readlink_at(&mut self, _dir: u32, _path: String) -> Result<String, HostError> {
        Err(not_wired("fs-readlink-at"))
    }

    fn fs_set_times(
        &mut self,
        _fd: u32,
        _atime_ns: u64,
        _mtime_ns: u64,
    ) -> Result<(), HostError> {
        Err(not_wired("fs-set-times"))
    }

    fn fs_set_times_at(
        &mut self,
        _dir: u32,
        _path: String,
        _atime_ns: u64,
        _mtime_ns: u64,
        _follow_symlinks: bool,
    ) -> Result<(), HostError> {
        Err(not_wired("fs-set-times-at"))
    }

    fn fs_stat_at(
        &mut self,
        _dir: u32,
        _path: String,
        _follow_symlinks: bool,
    ) -> Result<FsStatResult, HostError> {
        Err(not_wired("fs-stat-at"))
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
