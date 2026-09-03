//! Thin async wrappers around `wasi:sockets/tcp` — just enough listener
//! + accept to hand hyper a per-connection `WasiIo`.
//!
//! Why not `wstd::net::TcpListener`? wstd's `TcpStream` keeps its
//! `InputStream` / `OutputStream` / `TcpSocket` fields private, so we
//! can't take them apart to feed the raw stream halves to `WasiIo`. Our
//! adapter needs the raw resources (it runs its own readiness loop
//! against them), so we reimplement the minimum surface here rather
//! than fork wstd.
//!
//! Everything else — the `Reactor` that turns `wasi:io/poll` events
//! into task wakes — comes from wstd unchanged.

use std::io;
use std::net::SocketAddr;

use wasip2::io::streams::{InputStream, OutputStream};
use wasip2::sockets::instance_network::instance_network;
use wasip2::sockets::network::{
    ErrorCode, IpSocketAddress, Ipv4SocketAddress, Ipv6SocketAddress,
};
use wasip2::sockets::tcp::{IpAddressFamily, TcpSocket};
use wasip2::sockets::tcp_create_socket::create_tcp_socket;
use wstd::runtime::AsyncPollable;

/// A bound + listening TCP socket.
pub struct TcpListener {
    // Field-drop order matters: the `AsyncPollable` is a child resource
    // of `socket` (obtained via `socket.subscribe()`), so it must drop
    // before the socket does.
    pollable: AsyncPollable,
    socket: TcpSocket,
}

impl TcpListener {
    /// Bind + start listening on `addr` (e.g. `"0.0.0.0:8080"`).
    pub async fn bind(addr: &str) -> io::Result<Self> {
        let addr: SocketAddr = addr
            .parse()
            .map_err(|_| io::Error::other("failed to parse socket address"))?;

        let family = match addr {
            SocketAddr::V4(_) => IpAddressFamily::Ipv4,
            SocketAddr::V6(_) => IpAddressFamily::Ipv6,
        };
        let socket = create_tcp_socket(family).map_err(to_io_err)?;
        let network = instance_network();
        let local = sockaddr_to_wasi(addr);

        // Both `start_bind`/`start_listen` are asynchronous per the
        // wasi:sockets contract — kick them off, then wait on the
        // socket's own pollable for completion (mirrors what
        // `wstd::net::TcpListener::bind` does).
        socket
            .start_bind(&network, local)
            .map_err(to_io_err)?;
        let pollable = AsyncPollable::new(socket.subscribe());
        pollable.wait_for().await;
        socket.finish_bind().map_err(to_io_err)?;

        socket.start_listen().map_err(to_io_err)?;
        pollable.wait_for().await;
        socket.finish_listen().map_err(to_io_err)?;

        Ok(Self { pollable, socket })
    }

    /// The address the listener bound to. Useful when the caller
    /// binds ephemeral port 0.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket
            .local_address()
            .map_err(to_io_err)
            .map(sockaddr_from_wasi)
    }

    /// Accept one connection. Loops on `WouldBlock` (the socket's
    /// readiness pollable fires when a peer is queued, but a spurious
    /// wake can still see the accept queue empty).
    pub async fn accept(&self) -> io::Result<AcceptedConnection> {
        loop {
            match self.socket.accept() {
                Ok((socket, input, output)) => {
                    return Ok(AcceptedConnection { socket, input, output });
                }
                Err(ErrorCode::WouldBlock) => {
                    self.pollable.wait_for().await;
                }
                Err(err) => return Err(to_io_err(err)),
            }
        }
    }
}

/// The three resources produced by `TcpSocket::accept`. Keeping them
/// together (rather than fabricating a `TcpStream` wrapper we'd
/// immediately destructure) matches what `WasiIo::new` wants.
pub struct AcceptedConnection {
    /// The per-connection socket. `WasiIo` keeps it alive so its
    /// input/output streams stay valid; on drop it also shuts the
    /// TCP session cleanly.
    pub socket: TcpSocket,
    pub input: InputStream,
    pub output: OutputStream,
}

fn sockaddr_from_wasi(addr: IpSocketAddress) -> SocketAddr {
    match addr {
        IpSocketAddress::Ipv4(Ipv4SocketAddress { address, port }) => SocketAddr::V4(
            std::net::SocketAddrV4::new(
                std::net::Ipv4Addr::new(address.0, address.1, address.2, address.3),
                port,
            ),
        ),
        IpSocketAddress::Ipv6(Ipv6SocketAddress {
            address,
            port,
            flow_info,
            scope_id,
        }) => SocketAddr::V6(std::net::SocketAddrV6::new(
            std::net::Ipv6Addr::new(
                address.0, address.1, address.2, address.3, address.4, address.5,
                address.6, address.7,
            ),
            port,
            flow_info,
            scope_id,
        )),
    }
}

fn sockaddr_to_wasi(addr: SocketAddr) -> IpSocketAddress {
    match addr {
        SocketAddr::V4(v4) => {
            let ip = v4.ip().octets();
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                address: (ip[0], ip[1], ip[2], ip[3]),
                port: v4.port(),
            })
        }
        SocketAddr::V6(v6) => {
            let ip = v6.ip().segments();
            IpSocketAddress::Ipv6(Ipv6SocketAddress {
                address: (ip[0], ip[1], ip[2], ip[3], ip[4], ip[5], ip[6], ip[7]),
                port: v6.port(),
                flow_info: v6.flowinfo(),
                scope_id: v6.scope_id(),
            })
        }
    }
}

/// Map wasi:sockets/network errors into `std::io::Error`. Mirrors the
/// mapping wstd uses internally.
fn to_io_err(err: ErrorCode) -> io::Error {
    use std::io::ErrorKind;
    match err {
        ErrorCode::Unknown => ErrorKind::Other.into(),
        ErrorCode::AccessDenied => ErrorKind::PermissionDenied.into(),
        ErrorCode::NotSupported => ErrorKind::Unsupported.into(),
        ErrorCode::InvalidArgument => ErrorKind::InvalidInput.into(),
        ErrorCode::OutOfMemory => ErrorKind::OutOfMemory.into(),
        ErrorCode::Timeout => ErrorKind::TimedOut.into(),
        ErrorCode::WouldBlock => ErrorKind::WouldBlock.into(),
        ErrorCode::InvalidState => ErrorKind::InvalidData.into(),
        ErrorCode::AddressInUse => ErrorKind::AddrInUse.into(),
        ErrorCode::ConnectionRefused => ErrorKind::ConnectionRefused.into(),
        ErrorCode::ConnectionReset => ErrorKind::ConnectionReset.into(),
        ErrorCode::ConnectionAborted => ErrorKind::ConnectionAborted.into(),
        ErrorCode::ConcurrencyConflict => ErrorKind::AlreadyExists.into(),
        _ => ErrorKind::Other.into(),
    }
}
