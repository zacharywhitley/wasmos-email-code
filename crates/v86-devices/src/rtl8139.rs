//! Realtek RTL8139 (10/100 Mbit Ethernet) — PCI device descriptor only.
//!
//! Phase 1: just enough config space for Linux's PCI subsystem to
//! enumerate the device and load the matching driver (`8139cp` or
//! `8139too`).  No actual TX/RX rings, no MMIO, no interrupts —
//! the driver will start initialising and either fail gracefully or
//! log diagnostics that tell us what to model next.
//!
//! Phase 2 (future) will add the I/O port range so the driver gets
//! past BAR access, then progressively grow TX/RX FIFO state and
//! finally bridge frames to the host via wasi:sockets.

use crate::pci::{bar, PciDevice};

/// Build the rtl8139 PCI device descriptor.
///
/// Vendor:device 0x10EC:0x8139 are the real Realtek IDs Linux's
/// driver matches against.  Class 0x020000 = Network controller /
/// Ethernet (programming interface 0).  BAR0 is a 256-byte I/O
/// region (the standard rtl8139 register file), BAR1 is the same
/// space mapped as MMIO.  Both report size 256.
pub fn pci_device(bus: u8, device: u8, function: u8) -> PciDevice {
    let mut d = PciDevice::new(bus, device, function);

    d.set_u16(0x00, 0x10EC); // vendor ID: Realtek
    d.set_u16(0x02, 0x8139); // device ID: RTL8139
    d.set_u16(0x04, 0x0007); // command: I/O + Memory + Bus Master
    d.set_u16(0x06, 0x0000); // status

    d.set_u8(0x08, 0x10); // revision (RTL8139C+)
    d.set_u8(0x09, 0x00); // programming interface
    d.set_u8(0x0A, 0x00); // subclass: Ethernet
    d.set_u8(0x0B, 0x02); // base class: Network controller
    d.set_u8(0x0E, 0x00); // header type: regular

    d.set_u16(0x2C, 0x10EC); // subsystem vendor ID
    d.set_u16(0x2E, 0x8139); // subsystem device ID

    d.set_u8(0x3C, 0x0B); // interrupt line: IRQ 11
    d.set_u8(0x3D, 0x01); // interrupt pin: INTA#

    // BAR0: 256-byte I/O region (rtl8139 register file)
    d.set_bar(0, 256, bar::IO);
    // BAR1: same registers, but accessed via MMIO (Linux prefers BAR1)
    d.set_bar(1, 256, bar::MEM32);

    d
}
