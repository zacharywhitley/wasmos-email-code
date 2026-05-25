//! Virtio device wiring — static instances, PCI registration,
//! and I/O dispatch for virtio-console and virtio-net.

use std::sync::Mutex;

use v86_core::cpu::pic;

use super::console::VirtioConsole;
use super::fs::VirtioFs;
use super::net::VirtioNet;

pub const VIRTIO_CONSOLE_IO_BASE: u16 = 0xC200;
pub const VIRTIO_CONSOLE_IO_SIZE: u16 = 128;
pub const VIRTIO_CONSOLE_IRQ: u8 = 9;

pub const VIRTIO_NET_IO_BASE: u16 = 0xC300;
pub const VIRTIO_NET_IO_SIZE: u16 = 128;
pub const VIRTIO_NET_IRQ: u8 = 10;

pub const VIRTIO_FS_IO_BASE: u16 = 0xC400;
pub const VIRTIO_FS_IO_SIZE: u16 = 128;
pub const VIRTIO_FS_IRQ: u8 = 12;

pub const VIRTIO_NET_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF];

static CONSOLE: Mutex<Option<VirtioConsole>> = Mutex::new(None);
static NET: Mutex<Option<VirtioNet>> = Mutex::new(None);
static FS: Mutex<Option<VirtioFs>> = Mutex::new(None);

/// Initialize the virtio devices and wire TX callbacks.
/// Call from v86-component before the guest CPU starts.
pub fn init() {
    let mut console = VirtioConsole::new(VIRTIO_CONSOLE_IRQ);
    console.set_tx_callback(|bytes| {
        eprint!("{}", String::from_utf8_lossy(bytes));
        // Also log to UART TX buffer so snapshot triggers see
        // virtio console output.
        let mut log = crate::uart::TX_LOG.lock().unwrap();
        log.extend(bytes);
    });
    *CONSOLE.lock().unwrap() = Some(console);

    let mut net = VirtioNet::new(VIRTIO_NET_IRQ, VIRTIO_NET_MAC);
    net.set_tx_callback(|frame| {
        let replies = crate::net_bridge::on_tx(frame);
        for reply in replies {
            net_push_rx_frame(&reply);
        }
    });
    *NET.lock().unwrap() = Some(net);
}

/// Initialize the virtio-fs device with the given root directory.
/// Call from v86-component when filesystem attachment is configured.
pub fn init_fs(root: &str) {
    let fs = VirtioFs::new(VIRTIO_FS_IRQ, "workspace", root);
    eprintln!("virtio-fs: initialized (tag=workspace, root={})", root);
    *FS.lock().unwrap() = Some(fs);
}

// Modern virtio PCI uses device IDs 0x1040+ and requires PCI
// capability structures for the driver to discover config regions.
// The capability linked list sits in PCI config space at offset 0x40+.

/// Write a virtio_pci_cap structure into PCI config space.
/// Returns the next free offset after this capability.
/// Write a virtio_pci_cap structure into PCI config space.
/// For the notify capability (cfg_type=2), writes 20 bytes
/// (includes notify_off_multiplier); otherwise 16 bytes.
/// Returns the next free offset.
fn write_virtio_cap(
    dev: &mut crate::pci::PciDevice,
    offset: usize,
    next: u8,
    cfg_type: u8,
    bar: u8,
    cap_offset: u32,
    cap_length: u32,
) -> usize {
    let is_notify = cfg_type == 2;
    let cap_len: u8 = if is_notify { 20 } else { 16 };
    dev.set_u8(offset, 0x09); // cap_vndr = PCI_CAP_ID_VNDR
    dev.set_u8(offset + 1, next);
    dev.set_u8(offset + 2, cap_len);
    dev.set_u8(offset + 3, cfg_type);
    dev.set_u8(offset + 4, bar);
    // padding[3] at offset+5,6,7
    dev.set_u32(offset + 8, cap_offset);
    dev.set_u32(offset + 12, cap_length);
    if is_notify {
        // notify_off_multiplier = 0 means all queues notify at the
        // same offset (single 2-byte notify register at cap_offset).
        dev.set_u32(offset + 16, 0);
    }
    offset + cap_len as usize
}

/// Register virtio PCI devices on the bus with modern (v1.0+)
/// PCI capabilities so Linux's virtio_pci_modern driver binds.
pub fn register_pci_devices() {
    use crate::pci::{self, bar, PciDevice};
    use super::types::*;

    // BAR0 layout for modern virtio PIO transport:
    //   0x00-0x37: common config (56 bytes)
    //   0x38-0x39: notify (2 bytes)
    //   0x3A:      ISR (1 byte)
    //   0x3B-0x3F: device-specific config (up to 5 bytes; net needs 8 → extend)
    // For net, we use a larger BAR to fit MAC+status at 0x3B+.

    // Virtio-console PCI device (bus 0, device 3, function 0)
    let mut console_dev = PciDevice::new(0, 3, 0);
    console_dev.set_u16(0x00, VIRTIO_PCI_VENDOR_ID);
    console_dev.set_u16(0x02, VIRTIO_PCI_DEVICE_ID_CONSOLE);
    console_dev.set_u16(0x04, 0x0007);
    console_dev.set_u16(0x06, 0x0010); // status: capabilities list
    console_dev.set_u8(0x08, 0x01); // revision 1 = modern
    console_dev.set_u8(0x0A, 0x00);
    console_dev.set_u8(0x0B, 0x07); // class: communication
    console_dev.set_u16(0x2C, VIRTIO_PCI_VENDOR_ID);
    console_dev.set_u16(0x2E, VIRTIO_DEVICE_CONSOLE as u16);
    console_dev.set_u8(0x34, 0x40); // capabilities pointer → offset 0x40
    console_dev.set_u8(0x3C, VIRTIO_CONSOLE_IRQ);
    console_dev.set_u8(0x3D, 1);
    console_dev.set_u32(0x10, (VIRTIO_CONSOLE_IO_BASE as u32) | bar::IO);
    console_dev.set_bar(0, VIRTIO_CONSOLE_IO_SIZE as u32, bar::IO);
    // Capability list: common(1,16B) → notify(2,20B) → ISR(3,16B) → device(4,16B)
    // All BAR offsets must be 4-byte aligned per virtio spec.
    // notify cap is 20 bytes (includes notify_off_multiplier).
    let off = 0x40usize;
    let off = write_virtio_cap(&mut console_dev, off, off as u8 + 16, 1, 0, 0x00, 0x38);  // common @0x40
    let off = write_virtio_cap(&mut console_dev, off, off as u8 + 20, 2, 0, 0x38, 0x04);  // notify @0x50 (20B)
    let off = write_virtio_cap(&mut console_dev, off, off as u8 + 16, 3, 0, 0x3C, 0x04);  // ISR @0x64
    write_virtio_cap(&mut console_dev, off, 0x00, 4, 0, 0x40, 0x04);                       // device @0x74
    pci::register_device(console_dev);

    // Virtio-net PCI device (bus 0, device 4, function 0)
    let mut net_dev = PciDevice::new(0, 4, 0);
    net_dev.set_u16(0x00, VIRTIO_PCI_VENDOR_ID);
    net_dev.set_u16(0x02, VIRTIO_PCI_DEVICE_ID_NET);
    net_dev.set_u16(0x04, 0x0007);
    net_dev.set_u16(0x06, 0x0010); // status: capabilities list
    net_dev.set_u8(0x08, 0x01); // revision 1
    net_dev.set_u8(0x0A, 0x00);
    net_dev.set_u8(0x0B, 0x02); // class: network
    net_dev.set_u16(0x2C, VIRTIO_PCI_VENDOR_ID);
    net_dev.set_u16(0x2E, VIRTIO_DEVICE_NET as u16);
    net_dev.set_u8(0x34, 0x40); // capabilities pointer
    net_dev.set_u8(0x3C, VIRTIO_NET_IRQ);
    net_dev.set_u8(0x3D, 1);
    net_dev.set_u32(0x10, (VIRTIO_NET_IO_BASE as u32) | bar::IO);
    net_dev.set_bar(0, VIRTIO_NET_IO_SIZE as u32, bar::IO);
    let off = 0x40usize;
    let off = write_virtio_cap(&mut net_dev, off, off as u8 + 16, 1, 0, 0x00, 0x38);
    let off = write_virtio_cap(&mut net_dev, off, off as u8 + 20, 2, 0, 0x38, 0x04);
    let off = write_virtio_cap(&mut net_dev, off, off as u8 + 16, 3, 0, 0x3C, 0x04);
    write_virtio_cap(&mut net_dev, off, 0x00, 4, 0, 0x40, 0x08);
    pci::register_device(net_dev);

    // Virtio-fs PCI device (bus 0, device 5, function 0)
    let mut fs_dev = PciDevice::new(0, 5, 0);
    fs_dev.set_u16(0x00, VIRTIO_PCI_VENDOR_ID);
    fs_dev.set_u16(0x02, VIRTIO_PCI_DEVICE_ID_FS);
    fs_dev.set_u16(0x04, 0x0007);
    fs_dev.set_u16(0x06, 0x0010); // status: capabilities list
    fs_dev.set_u8(0x08, 0x01); // revision 1 = modern
    fs_dev.set_u8(0x0A, 0x80); // subclass: other
    fs_dev.set_u8(0x0B, 0x01); // class: mass storage
    fs_dev.set_u16(0x2C, VIRTIO_PCI_VENDOR_ID);
    fs_dev.set_u16(0x2E, VIRTIO_DEVICE_FS as u16);
    fs_dev.set_u8(0x34, 0x40); // capabilities pointer
    fs_dev.set_u8(0x3C, VIRTIO_FS_IRQ);
    fs_dev.set_u8(0x3D, 1);
    fs_dev.set_u32(0x10, (VIRTIO_FS_IO_BASE as u32) | bar::IO);
    // virtio-fs device config is 36 bytes (tag) + 4 bytes (num_queues)
    fs_dev.set_bar(0, VIRTIO_FS_IO_SIZE as u32, bar::IO);
    let off = 0x40usize;
    let off = write_virtio_cap(&mut fs_dev, off, off as u8 + 16, 1, 0, 0x00, 0x38); // common
    let off = write_virtio_cap(&mut fs_dev, off, off as u8 + 20, 2, 0, 0x38, 0x04); // notify
    let off = write_virtio_cap(&mut fs_dev, off, off as u8 + 16, 3, 0, 0x3C, 0x04); // ISR
    write_virtio_cap(&mut fs_dev, off, 0x00, 4, 0, 0x40, 0x28);                      // device config (40 bytes)
    pci::register_device(fs_dev);
}

// ---- Modern virtio I/O dispatch (§4.1.4) ----
//
// BAR0 layout:
//   0x00-0x37: common config (56 bytes, §4.1.4.3)
//   0x38-0x39: queue notify (2 bytes, §4.1.4.4)
//   0x3A:      ISR status (1 byte, §4.1.4.5)
//   0x3B+:     device-specific config (§4.1.4.6)

use super::config_io;

pub fn console_read8(offset: u16) -> u8 {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return 0xFF };
    match offset {
        0x00..=0x37 => config_io::common_config_read(&c.config, &c.queues, offset, 1) as u8,
        0x3C => c.read_isr(),
        _ => 0,
    }
}
pub fn console_read16(offset: u16) -> u16 {
    let guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_ref() else { return 0xFFFF };
    config_io::common_config_read(&c.config, &c.queues, offset, 2) as u16
}
pub fn console_read32(offset: u16) -> u32 {
    let guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_ref() else { return 0xFFFFFFFF };
    config_io::common_config_read(&c.config, &c.queues, offset, 4)
}
pub fn console_write8(offset: u16, value: u8) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    config_io::common_config_write(&mut c.config, &mut c.queues, offset, 1, value as u32);
}
pub fn console_write16(offset: u16, value: u16) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    config_io::common_config_write(&mut c.config, &mut c.queues, offset, 2, value as u32);
}
pub fn console_write32(offset: u16, value: u32) {
    let mut guard = CONSOLE.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    config_io::common_config_write(&mut c.config, &mut c.queues, offset, 4, value);
}

pub fn net_read8(offset: u16) -> u8 {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return 0xFF };
    match offset {
        0x00..=0x37 => config_io::common_config_read(&n.config, &n.queues, offset, 1) as u8,
        0x3C => n.read_isr(),
        // Device-specific config at 0x40: MAC (6 bytes) + status (2)
        0x40..=0x45 => n.mac[(offset - 0x40) as usize],
        0x46 => 1, // VIRTIO_NET_S_LINK_UP low
        0x47 => 0, // status high
        _ => 0,
    }
}
fn net_dev_read8(n: &mut VirtioNet, offset: u16) -> u8 {
    match offset {
        0x00..=0x37 => config_io::common_config_read(&n.config, &n.queues, offset, 1) as u8,
        0x3C => n.read_isr(),
        0x40..=0x45 => n.mac[(offset - 0x40) as usize],
        0x46 => 1,
        0x47 => 0,
        _ => 0,
    }
}
pub fn net_read16(offset: u16) -> u16 {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return 0xFFFF };
    match offset {
        0x00..=0x36 => config_io::common_config_read(&n.config, &n.queues, offset, 2) as u16,
        _ => (net_dev_read8(n, offset) as u16) | ((net_dev_read8(n, offset + 1) as u16) << 8),
    }
}
pub fn net_read32(offset: u16) -> u32 {
    let guard = NET.lock().unwrap();
    let Some(n) = guard.as_ref() else { return 0xFFFFFFFF };
    match offset {
        0x00..=0x34 => config_io::common_config_read(&n.config, &n.queues, offset, 4),
        _ => 0,
    }
}
pub fn net_write8(offset: u16, value: u8) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    config_io::common_config_write(&mut n.config, &mut n.queues, offset, 1, value as u32);
}
pub fn net_write16(offset: u16, value: u16) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    config_io::common_config_write(&mut n.config, &mut n.queues, offset, 2, value as u32);
}
pub fn net_write32(offset: u16, value: u32) {
    let mut guard = NET.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    config_io::common_config_write(&mut n.config, &mut n.queues, offset, 4, value);
}

// ---- Virtio-fs I/O dispatch ----

fn fs_dev_read8(f: &mut VirtioFs, offset: u16) -> u8 {
    match offset {
        0x00..=0x37 => config_io::common_config_read(&f.config, &f.queues, offset, 1) as u8,
        0x3C => f.read_isr(),
        // Device-specific config at 0x40: tag (36 bytes) + num_queues (4 bytes)
        0x40..=0x63 => f.read_device_config((offset - 0x40) as usize),
        0x64..=0x67 => {
            // num_request_queues (u32 LE) — we have 1
            let byte_idx = (offset - 0x64) as usize;
            let val: u32 = 1;
            ((val >> (byte_idx * 8)) & 0xFF) as u8
        }
        _ => 0,
    }
}
pub fn fs_read8(offset: u16) -> u8 {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return 0xFF };
    fs_dev_read8(f, offset)
}
pub fn fs_read16(offset: u16) -> u16 {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return 0xFFFF };
    match offset {
        0x00..=0x36 => config_io::common_config_read(&f.config, &f.queues, offset, 2) as u16,
        _ => (fs_dev_read8(f, offset) as u16) | ((fs_dev_read8(f, offset + 1) as u16) << 8),
    }
}
pub fn fs_read32(offset: u16) -> u32 {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return 0xFFFFFFFF };
    match offset {
        0x00..=0x34 => config_io::common_config_read(&f.config, &f.queues, offset, 4),
        _ => (fs_dev_read8(f, offset) as u32)
            | ((fs_dev_read8(f, offset + 1) as u32) << 8)
            | ((fs_dev_read8(f, offset + 2) as u32) << 16)
            | ((fs_dev_read8(f, offset + 3) as u32) << 24),
    }
}
pub fn fs_write8(offset: u16, value: u8) {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return };
    config_io::common_config_write(&mut f.config, &mut f.queues, offset, 1, value as u32);
}
pub fn fs_write16(offset: u16, value: u16) {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return };
    config_io::common_config_write(&mut f.config, &mut f.queues, offset, 2, value as u32);
}
pub fn fs_write32(offset: u16, value: u32) {
    let mut guard = FS.lock().unwrap();
    let Some(f) = guard.as_mut() else { return };
    config_io::common_config_write(&mut f.config, &mut f.queues, offset, 4, value);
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
/// The PIC requires a low→high edge to latch an IRQ in edge-triggered
/// mode (the default for SeaBIOS-configured PCI interrupts on this
/// platform).  We clear the line before asserting it so that each
/// notification produces a fresh edge, even if the previous assertion
/// was never explicitly de-asserted.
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
                pic::clear_irq(c.irq);
                pic::set_irq(c.irq);
            }
        }
    }
    {
        let mut guard = NET.lock().unwrap();
        if let Some(n) = guard.as_mut() {
            n.process_queues(mem);
            if n.irq_pending {
                pic::clear_irq(n.irq);
                pic::set_irq(n.irq);
            }
        }
    }
    {
        let mut guard = FS.lock().unwrap();
        if let Some(f) = guard.as_mut() {
            f.process_requests(mem);
            if f.irq_pending {
                pic::clear_irq(f.irq);
                pic::set_irq(f.irq);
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

/// Set the abstract packet network backend for the net device.
/// When set, TX/RX goes through this instead of the tx_callback.
pub fn net_set_packet_net(net: Box<dyn crate::packet_net::PacketNet>) {
    let mut guard = NET.lock().unwrap();
    if let Some(n) = guard.as_mut() {
        n.set_packet_net(net);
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

// ---- State save/restore for snapshots ----

use super::state::{self, AllVirtioState, VirtioDeviceState};

/// Save all virtio device state for snapshot.
pub fn save_state() -> AllVirtioState {
    let mut devices = Vec::new();

    if let Some(c) = CONSOLE.lock().unwrap().as_ref() {
        devices.push(state::capture_state(&c.config, &c.queues));
    }
    if let Some(n) = NET.lock().unwrap().as_ref() {
        devices.push(state::capture_state(&n.config, &n.queues));
    }
    if let Some(f) = FS.lock().unwrap().as_ref() {
        let mut s = state::capture_state(&f.config, &f.queues);
        s.fs_fuse = Some(f.export_fuse_state());
        devices.push(s);
    }

    AllVirtioState { devices }
}

/// Restore all virtio device state from snapshot.
pub fn restore_state(all: &AllVirtioState) {
    for dev_state in &all.devices {
        match dev_state.device_type {
            super::types::VIRTIO_DEVICE_CONSOLE => {
                if let Some(c) = CONSOLE.lock().unwrap().as_mut() {
                    state::restore_state(dev_state, &mut c.config, &mut c.queues);
                    eprintln!("virtio: restored console state (status=0x{:02x})", dev_state.device_status);
                }
            }
            super::types::VIRTIO_DEVICE_NET => {
                if let Some(n) = NET.lock().unwrap().as_mut() {
                    state::restore_state(dev_state, &mut n.config, &mut n.queues);
                    eprintln!("virtio: restored net state (status=0x{:02x})", dev_state.device_status);
                }
            }
            super::types::VIRTIO_DEVICE_FS => {
                if let Some(f) = FS.lock().unwrap().as_mut() {
                    state::restore_state(dev_state, &mut f.config, &mut f.queues);
                    // Restore the FUSE node-id/fh tables so the guest's
                    // live references (e.g. the mmap'd init binary) resolve.
                    if let Some(fuse) = &dev_state.fs_fuse {
                        f.import_fuse_state(fuse);
                    }
                    // Skip first 100 ticks to let memory stabilize after restore
                    f.skip_ticks = 100;
                    eprintln!("virtio: restored fs state (status=0x{:02x}, q0_desc=0x{:x}, q1_desc=0x{:x}, inodes={}, handles={})",
                        dev_state.device_status,
                        dev_state.queues.get(0).map(|q| q.desc_addr).unwrap_or(0),
                        dev_state.queues.get(1).map(|q| q.desc_addr).unwrap_or(0),
                        dev_state.fs_fuse.as_ref().map(|s| s.inodes.len()).unwrap_or(0),
                        dev_state.fs_fuse.as_ref().map(|s| s.handles.len()).unwrap_or(0));
                }
            }
            _ => {}
        }
    }
}
