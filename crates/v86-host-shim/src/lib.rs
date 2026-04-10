//! Link-time stubs for every `extern "C"` symbol v86-core imports.
//!
//! v86-core is a rlib with three categories of unresolved externals:
//!
//! 1. ~16 "hostcalls" that upstream expects a JS embedder to supply
//!    (port I/O, MMIO fallback, timers, RNG, halt/idle, `call_indirect1`).
//! 2. The Berkeley SoftFloat C library (~16 extF80M_* functions plus
//!    3 `static mut` globals), which upstream links as softfloat.o built
//!    from lib/softfloat/.
//! 3. Four zstd C functions for decompressing saved-state snapshots.
//!
//! All three are stubbed here so v86-component can link as a wasip2
//! component. Every stub either `unreachable!()`s or returns a safe
//! default; nothing below is functional yet. Real implementations will
//! replace these module by module as the emulation slices come online:
//!
//! * cpu_hostcalls -> routed into a Rust device model (PIT, RTC, UART, etc.)
//! * softfloat_stubs -> replaced by softfloat.o built from lib/softfloat/
//!   via a wasi-sdk build script (x87 precision requires real SoftFloat)
//! * zstd_stubs -> either kept as stubs (snapshots disabled) or replaced
//!   with a pure-Rust ruzstd wrapper
//!
//! Port I/O now delegates to v86-devices::io, which records every access
//! against a running log. The crate is no longer `no_std` because
//! v86-devices uses std::sync::Mutex for the log table.

pub mod cpu_hostcalls;
mod debug_stubs;
mod softfloat_stubs;
mod zstd_stubs;

/// Force the linker to pull in every stub module. Called by v86-component's
/// main before any emulation work; without a reference the rlib's objects
/// are dead-stripped and the extern imports in v86-core go unresolved.
pub fn link_all_stubs() {
    cpu_hostcalls::link();
    debug_stubs::link();
    softfloat_stubs::link();
    zstd_stubs::link();
}
