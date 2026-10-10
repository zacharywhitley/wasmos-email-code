//! Stubs for the ~16 hostcalls upstream v86's Rust core imports from its
//! JS embedder. Symbol names and signatures match `cpu/cpu.rs` (mod `js`
//! and `wasm`) and `cpu/memory.rs` (mod `ext`) verbatim.
//!
//! These are **not** wired to any real device yet — every call either
//! returns zero or panics. The goal is just to satisfy link-time symbol
//! resolution so v86-component produces a valid wasip2 component.

use core::sync::atomic::{AtomicBool, Ordering};

use v86_devices::{self, clock, io as devio};

static LINK_SINK: AtomicBool = AtomicBool::new(false);

/// No-op reference so the linker keeps this object file in the final
/// binary. See v86-host-shim::link_all_stubs for details.
pub fn link() {
    LINK_SINK.store(true, Ordering::Relaxed);
}

// Note: `call_indirect1` (the `wasm` extern block in cpu/cpu.rs) is already
// provided by upstream's own cpu/call_indirect.rs as a #[no_mangle] Rust fn.
// We do NOT stub it here — doing so causes a "symbol multiply defined" link
// error against wasm-ld.

// ---- cpu::cpu::js -----------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn cpu_exception_hook(_interrupt: i32) -> bool {
    false
}

#[no_mangle]
pub unsafe extern "C" fn microtick() -> f64 {
    clock::now_ms()
}

#[no_mangle]
pub unsafe extern "C" fn run_hardware_timers(_acpi_enabled: bool, now_ms: f64) -> f64 {
    now_ms + v86_devices::tick_timers(now_ms)
}

pub static CPU_EVENT_HALT_COUNT: AtomicBool = AtomicBool::new(false);
pub static STOP_IDLING_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

#[no_mangle]
pub unsafe extern "C" fn cpu_event_halt() {
    CPU_EVENT_HALT_COUNT.store(true, Ordering::Relaxed);
}

#[no_mangle]
pub unsafe extern "C" fn stop_idling() {
    STOP_IDLING_COUNT.fetch_add(1, Ordering::Relaxed);
}

#[no_mangle]
pub unsafe extern "C" fn io_port_read8(port: i32) -> i32 {
    devio::read8(port as u16) as i32
}

#[no_mangle]
pub unsafe extern "C" fn io_port_read16(port: i32) -> i32 {
    devio::read16(port as u16) as i32
}

#[no_mangle]
pub unsafe extern "C" fn io_port_read32(port: i32) -> i32 {
    devio::read32(port as u16) as i32
}

#[no_mangle]
pub unsafe extern "C" fn io_port_write8(port: i32, value: i32) {
    devio::write8(port as u16, value as u8)
}

#[no_mangle]
pub unsafe extern "C" fn io_port_write16(port: i32, value: i32) {
    devio::write16(port as u16, value as u16)
}

#[no_mangle]
pub unsafe extern "C" fn io_port_write32(port: i32, value: i32) {
    devio::write32(port as u16, value as u32)
}

#[no_mangle]
pub unsafe extern "C" fn get_rand_int() -> i32 {
    0
}

// ---- cpu::memory::ext -------------------------------------------------------
//
// v86's memory read/write path routes any above-RAM address (addr >=
// memory_size, outside VGA/APIC/IOAPIC) through these extern "C" callbacks.
// We serve ROM reads from `v86_core::cpu::memory::firmware_window`; everything
// else returns the default garbage pattern (`0xFF` byte, `-1` word) and drops
// writes silently.

#[inline]
unsafe fn fw_read_byte(addr: u32) -> Option<u8> {
    let fw_ptr = &raw const v86_core::cpu::memory::firmware_window;
    match &*fw_ptr {
        Some(fw) if addr >= fw.base => {
            let off = (addr - fw.base) as usize;
            fw.data.get(off).copied()
        }
        _ => None,
    }
}

#[inline]
unsafe fn fw_write_byte(addr: u32, value: u8) -> bool {
    // &raw mut can't be aliased with any shared reference, so we grab the
    // outer Option by raw pointer, then project to the inner data vec.
    let fw_ptr = &raw mut v86_core::cpu::memory::firmware_window;
    match &mut *fw_ptr {
        Some(fw) if fw.writable && addr >= fw.base => {
            let off = (addr - fw.base) as usize;
            if let Some(slot) = fw.data.get_mut(off) {
                *slot = value;
                return true;
            }
            false
        }
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn mmap_read8(addr: u32) -> i32 {
    fw_read_byte(addr).map(|b| b as i32).unwrap_or(0xFF)
}

#[no_mangle]
pub unsafe extern "C" fn mmap_read32(addr: u32) -> i32 {
    let b0 = fw_read_byte(addr);
    let b1 = fw_read_byte(addr.wrapping_add(1));
    let b2 = fw_read_byte(addr.wrapping_add(2));
    let b3 = fw_read_byte(addr.wrapping_add(3));
    match (b0, b1, b2, b3) {
        (Some(a), Some(b), Some(c), Some(d)) => {
            i32::from_le_bytes([a, b, c, d])
        }
        _ => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write8(addr: u32, value: i32) {
    let _ = fw_write_byte(addr, value as u8);
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write16(addr: u32, value: i32) {
    let v = value as u16;
    let _ = fw_write_byte(addr, v as u8);
    let _ = fw_write_byte(addr.wrapping_add(1), (v >> 8) as u8);
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write32(addr: u32, value: i32) {
    let bytes = value.to_le_bytes();
    for (i, b) in bytes.iter().enumerate() {
        let _ = fw_write_byte(addr.wrapping_add(i as u32), *b);
    }
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write64(addr: u32, v0: i32, v1: i32) {
    mmap_write32(addr, v0);
    mmap_write32(addr.wrapping_add(4), v1);
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write128(
    addr: u32,
    v0: i32,
    v1: i32,
    v2: i32,
    v3: i32,
) {
    mmap_write32(addr, v0);
    mmap_write32(addr.wrapping_add(4), v1);
    mmap_write32(addr.wrapping_add(8), v2);
    mmap_write32(addr.wrapping_add(12), v3);
}
