//! Socket helpers + sockopt id catalog for the wasip2 net-tcp /
//! net-udp surfaces. Extracted from `wasip2_host/mod.rs` unchanged.

use super::*;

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
pub(super) fn new_socket(family: u32, ty: socket2::Type) -> Result<socket2::Socket, HostError> {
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
pub(super) fn decode_sockaddr(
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
pub(super) fn is_in_progress(e: &std::io::Error) -> bool {
    if matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::AlreadyExists
    ) {
        return true;
    }
    matches!(e.raw_os_error(), Some(115) | Some(36))
}

pub(super) fn tcp_entry_ref<'a>(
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

pub(super) fn tcp_entry_mut<'a>(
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

pub(super) fn udp_entry_ref<'a>(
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

pub(super) fn udp_entry_mut<'a>(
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
pub(super) fn udp_disconnect_kernel(sock: &socket2::Socket) -> Result<(), HostError> {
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
pub(super) fn udp_disconnect_kernel(_sock: &socket2::Socket) -> Result<(), HostError> {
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
pub(super) fn raw_socket_fd(entry: &FdEntry) -> Option<std::os::fd::RawFd> {
    use std::os::fd::AsRawFd;
    match entry {
        FdEntry::TcpSocket(e) => Some(e.socket.as_raw_fd()),
        FdEntry::UdpSocket(e) => Some(e.socket.as_raw_fd()),
        FdEntry::File(_) | FdEntry::Dir(_) => None,
    }
}

#[cfg(windows)]
pub(super) fn raw_socket_fd(entry: &FdEntry) -> Option<std::os::windows::io::RawSocket> {
    use std::os::windows::io::AsRawSocket;
    match entry {
        FdEntry::TcpSocket(e) => Some(e.socket.as_raw_socket()),
        FdEntry::UdpSocket(e) => Some(e.socket.as_raw_socket()),
        FdEntry::File(_) | FdEntry::Dir(_) => None,
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn raw_socket_fd(entry: &FdEntry) -> Option<i64> {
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
pub(super) fn net_poll_impl(fd: std::os::fd::RawFd) -> Result<u32, HostError> {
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
pub(super) fn net_poll_impl(sock: std::os::windows::io::RawSocket) -> Result<u32, HostError> {
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLNVAL, POLLRDNORM, POLLWRNORM, SOCKET, SOCKET_ERROR,
        WSAPOLLFD,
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
pub(super) fn net_poll_impl(_fd: i64) -> Result<u32, HostError> {
    // Fallback: naive constant. Guest busy-loops but the
    // wasip2:host contract holds — ops that can't make progress
    // return would-block, and the loop makes forward progress at
    // the cost of CPU.
    Ok(0b11)
}

/// Query `local_addr()` on a socket and encode as `NetEndpoint`.
pub(super) fn endpoint_from_socket_local(s: &socket2::Socket) -> Result<NetEndpoint, HostError> {
    s.local_addr()
        .map_err(|e| map_io_kind(&e))?
        .as_socket()
        .map(|a| sockaddr_to_endpoint(&a))
        .ok_or(HostError::InvalidArgument)
}

/// Query `peer_addr()` on a socket and encode as `NetEndpoint`.
pub(super) fn endpoint_from_socket_peer(s: &socket2::Socket) -> Result<NetEndpoint, HostError> {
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
pub(super) fn sockaddr_to_endpoint(a: &std::net::SocketAddr) -> NetEndpoint {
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
