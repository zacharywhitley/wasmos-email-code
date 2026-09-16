//! NE2000 network device contract adapter.
//!
//! [`Ne2kNetworkDevice`] bridges the existing `v86_devices::ne2k_pci`
//! and `v86_devices::net_bridge` module-level statics into the
//! Device Plane Contract Layer.
//!
//! ## Architecture
//!
//! The NE2000 implementation uses global atomics and a global Mutex
//! for its register file and local chip memory — there is no struct
//! instance to hold a reference to.  This adapter is therefore a
//! zero-size handle: every method dispatches to the module-level
//! functions directly.
//!
//! ## Data-plane direction
//!
//! * `send_frame` (host → guest): calls `ne2k_pci::push_rx` to
//!   inject a frame into the guest NIC's RX ring.
//! * `recv_frame` (guest → host): returns `None`.  TX frames are
//!   currently dispatched synchronously in the `write8`/TXP
//!   interrupt handler by calling `net_bridge::on_tx`; they never
//!   enter a software queue that this adapter could drain.  The
//!   data-plane interface is complete enough for the host stack to
//!   inject RX frames; a future pass that buffers TX frames will
//!   return `Some(_)` here.
//!
//! ## Statistics
//!
//! The NE2000 module tracks no counters.  This adapter maintains
//! its own saturating counters for frames and bytes
//! attempted/delivered on the `send_frame` path.  `recv_frame`
//! always returns `None` so RX counters stay zero for now.
//!
//! ## Resource declaration
//!
//! * MMIO: the 32-byte I/O port window at `IO_BASE` (0xC100).
//! * IRQ: line 11 (INTA#, edge-triggered).
//! * DMA: none — the NE2000 chip has an internal 16 KiB local
//!   memory ring; in our model it is not a guest-PA DMA target.

use v86_devices::ne2k_pci;

use super::contract::DeviceContract;
use super::network::{
    LinkState, NetworkControl, NetworkDataPlane, NetworkError, NetworkStatistics,
    MAX_FRAME_BYTES,
};
use super::types::{IrqLine, MmioRange, ResourceDeclaration};
use crate::profile::types::DeviceClass;

/// IRQ line the NE2000 is hard-wired to.  Mirrors the private
/// `IRQ_LINE` constant in `ne2k_pci`.
const NE2K_IRQ: u8 = 11;

/// Contract adapter for the emulated NE2000 (RTL8029AS).
///
/// Construct one per machine instance and register it with
/// [`super::registry::ContractRegistry`].  Separately, pass a
/// `Box<dyn NetworkDataPlane>` to the host bridge so it can call
/// `send_frame` from outside the emulator loop.
pub struct Ne2kNetworkDevice {
    link: LinkState,
    stats: NetworkStatistics,
}

impl Ne2kNetworkDevice {
    /// Create a new adapter.  Link state starts as `Down`; it is
    /// raised to `Up` during `on_attach`.
    pub fn new() -> Self {
        Self {
            link: LinkState::Down,
            stats: NetworkStatistics::new(),
        }
    }

    /// Create an instance already in `LinkState::Up`, for use as a
    /// standalone [`NetworkDataPlane`] outside the contract registry.
    pub fn for_data_plane() -> Self {
        Self {
            link: LinkState::Up,
            stats: NetworkStatistics::new(),
        }
    }
}

impl Default for Ne2kNetworkDevice {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------------
// DeviceContract
// ----------------------------------------------------------------

impl DeviceContract for Ne2kNetworkDevice {
    fn device_id(&self) -> &str {
        "ne2k-pci-0"
    }

    fn device_class(&self) -> DeviceClass {
        DeviceClass::NetworkDevice
    }

    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new()
            .with_mmio(MmioRange {
                base: ne2k_pci::IO_BASE as u64,
                size: ne2k_pci::IO_SIZE as u64,
                label: "NE2000 I/O port window (BAR0)",
            })
            .with_irq(IrqLine {
                irq: NE2K_IRQ,
                level_triggered: false,
                label: "NE2000 IRQ11 (INTA#)",
            })
        // No DMA hints — NE2000 local memory is not guest-PA DMA.
    }

    fn non_determinism_sources(&self) -> Vec<super::types::NonDeterminismSource> {
        vec![super::types::NonDeterminismSource::HostNetwork]
    }

    fn on_attach(&mut self) -> Result<(), String> {
        self.link = LinkState::Up;
        Ok(())
    }

    fn on_detach(&mut self) -> Result<(), String> {
        self.link = LinkState::Down;
        Ok(())
    }
}

// ----------------------------------------------------------------
// NetworkControl
// ----------------------------------------------------------------

impl NetworkControl for Ne2kNetworkDevice {
    fn mac_address(&self) -> [u8; 6] {
        ne2k_pci::MAC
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

// ----------------------------------------------------------------
// NetworkDataPlane
// ----------------------------------------------------------------

impl NetworkDataPlane for Ne2kNetworkDevice {
    /// Inject a raw Ethernet frame into the guest NIC's receive ring.
    ///
    /// Delegates to `ne2k_pci::push_rx` after link and size guards.
    /// If the ring is uninitialized (driver hasn't written PSTART/PSTOP
    /// yet) `push_rx` will silently drop the frame; the adapter counts
    /// it as delivered because the drop is not an error condition —
    /// it is expected early in boot before the driver initialises the
    /// ring.  A genuine ring-full OVW is logged by `push_rx` itself.
    fn send_frame(&mut self, frame: &[u8]) -> Result<(), NetworkError> {
        if self.link == LinkState::Down {
            self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
            return Err(NetworkError::LinkDown);
        }
        if frame.len() > MAX_FRAME_BYTES {
            self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
            return Err(NetworkError::FrameTooLarge { size: frame.len() });
        }
        ne2k_pci::push_rx(frame);
        self.stats.tx_frames = self.stats.tx_frames.saturating_add(1);
        self.stats.tx_bytes =
            self.stats.tx_bytes.saturating_add(frame.len() as u64);
        Ok(())
    }

    /// TX frames are dispatched synchronously by the bridge in the
    /// `write8`/TXP interrupt handler; no software queue exists to
    /// drain here.  Returns `None` always in v1.
    fn recv_frame(&mut self) -> Option<Vec<u8>> {
        None
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::contract::DeviceContract;
    use crate::device::network::{NetworkControl, NetworkDataPlane, NetworkError};
    use crate::profile::types::DeviceClass;

    fn adapter() -> Ne2kNetworkDevice {
        let mut d = Ne2kNetworkDevice::new();
        // Simulate attach so link is Up.
        d.on_attach().unwrap();
        d
    }

    #[test]
    fn device_id_and_class() {
        let d = Ne2kNetworkDevice::new();
        assert_eq!(d.device_id(), "ne2k-pci-0");
        assert_eq!(d.device_class(), DeviceClass::NetworkDevice);
    }

    #[test]
    fn resources_declares_io_and_irq() {
        let d = Ne2kNetworkDevice::new();
        let r = d.resources();
        assert_eq!(r.mmio.len(), 1);
        assert_eq!(r.mmio[0].base, ne2k_pci::IO_BASE as u64);
        assert_eq!(r.mmio[0].size, ne2k_pci::IO_SIZE as u64);
        assert_eq!(r.irq.len(), 1);
        assert_eq!(r.irq[0].irq, NE2K_IRQ);
        assert!(r.dma.is_empty());
    }

    #[test]
    fn mac_matches_ne2k_constant() {
        let d = Ne2kNetworkDevice::new();
        assert_eq!(d.mac_address(), ne2k_pci::MAC);
    }

    #[test]
    fn link_starts_down_rises_on_attach() {
        let mut d = Ne2kNetworkDevice::new();
        assert_eq!(d.link_state(), LinkState::Down);
        d.on_attach().unwrap();
        assert_eq!(d.link_state(), LinkState::Up);
    }

    #[test]
    fn detach_lowers_link() {
        let mut d = adapter();
        d.on_detach().unwrap();
        assert_eq!(d.link_state(), LinkState::Down);
    }

    #[test]
    fn send_frame_rejects_link_down() {
        let mut d = Ne2kNetworkDevice::new(); // link is Down
        let err = d.send_frame(&[0u8; 64]).unwrap_err();
        assert_eq!(err, NetworkError::LinkDown);
        assert_eq!(d.statistics().tx_errors, 1);
    }

    #[test]
    fn send_frame_rejects_oversized() {
        let mut d = adapter();
        let big = vec![0u8; MAX_FRAME_BYTES + 1];
        let err = d.send_frame(&big).unwrap_err();
        assert!(matches!(err, NetworkError::FrameTooLarge { .. }));
        assert_eq!(d.statistics().tx_errors, 1);
    }

    #[test]
    fn send_frame_succeeds_when_link_up() {
        let mut d = adapter();
        // push_rx will silently drop (ring not initialized in tests)
        // but send_frame should return Ok.
        let result = d.send_frame(&[0u8; 64]);
        assert!(result.is_ok());
        assert_eq!(d.statistics().tx_frames, 1);
        assert_eq!(d.statistics().tx_bytes, 64);
    }

    #[test]
    fn recv_frame_always_none() {
        let mut d = adapter();
        assert!(d.recv_frame().is_none());
    }

    #[test]
    fn set_link_state_toggles() {
        let mut d = adapter();
        d.set_link_state(LinkState::Down);
        assert_eq!(d.link_state(), LinkState::Down);
        d.set_link_state(LinkState::Up);
        assert_eq!(d.link_state(), LinkState::Up);
    }
}
