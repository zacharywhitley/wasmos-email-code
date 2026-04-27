//! TunPacketNet — L3 (IP) packet network backend.
//!
//! Wraps the existing bridge infrastructure but strips/adds Ethernet
//! framing internally, presenting a clean IP-packet interface to the
//! consumer. The guest sees raw IP packets; the bridge sees Ethernet
//! frames as before.
//!
//! This is the foundation for running the guest without NIC emulation:
//! a future kernel driver can send/receive IP packets directly via
//! a custom virtio device or hypercall, skipping Ethernet entirely.

use std::collections::VecDeque;

use crate::packet_net::{PacketMode, PacketNet, PacketNetError};
use super::{Bridge, BridgeMode, on_tx_with, tcp_gateway};

/// Default MAC used for synthetic Ethernet headers.
const SYNTHETIC_SRC_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// TUN (L3) packet network backed by the Ethernet bridge.
///
/// Internally wraps IP packets in Ethernet for the bridge, and strips
/// Ethernet from bridge replies before delivering to the consumer.
pub struct TunPacketNet {
    bridge: Bridge,
    rx_queue: VecDeque<Vec<u8>>,
}

impl TunPacketNet {
    /// Create a new TUN adapter wrapping a bridge configuration.
    pub fn new(bridge: Bridge) -> Self {
        Self {
            bridge,
            rx_queue: VecDeque::new(),
        }
    }

    /// Create with the default gateway bridge (10.0.0.1, Gateway mode).
    pub fn gateway() -> Self {
        Self::new(Bridge {
            mode: BridgeMode::Gateway,
            ..Bridge::default()
        })
    }

    /// Wrap an IP packet in a minimal Ethernet frame.
    fn wrap_ethernet(&self, ip_packet: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(14 + ip_packet.len());
        frame.extend_from_slice(&self.bridge.mac); // dst: bridge
        frame.extend_from_slice(&SYNTHETIC_SRC_MAC); // src: synthetic guest
        frame.extend_from_slice(&super::ETHERTYPE_IPV4.to_be_bytes());
        frame.extend_from_slice(ip_packet);
        frame
    }

    /// Strip the 14-byte Ethernet header from a frame, returning the IP payload.
    fn strip_ethernet(frame: &[u8]) -> Option<&[u8]> {
        if frame.len() < 14 {
            return None;
        }
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        if ethertype == super::ETHERTYPE_IPV4 {
            Some(&frame[14..])
        } else {
            None // Drop non-IPv4 (ARP replies etc. are bridge-internal)
        }
    }
}

impl PacketNet for TunPacketNet {
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError> {
        if data.is_empty() {
            return Ok(());
        }
        // Validate it looks like an IP packet (version nibble)
        let version = (data[0] >> 4) & 0xF;
        if version != 4 {
            return Err(PacketNetError::Unreachable); // only IPv4 for now
        }
        // Wrap in Ethernet and feed to bridge
        let frame = self.wrap_ethernet(data);
        let replies = on_tx_with(&self.bridge, &frame);
        for reply in replies {
            if let Some(ip) = Self::strip_ethernet(&reply) {
                self.rx_queue.push_back(ip.to_vec());
            }
        }
        Ok(())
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
        1500 // IP MTU (no Ethernet overhead)
    }

    fn mode(&self) -> PacketMode {
        PacketMode::Tun
    }

    fn poll(&mut self) -> usize {
        if self.bridge.mode == BridgeMode::Gateway {
            let frames = tcp_gateway::tick(&self.bridge);
            for frame in frames {
                if let Some(ip) = Self::strip_ethernet(&frame) {
                    self.rx_queue.push_back(ip.to_vec());
                }
            }
        }
        self.rx_queue.len()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net_bridge::{DEFAULT_BRIDGE_IP, DEFAULT_BRIDGE_MAC};

    #[test]
    fn tun_mode_and_mtu() {
        let net = TunPacketNet::new(Bridge::default());
        assert_eq!(net.mode(), PacketMode::Tun);
        assert_eq!(net.mtu(), 1500);
    }

    #[test]
    fn rejects_non_ipv4() {
        let mut net = TunPacketNet::new(Bridge {
            mode: BridgeMode::Responder,
            ..Bridge::default()
        });
        // IPv6 packet (version nibble = 6)
        let ipv6 = [0x60, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(net.transmit(&ipv6), Err(PacketNetError::Unreachable));
    }

    #[test]
    fn icmp_echo_roundtrip() {
        let mut net = TunPacketNet::new(Bridge {
            mac: DEFAULT_BRIDGE_MAC,
            ip: DEFAULT_BRIDGE_IP,
            mode: BridgeMode::Responder,
        });

        // Build a minimal ICMP echo request IP packet
        // IP header: version=4, IHL=5, total_len=28, proto=ICMP(1)
        let src_ip = [10, 0, 0, 2];
        let dst_ip = DEFAULT_BRIDGE_IP;
        let mut ip = [0u8; 28];
        ip[0] = 0x45; // version 4, IHL 5
        let total_len: u16 = 28;
        ip[2] = (total_len >> 8) as u8;
        ip[3] = (total_len & 0xFF) as u8;
        ip[8] = 64; // TTL
        ip[9] = 1; // ICMP
        ip[12..16].copy_from_slice(&src_ip);
        ip[16..20].copy_from_slice(&dst_ip);
        // IP checksum
        let csum = crate::net_bridge::ones_complement_checksum(&ip[..20]);
        ip[10] = (csum >> 8) as u8;
        ip[11] = (csum & 0xFF) as u8;
        // ICMP echo request: type=8, code=0, id=1, seq=1
        ip[20] = 8; // type: echo request
        ip[21] = 0; // code
        // checksum at 22-23, id at 24-25, seq at 26-27
        ip[24] = 0;
        ip[25] = 1; // id=1
        ip[26] = 0;
        ip[27] = 1; // seq=1
        let icmp_csum = crate::net_bridge::ones_complement_checksum(&ip[20..]);
        ip[22] = (icmp_csum >> 8) as u8;
        ip[23] = (icmp_csum & 0xFF) as u8;

        net.transmit(&ip).unwrap();
        assert!(net.has_pending());

        let mut buf = [0u8; 1500];
        let n = net.receive(&mut buf).unwrap();
        let reply = &buf[..n];

        // Should be an IP packet (not Ethernet)
        assert_eq!((reply[0] >> 4) & 0xF, 4, "reply is IPv4");
        assert_eq!(reply[9], 1, "reply is ICMP");
        // Source IP should be bridge, dest should be us
        assert_eq!(&reply[12..16], &dst_ip);
        assert_eq!(&reply[16..20], &src_ip);
        // ICMP type should be echo reply (0)
        assert_eq!(reply[20], 0, "ICMP echo reply");
    }

    #[test]
    fn off_mode_no_replies() {
        let mut net = TunPacketNet::new(Bridge {
            mode: BridgeMode::Off,
            ..Bridge::default()
        });
        // Valid IPv4 packet
        let ip = [0x45, 0, 0, 20, 0, 0, 0, 0, 64, 1, 0, 0, 10, 0, 0, 2, 10, 0, 0, 1];
        assert!(net.transmit(&ip).is_ok());
        assert!(!net.has_pending());
    }

    #[test]
    fn gateway_constructor() {
        let net = TunPacketNet::gateway();
        assert_eq!(net.bridge.mode, BridgeMode::Gateway);
        assert_eq!(net.mode(), PacketMode::Tun);
    }
}
