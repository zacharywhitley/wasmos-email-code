//! WireGuard host I/O — sends/receives encrypted UDP packets.
//!
//! These functions are called from WireguardPacketNet::poll() to drive
//! the actual network I/O. Separated from the adapter so the same
//! logic works whether the tunnel is standalone or owned by a NIC
//! via set_packet_net().

use std::collections::VecDeque;
use wireguard_core::{Tunnel, TunnResult};

/// Send all queued encrypted packets to the peer endpoint via UDP.
pub fn send_tx_packets(tx_queue: &mut VecDeque<Vec<u8>>, endpoint: Option<&str>) {
    if tx_queue.is_empty() {
        return;
    }
    let endpoint = match endpoint {
        Some(ep) => ep,
        None => {
            tx_queue.clear(); // No endpoint — drop packets
            return;
        }
    };
    let packets: Vec<Vec<u8>> = tx_queue.drain(..).collect();
    send_udp_packets(&packets, endpoint);
}

/// Receive encrypted packets from the network and feed to the tunnel.
/// Decrypted IP packets are pushed to rx_queue.
pub fn receive_rx_packets(tunnel: &Tunnel, rx_queue: &mut VecDeque<Vec<u8>>, listen_port: u16) {
    if listen_port == 0 {
        return;
    }
    let datagrams = receive_udp_packets(listen_port);
    for dg in datagrams {
        match tunnel.handle_incoming(&dg) {
            TunnResult::WriteToTunnel(ip_packet) => {
                rx_queue.push_back(ip_packet);
            }
            TunnResult::WriteToNetwork(response) => {
                // Handshake response — send it back immediately
                // (endpoint should be learned from the incoming packet
                // but for now we use the configured endpoint)
                if let Ok(ep) = std::env::var("V86_WG_ENDPOINT") {
                    send_udp_packets(&[response], &ep);
                }
            }
            TunnResult::Done => {}
            TunnResult::Err(e) => {
                eprintln!("wireguard: incoming error: {}", e);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn send_udp_packets(_packets: &[Vec<u8>], _endpoint: &str) {
    // No-op on host (tests)
}

#[cfg(not(target_arch = "wasm32"))]
fn receive_udp_packets(_listen_port: u16) -> Vec<Vec<u8>> {
    Vec::new()
}

#[cfg(target_arch = "wasm32")]
fn send_udp_packets(packets: &[Vec<u8>], endpoint: &str) {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{IpAddressFamily, IpSocketAddress, Ipv4SocketAddress};
    use wasip2::sockets::udp::OutgoingDatagram;
    use wasip2::sockets::udp_create_socket::create_udp_socket;
    use wasip2::io::poll::poll;

    let (host, port) = match parse_endpoint(endpoint) {
        Some(hp) => hp,
        None => return,
    };

    let network = instance_network();
    let sock = match create_udp_socket(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("wireguard: create_udp_socket failed: {:?}", e);
            return;
        }
    };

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

    for pkt in packets {
        let dg = OutgoingDatagram {
            data: pkt.clone(),
            remote_address: Some(dest),
        };
        let _ = tx.send(&[dg]);
    }
}

#[cfg(target_arch = "wasm32")]
fn receive_udp_packets(listen_port: u16) -> Vec<Vec<u8>> {
    use wasip2::sockets::instance_network::instance_network;
    use wasip2::sockets::network::{IpAddressFamily, IpSocketAddress, Ipv4SocketAddress};
    use wasip2::sockets::udp_create_socket::create_udp_socket;
    use wasip2::io::poll::poll;

    let network = instance_network();
    let sock = match create_udp_socket(IpAddressFamily::Ipv4) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let bind_addr = IpSocketAddress::Ipv4(Ipv4SocketAddress {
        port: listen_port,
        address: (0, 0, 0, 0),
    });
    if sock.start_bind(&network, bind_addr).is_err() { return Vec::new(); }
    { let p = sock.subscribe(); poll(&[&p]); }
    if sock.finish_bind().is_err() { return Vec::new(); }

    let (rx, _tx) = match sock.stream(None) {
        Ok(streams) => streams,
        Err(_) => return Vec::new(),
    };

    match rx.receive(10) {
        Ok(datagrams) => datagrams.into_iter().map(|d| d.data).collect(),
        Err(_) => Vec::new(),
    }
}

fn parse_endpoint(ep: &str) -> Option<((u8, u8, u8, u8), u16)> {
    let (host_str, port_str) = ep.rsplit_once(':')?;
    let port: u16 = port_str.parse().ok()?;
    let parts: Vec<&str> = host_str.split('.').collect();
    if parts.len() != 4 { return None; }
    Some((
        (parts[0].parse().ok()?, parts[1].parse().ok()?,
         parts[2].parse().ok()?, parts[3].parse().ok()?),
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
    fn send_empty_queue_no_crash() {
        let mut q = VecDeque::new();
        send_tx_packets(&mut q, Some("10.0.0.1:51820"));
        assert!(q.is_empty());
    }

    #[test]
    fn send_no_endpoint_clears_queue() {
        let mut q = VecDeque::new();
        q.push_back(vec![1, 2, 3]);
        send_tx_packets(&mut q, None);
        assert!(q.is_empty());
    }
}
