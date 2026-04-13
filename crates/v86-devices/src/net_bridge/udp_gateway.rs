//! UDP gateway — NAT-style forwarding from guest UDP sockets to the
//! real outside world via `wasi:sockets/udp@0.2.x`.
//!
//! ## How the guest gets here
//!
//! The guest configures its default gateway to the bridge IP:
//!
//!   ~ # ifconfig eth0 10.0.0.2 netmask 255.255.255.0
//!   ~ # route add default gw 10.0.0.1
//!
//! When the guest resolves a name (via e.g. `nslookup example.com`
//! or busybox's `getaddrinfo`), Linux looks up the destination IP
//! (say 8.8.8.8) in its routing table, decides 8.8.8.8 is not on
//! the local `/24`, and routes through the default gateway.  The
//! ARP cache already has the bridge MAC (from an earlier ARP
//! WHO-HAS 10.0.0.1 that the responder answered).  So the guest
//! sends an Ethernet frame with:
//!
//!   * dst MAC = bridge.mac  (the gateway)
//!   * src MAC = eth0's MAC
//!   * IPv4 dst = 8.8.8.8
//!   * IPv4 src = 10.0.0.2
//!   * UDP dst port = 53
//!   * UDP src port = some ephemeral port (e.g. 41523)
//!
//! The TXP handler passes the captured frame to the bridge.  The
//! `respond` function dispatches to `forward_udp` (this module)
//! when the frame is addressed to us (dst MAC = bridge) and the
//! destination IP is *not* the bridge IP — that's the "route
//! through me" signal.
//!
//! ## What the gateway does
//!
//! 1. Parse out the (src_ip, src_port, dst_ip, dst_port, payload)
//!    of the guest's UDP datagram.
//! 2. Create a wasi:sockets UDP socket, bind to `0.0.0.0:0`, stream
//!    it unconnected, and send the payload to (dst_ip, dst_port).
//!    The host kernel picks an ephemeral local port for the socket.
//! 3. Block (with a bounded timeout) waiting for a reply datagram.
//! 4. On reply, build a new UDP-in-IPv4-in-Ethernet frame:
//!    * Ethernet dst = guest MAC, src = bridge MAC
//!    * IPv4 src = dst_ip, dst = src_ip (swapped)
//!    * UDP src port = dst_port, dst port = src_port (swapped)
//!    * Payload = the bytes received from the host socket
//!    The guest's UDP socket sees the reply as if it came directly
//!    from (dst_ip, dst_port), so its socket demux hits and
//!    userspace gets the data.
//!
//! ## Scope limits (intentional)
//!
//! * One datagram per call — no long-lived sessions, no connection
//!   tracking table.  Each outbound datagram gets its own fresh
//!   wasi-sockets UDP socket, sends, waits once for a response, and
//!   closes.  For DNS that's perfect (single round-trip); for TFTP
//!   / QUIC / UDP streams it's insufficient.
//! * Synchronous — the whole TXP handler blocks while we wait for
//!   the host reply.  Acceptable for ~100 ms DNS round-trips; a
//!   future session should move this to a polled worker if we want
//!   to handle bursty UDP without freezing the guest.
//! * IPv4 only — no IPv6 forwarding.
//! * No fragmentation, no options headers, no checksum offload.
//!
//! ## Wire it up
//!
//! `BridgeMode::Gateway` activates this path.  It keeps the
//! responder's ARP / ICMP-echo behaviour so the guest can still
//! learn the bridge MAC and ping the gateway, and adds UDP
//! forwarding for traffic that routes through us.

use super::{ones_complement_checksum, Bridge};

/// Maximum time we wait for a UDP reply before returning None.
/// At 5 seconds, DNS almost always succeeds; longer than that and
/// the guest's own UDP socket timeout fires anyway.
const REPLY_TIMEOUT_NS: u64 = 5_000_000_000;

/// Ethernet + IPv4 + UDP header size (when IHL == 5).
const UDP_HEADER_LEN: usize = 8;
const IPV4_MIN_HEADER_LEN: usize = 20;

/// Parsed view of a UDP-in-IPv4 datagram.  Used by both the
/// gateway dispatcher and the reply builder.
#[derive(Debug, Clone)]
pub struct UdpFrame {
    pub guest_mac: [u8; 6],
    pub guest_ip: [u8; 4],
    pub guest_port: u16,
    pub dst_ip: [u8; 4],
    pub dst_port: u16,
    pub payload: Vec<u8>,
}

/// Parse an Ethernet+IPv4+UDP frame.  Returns `None` on anything
/// malformed, non-UDP, or short.  Also verifies the IPv4 header
/// length/version fields but does NOT verify the IPv4 checksum
/// (real network stacks set and clear it already).
pub fn parse_udp(frame: &[u8]) -> Option<UdpFrame> {
    if frame.len() < 14 + IPV4_MIN_HEADER_LEN + UDP_HEADER_LEN {
        return None;
    }
    let guest_mac: [u8; 6] = frame[6..12].try_into().ok()?;
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    if ethertype != super::ETHERTYPE_IPV4 {
        return None;
    }
    let ip = &frame[14..];
    let version_ihl = ip[0];
    if version_ihl >> 4 != 4 {
        return None;
    }
    let ihl = (version_ihl & 0x0F) as usize * 4;
    if ihl < IPV4_MIN_HEADER_LEN || ip.len() < ihl + UDP_HEADER_LEN {
        return None;
    }
    let total_len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
    if total_len > ip.len() || total_len < ihl + UDP_HEADER_LEN {
        return None;
    }
    if ip[9] != super::IP_PROTO_UDP {
        return None;
    }
    let guest_ip: [u8; 4] = ip[12..16].try_into().ok()?;
    let dst_ip: [u8; 4] = ip[16..20].try_into().ok()?;
    let udp = &ip[ihl..total_len];
    let guest_port = u16::from_be_bytes([udp[0], udp[1]]);
    let dst_port = u16::from_be_bytes([udp[2], udp[3]]);
    let udp_len = u16::from_be_bytes([udp[4], udp[5]]) as usize;
    if udp_len < UDP_HEADER_LEN || udp_len > udp.len() {
        return None;
    }
    let payload = udp[UDP_HEADER_LEN..udp_len].to_vec();
    Some(UdpFrame {
        guest_mac,
        guest_ip,
        guest_port,
        dst_ip,
        dst_port,
        payload,
    })
}

/// Build a UDP-in-IPv4-in-Ethernet reply frame.  The IPv4 source is
/// the original destination (so the guest's UDP socket accepts it)
/// and the destination is the guest.  UDP ports are swapped.  The
/// UDP checksum is set to 0 — legal for IPv4 and good enough for
/// the guest's network stack; Linux accepts unchecksummed UDP.
pub fn build_udp_reply(bridge: &Bridge, original: &UdpFrame, payload: &[u8]) -> Vec<u8> {
    let mut udp = Vec::with_capacity(UDP_HEADER_LEN + payload.len());
    udp.extend_from_slice(&original.dst_port.to_be_bytes()); // src port = what guest sent TO
    udp.extend_from_slice(&original.guest_port.to_be_bytes()); // dst port = what guest sent FROM
    let udp_len = (UDP_HEADER_LEN + payload.len()) as u16;
    udp.extend_from_slice(&udp_len.to_be_bytes());
    udp.extend_from_slice(&[0, 0]); // checksum (0 = "don't care" for IPv4)
    udp.extend_from_slice(payload);

    // build_ipv4_packet normally uses bridge.ip as the source;
    // for a forwarded reply we need the source to be the *original
    // destination* so the guest's socket demux matches.  We build
    // the IPv4 header by hand here.
    let total_len = 20 + udp.len();
    let mut ip = [0u8; 20];
    ip[0] = 0x45;
    ip[2] = (total_len >> 8) as u8;
    ip[3] = (total_len & 0xFF) as u8;
    ip[8] = 64; // TTL
    ip[9] = super::IP_PROTO_UDP;
    ip[12..16].copy_from_slice(&original.dst_ip); // src = outside server
    ip[16..20].copy_from_slice(&original.guest_ip); // dst = guest
    let hcsum = ones_complement_checksum(&ip);
    ip[10] = (hcsum >> 8) as u8;
    ip[11] = (hcsum & 0xFF) as u8;

    let mut out = Vec::with_capacity(14 + total_len);
    out.extend_from_slice(&original.guest_mac); // ethernet dst = guest
    out.extend_from_slice(&bridge.mac); // ethernet src = bridge
    out.extend_from_slice(&super::ETHERTYPE_IPV4.to_be_bytes());
    out.extend_from_slice(&ip);
    out.extend_from_slice(&udp);
    out
}

// ---- wasi:sockets forwarder ---------------------------------------------

/// Send `info.payload` out to `(info.dst_ip, info.dst_port)` via a
/// fresh wasi:sockets UDP socket, block on a reply with a bounded
/// timeout, and return the response bytes if any arrive.
///
/// Errors from wasi-sockets (network unreachable, resource exhaustion,
/// permission denied) are converted to `None` with a stderr log line
/// so the guest just sees its DNS query time out — matching real
/// network behaviour.
pub fn forward_udp(info: &UdpFrame) -> Option<Vec<u8>> {
    // Runtime switch: `V86_UDP_BACKEND=p3` routes through the
    // experimental wasip3 implementation in `udp_gateway_p3`.
    // Default (or any other value) keeps the proven wasip2 path.
    // Only compiled into the binary when targeting `wasip3` —
    // the wasip2 binary doesn't pull in the wasi:sockets@0.3
    // imports at all.
    #[cfg(target_env = "p3")]
    if std::env::var("V86_UDP_BACKEND").as_deref() == Ok("p3") {
        return super::udp_gateway_p3::forward_udp(info);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        // Unit tests run on the host where wasi-sockets obviously
        // isn't available; return None silently so parser tests can
        // cover `parse_udp` / `build_udp_reply` without needing a
        // network.
        let _ = info;
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    {
        use wasip2::clocks::monotonic_clock::subscribe_duration;
        use wasip2::io::poll::poll;
        use wasip2::sockets::instance_network::instance_network;
        use wasip2::sockets::network::{
            IpAddressFamily, IpSocketAddress, Ipv4SocketAddress,
        };
        use wasip2::sockets::udp::OutgoingDatagram;
        use wasip2::sockets::udp_create_socket::create_udp_socket;

        // Freeze the virtual clock around the whole wasi-sockets
        // transaction so the wall-clock time spent waiting for DNS
        // replies doesn't amplify via `TIME_SCALE` and trip guest
        // userspace timeouts.
        return crate::clock::with_clock_frozen(|| {
        let network = instance_network();
        let sock = match create_udp_socket(IpAddressFamily::Ipv4) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("udp-gw: create_udp_socket failed: {e:?}");
                return None;
            }
        };
        let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: 0,
            address: (0, 0, 0, 0),
        });
        if let Err(e) = sock.start_bind(&network, any) {
            eprintln!("udp-gw: start_bind failed: {e:?}");
            return None;
        }
        // wait for bind to complete.  The bind operation may be
        // pollable (notify-on-ready) on some hosts, so we subscribe
        // and poll once before calling finish_bind.
        {
            let p = sock.subscribe();
            poll(&[&p]);
        }
        if let Err(e) = sock.finish_bind() {
            eprintln!("udp-gw: finish_bind failed: {e:?}");
            return None;
        }
        // stream(None) = unconnected; we can send to any destination.
        let (incoming, outgoing) = match sock.stream(None) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("udp-gw: stream failed: {e:?}");
                return None;
            }
        };
        let remote = IpSocketAddress::Ipv4(Ipv4SocketAddress {
            port: info.dst_port,
            address: (
                info.dst_ip[0],
                info.dst_ip[1],
                info.dst_ip[2],
                info.dst_ip[3],
            ),
        });
        let datagram = OutgoingDatagram {
            data: info.payload.clone(),
            remote_address: Some(remote),
        };
        // Block until the outgoing stream reports writable, then
        // call check_send to get the permit count for this batch.
        // Wasmtime traps if we send more datagrams than check_send
        // has authorised — even one without an explicit permit.
        {
            let p = outgoing.subscribe();
            poll(&[&p]);
        }
        match outgoing.check_send() {
            Ok(0) => {
                eprintln!("udp-gw: check_send returned 0 permits");
                return None;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("udp-gw: check_send failed: {e:?}");
                return None;
            }
        }
        match outgoing.send(&[datagram]) {
            Ok(n) if n == 0 => {
                eprintln!(
                    "udp-gw: send returned 0 for {}:{}",
                    display_ip(&info.dst_ip),
                    info.dst_port,
                );
                return None;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!(
                    "udp-gw: send to {}:{} failed: {e:?}",
                    display_ip(&info.dst_ip),
                    info.dst_port,
                );
                return None;
            }
        }
        // Wait for incoming datagram or timeout.
        let incoming_p = incoming.subscribe();
        let timer = subscribe_duration(REPLY_TIMEOUT_NS);
        let ready = poll(&[&incoming_p, &timer]);
        if !ready.contains(&0u32) {
            eprintln!(
                "udp-gw: reply from {}:{} timed out",
                display_ip(&info.dst_ip),
                info.dst_port,
            );
            return None;
        }
        match incoming.receive(1) {
            Ok(datagrams) if !datagrams.is_empty() => Some(datagrams[0].data.clone()),
            Ok(_) => None,
            Err(e) => {
                eprintln!("udp-gw: receive failed: {e:?}");
                None
            }
        }
        });
    }
}

#[allow(dead_code)]
fn display_ip(ip: &[u8; 4]) -> String {
    format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

// ---- Tests --------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::net_bridge::{Bridge, BridgeMode, ETHERTYPE_IPV4, IP_PROTO_UDP};

    fn test_bridge() -> Bridge {
        Bridge {
            mac: [0x02, 0x00, 0x00, 0x00, 0x00, 0x01],
            ip: [10, 0, 0, 1],
            mode: BridgeMode::Gateway,
        }
    }

    /// Build a UDP-in-IPv4-in-Ethernet frame for test input.
    /// Exposed to the sibling `net_bridge::tests` module so it can
    /// reuse the frame builder for dispatcher tests without
    /// duplicating the layout math.
    pub(crate) fn helper_udp_request(
        guest_mac: [u8; 6],
        bridge_mac: [u8; 6],
        guest_ip: [u8; 4],
        dst_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let udp_len = 8 + payload.len();
        let mut udp = Vec::with_capacity(udp_len);
        udp.extend_from_slice(&src_port.to_be_bytes());
        udp.extend_from_slice(&dst_port.to_be_bytes());
        udp.extend_from_slice(&(udp_len as u16).to_be_bytes());
        udp.extend_from_slice(&[0, 0]); // checksum 0
        udp.extend_from_slice(payload);

        let total_len = 20 + udp_len;
        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2] = (total_len >> 8) as u8;
        ip[3] = (total_len & 0xFF) as u8;
        ip[8] = 64;
        ip[9] = IP_PROTO_UDP;
        ip[12..16].copy_from_slice(&guest_ip);
        ip[16..20].copy_from_slice(&dst_ip);
        let hcsum = ones_complement_checksum(&ip);
        ip[10] = (hcsum >> 8) as u8;
        ip[11] = (hcsum & 0xFF) as u8;

        let mut out = Vec::with_capacity(14 + total_len);
        out.extend_from_slice(&bridge_mac);
        out.extend_from_slice(&guest_mac);
        out.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        out.extend_from_slice(&ip);
        out.extend_from_slice(&udp);
        out
    }

    #[test]
    fn parse_roundtrip_on_dns_query() {
        let bridge = test_bridge();
        let guest_mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
        let guest_ip = [10, 0, 0, 2];
        let dst_ip = [8, 8, 8, 8];
        // Arbitrary DNS-query-shaped payload.
        let payload: Vec<u8> = (0..28).collect();
        let frame = helper_udp_request(
            guest_mac, bridge.mac, guest_ip, dst_ip, 41523, 53, &payload,
        );
        let parsed = parse_udp(&frame).expect("parse should succeed");
        assert_eq!(parsed.guest_mac, guest_mac);
        assert_eq!(parsed.guest_ip, guest_ip);
        assert_eq!(parsed.guest_port, 41523);
        assert_eq!(parsed.dst_ip, dst_ip);
        assert_eq!(parsed.dst_port, 53);
        assert_eq!(parsed.payload, payload);
    }

    #[test]
    fn parse_rejects_non_udp() {
        // TCP (protocol 6) should be rejected.
        let bridge = test_bridge();
        let guest_mac = [0x02, 0, 0, 0, 0, 0x02];
        let mut frame =
            helper_udp_request(guest_mac, bridge.mac, [10, 0, 0, 2], [8, 8, 8, 8], 1, 2, &[0]);
        frame[14 + 9] = 6; // flip protocol byte to TCP
        // but IPv4 header checksum is now wrong — parse_udp doesn't
        // validate it (real stacks have already), so the rejection
        // has to come from the protocol check.
        assert!(parse_udp(&frame).is_none());
    }

    #[test]
    fn parse_rejects_short_frame() {
        assert!(parse_udp(&[0; 10]).is_none());
        assert!(parse_udp(&[0; 20]).is_none());
        assert!(parse_udp(&[0; 34]).is_none()); // 14 + 20, no UDP
    }

    #[test]
    fn reply_uses_dst_ip_as_source() {
        // Reply IPv4 source must be the *original* destination so
        // the guest's socket demux matches its outgoing 4-tuple.
        let bridge = test_bridge();
        let guest_mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
        let original = UdpFrame {
            guest_mac,
            guest_ip: [10, 0, 0, 2],
            guest_port: 41523,
            dst_ip: [8, 8, 8, 8],
            dst_port: 53,
            payload: vec![],
        };
        let reply_payload = b"DNS response bytes";
        let reply = build_udp_reply(&bridge, &original, reply_payload);
        // Ethernet: dst = guest, src = bridge
        assert_eq!(&reply[0..6], &guest_mac);
        assert_eq!(&reply[6..12], &bridge.mac);
        // IPv4: src = 8.8.8.8, dst = 10.0.0.2
        let ip = &reply[14..34];
        assert_eq!(&ip[12..16], &[8, 8, 8, 8]);
        assert_eq!(&ip[16..20], &[10, 0, 0, 2]);
        assert_eq!(ip[9], IP_PROTO_UDP);
        // Header checksum verifies
        let mut check = ip.to_vec();
        check[10] = 0;
        check[11] = 0;
        assert_eq!(
            ones_complement_checksum(&check),
            u16::from_be_bytes([ip[10], ip[11]]),
        );
        // UDP ports: src = 53, dst = 41523
        let udp = &reply[34..];
        assert_eq!(u16::from_be_bytes([udp[0], udp[1]]), 53);
        assert_eq!(u16::from_be_bytes([udp[2], udp[3]]), 41523);
        // UDP length = 8 header + payload
        assert_eq!(
            u16::from_be_bytes([udp[4], udp[5]]) as usize,
            8 + reply_payload.len(),
        );
        // Checksum = 0 (don't care)
        assert_eq!(&udp[6..8], &[0, 0]);
        // Payload
        assert_eq!(&udp[8..], reply_payload);
    }

    #[test]
    fn forward_udp_on_host_returns_none() {
        // Host builds of this module (cargo test) stub out the
        // wasi-sockets path and return None so the rest of the
        // test suite can run without the host having wasi:sockets.
        let info = UdpFrame {
            guest_mac: [0; 6],
            guest_ip: [0; 4],
            guest_port: 0,
            dst_ip: [0; 4],
            dst_port: 0,
            payload: vec![],
        };
        assert!(forward_udp(&info).is_none());
    }
}
