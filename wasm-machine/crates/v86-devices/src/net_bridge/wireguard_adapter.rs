//! WireguardPacketNet — WireGuard VPN as a PacketNet backend (TUN mode).
//!
//! Bridges PacketNet (IP packets from the guest) to a WireGuard tunnel
//! (encrypted UDP packets to the network). The adapter handles:
//!
//!   Guest IP packet → tunnel.handle_outgoing() → encrypted UDP → tx_queue
//!   Encrypted UDP → tunnel.handle_incoming() → decrypted IP → rx_queue
//!   Periodic tick → tunnel.tick() → keepalives, handshakes → tx_queue
//!
//! The host is responsible for actually sending/receiving UDP packets
//! from the tx_queue/rx_queue. This adapter is transport-agnostic —
//! the same struct works with WASI sockets, host TUN, or browser relay.

use std::collections::VecDeque;

use crate::packet_net::{PacketMode, PacketNet, PacketNetError};
use wireguard_core::{Tunnel, TunnResult, AllowedIp};

/// WireGuard peer configuration for the adapter.
#[derive(Debug, Clone)]
pub struct WgPeerConfig {
    /// Peer's static public key (32 bytes).
    pub public_key: [u8; 32],
    /// Optional preshared key (32 bytes).
    pub preshared_key: Option<[u8; 32]>,
    /// Allowed IP networks for this peer.
    pub allowed_ips: Vec<AllowedIp>,
    /// Endpoint address (host:port).
    pub endpoint: Option<String>,
    /// Persistent keepalive interval (seconds, 0 = disabled).
    pub keepalive: u16,
}

/// WireGuard VPN as a PacketNet backend.
///
/// Operates in TUN mode (L3 IP packets). The guest sends/receives raw
/// IP packets. The adapter encrypts/decrypts them through the WireGuard
/// tunnel. poll() drives UDP I/O (send/receive encrypted packets) so the
/// adapter is fully self-contained — hand it to set_packet_net() and it
/// manages its own network transport.
pub struct WireguardPacketNet {
    tunnel: Tunnel,
    /// Decrypted IP packets ready for the guest to receive.
    rx_queue: VecDeque<Vec<u8>>,
    /// Encrypted UDP packets ready for the host to transmit.
    tx_queue: VecDeque<Vec<u8>>,
    /// Current tunnel time (seconds since epoch).
    time_secs: u64,
    /// Peer endpoint for sending (parsed from config).
    endpoint: Option<String>,
    /// Listen port for receiving (0 = no listener).
    listen_port: u16,
}

impl WireguardPacketNet {
    /// Create a new WireGuard adapter with the given private key.
    pub fn new(private_key: [u8; 32]) -> Self {
        let endpoint = std::env::var("V86_WG_ENDPOINT").ok();
        let listen_port = std::env::var("V86_WG_LISTEN_PORT")
            .ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        Self {
            tunnel: Tunnel::new(private_key),
            rx_queue: VecDeque::new(),
            tx_queue: VecDeque::new(),
            time_secs: 0,
            endpoint,
            listen_port,
        }
    }

    /// Add a peer to the tunnel.
    pub fn add_peer(&self, config: &WgPeerConfig) -> Result<u32, String> {
        self.tunnel.add_peer(
            config.public_key,
            config.preshared_key,
            config.allowed_ips.clone(),
            config.endpoint.as_deref(),
            config.keepalive,
        )
    }

    /// Get the tunnel's public key.
    pub fn public_key(&self) -> [u8; 32] {
        self.tunnel.public_key()
    }

    /// Update the tunnel clock. Must be called before tick().
    pub fn set_time(&self, unix_seconds: u64) {
        self.tunnel.set_time(unix_seconds);
    }

    /// Feed an encrypted UDP packet received from the network.
    /// Decrypted IP packets end up in the rx_queue.
    pub fn feed_incoming(&mut self, encrypted_udp: &[u8]) {
        match self.tunnel.handle_incoming(encrypted_udp) {
            TunnResult::WriteToTunnel(ip_packet) => {
                self.rx_queue.push_back(ip_packet);
            }
            TunnResult::WriteToNetwork(response) => {
                // Handshake response or cookie reply — send back
                self.tx_queue.push_back(response);
            }
            TunnResult::Done => {}
            TunnResult::Err(e) => {
                eprintln!("wireguard: incoming error: {}", e);
            }
        }
    }

    /// Drain the outgoing encrypted UDP packet queue.
    /// The host should send these via its UDP socket.
    pub fn drain_tx(&mut self) -> Vec<Vec<u8>> {
        self.tx_queue.drain(..).collect()
    }

    /// Check if there are encrypted packets waiting to be sent.
    pub fn has_tx_pending(&self) -> bool {
        !self.tx_queue.is_empty()
    }
}

impl PacketNet for WireguardPacketNet {
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError> {
        if data.is_empty() {
            return Ok(());
        }
        // Validate IPv4
        if (data[0] >> 4) != 4 {
            return Err(PacketNetError::Unreachable);
        }
        match self.tunnel.handle_outgoing(data) {
            TunnResult::WriteToNetwork(encrypted) => {
                self.tx_queue.push_back(encrypted);
                Ok(())
            }
            TunnResult::Done => {
                // No session yet — packet queued internally for post-handshake
                Ok(())
            }
            TunnResult::Err(e) => {
                eprintln!("wireguard: transmit error: {}", e);
                Err(PacketNetError::NotConnected)
            }
            TunnResult::WriteToTunnel(_) => {
                // Shouldn't happen on outgoing path
                Ok(())
            }
        }
    }

    fn receive(&mut self, buf: &mut [u8]) -> Result<usize, PacketNetError> {
        match self.rx_queue.pop_front() {
            Some(pkt) => {
                let n = pkt.len().min(buf.len());
                buf[..n].copy_from_slice(&pkt[..n]);
                Ok(n)
            }
            None => Err(PacketNetError::WouldBlock),
        }
    }

    fn has_pending(&self) -> bool {
        !self.rx_queue.is_empty()
    }

    fn mtu(&self) -> u32 {
        // WireGuard overhead: 60 bytes (header + poly1305 tag)
        // Standard MTU 1500 - 60 = 1440 inner MTU
        1440
    }

    fn mode(&self) -> PacketMode {
        PacketMode::Tun
    }

    fn poll(&mut self) -> usize {
        // Update tunnel clock
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.tunnel.set_time(now);

        // Drive tunnel maintenance (keepalives, handshakes, rekeys)
        loop {
            match self.tunnel.tick() {
                TunnResult::WriteToNetwork(packet) => {
                    self.tx_queue.push_back(packet);
                }
                TunnResult::Done => break,
                TunnResult::Err(e) => {
                    eprintln!("wireguard: tick error: {}", e);
                    break;
                }
                _ => break,
            }
        }

        // Drive UDP I/O: send encrypted packets, receive incoming
        super::wireguard_host::send_tx_packets(&mut self.tx_queue, self.endpoint.as_deref());
        super::wireguard_host::receive_rx_packets(&self.tunnel, &mut self.rx_queue, self.listen_port);

        self.rx_queue.len()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_keypair() -> [u8; 32] {
        // Deterministic test key
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7).wrapping_add(42);
        }
        key
    }

    #[test]
    fn wireguard_adapter_tun_mode() {
        let wg = WireguardPacketNet::new(test_keypair());
        assert_eq!(wg.mode(), PacketMode::Tun);
        assert_eq!(wg.mtu(), 1440);
    }

    #[test]
    fn wireguard_public_key_derived() {
        let key = test_keypair();
        let wg = WireguardPacketNet::new(key);
        let pubkey = wg.public_key();
        assert_ne!(pubkey, [0u8; 32]);
        assert_ne!(pubkey, key); // public != private
    }

    #[test]
    fn wireguard_no_session_graceful() {
        let mut wg = WireguardPacketNet::new(test_keypair());
        // Transmit without any peers — should not panic
        let ip_packet = [0x45, 0, 0, 20, 0, 0, 0, 0, 64, 17, 0, 0,
                         10, 0, 0, 2, 10, 88, 0, 1];
        // May succeed (queued) or fail (no route) — either is acceptable
        let _ = wg.transmit(&ip_packet);
        assert!(!wg.has_pending()); // no decrypted packets without a peer
    }

    #[test]
    fn wireguard_rejects_non_ipv4() {
        let mut wg = WireguardPacketNet::new(test_keypair());
        let ipv6 = [0x60, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(wg.transmit(&ipv6), Err(PacketNetError::Unreachable));
    }

    #[test]
    fn wireguard_empty_poll() {
        let mut wg = WireguardPacketNet::new(test_keypair());
        wg.set_time(1000);
        let n = wg.poll();
        assert_eq!(n, 0);
        assert!(!wg.has_tx_pending());
    }

    #[test]
    fn wireguard_peer_handshake_initiates() {
        let mut wg = WireguardPacketNet::new(test_keypair());

        // Create a peer with a random public key
        let mut peer_pub = [0u8; 32];
        for (i, b) in peer_pub.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(13).wrapping_add(99);
        }
        // Need to generate a valid x25519 public key
        let peer_priv = wireguard_core::x25519_dalek::StaticSecret::from(peer_pub);
        let peer_public = wireguard_core::x25519_dalek::PublicKey::from(&peer_priv);

        let result = wg.add_peer(&WgPeerConfig {
            public_key: peer_public.to_bytes(),
            preshared_key: None,
            allowed_ips: vec![AllowedIp {
                addr: [10, 88, 0, 0].to_vec(),
                prefix_len: 24,
            }],
            endpoint: Some("127.0.0.1:51820".into()),
            keepalive: 0,
        });
        assert!(result.is_ok());

        // Set time and transmit a packet — should trigger handshake
        wg.set_time(1);
        let ip_packet = [0x45, 0, 0, 20, 0, 0, 0, 0, 64, 17, 0, 0,
                         10, 0, 0, 2, 10, 88, 0, 1];
        let _ = wg.transmit(&ip_packet);

        // The tunnel should have queued a handshake initiation
        let tx = wg.drain_tx();
        // Handshake initiation is 148 bytes
        assert!(!tx.is_empty(), "should have handshake initiation");
        assert_eq!(tx[0].len(), 148, "handshake initiation is 148 bytes");
    }

    #[test]
    fn two_tunnel_handshake_and_data_transfer() {
        use wireguard_core::x25519_dalek::{StaticSecret, PublicKey};

        // Generate two keypairs
        let priv_a = [1u8; 32]; // deterministic for test
        let priv_b = [2u8; 32];
        let pub_a = PublicKey::from(&StaticSecret::from(priv_a)).to_bytes();
        let pub_b = PublicKey::from(&StaticSecret::from(priv_b)).to_bytes();

        // Create two tunnels
        let tunnel_a = Tunnel::new(priv_a);
        let tunnel_b = Tunnel::new(priv_b);

        // Set time on both
        tunnel_a.set_time(1000);
        tunnel_b.set_time(1000);

        // Configure A → B peer
        tunnel_a.add_peer(
            pub_b,
            None,
            vec![AllowedIp { addr: vec![10, 0, 0, 2], prefix_len: 32 }],
            Some("10.0.0.2:51820"),
            0,
        ).unwrap();

        // Configure B → A peer
        tunnel_b.add_peer(
            pub_a,
            None,
            vec![AllowedIp { addr: vec![10, 0, 0, 1], prefix_len: 32 }],
            Some("10.0.0.1:51820"),
            0,
        ).unwrap();

        // Step 1: A sends an IP packet → triggers handshake initiation
        let ip_packet = build_test_ip_packet([10, 0, 0, 1], [10, 0, 0, 2], b"hello wireguard");
        let result_a = tunnel_a.handle_outgoing(&ip_packet);
        let initiation = match result_a {
            TunnResult::WriteToNetwork(pkt) => pkt,
            TunnResult::Err(e) => panic!("A handle_outgoing failed: {}", e),
            other => panic!("A handle_outgoing unexpected: {:?}", std::mem::discriminant(&other)),
        };
        assert_eq!(initiation.len(), 148, "handshake initiation is 148 bytes");

        // Step 2: B receives initiation → produces response
        tunnel_b.set_time(1001);
        let result_b = tunnel_b.handle_incoming(&initiation);
        let response = match result_b {
            TunnResult::WriteToNetwork(pkt) => pkt,
            TunnResult::Err(e) => panic!("B handle_incoming failed: {}", e),
            other => panic!("B handle_incoming unexpected: {:?}", std::mem::discriminant(&other)),
        };
        assert_eq!(response.len(), 92, "handshake response is 92 bytes");

        // Step 3: A receives response → handshake complete
        tunnel_a.set_time(1002);
        let result_a2 = tunnel_a.handle_incoming(&response);
        match result_a2 {
            TunnResult::Done => {} // handshake complete, no data yet
            TunnResult::WriteToNetwork(_) => {} // might send queued data
            TunnResult::WriteToTunnel(_) => {} // might deliver queued data
            TunnResult::Err(e) => panic!("A handle_incoming(response) failed: {}", e),
        }

        // Step 4: Now A has a session. Send an IP packet.
        tunnel_a.set_time(1003);
        let result_data = tunnel_a.handle_outgoing(&ip_packet);
        let encrypted = match result_data {
            TunnResult::WriteToNetwork(pkt) => pkt,
            TunnResult::Err(e) => panic!("A handle_outgoing(data) failed: {}", e),
            other => panic!("A handle_outgoing(data) unexpected: {:?}", std::mem::discriminant(&other)),
        };
        // Encrypted packet: 16-byte header + encrypted(ip_packet) + 16-byte poly1305 tag
        assert!(encrypted.len() > ip_packet.len(), "encrypted should be larger than plaintext");

        // Step 5: B receives encrypted data → produces decrypted IP packet
        tunnel_b.set_time(1004);
        let result_decrypt = tunnel_b.handle_incoming(&encrypted);
        let decrypted = match result_decrypt {
            TunnResult::WriteToTunnel(pkt) => pkt,
            TunnResult::Err(e) => panic!("B handle_incoming(data) failed: {}", e),
            other => panic!("B handle_incoming(data) unexpected: {:?}", std::mem::discriminant(&other)),
        };

        // The decrypted packet should be the original IP packet
        assert_eq!(decrypted, ip_packet, "decrypted packet must match original");
        eprintln!(
            "SUCCESS: {} bytes encrypted → {} bytes on wire → {} bytes decrypted",
            ip_packet.len(), encrypted.len(), decrypted.len(),
        );
    }

    /// Build a minimal IPv4/UDP packet for testing.
    fn build_test_ip_packet(src: [u8; 4], dst: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let udp_len = 8 + payload.len();
        let total_len = 20 + udp_len;
        let mut pkt = vec![0u8; total_len];
        // IPv4 header
        pkt[0] = 0x45; // version 4, IHL 5
        pkt[2] = (total_len >> 8) as u8;
        pkt[3] = (total_len & 0xFF) as u8;
        pkt[8] = 64; // TTL
        pkt[9] = 17; // UDP
        pkt[12..16].copy_from_slice(&src);
        pkt[16..20].copy_from_slice(&dst);
        // UDP header
        pkt[20] = 0x10; pkt[21] = 0x00; // src port 4096
        pkt[22] = 0x10; pkt[23] = 0x01; // dst port 4097
        pkt[24] = (udp_len >> 8) as u8;
        pkt[25] = (udp_len & 0xFF) as u8;
        // payload
        pkt[28..28+payload.len()].copy_from_slice(payload);
        pkt
    }
}
