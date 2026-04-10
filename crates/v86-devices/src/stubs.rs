//! Small stub devices. Not full implementations — just enough that
//! SeaBIOS's early init doesn't lock up on them.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use v86_core::cpu::global_pointers;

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
// SeaBIOS is built with CONFIG_QEMU=y and probes fw_cfg during early init.
// Selectors we must answer correctly:
//
//   0x0000  FW_CFG_SIGNATURE  → "QEMU" (4 bytes)
//   0x0001  FW_CFG_ID         → feature bitmap (4 bytes LE); bit 0 = traditional iface
//   0x0003  FW_CFG_RAM_SIZE   → guest RAM in bytes (4 bytes LE)
//   0x0005  FW_CFG_NB_CPUS    → CPU count (2 bytes LE)
//   0x0009  FW_CFG_NOGRAPHIC  → 1 = headless (1 byte)
//
// All other selectors return 0x00, which SeaBIOS treats as "present but empty".

const FW_CFG_SIGNATURE: u16 = 0x0000;
const FW_CFG_ID: u16 = 0x0001;
const FW_CFG_RAM_SIZE: u16 = 0x0003;
const FW_CFG_NB_CPUS: u16 = 0x0005;
const FW_CFG_NOGRAPHIC: u16 = 0x0009;

static FW_CFG_RAM_BYTES: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// Call this before starting the CPU so fw_cfg reports the correct RAM size.
pub fn fwcfg_set_ram_size(bytes: u32) {
    FW_CFG_RAM_BYTES.store(bytes, Ordering::Relaxed);
}

struct FwCfg {
    selector: u16,
    offset: usize,
}

static FW_CFG: Mutex<FwCfg> = Mutex::new(FwCfg {
    selector: 0,
    offset: 0,
});

pub fn fwcfg_select_write(selector: u16) {
    eprintln!("v86 fw_cfg: select 0x{:04x}", selector);
    let mut fw = FW_CFG.lock().unwrap();
    fw.selector = selector;
    fw.offset = 0;
}

pub fn fwcfg_data_read8() -> u8 {
    let mut fw = FW_CFG.lock().unwrap();
    let offset = fw.offset;
    let byte = match fw.selector {
        FW_CFG_SIGNATURE => {
            [b'Q', b'E', b'M', b'U'].get(offset).copied().unwrap_or(0)
        }
        FW_CFG_ID => {
            // Bit 0 = traditional interface present.
            [0x01u8, 0x00, 0x00, 0x00].get(offset).copied().unwrap_or(0)
        }
        FW_CFG_RAM_SIZE => {
            let ram = FW_CFG_RAM_BYTES.load(Ordering::Relaxed).to_le_bytes();
            ram.get(offset).copied().unwrap_or(0)
        }
        FW_CFG_NB_CPUS => {
            // 1 CPU, 2 bytes LE
            [0x01u8, 0x00].get(offset).copied().unwrap_or(0)
        }
        FW_CFG_NOGRAPHIC => {
            // 1 = headless (no VGA console)
            if offset == 0 { 0x01 } else { 0 }
        }
        _ => 0,
    };
    fw.offset += 1;
    byte
}

// ---- Port 0x80 (POST debug port) -------------------------------------------

pub fn post_debug_write(_value: u8) {
    // BIOS writes progress codes here; just swallow them.
}

// ---- Port 0xCF9 (Intel reset control register) -----------------------------
//
// Writing 0x02 followed by 0x06 to 0xCF9 is the canonical "hard reset" hook
// Intel chipsets use. SeaBIOS issues this as part of its failure / shutdown
// path. We can't meaningfully reset the whole component mid-execution, but
// we can raise a flag that main can observe so it stops calling main_loop
// instead of letting execution run past the reset into the backstop INT3.

pub static RESET_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn reset_control_write(value: u8) {
    eprintln!(
        "v86 wasip2: reset control port 0xCF9 written with 0x{:02x}",
        value,
    );
    if value & 0x04 != 0 {
        // bit 2 = RST_CPU → full reset.  SeaBIOS calls qemu_reboot() here
        // after POST when no bootable device is found.  Setting in_hlt stops
        // the interpreter immediately so it doesn't proceed to the INT3
        // backstop (which would crash via an empty IDT).
        RESET_REQUESTED.store(true, Ordering::Relaxed);
        unsafe { *global_pointers::in_hlt = true };
    }
}
