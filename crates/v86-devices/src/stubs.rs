//! Small stub devices. Not full implementations — just enough that
//! SeaBIOS's early init doesn't lock up on them.

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

// ---- A20 gate (port 0x92) --------------------------------------------------
//
// Bit 1 reflects A20-line enable. SeaBIOS writes 0x02 then reads back to
// confirm A20 is on. We just echo the last written byte.

static A20_REG: AtomicU8 = AtomicU8::new(0x02);

pub fn a20_read() -> u8 {
    A20_REG.load(Ordering::Relaxed)
}

pub fn a20_write(value: u8) {
    A20_REG.store(value, Ordering::Relaxed);
}

// ---- PCI configuration space (ports 0xCF8 / 0xCFC) -------------------------
//
// We pretend no devices exist. Any vendor/device ID read returns 0xFFFFFFFF,
// which is the canonical "absent" sentinel that makes SeaBIOS move on.

static PCI_CONFIG_ADDR: AtomicU32 = AtomicU32::new(0);

pub fn pci_addr_write32(value: u32) {
    PCI_CONFIG_ADDR.store(value, Ordering::Relaxed);
}

pub fn pci_addr_read32() -> u32 {
    PCI_CONFIG_ADDR.load(Ordering::Relaxed)
}

pub fn pci_data_read8(_offset: u8) -> u8 {
    0xFF
}

pub fn pci_data_read16(_offset: u8) -> u16 {
    0xFFFF
}

pub fn pci_data_read32(_offset: u8) -> u32 {
    0xFFFF_FFFF
}

pub fn pci_data_write(_offset: u8, _width_bits: u8, _value: u32) {
    // ignore all writes
}

// ---- QEMU fw_cfg (ports 0x510 / 0x511) -------------------------------------
//
// Returning 0 for the signature selector makes SeaBIOS conclude that fw_cfg
// is unsupported and fall back to compiled-in defaults.

pub fn fwcfg_select_write(_selector: u16) {}

pub fn fwcfg_data_read8() -> u8 {
    0
}

// ---- Port 0x80 (POST debug port) -------------------------------------------

pub fn post_debug_write(_value: u8) {
    // BIOS writes progress codes here; just swallow them.
}
