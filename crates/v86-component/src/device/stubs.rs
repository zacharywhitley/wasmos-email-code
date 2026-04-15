//! Stub device contracts for core v86 devices.
//!
//! Each struct is a zero-overhead handle that declares its static
//! resource footprint (I/O port ranges and IRQ lines) to the
//! [`super::registry::ContractRegistry`] without modifying any
//! device state.  The underlying devices are initialised by
//! `v86_devices::init` before the registry runs; these contracts
//! provide lifecycle tracking and diagnostics only.
//!
//! Devices that live entirely inside the `v86-core` interpreter
//! substrate (CPU, RAM, PIC) are not represented here — they have
//! no addressable I/O footprint that the contract layer can
//! usefully track in v1.
//!
//! ## Covered devices
//!
//! | Struct            | Class                | I/O window          | IRQ |
//! |-------------------|----------------------|---------------------|-----|
//! | [`PitDevice`]     | Timer                | 0x0040–0x0043 (4 B) | 0   |
//! | [`UartDevice`]    | Console              | 0x3F8–0x3FF  (8 B)  | 4   |
//! | [`IdeDevice`]     | BlockDevice          | 0x1F0–0x1F7 + 0x3F6 | 14  |
//! | [`PciRootDevice`] | PciRoot              | 0xCF8–0xCFF  (8 B)  | —   |
//! | [`RtcDevice`]     | Rtc                  | 0x070–0x071  (2 B)  | 8   |

use super::contract::DeviceContract;
use super::types::{IrqLine, MmioRange, ResourceDeclaration};
use crate::profile::types::DeviceClass;

// ----------------------------------------------------------------
// PitDevice — 8253 Programmable Interval Timer
// ----------------------------------------------------------------

/// Contract adapter for the 8253 PIT.
///
/// Ports 0x0040–0x0043: counters 0–2 and the control word
/// register.  IRQ 0 (edge-triggered) is raised by counter 0.
pub struct PitDevice;

impl DeviceContract for PitDevice {
    fn device_id(&self) -> &str {
        "pit"
    }
    fn device_class(&self) -> DeviceClass {
        DeviceClass::Timer
    }
    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new()
            .with_mmio(MmioRange {
                base: 0x0040,
                size: 4,
                label: "PIT counter/control ports (0x40–0x43)",
            })
            .with_irq(IrqLine {
                irq: 0,
                level_triggered: false,
                label: "PIT IRQ0 (timer tick)",
            })
    }
}

// ----------------------------------------------------------------
// UartDevice — 16550-compatible UART at COM1
// ----------------------------------------------------------------

/// Contract adapter for the COM1 UART (0x3F8–0x3FF).
///
/// Handles TX (bytes streamed to stderr) and polled/interrupt-
/// driven RX via `uart::push_rx`.  IRQ 4 (edge-triggered).
pub struct UartDevice;

impl DeviceContract for UartDevice {
    fn device_id(&self) -> &str {
        "uart-com1"
    }
    fn device_class(&self) -> DeviceClass {
        DeviceClass::Console
    }
    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new()
            .with_mmio(MmioRange {
                base: 0x3F8,
                size: 8,
                label: "UART COM1 register file (0x3F8–0x3FF)",
            })
            .with_irq(IrqLine {
                irq: 4,
                level_triggered: false,
                label: "UART COM1 IRQ4",
            })
    }
}

// ----------------------------------------------------------------
// IdeDevice — ATA PIO primary channel
// ----------------------------------------------------------------

/// Contract adapter for the primary IDE channel (ATA PIO).
///
/// Two I/O windows: the 8-byte task-file at 0x1F0–0x1F7 and the
/// single-byte device-control / alt-status register at 0x3F6.
/// IRQ 14 (edge-triggered) signals command completion.
pub struct IdeDevice;

impl DeviceContract for IdeDevice {
    fn device_id(&self) -> &str {
        "ide0"
    }
    fn device_class(&self) -> DeviceClass {
        DeviceClass::BlockDevice
    }
    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new()
            .with_mmio(MmioRange {
                base: 0x1F0,
                size: 8,
                label: "IDE primary task-file (0x1F0–0x1F7)",
            })
            .with_mmio(MmioRange {
                base: 0x3F6,
                size: 1,
                label: "IDE primary device-control / alt-status (0x3F6)",
            })
            .with_irq(IrqLine {
                irq: 14,
                level_triggered: false,
                label: "IDE primary IRQ14",
            })
    }
}

// ----------------------------------------------------------------
// PciRootDevice — PCI host bridge / config-space stub
// ----------------------------------------------------------------

/// Contract adapter for the PCI host bridge.
///
/// CONFIG_ADDRESS at 0xCF8 (4 bytes) and CONFIG_DATA at 0xCFC
/// (4 bytes) form the 8-byte PCI configuration mechanism #1
/// window.  No IRQ — the host bridge itself does not raise
/// interrupts; PCI devices do so via their own IRQ lines.
pub struct PciRootDevice;

impl DeviceContract for PciRootDevice {
    fn device_id(&self) -> &str {
        "pci-root"
    }
    fn device_class(&self) -> DeviceClass {
        DeviceClass::PciRoot
    }
    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new().with_mmio(MmioRange {
            base: 0xCF8,
            size: 8,
            label: "PCI config mechanism #1 (CONFIG_ADDRESS + CONFIG_DATA)",
        })
    }
}

// ----------------------------------------------------------------
// RtcDevice — MC146818 CMOS / RTC
// ----------------------------------------------------------------

/// Contract adapter for the MC146818 RTC / CMOS chip.
///
/// Index port 0x70 (write the register index, also the NMI
/// mask bit) and data port 0x71 (read/write the register).
/// IRQ 8 (edge-triggered) drives the periodic / alarm
/// interrupt when enabled in RTC register B.
pub struct RtcDevice;

impl DeviceContract for RtcDevice {
    fn device_id(&self) -> &str {
        "rtc"
    }
    fn device_class(&self) -> DeviceClass {
        DeviceClass::Rtc
    }
    fn resources(&self) -> ResourceDeclaration {
        ResourceDeclaration::new()
            .with_mmio(MmioRange {
                base: 0x70,
                size: 2,
                label: "RTC index/data ports (0x70–0x71)",
            })
            .with_irq(IrqLine {
                irq: 8,
                level_triggered: false,
                label: "RTC IRQ8 (periodic / alarm)",
            })
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::registry::ContractRegistry;
    use crate::profile::types::DeviceClass;

    fn all_stubs() -> Vec<Box<dyn DeviceContract>> {
        vec![
            Box::new(PitDevice),
            Box::new(UartDevice),
            Box::new(IdeDevice),
            Box::new(PciRootDevice),
            Box::new(RtcDevice),
        ]
    }

    #[test]
    fn all_stubs_register_attach_ready() {
        let mut reg = ContractRegistry::new();
        for dev in all_stubs() {
            let id = dev.device_id().to_string();
            reg.register(dev).unwrap_or_else(|e| panic!("register {id}: {e}"));
            reg.attach(&id).unwrap_or_else(|e| panic!("attach {id}: {e}"));
            reg.ready(&id).unwrap_or_else(|e| panic!("ready {id}: {e}"));
        }
        let diags = reg.diagnostics();
        assert_eq!(diags.len(), 5);
        for d in &diags {
            assert_eq!(
                d.state,
                crate::device::types::LifecycleState::Ready,
                "{} not Ready",
                d.device_id
            );
        }
    }

    #[test]
    fn device_classes_correct() {
        assert_eq!(PitDevice.device_class(), DeviceClass::Timer);
        assert_eq!(UartDevice.device_class(), DeviceClass::Console);
        assert_eq!(IdeDevice.device_class(), DeviceClass::BlockDevice);
        assert_eq!(PciRootDevice.device_class(), DeviceClass::PciRoot);
        assert_eq!(RtcDevice.device_class(), DeviceClass::Rtc);
    }

    #[test]
    fn pit_declares_irq0_and_ports() {
        let r = PitDevice.resources();
        assert_eq!(r.mmio[0].base, 0x0040);
        assert_eq!(r.irq[0].irq, 0);
    }

    #[test]
    fn uart_declares_irq4_and_com1_ports() {
        let r = UartDevice.resources();
        assert_eq!(r.mmio[0].base, 0x3F8);
        assert_eq!(r.irq[0].irq, 4);
    }

    #[test]
    fn ide_declares_two_mmio_windows_and_irq14() {
        let r = IdeDevice.resources();
        assert_eq!(r.mmio.len(), 2);
        assert_eq!(r.mmio[0].base, 0x1F0);
        assert_eq!(r.mmio[1].base, 0x3F6);
        assert_eq!(r.irq[0].irq, 14);
    }

    #[test]
    fn pci_root_declares_config_space_no_irq() {
        let r = PciRootDevice.resources();
        assert_eq!(r.mmio[0].base, 0xCF8);
        assert!(r.irq.is_empty());
    }

    #[test]
    fn rtc_declares_irq8_and_cmos_ports() {
        let r = RtcDevice.resources();
        assert_eq!(r.mmio[0].base, 0x70);
        assert_eq!(r.irq[0].irq, 8);
    }
}
