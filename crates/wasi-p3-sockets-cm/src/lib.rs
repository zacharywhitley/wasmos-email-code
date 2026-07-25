//! Componentized `wasi:sockets@0.3.0` (tcp + udp + ip-name-lookup).
//!
//! `wasip2:host/primitives` has no socket-shaped leaves today, so
//! every OS-touching op returns `error-code::not-supported`. The
//! interesting bits are the stream/future return shapes (tcp.send,
//! tcp.receive, tcp.listen), which follow the `wit_stream::new` /
//! `wit_future::new` pattern from docs/wit-bindgen-stream-returns.md.
//!
//! Once host primitives grow socket leaves, the guts of these methods
//! swap in without changing the componentized WIT surface.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::sockets::ip_name_lookup::{
        ErrorCode as LookupErrorCode, Guest as LookupGuest,
    };
    use exports::wasi::sockets::types::{
        ErrorCode, Guest as TypesGuest, GuestTcpSocket, GuestUdpSocket, IpAddress,
        IpAddressFamily, IpSocketAddress, TcpSocket as TcpSocketRes,
        UdpSocket as UdpSocketRes,
    };
    use wasi::clocks::types::Duration;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // TCP socket
    // -----------------------------------------------------------------

    pub(super) struct TcpSocketImpl {
        family: IpAddressFamily,
    }

    impl GuestTcpSocket for TcpSocketImpl {
        fn create(address_family: IpAddressFamily) -> Result<TcpSocketRes, ErrorCode> {
            Ok(TcpSocketRes::new(TcpSocketImpl {
                family: address_family,
            }))
        }

        fn bind(&self, _local_address: IpSocketAddress) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        async fn connect(&self, _remote_address: IpSocketAddress) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn listen(&self) -> Result<StreamReader<TcpSocketRes>, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        // Sync-returning-future: spawn a drainer so any writer on the
        // inbound stream doesn't block, then write NotSupported once.
        fn send(&self, data: StreamReader<u8>) -> FutureReader<Result<(), ErrorCode>> {
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            spawn_local(async move {
                let mut reader = data;
                let mut buf: Vec<u8> = Vec::new();
                loop {
                    let (status, filled) = reader.read(buf).await;
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(Err(ErrorCode::NotSupported)).await;
            });
            fr
        }

        // Sync-returning-(stream,future): create an empty stream we
        // never write to, and stamp NotSupported into the future.
        fn receive(&self) -> (StreamReader<u8>, FutureReader<Result<(), ErrorCode>>) {
            let (_w, r) = wit_stream::new::<u8>();
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let _ = fw.write(Err(ErrorCode::NotSupported));
            (r, fr)
        }

        fn get_local_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_remote_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_is_listening(&self) -> bool {
            false
        }

        fn get_address_family(&self) -> IpAddressFamily {
            self.family
        }

        fn set_listen_backlog_size(&self, _value: u64) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_keep_alive_enabled(&self) -> Result<bool, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_keep_alive_enabled(&self, _value: bool) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_keep_alive_idle_time(&self) -> Result<Duration, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_keep_alive_idle_time(&self, _value: Duration) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_keep_alive_interval(&self) -> Result<Duration, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_keep_alive_interval(&self, _value: Duration) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_keep_alive_count(&self) -> Result<u32, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_keep_alive_count(&self, _value: u32) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_hop_limit(&self) -> Result<u8, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_hop_limit(&self, _value: u8) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_receive_buffer_size(&self) -> Result<u64, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_receive_buffer_size(&self, _value: u64) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_send_buffer_size(&self) -> Result<u64, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_send_buffer_size(&self, _value: u64) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
    }

    // -----------------------------------------------------------------
    // UDP socket
    // -----------------------------------------------------------------

    pub(super) struct UdpSocketImpl {
        family: IpAddressFamily,
    }

    impl GuestUdpSocket for UdpSocketImpl {
        fn create(address_family: IpAddressFamily) -> Result<UdpSocketRes, ErrorCode> {
            Ok(UdpSocketRes::new(UdpSocketImpl {
                family: address_family,
            }))
        }

        fn bind(&self, _local_address: IpSocketAddress) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn connect(&self, _remote_address: IpSocketAddress) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn disconnect(&self) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        async fn send(
            &self,
            _data: Vec<u8>,
            _remote_address: Option<IpSocketAddress>,
        ) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        async fn receive(&self) -> Result<(Vec<u8>, IpSocketAddress), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_local_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_remote_address(&self) -> Result<IpSocketAddress, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_address_family(&self) -> IpAddressFamily {
            self.family
        }

        fn get_unicast_hop_limit(&self) -> Result<u8, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_unicast_hop_limit(&self, _value: u8) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_receive_buffer_size(&self) -> Result<u64, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_receive_buffer_size(&self, _value: u64) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }

        fn get_send_buffer_size(&self) -> Result<u64, ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
        fn set_send_buffer_size(&self, _value: u64) -> Result<(), ErrorCode> {
            Err(ErrorCode::NotSupported)
        }
    }

    // -----------------------------------------------------------------
    // Guest wiring
    // -----------------------------------------------------------------

    impl TypesGuest for Component {
        type TcpSocket = TcpSocketImpl;
        type UdpSocket = UdpSocketImpl;
    }

    impl LookupGuest for Component {
        async fn resolve_addresses(
            name: String,
        ) -> Result<Vec<IpAddress>, LookupErrorCode> {
            // wasi:sockets/ip-name-lookup spec: "If the input is an IP
            // address string, the address is parsed and returned as-is
            // without making any external requests." Handle that path
            // in-guest so callers that pass a literal address work even
            // without a host DNS primitive. Anything else falls through
            // to permanent failure until a real resolver leaf lands (see
            // docs/host-primitives-fs-sockets.md).
            if let Some(addr) = parse_ip_literal(&name) {
                return Ok(vec![addr]);
            }
            Err(LookupErrorCode::PermanentResolverFailure)
        }
    }

    /// Parse `name` as a literal IPv4 or IPv6 address. Returns `None`
    /// for anything that needs a real resolver.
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
