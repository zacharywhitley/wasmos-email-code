//! Network device contract — control plane and data plane.
//!
//! The [`NetworkControl`] trait covers the control-plane surface:
//! MAC address, link state, statistics, and link-state control.
//!
//! The [`NetworkDataPlane`] trait is the split data-plane interface
//! agreed in §19 Q1/Q3: raw Ethernet frames, no structure above
//! layer 2 at the contract boundary.  The two traits are orthogonal
//! and independent of [`super::contract::DeviceContract`]; a
//! concrete NE2000 implementation satisfies all three.
//!
//! ## Naming convention
//!
//! Directions are from the **host stack's perspective**:
//!
//! * `send_frame(frame)` — host sends a frame toward the guest
//!   (the frame will be injected into the guest NIC's RX ring).
//! * `recv_frame()` — host receives a frame from the guest
//!   (dequeues a frame the guest NIC transmitted).
//!
//! This matches the agreed phrasing from the Q3 lock-in.
//!
//! ## v1 constraints
//!
//! * No scatter-gather.  One contiguous `&[u8]` per send; one
//!   owned `Vec<u8>` per recv.
//! * No flow control or back-pressure beyond `NetworkError::RxBufferFull`.
//! * No VLAN tags or jumbo frames — max frame size is
//!   [`MAX_FRAME_BYTES`] (standard Ethernet MTU + header).

/// Maximum size of a standard Ethernet frame without VLAN tag or
/// 802.3 preamble/FCS: 14-byte header + 1500-byte payload.
pub const MAX_FRAME_BYTES: usize = 1514;

/// Minimum size of a valid Ethernet frame (14-byte header + 46-byte
/// minimum payload, no FCS in our model).
pub const MIN_FRAME_BYTES: usize = 60;

// ----------------------------------------------------------------
// LinkState
// ----------------------------------------------------------------

/// Whether the network link is logically up or down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Link is up — frames may be sent and received.
    Up,
    /// Link is down — `send_frame` will return
    /// [`NetworkError::LinkDown`].
    Down,
}

impl LinkState {
    pub const fn as_str(self) -> &'static str {
        match self {
            LinkState::Up => "up",
            LinkState::Down => "down",
        }
    }
}

impl std::fmt::Display for LinkState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// NetworkStatistics
// ----------------------------------------------------------------

/// Cumulative frame and byte counters for one network device.
///
/// All counters are saturating — they never wrap on overflow.
/// Reset only when the device is detached and re-attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetworkStatistics {
    /// Frames received from the guest (guest-transmitted frames).
    pub rx_frames: u64,
    /// Bytes received from the guest.
    pub rx_bytes: u64,
    /// Frames sent toward the guest (injected into guest RX ring).
    pub tx_frames: u64,
    /// Bytes sent toward the guest.
    pub tx_bytes: u64,
    /// Frames dropped at the receive side (buffer full, link down,
    /// etc.).
    pub rx_errors: u64,
    /// Frames dropped at the send side (buffer full, oversized).
    pub tx_errors: u64,
}

impl NetworkStatistics {
    pub fn new() -> Self {
        Self::default()
    }
}

// ----------------------------------------------------------------
// NetworkError
// ----------------------------------------------------------------

/// Errors returned by [`NetworkDataPlane`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    /// The link is down; no frames may be transferred.
    LinkDown,
    /// The frame exceeds [`MAX_FRAME_BYTES`].
    FrameTooLarge { size: usize },
    /// The guest NIC's receive ring is full; the frame was dropped.
    RxBufferFull,
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetworkError::LinkDown => write!(f, "network link is down"),
            NetworkError::FrameTooLarge { size } => write!(
                f,
                "frame size {} exceeds maximum {} bytes",
                size, MAX_FRAME_BYTES
            ),
            NetworkError::RxBufferFull => {
                write!(f, "guest NIC receive ring is full")
            }
        }
    }
}

impl std::error::Error for NetworkError {}

// ----------------------------------------------------------------
// NetworkControl — control-plane interface
// ----------------------------------------------------------------

/// Control-plane surface for a network device.
///
/// Implemented by the device alongside
/// [`super::contract::DeviceContract`].  Does not extend it —
/// callers hold a separate reference to the control-plane
/// interface when they need network-specific operations.
pub trait NetworkControl: Send + Sync {
    /// The 6-byte hardware MAC address of the guest NIC.
    fn mac_address(&self) -> [u8; 6];

    /// Current link state.
    fn link_state(&self) -> LinkState;

    /// Set the link state.  Used for simulation (hot-unplug test,
    /// link-flap testing) and for the bridge to signal link up/down
    /// events.
    fn set_link_state(&mut self, state: LinkState);

    /// Cumulative statistics since last attach.
    fn statistics(&self) -> NetworkStatistics;
}

// ----------------------------------------------------------------
// NetworkDataPlane — data-plane interface
// ----------------------------------------------------------------

/// Raw Ethernet frame transfer — the data-plane half of the
/// network device contract.
///
/// Implemented alongside [`NetworkControl`] and
/// [`super::contract::DeviceContract`] by the concrete device.
/// The host network stack holds a `Box<dyn NetworkDataPlane>` and
/// uses it as the hot path; the [`super::registry::ContractRegistry`]
/// holds `Box<dyn DeviceContract>` for lifecycle management.
pub trait NetworkDataPlane: Send + Sync {
    /// Inject a raw Ethernet frame into the guest NIC's receive
    /// ring.
    ///
    /// Called by the host network stack when it has a frame
    /// destined for the guest (e.g. an ARP reply, an IP packet
    /// from the internet).  The implementation calls the device's
    /// internal push-RX path (e.g. `ne2k_pci::push_rx`).
    ///
    /// Returns:
    /// * `Ok(())` — frame queued successfully.
    /// * `Err(NetworkError::LinkDown)` — link is down; frame dropped.
    /// * `Err(NetworkError::FrameTooLarge)` — frame exceeds
    ///   [`MAX_FRAME_BYTES`]; frame dropped.
    /// * `Err(NetworkError::RxBufferFull)` — ring is full; frame
    ///   dropped.  The host stack should retry or discard.
    fn send_frame(&mut self, frame: &[u8]) -> Result<(), NetworkError>;

    /// Dequeue a raw Ethernet frame the guest NIC transmitted.
    ///
    /// Returns `Some(frame)` if a guest-TX frame is pending, or
    /// `None` if the TX queue is empty.  The host network stack
    /// calls this after the guest NIC raises its TX-complete
    /// interrupt (or polls during its tick callback).
    ///
    /// In the current NE2000 model, TX frames are dispatched
    /// synchronously by the `CR.TXP` handler.  Implementations
    /// that buffer them will return frames here; implementations
    /// that dispatch synchronously (the existing bridge) may
    /// always return `None` and invoke the bridge callback
    /// directly in the interrupt handler.
    fn recv_frame(&mut self) -> Option<Vec<u8>>;
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::contract::DeviceContract;
    use crate::device::types::ResourceDeclaration;
    use crate::profile::types::DeviceClass;
    use std::collections::VecDeque;

    // ---- Stub implementation ----

    struct StubNic {
        mac: [u8; 6],
        link: LinkState,
        stats: NetworkStatistics,
        /// Simulated guest RX ring: frames sent toward the guest.
        rx_ring: VecDeque<Vec<u8>>,
        /// Simulated TX buffer: frames the guest transmitted.
        tx_buffer: VecDeque<Vec<u8>>,
        rx_ring_capacity: usize,
    }

    impl StubNic {
        fn new(mac: [u8; 6]) -> Self {
            Self {
                mac,
                link: LinkState::Up,
                stats: NetworkStatistics::new(),
                rx_ring: VecDeque::new(),
                tx_buffer: VecDeque::new(),
                rx_ring_capacity: 4,
            }
        }

        /// Simulate the guest transmitting a frame (push into tx_buffer).
        fn guest_transmit(&mut self, frame: Vec<u8>) {
            self.tx_buffer.push_back(frame);
        }
    }

    impl DeviceContract for StubNic {
        fn device_id(&self) -> &str {
            "ne2k-0"
        }
        fn device_class(&self) -> DeviceClass {
            DeviceClass::NetworkDevice
        }
        fn resources(&self) -> ResourceDeclaration {
            ResourceDeclaration::new()
        }
    }

    impl NetworkControl for StubNic {
        fn mac_address(&self) -> [u8; 6] {
            self.mac
        }
        fn link_state(&self) -> LinkState {
            self.link
        }
        fn set_link_state(&mut self, state: LinkState) {
            self.link = state;
        }
        fn statistics(&self) -> NetworkStatistics {
            self.stats
        }
    }

    impl NetworkDataPlane for StubNic {
        fn send_frame(&mut self, frame: &[u8]) -> Result<(), NetworkError> {
            if self.link == LinkState::Down {
                self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
                return Err(NetworkError::LinkDown);
            }
            if frame.len() > MAX_FRAME_BYTES {
                self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
                return Err(NetworkError::FrameTooLarge { size: frame.len() });
            }
            if self.rx_ring.len() >= self.rx_ring_capacity {
                self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
                return Err(NetworkError::RxBufferFull);
            }
            self.stats.tx_frames = self.stats.tx_frames.saturating_add(1);
            self.stats.tx_bytes =
                self.stats.tx_bytes.saturating_add(frame.len() as u64);
            self.rx_ring.push_back(frame.to_vec());
            Ok(())
        }

        fn recv_frame(&mut self) -> Option<Vec<u8>> {
            let frame = self.tx_buffer.pop_front()?;
            self.stats.rx_frames = self.stats.rx_frames.saturating_add(1);
            self.stats.rx_bytes =
                self.stats.rx_bytes.saturating_add(frame.len() as u64);
            Some(frame)
        }
    }

    // ---- Tests ----

    #[test]
    fn send_frame_enqueues_in_rx_ring() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        let frame = vec![0u8; 64];
        nic.send_frame(&frame).unwrap();
        assert_eq!(nic.rx_ring.len(), 1);
        assert_eq!(nic.stats.tx_frames, 1);
        assert_eq!(nic.stats.tx_bytes, 64);
    }

    #[test]
    fn recv_frame_dequeues_guest_tx() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        let frame = vec![0xAAu8; 100];
        nic.guest_transmit(frame.clone());
        let got = nic.recv_frame().unwrap();
        assert_eq!(got, frame);
        assert_eq!(nic.stats.rx_frames, 1);
        assert_eq!(nic.stats.rx_bytes, 100);
    }

    #[test]
    fn recv_frame_returns_none_when_empty() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        assert!(nic.recv_frame().is_none());
    }

    #[test]
    fn send_frame_rejects_when_link_down() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        nic.set_link_state(LinkState::Down);
        let err = nic.send_frame(&[0u8; 64]).unwrap_err();
        assert_eq!(err, NetworkError::LinkDown);
        assert_eq!(nic.stats.tx_errors, 1);
    }

    #[test]
    fn send_frame_rejects_oversized() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        let big = vec![0u8; MAX_FRAME_BYTES + 1];
        let err = nic.send_frame(&big).unwrap_err();
        assert!(matches!(err, NetworkError::FrameTooLarge { size } if size == MAX_FRAME_BYTES + 1));
        assert_eq!(nic.stats.tx_errors, 1);
    }

    #[test]
    fn send_frame_rejects_rx_buffer_full() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        let frame = vec![0u8; 64];
        // Fill the ring.
        for _ in 0..nic.rx_ring_capacity {
            nic.send_frame(&frame).unwrap();
        }
        let err = nic.send_frame(&frame).unwrap_err();
        assert_eq!(err, NetworkError::RxBufferFull);
    }

    #[test]
    fn link_state_toggle() {
        let mut nic = StubNic::new([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        assert_eq!(nic.link_state(), LinkState::Up);
        nic.set_link_state(LinkState::Down);
        assert_eq!(nic.link_state(), LinkState::Down);
        nic.set_link_state(LinkState::Up);
        assert_eq!(nic.link_state(), LinkState::Up);
    }

    #[test]
    fn mac_address_returned_correctly() {
        let mac = [0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF];
        let nic = StubNic::new(mac);
        assert_eq!(nic.mac_address(), mac);
    }

    #[test]
    fn network_error_display() {
        assert!(NetworkError::LinkDown.to_string().contains("down"));
        assert!(NetworkError::FrameTooLarge { size: 9000 }
            .to_string()
            .contains("9000"));
        assert!(NetworkError::RxBufferFull.to_string().contains("full"));
    }

    #[test]
    fn link_state_as_str() {
        assert_eq!(LinkState::Up.as_str(), "up");
        assert_eq!(LinkState::Down.as_str(), "down");
    }
}
