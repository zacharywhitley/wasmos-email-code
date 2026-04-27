//! BridgePacketNet — wraps the existing smoltcp bridge as a PacketNet (TAP mode).
//!
//! This is a compatibility adapter: same bridge internals, same protocol
//! handling (ARP, ICMP, UDP gateway, TCP gateway), but accessed through
//! the abstract PacketNet trait instead of the direct on_tx/tick API.

use std::collections::VecDeque;

use crate::packet_net::{PacketMode, PacketNet, PacketNetError};
use super::{Bridge, BridgeMode, on_tx_with, tcp_gateway};

/// Bridge-backed packet network (TAP mode — Ethernet frames).
pub struct BridgePacketNet {
    bridge: Bridge,
    rx_queue: VecDeque<Vec<u8>>,
}

impl BridgePacketNet {
    /// Create a new adapter wrapping a bridge configuration.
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
}

impl PacketNet for BridgePacketNet {
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError> {
        let replies = on_tx_with(&self.bridge, data);
        for reply in replies {
            self.rx_queue.push_back(reply);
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
        1500
    }

    fn mode(&self) -> PacketMode {
        PacketMode::Tap
    }

    fn poll(&mut self) -> usize {
        // Drive the TCP gateway to flush pending wasi-socket reads.
        if self.bridge.mode == BridgeMode::Gateway {
            let frames = tcp_gateway::tick(&self.bridge);
            for frame in frames {
                self.rx_queue.push_back(frame);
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
    use crate::net_bridge::{DEFAULT_BRIDGE_MAC, DEFAULT_BRIDGE_IP, ETHERTYPE_ARP};

    fn guest_mac() -> [u8; 6] {
        [0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF]
    }

    fn guest_ip() -> [u8; 4] {
        [10, 0, 0, 2]
    }

    /// Build a minimal ARP WHO-HAS frame.
    fn arp_request(sender_mac: [u8; 6], sender_ip: [u8; 4], target_ip: [u8; 4]) -> Vec<u8> {
        let mut f = Vec::with_capacity(14 + 28);
        f.extend_from_slice(&[0xFF; 6]); // dst: broadcast
        f.extend_from_slice(&sender_mac);
        f.extend_from_slice(&ETHERTYPE_ARP.to_be_bytes());
        // ARP body
        f.extend_from_slice(&0x0001u16.to_be_bytes()); // htype: ethernet
        f.extend_from_slice(&0x0800u16.to_be_bytes()); // ptype: ipv4
        f.push(6); // hlen
        f.push(4); // plen
        f.extend_from_slice(&0x0001u16.to_be_bytes()); // op: request
        f.extend_from_slice(&sender_mac);
        f.extend_from_slice(&sender_ip);
        f.extend_from_slice(&[0u8; 6]); // target MAC: unknown
        f.extend_from_slice(&target_ip);
        f
    }

    #[test]
    fn bridge_adapter_tap_mode() {
        let net = BridgePacketNet::new(Bridge::default());
        assert_eq!(net.mode(), PacketMode::Tap);
        assert_eq!(net.mtu(), 1500);
    }

    #[test]
    fn bridge_off_drops_silently() {
        let mut net = BridgePacketNet::new(Bridge {
            mode: BridgeMode::Off,
            ..Bridge::default()
        });
        let arp = arp_request(guest_mac(), guest_ip(), DEFAULT_BRIDGE_IP);
        assert!(net.transmit(&arp).is_ok());
        assert!(!net.has_pending());
        assert_eq!(net.receive(&mut [0; 1500]), Err(PacketNetError::WouldBlock));
    }

    #[test]
    fn bridge_loopback_echoes() {
        let mut net = BridgePacketNet::new(Bridge {
            mode: BridgeMode::Loopback,
            ..Bridge::default()
        });
        let frame = b"test-frame-data-here";
        // Wrap in minimal ethernet so it survives loopback
        let mut eth_frame = Vec::with_capacity(14 + frame.len());
        eth_frame.extend_from_slice(&DEFAULT_BRIDGE_MAC);
        eth_frame.extend_from_slice(&guest_mac());
        eth_frame.extend_from_slice(&[0x08, 0x00]); // IPv4
        eth_frame.extend_from_slice(frame);

        net.transmit(&eth_frame).unwrap();
        assert!(net.has_pending());

        let mut buf = [0u8; 1500];
        let n = net.receive(&mut buf).unwrap();
        assert_eq!(&buf[..n], &eth_frame[..]);
        assert!(!net.has_pending());
    }

    #[test]
    fn bridge_responder_arp_reply() {
        let mut net = BridgePacketNet::new(Bridge {
            mac: DEFAULT_BRIDGE_MAC,
            ip: DEFAULT_BRIDGE_IP,
            mode: BridgeMode::Responder,
        });
        let arp = arp_request(guest_mac(), guest_ip(), DEFAULT_BRIDGE_IP);
        net.transmit(&arp).unwrap();
        assert!(net.has_pending());

        let mut buf = [0u8; 1500];
        let n = net.receive(&mut buf).unwrap();
        let reply = &buf[..n];
        // Reply should be an ARP reply (op=2) from the bridge
        assert_eq!(&reply[0..6], &guest_mac()); // dst = requester
        assert_eq!(&reply[6..12], &DEFAULT_BRIDGE_MAC); // src = bridge
        assert_eq!(&reply[12..14], &ETHERTYPE_ARP.to_be_bytes());
        assert_eq!(&reply[20..22], &0x0002u16.to_be_bytes()); // ARP reply
    }

    #[test]
    fn multiple_frames_queued() {
        let mut net = BridgePacketNet::new(Bridge {
            mac: DEFAULT_BRIDGE_MAC,
            ip: DEFAULT_BRIDGE_IP,
            mode: BridgeMode::Responder,
        });

        // Send two ARP requests
        let arp1 = arp_request(guest_mac(), guest_ip(), DEFAULT_BRIDGE_IP);
        let arp2 = arp_request(guest_mac(), [10, 0, 0, 3], DEFAULT_BRIDGE_IP);
        net.transmit(&arp1).unwrap();
        net.transmit(&arp2).unwrap();

        // Both should produce replies
        let mut buf = [0u8; 1500];
        let n1 = net.receive(&mut buf).unwrap();
        assert!(n1 > 0);
        let n2 = net.receive(&mut buf).unwrap();
        assert!(n2 > 0);
        assert!(!net.has_pending());
    }

    #[test]
    fn gateway_constructor() {
        let net = BridgePacketNet::gateway();
        assert_eq!(net.bridge.mode, BridgeMode::Gateway);
        assert_eq!(net.bridge.ip, DEFAULT_BRIDGE_IP);
        assert_eq!(net.mode(), PacketMode::Tap);
    }
}
