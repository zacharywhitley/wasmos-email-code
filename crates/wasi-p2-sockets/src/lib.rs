//! `wasi:sockets@0.3.0` safe wrappers over the `net-*` leaves of
//! `wasip2:host/primitives`.
//!
//! Covers the subset that fits currently-supported codegen shapes:
//! create/bind/listen/connect/connect-finish/accept/send/recv/shutdown/close
//! for TCP; create/bind/connect/disconnect/close and
//! connected-datagram send/recv for UDP; getsockopt/setsockopt for
//! both; and `poll` as a u32 readiness bitmask.  The address-shaped
//! ops (`local_addr`, `remote_addr`, unconnected UDP sendto/recvfrom,
//! DNS resolve) land once `net-endpoint` record support hits the
//! codegen tool — see `docs/host-primitives-fs-sockets.md` §6.
//!
//! Non-blocking primitives that would otherwise wait for the kernel
//! surface [`HostError::WouldBlock`] to callers; the caller polls
//! [`poll`] and retries.  Blocking convenience shims are NOT provided
//! at this crate — the wasi-p3-sockets-cm adapter builds them out of
//! wit-bindgen futures / streams.

use wasi_p2_common::{host_primitives, HostError};

/// IP family discriminator matching the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// IPv4 (4-byte address).
    V4,
    /// IPv6 (16-byte address).
    V6,
}

impl Family {
    /// Wire encoding: 0 = IPv4, 1 = IPv6.
    #[must_use]
    pub fn as_u32(self) -> u32 {
        match self {
            Family::V4 => 0,
            Family::V6 => 1,
        }
    }
}

/// Poll readiness bitmask returned by [`poll`].  Bits are
/// independent — a socket can be simultaneously readable, writable,
/// and errored (e.g. after peer RST).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readiness(u32);

impl Readiness {
    /// Raw bitmask.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }
    /// True when the next `recv` / `accept` will make progress.
    #[must_use]
    pub const fn readable(self) -> bool {
        self.0 & 1 != 0
    }
    /// True when the next `send` / `connect-finish` will make progress.
    #[must_use]
    pub const fn writable(self) -> bool {
        self.0 & 2 != 0
    }
    /// True when the socket is errored (peer RST, hup, invalid).
    #[must_use]
    pub const fn error(self) -> bool {
        self.0 & 4 != 0
    }
}

/// Endpoint carrier for the `net-*-addr` primitives.  `addr` is the
/// raw byte sequence — 4 bytes for IPv4, 16 for IPv6.  `scope_id` /
/// `flow_info` default to 0 on IPv4 and on backends that don't
/// surface them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// IP family (0 = IPv4, 1 = IPv6).
    pub family: u32,
    /// Port in host byte order.
    pub port: u16,
    /// Network-order address bytes (4 or 16).
    pub addr: Vec<u8>,
    /// IPv6 scope id (0 elsewhere).
    pub scope_id: u32,
    /// IPv6 flow-info (0 elsewhere).
    pub flow_info: u32,
}

/// Shutdown direction for [`tcp_shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownHow {
    /// Close the read half.
    Read,
    /// Close the write half.
    Write,
    /// Close both halves.
    Both,
}

impl ShutdownHow {
    fn as_u32(self) -> u32 {
        match self {
            ShutdownHow::Read => 0,
            ShutdownHow::Write => 1,
            ShutdownHow::Both => 2,
        }
    }
}

// -------------------------------------------------------------------
// TCP.
// -------------------------------------------------------------------

/// Create a TCP socket for `family`. Non-blocking; use [`poll`] to observe readiness.
pub fn tcp_create(family: Family) -> Result<u32, HostError> {
    let rc = unsafe { host_primitives::net_tcp_create(family.as_u32()) };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Bind `sock` to the local endpoint `(family, port, addr)`.
pub fn tcp_bind(sock: u32, family: Family, port: u16, addr: &[u8]) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::net_tcp_bind(
            sock,
            family.as_u32(),
            u32::from(port),
            addr.as_ptr(),
            addr.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Move `sock` into passive-listen state with the given `backlog`.
pub fn tcp_listen(sock: u32, backlog: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_tcp_listen(sock, backlog) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Start a non-blocking connect. May return `WouldBlock`; poll then call [`tcp_connect_finish`].
pub fn tcp_connect(sock: u32, family: Family, port: u16, addr: &[u8]) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::net_tcp_connect(
            sock,
            family.as_u32(),
            u32::from(port),
            addr.as_ptr(),
            addr.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Complete a previously-started non-blocking connect.
pub fn tcp_connect_finish(sock: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_tcp_connect_finish(sock) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Non-blocking accept.  `Ok(None)` = no pending connection (would-block
/// path); `Ok(Some(fd))` = fresh accepted socket; `Err(_)` = failure.
pub fn tcp_accept(sock: u32) -> Result<Option<u32>, HostError> {
    let rc = unsafe { host_primitives::net_tcp_accept(sock) };
    if rc < 0 {
        // Downcast the i64 error code to i32 for the tag mapping.
        return Err(HostError::from_c_code(rc as i32));
    }
    // Bit 32 = present flag; low 32 = value.
    if rc & (1_i64 << 32) == 0 {
        Ok(None)
    } else {
        Ok(Some((rc as u64 & 0xFFFF_FFFF) as u32))
    }
}

/// Non-blocking send. Returns bytes accepted; `WouldBlock` when the write buffer is full.
pub fn tcp_send(sock: u32, bytes: &[u8]) -> Result<u32, HostError> {
    let rc =
        unsafe { host_primitives::net_tcp_send(sock, bytes.as_ptr(), bytes.len() as u32) };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Non-blocking recv. Empty vec = orderly EOF; `WouldBlock` when no data yet.
pub fn tcp_recv(sock: u32, max_len: usize) -> Result<Vec<u8>, HostError> {
    let mut buf: Vec<u8> = vec![0u8; max_len];
    let rc = unsafe {
        host_primitives::net_tcp_recv(sock, buf.as_mut_ptr(), max_len as u32)
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    buf.truncate(rc as usize);
    Ok(buf)
}

/// Half-close `sock` in the given direction.
pub fn tcp_shutdown(sock: u32, how: ShutdownHow) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_tcp_shutdown(sock, how.as_u32()) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Release `sock`.
pub fn tcp_close(sock: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_tcp_close(sock) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Read a TCP sockopt. See `host-primitives.wit` for the `opt` catalog.
pub fn tcp_getsockopt(sock: u32, opt: u32) -> Result<u64, HostError> {
    let mut raw = [0u8; 8];
    let rc = unsafe {
        host_primitives::net_tcp_getsockopt(sock, opt, raw.as_mut_ptr())
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    Ok(u64::from_le_bytes(raw))
}

/// Write a TCP sockopt. See `host-primitives.wit` for the `opt` catalog.
pub fn tcp_setsockopt(sock: u32, opt: u32, value: u64) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_tcp_setsockopt(sock, opt, value) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

// -------------------------------------------------------------------
// UDP.
// -------------------------------------------------------------------

/// Create a UDP socket for `family`.
pub fn udp_create(family: Family) -> Result<u32, HostError> {
    let rc = unsafe { host_primitives::net_udp_create(family.as_u32()) };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Bind `sock` to the local endpoint `(family, port, addr)`.
pub fn udp_bind(sock: u32, family: Family, port: u16, addr: &[u8]) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::net_udp_bind(
            sock,
            family.as_u32(),
            u32::from(port),
            addr.as_ptr(),
            addr.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Set the default peer for [`udp_send_connected`] / [`udp_recv_connected`].
pub fn udp_connect(sock: u32, family: Family, port: u16, addr: &[u8]) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::net_udp_connect(
            sock,
            family.as_u32(),
            u32::from(port),
            addr.as_ptr(),
            addr.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Undo [`udp_connect`].
pub fn udp_disconnect(sock: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_udp_disconnect(sock) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Release `sock`.
pub fn udp_close(sock: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_udp_close(sock) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Non-blocking send on a connected UDP socket.
pub fn udp_send_connected(sock: u32, bytes: &[u8]) -> Result<u32, HostError> {
    let rc = unsafe {
        host_primitives::net_udp_send_connected(sock, bytes.as_ptr(), bytes.len() as u32)
    };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Non-blocking recv on a connected UDP socket. Datagrams from unknown peers are dropped by the kernel.
pub fn udp_recv_connected(sock: u32, max_len: usize) -> Result<Vec<u8>, HostError> {
    let mut buf: Vec<u8> = vec![0u8; max_len];
    let rc = unsafe {
        host_primitives::net_udp_recv_connected(sock, buf.as_mut_ptr(), max_len as u32)
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    buf.truncate(rc as usize);
    Ok(buf)
}

/// Read a UDP sockopt. Shares the TCP catalog where meaningful.
pub fn udp_getsockopt(sock: u32, opt: u32) -> Result<u64, HostError> {
    let mut raw = [0u8; 8];
    let rc = unsafe {
        host_primitives::net_udp_getsockopt(sock, opt, raw.as_mut_ptr())
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    Ok(u64::from_le_bytes(raw))
}

/// Write a UDP sockopt.
pub fn udp_setsockopt(sock: u32, opt: u32, value: u64) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::net_udp_setsockopt(sock, opt, value) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

// -------------------------------------------------------------------
// Address introspection.
// -------------------------------------------------------------------

use core::mem::MaybeUninit;

fn decode_endpoint(raw: &[u8; 36]) -> Endpoint {
    let family = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let port = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let addr_len = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
    let mut addr = Vec::with_capacity(addr_len);
    for i in 0..addr_len.min(16) {
        addr.push(raw[12 + i]);
    }
    let scope_id = u32::from_le_bytes([raw[28], raw[29], raw[30], raw[31]]);
    let flow_info = u32::from_le_bytes([raw[32], raw[33], raw[34], raw[35]]);
    Endpoint { family, port: port as u16, addr, scope_id, flow_info }
}

macro_rules! addr_getter {
    ($vis:vis fn $name:ident($host_fn:ident) => $doc:literal) => {
        #[doc = $doc]
        $vis fn $name(sock: u32) -> Result<Endpoint, HostError> {
            let mut raw: MaybeUninit<[u8; 36]> = MaybeUninit::uninit();
            let rc = unsafe { host_primitives::$host_fn(sock, raw.as_mut_ptr().cast::<u8>()) };
            if rc < 0 {
                return Err(HostError::from_c_code(rc));
            }
            let raw = unsafe { raw.assume_init() };
            Ok(decode_endpoint(&raw))
        }
    };
}

addr_getter!(pub fn tcp_local_addr(net_tcp_local_addr) => "Local endpoint of a bound TCP socket.");
addr_getter!(pub fn tcp_remote_addr(net_tcp_remote_addr) => "Peer endpoint of a connected TCP socket.");
addr_getter!(pub fn udp_local_addr(net_udp_local_addr) => "Local endpoint of a bound UDP socket.");
addr_getter!(pub fn udp_remote_addr(net_udp_remote_addr) => "Peer endpoint of a UDP socket connected via [`udp_connect`].");

// -------------------------------------------------------------------
// Unconnected UDP + DNS.
// -------------------------------------------------------------------

/// Non-blocking unconnected UDP send.  Returns bytes accepted
/// (equal to `bytes.len()` on success; UDP writes are atomic);
/// `WouldBlock` when the send buffer is full.
pub fn udp_send_to(sock: u32, bytes: &[u8], remote: &Endpoint) -> Result<u32, HostError> {
    let rc = unsafe {
        host_primitives::net_udp_send_to(
            sock,
            bytes.as_ptr(),
            bytes.len() as u32,
            remote.family,
            u32::from(remote.port),
            remote.addr.as_ptr(),
            remote.addr.len() as u32,
            remote.scope_id,
            remote.flow_info,
        )
    };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Non-blocking unconnected UDP recv.  `Ok((bytes, from))` on
/// success; `WouldBlock` when no datagram is available.  An empty
/// datagram surfaces as `(vec![], from)`.
pub fn udp_recv_from(sock: u32, max_len: usize) -> Result<(Vec<u8>, Endpoint), HostError> {
    let mut buf: Vec<u8> = vec![0u8; max_len];
    let mut ep: MaybeUninit<[u8; 36]> = MaybeUninit::uninit();
    let rc = unsafe {
        host_primitives::net_udp_recv_from(
            sock,
            max_len as u32,
            buf.as_mut_ptr(),
            max_len as u32,
            ep.as_mut_ptr().cast::<u8>(),
        )
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    buf.truncate(rc as usize);
    let ep = unsafe { ep.assume_init() };
    Ok((buf, decode_endpoint(&ep)))
}

/// Resolve `name` to a list of endpoints.  Blocking-and-single-call;
/// see the WIT doc for the two-fn wire (`_len` + `_get`).  Callers
/// pair each returned endpoint with a service-level port before use
/// (the resolver returns `port = 0`).
pub fn dns_resolve(name: &str) -> Result<Vec<Endpoint>, HostError> {
    let count_rc = unsafe {
        host_primitives::net_dns_resolve_len(name.as_ptr(), name.len() as u32)
    };
    if count_rc < 0 {
        return Err(HostError::from_c_code(count_rc));
    }
    let count = count_rc as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut ep: MaybeUninit<[u8; 36]> = MaybeUninit::uninit();
        let rc = unsafe {
            host_primitives::net_dns_resolve_get(
                name.as_ptr(),
                name.len() as u32,
                i as u32,
                ep.as_mut_ptr().cast::<u8>(),
            )
        };
        if rc < 0 {
            return Err(HostError::from_c_code(rc));
        }
        let raw = unsafe { ep.assume_init() };
        out.push(decode_endpoint(&raw));
    }
    Ok(out)
}

// -------------------------------------------------------------------
// Poll.
// -------------------------------------------------------------------

/// Snapshot the current readiness of `sock`.  Never blocks.
pub fn poll(sock: u32) -> Result<Readiness, HostError> {
    let rc = unsafe { host_primitives::net_poll(sock) };
    if rc < 0 { Err(HostError::from_c_code(rc)) } else { Ok(Readiness(rc as u32)) }
}

