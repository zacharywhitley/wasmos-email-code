//! Virtio device wiring — static instances, PCI registration,
//! and I/O dispatch for virtio-console and virtio-net.

use std::sync::Mutex;

use v86_core::cpu::pic;

use super::console::VirtioConsole;
use super::net::VirtioNet;

pub const VIRTIO_CONSOLE_IO_BASE: u16 = 0xC200;
pub const VIRTIO_CONSOLE_IO_SIZE: u16 = 64;
pub const VIRTIO_CONSOLE_IRQ: u8 = 9;

pub const VIRTIO_NET_IO_BASE: u16 = 0xC300;
pub const VIRTIO_NET_IO_SIZE: u16 = 64;
pub const VIRTIO_NET_IRQ: u8 = 10;

pub const VIRTIO_NET_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF];

static CONSOLE: Mutex<Option<VirtioConsole>> = Mutex::new(None);
static NET: Mutex<Option<VirtioNet>> = Mutex::new(None);

/// Initialize the virtio devices.  Call from v86-component before
/// the guest CPU starts.
pub fn init() {
    *CONSOLE.lock().unwrap() = Some(VirtioConsole::new(VIRTIO_CONSOLE_IRQ));
    *NET.lock().unwrap() = Some(VirtioNet::new(VIRTIO_NET_IRQ, VIRTIO_NET_MAC));
}

/// Register virtio PCI devices on the bus.
pub fn register_pci_devices() {
    use crate::pci::{self, bar, PciDevice};
    use super::types::*;

    // Virtio-console PCI device (bus 0, device 3, function 0)
    let mut console_dev = PciDevice::new(0, 3, 0);
    console_dev.set_u16(0x00, VIRTIO_PCI_VENDOR_ID);
    console_dev.set_u16(0x02, VIRTIO_PCI_DEVICE_ID_CONSOLE);
    console_dev.set_u16(0x04, 0x0007); // command: I/O + memory + bus master
    console_dev.set_u16(0x06, 0x0010); // status: capabilities
    console_dev.set_u8(0x08, 0x01); // revision
    console_dev.set_u8(0x09, 0x00); // prog IF
    console_dev.set_u8(0x0A, 0x00); // subclass: other
    console_dev.set_u8(0x0B, 0x07); // class: communication
    console_dev.set_u16(0x2C, VIRTIO_PCI_VENDOR_ID); // subsystem vendor
    console_dev.set_u16(0x2E, VIRTIO_DEVICE_CONSOLE as u16); // subsystem ID
    console_dev.set_u8(0x3C, VIRTIO_CONSOLE_IRQ); // interrupt line
    console_dev.set_u8(0x3D, 1); // interrupt pin (INTA)
    // BAR0: I/O region
    console_dev.set_u32(0x10, (VIRTIO_CONSOLE_IO_BASE as u32) | bar::IO);
    console_dev.set_bar(0, VIRTIO_CONSOLE_IO_SIZE as u32, bar::IO);
    pci::register_device(console_dev);

    // Virtio-net PCI device (bus 0, device 4, function 0)
    let mut net_dev = PciDevice::new(0, 4, 0);
    net_dev.set_u16(0x00, VIRTIO_PCI_VENDOR_ID);
    net_dev.set_u16(0x02, VIRTIO_PCI_DEVICE_ID_NET);
    net_dev.set_u16(0x04, 0x0007);
    net_dev.set_u16(0x06, 0x0010);
    net_dev.set_u8(0x08, 0x01);
    net_dev.set_u8(0x09, 0x00);
    net_dev.set_u8(0x0A, 0x00);
    net_dev.set_u8(0x0B, 0x02); // class: network
    net_dev.set_u16(0x2C, VIRTIO_PCI_VENDOR_ID);
    net_dev.set_u16(0x2E, VIRTIO_DEVICE_NET as u16);
    net_dev.set_u8(0x3C, VIRTIO_NET_IRQ);
    net_dev.set_u8(0x3D, 1);
    net_dev.set_u32(0x10, (VIRTIO_NET_IO_BASE as u32) | bar::IO);
    net_dev.set_bar(0, VIRTIO_NET_IO_SIZE as u32, bar::IO);
    pci::register_device(net_dev);
}

// ---- I/O dispatch ----

pub fn console_read8(offset: u16) -> u8 {
    let guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_ref() else { return 0xFF };
    match offset {
        0x00..=0x3F => c.read_config(offset, 1) as u8,
        _ => 0xFF,
    }
}

pub fn console_read16(offset: u16) -> u16 {
    let guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_ref() else { return 0xFFFF };
    c.read_config(offset, 2) as u16
}

pub fn console_read32(offset: u16) -> u32 {
    let guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_ref() else { return 0xFFFFFFFF };
    c.read_config(offset, 4)
}

pub fn console_write8(offset: u16, value: u8) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    c.write_config(offset, 1, value as u32);
}

pub fn console_write16(offset: u16, value: u16) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    c.write_config(offset, 2, value as u32);
}

pub fn console_write32(offset: u16, value: u32) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    c.write_config(offset, 4, value);
}

pub fn net_read8(offset: u16) -> u8 {
    let guard = NET.lock().unwrap();
    let Some(n) = guard.as_ref() else { return 0xFF };
    match offset {
        0x00..=0x3F => n.read_config(offset, 1) as u8,
        0x100..=0x107 => n.read_config(offset, 1) as u8,
        _ => 0xFF,
    }
}

pub fn net_read16(offset: u16) -> u16 {
    let guard = NET.lock().unwrap();
    let Some(n) = guard.as_ref() else { return 0xFFFF };
    n.read_config(offset, 2) as u16
}

pub fn net_read32(offset: u16) -> u32 {
    let guard = NET.lock().unwrap();
    let Some(n) = guard.as_ref() else { return 0xFFFFFFFF };
    n.read_config(offset, 4)
}

pub fn net_write8(offset: u16, value: u8) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    n.write_config(offset, 1, value as u32);
}

pub fn net_write16(offset: u16, value: u16) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    n.write_config(offset, 2, value as u32);
}

pub fn net_write32(offset: u16, value: u32) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    n.write_config(offset, 4, value);
}

// ---- Console RX (host → guest) ----

pub fn console_push_rx(data: &[u8]) {
    let mut guard = CONSOLE.lock().unwrap();
    if let Some(c) = guard.as_mut() {
        c.push_rx(data);
    }
}

// ---- Net RX (host → guest) ----

pub fn net_push_rx_frame(frame: &[u8]) {
    let mut guard = NET.lock().unwrap();
    if let Some(n) = guard.as_mut() {
        n.push_rx_frame(frame);
    }
}

// ---- Tick (called from main loop) ----

/// Process virtio queues and deliver IRQs.
///
/// # Safety
///
/// `mem` must point to valid guest RAM.
pub unsafe fn tick(mem: *mut u8) {
    {
        let mut guard = CONSOLE.lock().unwrap();
        if let Some(c) = guard.as_mut() {
            c.process_queues(mem);
            if c.irq_pending {
                pic::set_irq(c.irq);
            }
        }
    }
    {
        let mut guard = NET.lock().unwrap();
        if let Some(n) = guard.as_mut() {
            n.process_queues(mem);
            if n.irq_pending {
                pic::set_irq(n.irq);
            }
        }
    }
}

/// Set the TX callback for the console device.
pub fn console_set_tx_callback(cb: impl Fn(&[u8]) + Send + 'static) {
    let mut guard = CONSOLE.lock().unwrap();
    if let Some(c) = guard.as_mut() {
        c.set_tx_callback(cb);
    }
}

/// Set the TX callback for the net device.
pub fn net_set_tx_callback(cb: impl Fn(&[u8]) + Send + 'static) {
    let mut guard = NET.lock().unwrap();
    if let Some(n) = guard.as_mut() {
        n.set_tx_callback(cb);
    }
}

/// Read ISR status for console (clears pending).
pub fn console_read_isr() -> u8 {
    let mut guard = CONSOLE.lock().unwrap();
    guard.as_mut().map(|c| c.read_isr()).unwrap_or(0)
}

/// Read ISR status for net (clears pending).
pub fn net_read_isr() -> u8 {
    let mut guard = NET.lock().unwrap();
    guard.as_mut().map(|n| n.read_isr()).unwrap_or(0)
}
