//! Device models for the v86 wasip2 component.
//!
//! Currently implemented (MVP — just enough that SeaBIOS can get past
//! its early POST):
//!
//! * 8253 PIT (counter 0 IRQ0; counter 2 readback for speaker)
//! * CMOS / RTC registers 0x70 / 0x71
//! * Port 0x61 (PC speaker + refresh toggle)
//! * A20 gate (0x92)
//! * PCI config space stub (0xCF8 / 0xCFC) — no devices
//! * QEMU fw_cfg stub (0x510 / 0x511) — unsupported signature
//! * POST debug port (0x80) — silently swallowed
//!
//! Every other port access falls through to a logging sink. Call
//! `io::take_log()` after running to see what's still unhandled.

pub mod clock;
pub mod cmos;
pub mod ide;
pub mod io;
pub mod ne2k_pci;
pub mod net_bridge;
pub mod packet_net;
pub mod pci;
pub mod pit;
pub mod stubs;
pub mod uart;
pub mod virtio;

/// P0.4a: Global timer suppression flag. When set, tick_timers
/// returns immediately without firing PIT or APIC timers.
static TIMER_SUPPRESSED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Suppress all hardware timer ticks (PIT + APIC).
pub fn suppress_timers(suppress: bool) {
    TIMER_SUPPRESSED.store(suppress, std::sync::atomic::Ordering::Relaxed);
}

/// Are timers currently suppressed?
pub fn timers_suppressed() -> bool {
    TIMER_SUPPRESSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Called from v86-host-shim's `run_hardware_timers` hostcall once per
/// main_loop iteration. Drives the PIT and returns the ms until the
/// next expected timer event (currently only used as a hint).
pub fn tick_timers(now_ms: f64) -> f64 {
    if TIMER_SUPPRESSED.load(std::sync::atomic::Ordering::Relaxed) {
        return 100.0; // Return large interval — no timer to fire
    }
    let pit_next = pit::tick(now_ms);
    let apic_next = v86_core::cpu::apic::apic_timer(now_ms);
    if apic_next < pit_next { apic_next } else { pit_next }
}

/// Called once from v86-component before the CPU starts executing.
pub fn init(guest_memory_size: u32) {
    cmos::init(guest_memory_size);
    stubs::fwcfg_set_ram_size(guest_memory_size);
    pci::init();
    virtio::init();
    virtio::register_pci_devices();
}

/// Process virtio queues.  Called once per main_loop iteration
/// alongside tick_timers.
///
/// # Safety
///
/// `mem` must point to valid guest RAM.
pub unsafe fn tick_virtio(mem: *mut u8) {
    virtio::tick(mem);
}
