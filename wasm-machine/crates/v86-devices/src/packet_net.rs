//! packet-net: abstract network authority interface.
//!
//! Network is an attachment, not a device. This trait defines the
//! boundary between NIC emulation (NE2K, virtio-net) and network
//! authority (bridge, TUN, TAP, WASI sockets).
//!
//! Modes:
//!   TUN — L3 IP packets (VPNs, overlay networks, per-machine routing)
//!   TAP — L2 Ethernet frames (bridging, DHCP, ARP, LAN behavior)
//!
//! Doctrine: Do not make the guest think it owns a NIC unless you
//! need guest-kernel compatibility. Network is authority, not hardware.

use std::collections::VecDeque;

// ================================================================
// Core types
// ================================================================

/// Packet transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PacketMode {
    /// L3: raw IP packets.
    Tun,
    /// L2: Ethernet frames.
    Tap,
}

/// Network operation errors.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PacketNetError {
    /// Destination unreachable.
    Unreachable,
    /// Operation denied by policy.
    PermissionDenied,
    /// Transmit buffer full.
    BufferFull,
    /// No data available (non-blocking).
    WouldBlock,
    /// Interface not connected.
    NotConnected,
}

impl std::fmt::Display for PacketNetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable => write!(f, "unreachable"),
            Self::PermissionDenied => write!(f, "permission denied"),
            Self::BufferFull => write!(f, "buffer full"),
            Self::WouldBlock => write!(f, "would block"),
            Self::NotConnected => write!(f, "not connected"),
        }
    }
}

// ================================================================
// PacketNet trait
// ================================================================

/// Abstract packet network interface.
///
/// Implementors:
///   - BridgePacketNet (existing smoltcp bridge, TAP mode)
///   - TunPacketNet (L3 IP forwarding)
///   - NullPacketNet (air-gapped, drops everything)
pub trait PacketNet: Send {
    /// Transmit a packet (IP for TUN, Ethernet frame for TAP).
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError>;

    /// Receive a packet. Returns number of bytes written to buf.
    /// Returns WouldBlock if no packet is available.
    fn receive(&mut self, buf: &mut [u8]) -> Result<usize, PacketNetError>;

    /// Check if there are pending packets to receive.
    fn has_pending(&self) -> bool;

    /// Maximum transmission unit (bytes).
    fn mtu(&self) -> u32;

    /// Transport mode (TUN or TAP).
    fn mode(&self) -> PacketMode;

    /// Process pending I/O (called from main loop tick).
    /// Returns number of packets ready to receive.
    fn poll(&mut self) -> usize { 0 }
}

// ================================================================
// NullPacketNet — air-gapped (drops everything)
// ================================================================

/// Air-gapped network: all packets dropped.
pub struct NullPacketNet;

impl PacketNet for NullPacketNet {
    fn transmit(&mut self, _data: &[u8]) -> Result<(), PacketNetError> {
        Ok(()) // silently drop
    }
    fn receive(&mut self, _buf: &mut [u8]) -> Result<usize, PacketNetError> {
        Err(PacketNetError::WouldBlock)
    }
    fn has_pending(&self) -> bool { false }
    fn mtu(&self) -> u32 { 1500 }
    fn mode(&self) -> PacketMode { PacketMode::Tap }
}

// ================================================================
// LoopbackPacketNet — echo (testing)
// ================================================================

/// Loopback: every transmitted packet is available to receive.
pub struct LoopbackPacketNet {
    queue: VecDeque<Vec<u8>>,
    mode: PacketMode,
}

impl LoopbackPacketNet {
    pub fn new(mode: PacketMode) -> Self {
        Self { queue: VecDeque::new(), mode }
    }
}

impl PacketNet for LoopbackPacketNet {
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError> {
        self.queue.push_back(data.to_vec());
        Ok(())
    }
    fn receive(&mut self, buf: &mut [u8]) -> Result<usize, PacketNetError> {
        match self.queue.pop_front() {
            Some(pkt) => {
                let n = pkt.len().min(buf.len());
                buf[..n].copy_from_slice(&pkt[..n]);
                Ok(n)
            }
            None => Err(PacketNetError::WouldBlock),
        }
    }
    fn has_pending(&self) -> bool { !self.queue.is_empty() }
    fn mtu(&self) -> u32 { 1500 }
    fn mode(&self) -> PacketMode { self.mode }
}

// ================================================================
// PolicyPacketNet — policy-enforcing wrapper
// ================================================================

/// Policy check function: given a packet and its mode, returns Ok
/// or PermissionDenied.
pub type PolicyCheck = Box<dyn Fn(&[u8], PacketMode) -> Result<(), PacketNetError> + Send>;

/// Policy-enforcing wrapper around any PacketNet.
///
/// Checks each transmitted packet against a policy function before
/// forwarding to the inner backend. Received packets pass through
/// unchanged (they've already been admitted by the host).
pub struct PolicyPacketNet {
    inner: Box<dyn PacketNet>,
    check: PolicyCheck,
}

impl PolicyPacketNet {
    /// Wrap a PacketNet with a policy check function.
    pub fn new(inner: Box<dyn PacketNet>, check: PolicyCheck) -> Self {
        Self { inner, check }
    }

    /// Create a policy that allows everything (passthrough).
    pub fn allow_all(inner: Box<dyn PacketNet>) -> Self {
        Self::new(inner, Box::new(|_, _| Ok(())))
    }

    /// Create a policy that denies everything.
    pub fn deny_all(inner: Box<dyn PacketNet>) -> Self {
        Self::new(inner, Box::new(|_, _| Err(PacketNetError::PermissionDenied)))
    }
}

impl PacketNet for PolicyPacketNet {
    fn transmit(&mut self, data: &[u8]) -> Result<(), PacketNetError> {
        (self.check)(data, self.inner.mode())?;
        self.inner.transmit(data)
    }

    fn receive(&mut self, buf: &mut [u8]) -> Result<usize, PacketNetError> {
        self.inner.receive(buf)
    }

    fn has_pending(&self) -> bool {
        self.inner.has_pending()
    }

    fn mtu(&self) -> u32 {
        self.inner.mtu()
    }

    fn mode(&self) -> PacketMode {
        self.inner.mode()
    }

    fn poll(&mut self) -> usize {
        self.inner.poll()
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_drops_silently() {
        let mut net = NullPacketNet;
        assert!(net.transmit(b"hello").is_ok());
        assert!(!net.has_pending());
        assert_eq!(net.receive(&mut [0; 1500]), Err(PacketNetError::WouldBlock));
    }

    #[test]
    fn loopback_echoes() {
        let mut net = LoopbackPacketNet::new(PacketMode::Tap);
        net.transmit(b"frame1").unwrap();
        net.transmit(b"frame2").unwrap();
        assert!(net.has_pending());

        let mut buf = [0u8; 1500];
        let n = net.receive(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"frame1");
        let n = net.receive(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"frame2");
        assert!(!net.has_pending());
    }

    #[test]
    fn packet_mode_serializable() {
        let json = serde_json::to_string(&PacketMode::Tun).unwrap();
        assert_eq!(json, "\"tun\"");
        let parsed: PacketMode = serde_json::from_str("\"tap\"").unwrap();
        assert_eq!(parsed, PacketMode::Tap);
    }

    #[test]
    fn error_serializable() {
        let json = serde_json::to_string(&PacketNetError::PermissionDenied).unwrap();
        assert_eq!(json, "\"permission-denied\"");
    }

    #[test]
    fn loopback_tun_mode() {
        let net = LoopbackPacketNet::new(PacketMode::Tun);
        assert_eq!(net.mode(), PacketMode::Tun);
        assert_eq!(net.mtu(), 1500);
    }

    #[test]
    fn policy_allow_all_passes() {
        let inner = Box::new(LoopbackPacketNet::new(PacketMode::Tap));
        let mut net = PolicyPacketNet::allow_all(inner);
        assert!(net.transmit(b"hello").is_ok());
        assert!(net.has_pending());
        let mut buf = [0u8; 100];
        let n = net.receive(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello");
    }

    #[test]
    fn policy_deny_all_blocks() {
        let inner = Box::new(LoopbackPacketNet::new(PacketMode::Tap));
        let mut net = PolicyPacketNet::deny_all(inner);
        assert_eq!(net.transmit(b"hello"), Err(PacketNetError::PermissionDenied));
        assert!(!net.has_pending());
    }

    #[test]
    fn policy_custom_check() {
        let inner = Box::new(LoopbackPacketNet::new(PacketMode::Tun));
        // Only allow packets starting with 0x45 (IPv4)
        let check: PolicyCheck = Box::new(|data, _mode| {
            if !data.is_empty() && data[0] == 0x45 {
                Ok(())
            } else {
                Err(PacketNetError::PermissionDenied)
            }
        });
        let mut net = PolicyPacketNet::new(inner, check);

        // IPv4 packet passes
        assert!(net.transmit(&[0x45, 0, 0, 20]).is_ok());
        // Non-IPv4 blocked
        assert_eq!(net.transmit(&[0x60, 0, 0, 0]), Err(PacketNetError::PermissionDenied));
    }

    #[test]
    fn policy_preserves_mode_and_mtu() {
        let inner = Box::new(LoopbackPacketNet::new(PacketMode::Tun));
        let net = PolicyPacketNet::allow_all(inner);
        assert_eq!(net.mode(), PacketMode::Tun);
        assert_eq!(net.mtu(), 1500);
    }
}
