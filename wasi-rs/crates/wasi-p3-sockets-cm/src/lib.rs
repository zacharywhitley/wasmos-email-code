//! Componentized `wasi:sockets@0.3.0` (tcp + udp + ip-name-lookup).
//!
//! Delegates to the sockets subset of `wasip2:host/primitives`
//! (create/bind/listen/connect/accept/send/recv/shutdown/close +
//! get/setsockopt + local/remote-addr + unconnected UDP send-to /
//! recv-from + dns-resolve + poll).  Async surfaces yield via
//! `wasmos:runtime/timers.wait-for-nanos` when the host reports
//! `would-block`; a real wasm-native poll surface can replace the
//! sleep-and-retry pattern later.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use core::cell::Cell;

    use exports::wasi::sockets::ip_name_lookup::{
        ErrorCode as LookupErrorCode, Guest as LookupGuest,
    };
    use exports::wasi::sockets::types::{
        ErrorCode, Guest as TypesGuest, GuestTcpSocket, GuestUdpSocket, IpAddress,
        IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, Ipv6SocketAddress,
        TcpSocket as TcpSocketRes, UdpSocket as UdpSocketRes,
    };
    use wasi::clocks::types::Duration;
    use wasip2::host::primitives as host;
    use wasmos::runtime::timers as timers_cap;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // Shared helpers.
    // -----------------------------------------------------------------

    /// Wire family: 0 = IPv4, 1 = IPv6.
    const FAMILY_V4: u32 = 0;
    const FAMILY_V6: u32 = 1;

    /// Poll retry cadence when the host reports would-block.  100µs
    /// keeps latency low without pinning a whole core; a real
    /// wasm-native poll surface would replace this with an epoll-
    /// shaped wake.
    const POLL_INTERVAL_NS: u64 = 100_000;

    fn family_u32(f: IpAddressFamily) -> u32 {
        match f {
            IpAddressFamily::Ipv4 => FAMILY_V4,
            IpAddressFamily::Ipv6 => FAMILY_V6,
        }
    }

    fn ip_addr_bytes(a: &IpAddress) -> Vec<u8> {
        match a {
            IpAddress::Ipv4((a0, a1, a2, a3)) => vec![*a0, *a1, *a2, *a3],
            IpAddress::Ipv6((h0, h1, h2, h3, h4, h5, h6, h7)) => {
                let mut v = Vec::with_capacity(16);
                for seg in [h0, h1, h2, h3, h4, h5, h6, h7] {
                    v.extend_from_slice(&seg.to_be_bytes());
                }
                v
            }
        }
    }

    /// Decompose `IpSocketAddress` into the (family, port, addr,
    /// scope_id, flow_info) wire tuple.
    fn decompose_ip_addr(addr: &IpSocketAddress) -> (u32, u16, Vec<u8>, u32, u32) {
        match addr {
            IpSocketAddress::Ipv4(v4) => {
                let bytes = ip_addr_bytes(&IpAddress::Ipv4(v4.address));
                (FAMILY_V4, v4.port, bytes, 0, 0)
            }
            IpSocketAddress::Ipv6(v6) => {
                let bytes = ip_addr_bytes(&IpAddress::Ipv6(v6.address));
                (FAMILY_V6, v6.port, bytes, v6.scope_id, v6.flow_info)
            }
        }
    }

    /// Build a `host::NetEndpoint` from an `IpSocketAddress`.
    fn ep_from_ipsock(addr: &IpSocketAddress) -> host::NetEndpoint {
        let (family, port, bytes, scope, flow) = decompose_ip_addr(addr);
        host::NetEndpoint {
            family,
            port: u32::from(port),
            addr: bytes,
            scope_id: scope,
            flow_info: flow,
        }
    }

    /// Convert a wit-bindgen `NetEndpoint` into wasi:sockets'
    /// `IpSocketAddress`.  Returns `None` on family / addr-len
    /// mismatch — the host adapter should never produce those, but
    /// we don't want to panic if it does.
    fn endpoint_to_ipsock(ep: &host::NetEndpoint) -> Option<IpSocketAddress> {
        let port = ep.port as u16;
        if ep.family == FAMILY_V4 && ep.addr.len() >= 4 {
            let a = &ep.addr;
            Some(IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port,
                address: (a[0], a[1], a[2], a[3]),
            }))
        } else if ep.family == FAMILY_V6 && ep.addr.len() >= 16 {
            let a = &ep.addr;
            let mut segs = [0u16; 8];
            for i in 0..8 {
                segs[i] = u16::from_be_bytes([a[i * 2], a[i * 2 + 1]]);
            }
            Some(IpSocketAddress::Ipv6(Ipv6SocketAddress {
                port,
                flow_info: ep.flow_info,
                address: (
                    segs[0], segs[1], segs[2], segs[3], segs[4], segs[5], segs[6], segs[7],
                ),
                scope_id: ep.scope_id,
            }))
        } else {
            None
        }
    }

    /// IpAddress → wire byte sequence (4 for IPv4, 16 for IPv6).
    fn ip_addr_from_ep(ep: &host::NetEndpoint) -> Option<IpAddress> {
        if ep.family == FAMILY_V4 && ep.addr.len() >= 4 {
            let a = &ep.addr;
            Some(IpAddress::Ipv4((a[0], a[1], a[2], a[3])))
        } else if ep.family == FAMILY_V6 && ep.addr.len() >= 16 {
            let a = &ep.addr;
            let mut segs = [0u16; 8];
            for i in 0..8 {
                segs[i] = u16::from_be_bytes([a[i * 2], a[i * 2 + 1]]);
            }
            Some(IpAddress::Ipv6((
                segs[0], segs[1], segs[2], segs[3], segs[4], segs[5], segs[6], segs[7],
            )))
        } else {
            None
        }
    }

    /// Map `HostError` → wasi:sockets `ErrorCode`.  Most host arms
    /// carry no message; unmapped combinations bucket to `Other`.
    fn map_host_err(err: host::HostError) -> ErrorCode {
        match err {
            host::HostError::NotFound => ErrorCode::RemoteUnreachable,
            host::HostError::PermissionDenied => ErrorCode::AccessDenied,
            host::HostError::InvalidArgument => ErrorCode::InvalidArgument,
            host::HostError::Io(_) => ErrorCode::ConnectionRefused,
            host::HostError::Internal(_) => ErrorCode::Other(None),
            host::HostError::WouldBlock => ErrorCode::Other(Some("would-block".into())),
        }
    }

    fn is_would_block(err: &host::HostError) -> bool {
        matches!(err, host::HostError::WouldBlock)
    }

    async fn yield_for_poll() {
        let _ = timers_cap::wait_for_nanos(POLL_INTERVAL_NS);
    }

    /// WIT `interest` bit for "wait until readable".
    const INTEREST_READABLE: u32 = 0b001;
    /// WIT `interest` bit for "wait until writable".
    const INTEREST_WRITABLE: u32 = 0b010;

    /// Yield until `interest` fires on `fd`. Prefers `net-wait`
    /// for kernel-driven wakes; falls back to the timer-yield loop
    /// on backends where `net-wait` isn't wired.
    ///
    /// Error handling is deliberately split by class rather than
    /// a blanket catch-all:
    ///
    /// - `Ok(_)` — kernel reported readiness; return immediately
    ///   so the caller retries the primitive.
    /// - `Err(HostError::Internal(_))` — the documented "net-wait
    ///   not wired" signal per the WIT contract. Fall back to the
    ///   timer yield; the primitive retry proceeds as it always
    ///   has. This is the Endive / older-backend path.
    /// - Any other error — no explicit fallback. Return immediately
    ///   and let the caller's next primitive call surface the real
    ///   error (bad fd → `InvalidArgument`; closed socket → `Io`).
    ///   Saves a wasted 100us timer yield vs the blanket catch-all
    ///   pattern and keeps error-class info flowing through the
    ///   normal WouldBlock-vs-hard-error branch above.
    async fn wait_or_yield(fd: u32, interest: u32) {
        match host::net_wait(fd, interest).await {
            Ok(_) => {}
            Err(host::HostError::Internal(_)) => yield_for_poll().await,
            Err(_) => {}
        }
    }

    // Sockopt id catalog — mirrors wit/host-primitives.wit.
    const OPT_KEEPALIVE_ENABLED: u32 = 0;
    const OPT_KEEPALIVE_IDLE_NS: u32 = 1;
    const OPT_KEEPALIVE_INTERVAL_NS: u32 = 2;
    const OPT_KEEPALIVE_COUNT: u32 = 3;
    const OPT_HOP_LIMIT: u32 = 4;
    const OPT_RECV_BUFFER_SIZE: u32 = 5;
    const OPT_SEND_BUFFER_SIZE: u32 = 6;
    const OPT_LISTEN_BACKLOG_SIZE: u32 = 7;

    // -----------------------------------------------------------------
    // TCP socket.
    // -----------------------------------------------------------------

    pub(super) struct TcpSocketImpl {
        family: IpAddressFamily,
        fd: u32,
        listening: Cell<bool>,
        listen_backlog: Cell<u32>,
    }

    impl Drop for TcpSocketImpl {
        fn drop(&mut self) {
            let _ = host::net_tcp_close(self.fd);
        }
    }

    impl TcpSocketImpl {
        fn new(family: IpAddressFamily, fd: u32) -> Self {
            Self {
                family,
                fd,
                listening: Cell::new(false),
                listen_backlog: Cell::new(128),
            }
        }
    }

    impl GuestTcpSocket for TcpSocketImpl {
        fn create(address_family: IpAddressFamily) -> Result<TcpSocketRes, ErrorCode> {
            let fd = host::net_tcp_create(family_u32(address_family)).map_err(map_host_err)?;
            Ok(TcpSocketRes::new(TcpSocketImpl::new(address_family, fd)))
        }

        fn bind(&self, local_address: IpSocketAddress) -> Result<(), ErrorCode> {
            let (family, port, addr, _scope, _flow) = decompose_ip_addr(&local_address);
            host::net_tcp_bind(self.fd, family, u32::from(port), &addr).map_err(map_host_err)
        }

        async fn connect(&self, remote_address: IpSocketAddress) -> Result<(), ErrorCode> {
            let (family, port, addr, _scope, _flow) = decompose_ip_addr(&remote_address);
            let fd = self.fd;
            let rc = host::net_tcp_connect(fd, family, u32::from(port), &addr);
            match rc {
                Ok(()) => return Ok(()),
                Err(e) if !is_would_block(&e) => return Err(map_host_err(e)),
                Err(_) => {}
            }
            // Loop until connect_finish reports done or hard error.
            loop {
                match host::net_tcp_connect_finish(fd) {
                    Ok(()) => return Ok(()),
                    Err(e) if is_would_block(&e) => {
                        wait_or_yield(fd, INTEREST_WRITABLE).await
                    }
                    Err(e) => return Err(map_host_err(e)),
                }
            }
        }

        fn listen(&self) -> Result<StreamReader<TcpSocketRes>, ErrorCode> {
            let backlog = self.listen_backlog.get();
            host::net_tcp_listen(self.fd, backlog).map_err(map_host_err)?;
            self.listening.set(true);
            let (mut w, r) = wit_stream::new::<TcpSocketRes>();
            let listen_fd = self.fd;
            let family = self.family;
            spawn_local(async move {
                loop {
                    match host::net_tcp_accept(listen_fd) {
                        Ok(Some(new_fd)) => {
                            let sock = TcpSocketRes::new(TcpSocketImpl::new(family, new_fd));
                            let leftover = w.write_all(vec![sock]).await;
                            if !leftover.is_empty() {
                                break;
                            }
                        }
                        Ok(None) => wait_or_yield(listen_fd, INTEREST_READABLE).await,
                        Err(e) if is_would_block(&e) => {
                            wait_or_yield(listen_fd, INTEREST_READABLE).await
                        }
                        Err(_) => break,
                    }
                }
            });
            Ok(r)
        }

        fn send(&self, data: StreamReader<u8>) -> FutureReader<Result<(), ErrorCode>> {
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let fd = self.fd;
            spawn_local(async move {
                let mut reader = data;
                let mut buf: Vec<u8> = Vec::with_capacity(4096);
                let mut outcome: Result<(), ErrorCode> = Ok(());
                loop {
                    let (status, filled) = reader.read(buf).await;
                    if !filled.is_empty() {
                        let mut cursor = 0usize;
                        while cursor < filled.len() {
                            match host::net_tcp_send(fd, &filled[cursor..]) {
                                Ok(n) => cursor += n as usize,
                                Err(e) if is_would_block(&e) => {
                                    wait_or_yield(fd, INTEREST_WRITABLE).await
                                }
                                Err(e) => {
                                    outcome = Err(map_host_err(e));
                                    break;
                                }
                            }
                        }
                        if outcome.is_err() {
                            break;
                        }
                    }
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(outcome).await;
            });
            fr
        }

        fn receive(&self) -> (StreamReader<u8>, FutureReader<Result<(), ErrorCode>>) {
            let (mut w, r) = wit_stream::new::<u8>();
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let fd = self.fd;
            spawn_local(async move {
                const CHUNK: usize = 4096;
                let mut outcome: Result<(), ErrorCode> = Ok(());
                loop {
                    match host::net_tcp_recv(fd, CHUNK as u32) {
                        Ok(bytes) if bytes.is_empty() => break, // EOF (peer closed)
                        Ok(bytes) => {
                            let leftover = w.write_all(bytes).await;
                            if !leftover.is_empty() {
                                break;
                            }
                        }
                        Err(e) if is_would_block(&e) => {
                            wait_or_yield(fd, INTEREST_READABLE).await
                        }
                        Err(e) => {
                            outcome = Err(map_host_err(e));
                            break;
                        }
                    }
                }
                let _ = fw.write(outcome).await;
            });
            (r, fr)
        }

        fn get_local_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            let ep = host::net_tcp_local_addr(self.fd).map_err(map_host_err)?;
            endpoint_to_ipsock(&ep).ok_or(ErrorCode::InvalidArgument)
        }

        fn get_remote_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            let ep = host::net_tcp_remote_addr(self.fd).map_err(map_host_err)?;
            endpoint_to_ipsock(&ep).ok_or(ErrorCode::InvalidArgument)
        }

        fn get_is_listening(&self) -> bool {
            self.listening.get()
        }

        fn get_address_family(&self) -> IpAddressFamily {
            self.family
        }

        fn set_listen_backlog_size(&self, value: u64) -> Result<(), ErrorCode> {
            if value == 0 {
                return Err(ErrorCode::InvalidArgument);
            }
            let clamped = u32::try_from(value).unwrap_or(u32::MAX);
            self.listen_backlog.set(clamped);
            if self.listening.get() {
                host::net_tcp_setsockopt(self.fd, OPT_LISTEN_BACKLOG_SIZE, value)
                    .map_err(map_host_err)?;
            }
            Ok(())
        }

        fn get_keep_alive_enabled(&self) -> Result<bool, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_KEEPALIVE_ENABLED)
                .map(|v| v != 0)
                .map_err(map_host_err)
        }
        fn set_keep_alive_enabled(&self, value: bool) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_KEEPALIVE_ENABLED, u64::from(value))
                .map_err(map_host_err)
        }

        fn get_keep_alive_idle_time(&self) -> Result<Duration, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_KEEPALIVE_IDLE_NS).map_err(map_host_err)
        }
        fn set_keep_alive_idle_time(&self, value: Duration) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_KEEPALIVE_IDLE_NS, value).map_err(map_host_err)
        }

        fn get_keep_alive_interval(&self) -> Result<Duration, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_KEEPALIVE_INTERVAL_NS).map_err(map_host_err)
        }
        fn set_keep_alive_interval(&self, value: Duration) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_KEEPALIVE_INTERVAL_NS, value)
                .map_err(map_host_err)
        }

        fn get_keep_alive_count(&self) -> Result<u32, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_KEEPALIVE_COUNT)
                .map(|v| v as u32)
                .map_err(map_host_err)
        }
        fn set_keep_alive_count(&self, value: u32) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_KEEPALIVE_COUNT, u64::from(value))
                .map_err(map_host_err)
        }

        fn get_hop_limit(&self) -> Result<u8, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_HOP_LIMIT)
                .map(|v| v as u8)
                .map_err(map_host_err)
        }
        fn set_hop_limit(&self, value: u8) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_HOP_LIMIT, u64::from(value))
                .map_err(map_host_err)
        }

        fn get_receive_buffer_size(&self) -> Result<u64, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_RECV_BUFFER_SIZE).map_err(map_host_err)
        }
        fn set_receive_buffer_size(&self, value: u64) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_RECV_BUFFER_SIZE, value).map_err(map_host_err)
        }

        fn get_send_buffer_size(&self) -> Result<u64, ErrorCode> {
            host::net_tcp_getsockopt(self.fd, OPT_SEND_BUFFER_SIZE).map_err(map_host_err)
        }
        fn set_send_buffer_size(&self, value: u64) -> Result<(), ErrorCode> {
            host::net_tcp_setsockopt(self.fd, OPT_SEND_BUFFER_SIZE, value).map_err(map_host_err)
        }
    }

    // -----------------------------------------------------------------
    // UDP socket.
    // -----------------------------------------------------------------

    pub(super) struct UdpSocketImpl {
        family: IpAddressFamily,
        fd: u32,
        connected: Cell<bool>,
    }

    impl Drop for UdpSocketImpl {
        fn drop(&mut self) {
            let _ = host::net_udp_close(self.fd);
        }
    }

    impl GuestUdpSocket for UdpSocketImpl {
        fn create(address_family: IpAddressFamily) -> Result<UdpSocketRes, ErrorCode> {
            let fd = host::net_udp_create(family_u32(address_family)).map_err(map_host_err)?;
            Ok(UdpSocketRes::new(UdpSocketImpl {
                family: address_family,
                fd,
                connected: Cell::new(false),
            }))
        }

        fn bind(&self, local_address: IpSocketAddress) -> Result<(), ErrorCode> {
            let (family, port, addr, _s, _f) = decompose_ip_addr(&local_address);
            host::net_udp_bind(self.fd, family, u32::from(port), &addr).map_err(map_host_err)
        }

        fn connect(&self, remote_address: IpSocketAddress) -> Result<(), ErrorCode> {
            let (family, port, addr, _s, _f) = decompose_ip_addr(&remote_address);
            host::net_udp_connect(self.fd, family, u32::from(port), &addr)
                .map_err(map_host_err)?;
            self.connected.set(true);
            Ok(())
        }

        fn disconnect(&self) -> Result<(), ErrorCode> {
            host::net_udp_disconnect(self.fd).map_err(map_host_err)?;
            self.connected.set(false);
            Ok(())
        }

        async fn send(
            &self,
            data: Vec<u8>,
            remote_address: Option<IpSocketAddress>,
        ) -> Result<(), ErrorCode> {
            let fd = self.fd;
            let connected = self.connected.get();
            loop {
                let rc = match &remote_address {
                    Some(ep) => host::net_udp_send_to(fd, &data, &ep_from_ipsock(ep)),
                    None if connected => host::net_udp_send_connected(fd, &data),
                    None => return Err(ErrorCode::InvalidState),
                };
                match rc {
                    Ok(_) => return Ok(()),
                    Err(e) if is_would_block(&e) => {
                        wait_or_yield(fd, INTEREST_WRITABLE).await
                    }
                    Err(e) => return Err(map_host_err(e)),
                }
            }
        }

        async fn receive(&self) -> Result<(Vec<u8>, IpSocketAddress), ErrorCode> {
            const CHUNK: usize = 65_535; // max UDP datagram
            let fd = self.fd;
            let connected = self.connected.get();
            loop {
                if connected {
                    match host::net_udp_recv_connected(fd, CHUNK as u32) {
                        Ok(bytes) => {
                            // Connected UDP recv doesn't surface the
                            // sender endpoint separately; use the
                            // stored remote address as the peer.
                            let ep = self.get_remote_address()?;
                            return Ok((bytes, ep));
                        }
                        Err(e) if is_would_block(&e) => {
                            wait_or_yield(fd, INTEREST_READABLE).await
                        }
                        Err(e) => return Err(map_host_err(e)),
                    }
                } else {
                    match host::net_udp_recv_from(fd, CHUNK as u32) {
                        Ok((bytes, from)) => {
                            let ep = endpoint_to_ipsock(&from)
                                .ok_or(ErrorCode::InvalidArgument)?;
                            return Ok((bytes, ep));
                        }
                        Err(e) if is_would_block(&e) => {
                            wait_or_yield(fd, INTEREST_READABLE).await
                        }
                        Err(e) => return Err(map_host_err(e)),
                    }
                }
            }
        }

        fn get_local_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            let ep = host::net_udp_local_addr(self.fd).map_err(map_host_err)?;
            endpoint_to_ipsock(&ep).ok_or(ErrorCode::InvalidArgument)
        }

        fn get_remote_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            let ep = host::net_udp_remote_addr(self.fd).map_err(map_host_err)?;
            endpoint_to_ipsock(&ep).ok_or(ErrorCode::InvalidArgument)
        }

        fn get_address_family(&self) -> IpAddressFamily {
            self.family
        }

        fn get_unicast_hop_limit(&self) -> Result<u8, ErrorCode> {
            host::net_udp_getsockopt(self.fd, OPT_HOP_LIMIT)
                .map(|v| v as u8)
                .map_err(map_host_err)
        }
        fn set_unicast_hop_limit(&self, value: u8) -> Result<(), ErrorCode> {
            host::net_udp_setsockopt(self.fd, OPT_HOP_LIMIT, u64::from(value))
                .map_err(map_host_err)
        }

        fn get_receive_buffer_size(&self) -> Result<u64, ErrorCode> {
            host::net_udp_getsockopt(self.fd, OPT_RECV_BUFFER_SIZE).map_err(map_host_err)
        }
        fn set_receive_buffer_size(&self, value: u64) -> Result<(), ErrorCode> {
            host::net_udp_setsockopt(self.fd, OPT_RECV_BUFFER_SIZE, value).map_err(map_host_err)
        }

        fn get_send_buffer_size(&self) -> Result<u64, ErrorCode> {
            host::net_udp_getsockopt(self.fd, OPT_SEND_BUFFER_SIZE).map_err(map_host_err)
        }
        fn set_send_buffer_size(&self, value: u64) -> Result<(), ErrorCode> {
            host::net_udp_setsockopt(self.fd, OPT_SEND_BUFFER_SIZE, value).map_err(map_host_err)
        }
    }

    // -----------------------------------------------------------------
    // Guest wiring.
    // -----------------------------------------------------------------

    impl TypesGuest for Component {
        type TcpSocket = TcpSocketImpl;
        type UdpSocket = UdpSocketImpl;
    }

    impl LookupGuest for Component {
        async fn resolve_addresses(name: String) -> Result<Vec<IpAddress>, LookupErrorCode> {
            // Literal-IP fast path (wasi:sockets/ip-name-lookup
            // spec: literal addresses are parsed in-guest and
            // returned as-is, no external request).
            if let Some(addr) = parse_ip_literal(&name) {
                return Ok(vec![addr]);
            }
            // Fall through to the host resolver.  wit-bindgen
            // returns a `Vec<NetEndpoint>` directly.
            let endpoints = host::net_dns_resolve(&name).map_err(map_lookup_err)?;
            let mut out = Vec::with_capacity(endpoints.len());
            for ep in &endpoints {
                if let Some(a) = ip_addr_from_ep(ep) {
                    out.push(a);
                }
            }
            if out.is_empty() {
                return Err(LookupErrorCode::PermanentResolverFailure);
            }
            Ok(out)
        }
    }

    fn map_lookup_err(err: host::HostError) -> LookupErrorCode {
        match err {
            host::HostError::NotFound => LookupErrorCode::NameUnresolvable,
            host::HostError::PermissionDenied => LookupErrorCode::PermanentResolverFailure,
            _ => LookupErrorCode::TemporaryResolverFailure,
        }
    }

    /// Parse `name` as a literal IPv4 or IPv6 address. Returns
    /// `None` for anything that needs a real resolver.
    fn parse_ip_literal(name: &str) -> Option<IpAddress> {
        if let Ok(v4) = name.parse::<core::net::Ipv4Addr>() {
            let o = v4.octets();
            return Some(IpAddress::Ipv4((o[0], o[1], o[2], o[3])));
        }
        if let Ok(v6) = name.parse::<core::net::Ipv6Addr>() {
            let s = v6.segments();
            return Some(IpAddress::Ipv6((
                s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
            )));
        }
        None
    }

    export!(Component);
}
