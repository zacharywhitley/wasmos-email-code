//! Small stub devices. Not full implementations — just enough that
//! SeaBIOS's early init doesn't lock up on them.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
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
// Now lives in `pci.rs`.  This module no longer touches PCI.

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
const FW_CFG_FILE_DIR: u16 = 0x0019;

// File-based selectors start at 0x0020.
const FW_CFG_FILE_E820: u16 = 0x0020;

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

/// Build the E820 memory map as raw bytes (array of 20-byte entries).
/// Layout: address(u64 LE) + length(u64 LE) + type(u32 LE).
fn build_e820() -> Vec<u8> {
    let ram = FW_CFG_RAM_BYTES.load(Ordering::Relaxed) as u64;
    let mut buf = Vec::new();
    // Entry 0: usable low RAM (0..640 KiB)
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&0xA0000u64.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // usable
    // Entry 1: reserved VGA + BIOS (640 KiB..1 MiB)
    buf.extend_from_slice(&0xA0000u64.to_le_bytes());
    buf.extend_from_slice(&0x60000u64.to_le_bytes());
    buf.extend_from_slice(&2u32.to_le_bytes()); // reserved
    // Entry 2: usable extended RAM (1 MiB..top)
    buf.extend_from_slice(&0x100000u64.to_le_bytes());
    buf.extend_from_slice(&(ram - 0x100000).to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // usable
    buf
}

/// Build the FILE_DIR response.  Format (all multi-byte fields are
/// BIG-endian, per QEMU's fw_cfg spec):
///
///   count:  u32 BE
///   files:  [FWCfgFile; count]
///
/// Each FWCfgFile:
///   size:     u32 BE    (data length when this file's selector is read)
///   select:   u16 BE    (selector number to read the data)
///   reserved: u16
///   name:     [u8; 56]  (NUL-terminated ASCII)
fn build_file_dir() -> Vec<u8> {
    let e820 = build_e820();

    let mut buf = Vec::new();
    // count = 1 (one file: etc/e820)
    buf.extend_from_slice(&1u32.to_be_bytes());

    // File entry: etc/e820
    buf.extend_from_slice(&(e820.len() as u32).to_be_bytes()); // size BE
    buf.extend_from_slice(&FW_CFG_FILE_E820.to_be_bytes());    // select BE
    buf.extend_from_slice(&0u16.to_be_bytes());                 // reserved
    let mut name = [0u8; 56];
    let n = b"etc/e820";
    name[..n.len()].copy_from_slice(n);
    buf.extend_from_slice(&name);

    buf
}

pub fn fwcfg_select_write(selector: u16) {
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
        FW_CFG_FILE_DIR => {
            let dir = build_file_dir();
            dir.get(offset).copied().unwrap_or(0)
        }
        FW_CFG_FILE_E820 => {
            let e820 = build_e820();
            e820.get(offset).copied().unwrap_or(0)
        }
        _ => 0,
    };
    fw.offset += 1;
    byte
}

// ---- ACPI PM Timer (port 0x0408, PIIX4 PM_TMR) ----------------------------
//
// A 24-bit free-running counter at 3.579545 MHz. OVMF's AcpiTimerLib
// reads this via `in eax, 0x0408` to implement microsecond delays
// without relying on interrupts.  The counter is derived from real
// wall-clock time via clock::now_ms(), same as the TSC.

const PM_TIMER_FREQ_HZ: f64 = 3_579_545.0;

pub fn acpi_pm_timer_read32() -> u32 {
    let now_us = crate::clock::now_ms() * 1000.0;
    let ticks = (now_us * PM_TIMER_FREQ_HZ / 1_000_000.0) as u64;
    (ticks & 0x00FF_FFFF) as u32
}

// ---- ACPI PM1 registers (ports 0x0400..0x0404) ----------------------------
//
// Minimal stubs so OVMF's ACPI init doesn't fault.  PM1_STS and
// PM1_EN return 0 (no events pending / enabled); PM1_CNT returns 0.

pub fn acpi_pm1_read16(_offset: u16) -> u16 {
    0
}

pub fn acpi_pm1_write16(_offset: u16, _value: u16) {
    // Swallow writes — we don't emulate ACPI power management.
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
