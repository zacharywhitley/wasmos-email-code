//! WireGuard host adapter — drives UDP I/O for the WireGuard tunnel.
//!
//! Connects WireguardPacketNet to the actual network via WASI UDP sockets.
//! The adapter:
//!   1. Sends encrypted packets from drain_tx() to peer endpoints via UDP
//!   2. Receives encrypted packets from the UDP socket and feeds them
//!      to the tunnel via feed_incoming()
//!   3. Advances the tunnel clock and drives tick() for keepalives
//!
//! This runs on the host side (wasm32-wasip2 target).

use super::wireguard_adapter::WireguardPacketNet;
use crate::packet_net::PacketNet;

/// Drive one cycle of WireGuard I/O.
///
/// Called from the main loop alongside other device ticks.
/// Non-blocking: sends any queued encrypted packets, receives
/// any available incoming packets.
///
/// On non-wasm targets, this is a no-op (tests run without sockets).
pub fn tick_wireguard(wg: &mut WireguardPacketNet) {
    // Update tunnel clock
    let now = current_time_secs();
    wg.set_time(now);

    // Drive tunnel maintenance (keepalives, handshakes)
    wg.poll();

    // Send encrypted packets to peer endpoints
    send_queued_packets(wg);

    // Receive encrypted packets from the network
    receive_incoming_packets(wg);
}

fn current_time_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(not(target_arch = "wasm32"))]
fn send_queued_packets(_wg: &mut WireguardPacketNet) {
    // No-op on host (tests)
    let _ = _wg.drain_tx();
}

#[cfg(not(target_arch = "wasm32"))]
fn receive_incoming_packets(_wg: &mut WireguardPacketNet) {
    // No-op on host (tests)
}

#[cfg(target_arch = "wasm32")]
fn send_queued_packets(wg: &mut WireguardPacketNet) {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{IpAddressFamily, IpSocketAddress, Ipv4SocketAddress};
    use wasip2::sockets::udp::OutgoingDatagram;
    use wasip2::sockets::udp_create_socket::create_udp_socket;
    use wasip2::io::poll::poll;

    let packets = wg.drain_tx();
    if packets.is_empty() {
        return;
    }

    // Parse peer endpoint from the tunnel config.
    // For now, use the first peer's endpoint (single-peer VPN).
    // A production implementation would route based on sender_index
    // in the WireGuard packet header.
    let endpoint = match std::env::var("V86_WG_ENDPOINT") {
        Ok(ep) => ep,
        Err(_) => return, // No endpoint configured — drop packets
    };
    let (host, port) = match parse_endpoint(&endpoint) {
        Some(hp) => hp,
        None => return,
    };

    let network = instance_network();
    let sock = match create_udp_socket(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("wireguard-host: create_udp_socket failed: {:?}", e);
            return;
        }
    };

    // Bind to ephemeral port
    let any = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port: 0,
        address: (0, 0, 0, 0),
    });
    if sock.start_bind(&network, any).is_err() { return; }
    { let p = sock.subscribe(); poll(&[&p]); }
    if sock.finish_bind().is_err() { return; }

    let (_rx, tx) = match sock.stream(None) {
        Ok(streams) => streams,
        Err(_) => return,
    };

    let dest = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port,
        address: host,
    });

    for pkt in &packets {
        let dg = OutgoingDatagram {
            data: pkt.clone(),
            remote_address: Some(dest),
        };
        let _ = tx.send(&[dg]);
    }
}

#[cfg(target_arch = "wasm32")]
fn receive_incoming_packets(wg: &mut WireguardPacketNet) {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{IpAddressFamily, IpSocketAddress, Ipv4SocketAddress};
    use wasip2::sockets::udp_create_socket::create_udp_socket;
    use wasip2::io::poll::poll;

    // Check if we have a listening socket for incoming packets.
    // For the first implementation, we use a static listener port
    // configured via V86_WG_LISTEN_PORT.
    let listen_port: u16 = match std::env::var("V86_WG_LISTEN_PORT") {
        Ok(p) => match p.parse() {
            Ok(port) => port,
            Err(_) => return,
        },
        Err(_) => return, // No listen port — can't receive
    };

    // This is a simplified receive path. A production implementation
    // would maintain a persistent socket across ticks. For now,
    // we create a fresh socket each tick (matches the udp_gateway pattern).
    let network = instance_network();
    let sock = match create_udp_socket(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(_) => return,
    };

    let bind_addr = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port: listen_port,
        address: (0, 0, 0, 0),
    });
    if sock.start_bind(&network, bind_addr).is_err() { return; }
    { let p = sock.subscribe(); poll(&[&p]); }
    if sock.finish_bind().is_err() { return; }

    let (rx, _tx) = match sock.stream(None) {
        Ok(streams) => streams,
        Err(_) => return,
    };

    // Non-blocking receive — check for available datagrams
    match rx.receive(10) {
        Ok(datagrams) => {
            for dg in datagrams {
                wg.feed_incoming(&dg.data);
            }
        }
        Err(_) => {} // No data available
    }
}

fn parse_endpoint(ep: &str) -> Option<((u8, u8, u8, u8), u16)> {
    let (host_str, port_str) = ep.rsplit_once(':')?;
    let port: u16 = port_str.parse().ok()?;
    let parts: Vec<&str> = host_str.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    Some((
        (
            parts[0].parse().ok()?,
            parts[1].parse().ok()?,
            parts[2].parse().ok()?,
            parts[3].parse().ok()?,
        ),
        port,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_endpoint_valid() {
        let (host, port) = parse_endpoint("10.88.0.1:51820").unwrap();
        assert_eq!(host, (10, 88, 0, 1));
        assert_eq!(port, 51820);
    }

    #[test]
    fn parse_endpoint_invalid() {
        assert!(parse_endpoint("not-an-ip:1234").is_none());
        assert!(parse_endpoint("10.0.0.1").is_none());
        assert!(parse_endpoint("").is_none());
    }

    #[test]
    fn tick_wireguard_no_crash() {
        let mut wg = WireguardPacketNet::new([42u8; 32]);
        // tick should not crash even with no peers/sockets
        tick_wireguard(&mut wg);
    }
}
