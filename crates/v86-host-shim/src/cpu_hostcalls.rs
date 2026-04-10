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

#[no_mangle]
pub unsafe extern "C" fn mmap_read8(_addr: u32) -> i32 {
    0xFF
}

#[no_mangle]
pub unsafe extern "C" fn mmap_read32(_addr: u32) -> i32 {
    -1
}

#[no_mangle]
pub unsafe extern "C" fn mmap_write8(_addr: u32, _value: i32) {}

#[no_mangle]
pub unsafe extern "C" fn mmap_write16(_addr: u32, _value: i32) {}

#[no_mangle]
pub unsafe extern "C" fn mmap_write32(_addr: u32, _value: i32) {}

#[no_mangle]
pub unsafe extern "C" fn mmap_write64(_addr: u32, _v0: i32, _v1: i32) {}

#[no_mangle]
pub unsafe extern "C" fn mmap_write128(
    _addr: u32,
    _v0: i32,
    _v1: i32,
    _v2: i32,
    _v3: i32,
) {
}
