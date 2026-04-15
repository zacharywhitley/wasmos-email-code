//! The `DeviceContract` trait — the core abstraction of the Device
//! Plane Contract Layer.
//!
//! Each device implementation provides a `DeviceContract` that the
//! registry calls at lifecycle transitions.  The trait is
//! deliberately thin in v1: identity, class, resource declaration,
//! and three lifecycle hooks.  Capability negotiation and
//! data-plane interfaces (network raw frames, etc.) are layered on
//! top of this base in follow-on passes.
//!
//! ## Design notes
//!
//! * `attach` / `ready` / `detach` are fallible — they return
//!   `Result<(), String>` where the `String` is a human-readable
//!   fault message forwarded to [`super::types::ContractError::DeviceFault`].
//!
//! * `resources` is called once at attach time to snapshot the
//!   device's address-space footprint into the registry.  If a
//!   device's resources change at runtime (unusual), it should
//!   record the change via registry mutation — this trait doesn't
//!   support dynamic resource reporting.
//!
//! * The trait has no `dyn`-safety concern for v1: the registry
//!   stores `Box<dyn DeviceContract>`, which requires object safety.
//!   All methods take `&self` or `&mut self` with no associated
//!   types or generics.

use super::types::ResourceDeclaration;
use crate::profile::types::DeviceClass;

/// The contract each device implementation must satisfy to
/// participate in the Device Plane Contract Layer.
pub trait DeviceContract: Send + Sync {
    // ---- Identity ------------------------------------------------

    /// Stable device instance id, unique within the registry
    /// (e.g. `"ide0"`, `"ne2k-pci-0"`, `"uart-com1"`).
    fn device_id(&self) -> &str;

    /// The abstract [`DeviceClass`] this implementation satisfies.
    ///
    /// A device that covers multiple classes (e.g. an i440FX host
    /// bridge that declares both `PciRoot` and
    /// `InterruptController`) should register as two separate
    /// contracts, or return its *primary* class here and declare
    /// the secondary class in [`DeviceContract::aux_classes`].
    fn device_class(&self) -> DeviceClass;

    /// Additional classes this device satisfies beyond
    /// [`DeviceContract::device_class`].  Defaults to empty.
    fn aux_classes(&self) -> Vec<DeviceClass> {
        Vec::new()
    }

    /// Sources of host-side non-determinism this device introduces.
    ///
    /// Defaults to empty (fully deterministic).  Override for
    /// devices that read wall-clock time, use the host network,
    /// depend on variable storage, or consume host entropy.
    ///
    /// Queried by
    /// [`super::registry::ContractRegistry::determinism_violations`]
    /// to build the machine's non-determinism profile.
    fn non_determinism_sources(&self) -> Vec<super::types::NonDeterminismSource> {
        Vec::new()
    }

    // ---- Resource declaration ------------------------------------

    /// Declare the address-space resources this device owns.
    ///
    /// Called once by the registry when transitioning from
    /// `Declared` to `Attached`.  The snapshot is stored in the
    /// registry for diagnostics and future resource-allocation
    /// passes.
    fn resources(&self) -> ResourceDeclaration;

    // ---- Lifecycle hooks -----------------------------------------

    /// Called when the registry moves the device from `Declared`
    /// to `Attached`.  The device should acquire substrate handles
    /// (I/O port registrations, interrupt handler slots) here.
    ///
    /// Return `Err(message)` to abort the transition; the registry
    /// records the message as a [`super::types::ContractError::DeviceFault`]
    /// and leaves the device in `Declared`.
    fn on_attach(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Called when the registry moves the device from `Attached`
    /// to `Ready`.  The device should complete its initialisation
    /// sequence here (e.g. reset the hardware, run self-test).
    ///
    /// Return `Err(message)` to abort; device is left in
    /// `Attached`.
    fn on_ready(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Called when the registry moves the device to `Detached`
    /// from any active state.  The device should release substrate
    /// handles and quiesce I/O.
    ///
    /// This hook is *best-effort*: errors are recorded in the
    /// registry but the state transition to `Detached` proceeds
    /// regardless, as detach is unconditional (e.g. machine
    /// teardown).
    fn on_detach(&mut self) -> Result<(), String> {
        Ok(())
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::types::{DmaDirection, DmaHint, IrqLine, MmioRange};
    use crate::profile::types::DeviceClass;

    struct MockNic {
        id: String,
        attach_called: bool,
        ready_called: bool,
        detach_called: bool,
    }

    impl MockNic {
        fn new(id: &str) -> Self {
            Self {
                id: id.to_string(),
                attach_called: false,
                ready_called: false,
                detach_called: false,
            }
        }
    }

    impl DeviceContract for MockNic {
        fn device_id(&self) -> &str {
            &self.id
        }

        fn device_class(&self) -> DeviceClass {
            DeviceClass::NetworkDevice
        }

        fn resources(&self) -> ResourceDeclaration {
            ResourceDeclaration::new()
                .with_mmio(MmioRange { base: 0xC000, size: 0x20, label: "NE2000 I/O" })
                .with_irq(IrqLine { irq: 9, level_triggered: false, label: "NE2000 IRQ9" })
                .with_dma(DmaHint {
                    guest_pa: 0x4000,
                    size: 0x4000,
                    direction: DmaDirection::Bidirectional,
                    label: "NE2000 page ring",
                })
        }

        fn on_attach(&mut self) -> Result<(), String> {
            self.attach_called = true;
            Ok(())
        }

        fn on_ready(&mut self) -> Result<(), String> {
            self.ready_called = true;
            Ok(())
        }

        fn on_detach(&mut self) -> Result<(), String> {
            self.detach_called = true;
            Ok(())
        }
    }

    #[test]
    fn mock_nic_identity() {
        let nic = MockNic::new("ne2k-0");
        assert_eq!(nic.device_id(), "ne2k-0");
        assert_eq!(nic.device_class(), DeviceClass::NetworkDevice);
        assert!(nic.aux_classes().is_empty());
    }

    #[test]
    fn mock_nic_resources() {
        let nic = MockNic::new("ne2k-0");
        let r = nic.resources();
        assert_eq!(r.mmio.len(), 1);
        assert_eq!(r.irq.len(), 1);
        assert_eq!(r.dma.len(), 1);
        assert_eq!(r.mmio[0].base, 0xC000);
        assert_eq!(r.irq[0].irq, 9);
    }

    #[test]
    fn lifecycle_hooks_called() {
        let mut nic = MockNic::new("ne2k-0");
        assert!(nic.on_attach().is_ok());
        assert!(nic.on_ready().is_ok());
        assert!(nic.on_detach().is_ok());
        assert!(nic.attach_called && nic.ready_called && nic.detach_called);
    }
}
