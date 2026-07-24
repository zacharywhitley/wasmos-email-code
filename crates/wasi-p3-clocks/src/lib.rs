//! `wasi:clocks@0.3.0` (monotonic-clock + system-clock) implemented
//! over `wasip2:host/primitives`.
//!
//! Shape-proof shim. See `wasi-p2-clocks` for the module docs on this
//! layer's role in the sandwich.
//!
//! ## Differences from wasi:clocks@0.2
//!
//! - `resolution` renamed to `get-resolution`.
//! - Monotonic reads return a `mark` (still `u64` ns); the value name
//!   changed but the wire is identical.
//! - `wall-clock` was renamed to `system-clock` and its return type
//!   became a `record instant { seconds: s64, nanoseconds: u32 }`
//!   instead of raw `u64` ns. The two fields are surfaced as separate
//!   extern-C accessors here; wit-bindgen's -cm wrapper composes them
//!   into the record.
//! - `wait-until` / `wait-for` are `async func`s. Host-primitives has
//!   no sleep primitive; the wrappers return immediately (§5.4 signoff
//!   defers real async coordination to the guest side).

use wasi_p2_common::host_primitives;

// -----------------------------------------------------------------------------
// monotonic-clock
// -----------------------------------------------------------------------------

/// `wasi:clocks/monotonic-clock.now() -> mark`
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_now() -> u64 {
    unsafe { host_primitives::clock_monotonic_now_ns() }
}

/// `wasi:clocks/monotonic-clock.get-resolution() -> duration`
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_get_resolution() -> u64 {
    unsafe { host_primitives::clock_monotonic_resolution_ns() }
}

/// `wasi:clocks/monotonic-clock.wait-until: async func(when: mark)`.
///
/// Immediately-resolving: host-primitives has no sleep leaf, so we
/// return without blocking. When a `host_sleep_until_ns` primitive
/// lands, this becomes a real bounce.
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_wait_until(_when: u64) {}

/// `wasi:clocks/monotonic-clock.wait-for: async func(how-long: duration)`.
///
/// Same immediate-return as `wait-until`.
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_wait_for(_how_long: u64) {}

// -----------------------------------------------------------------------------
// system-clock
// -----------------------------------------------------------------------------

/// `wasi:clocks/system-clock.now() -> instant.seconds`
///
/// The wasip2 `clock_wall_now_ns` primitive returns Unix-epoch
/// nanoseconds as u64; we synthesize the `instant` record by
/// splitting into seconds and nanoseconds. This accessor returns the
/// seconds component (signed to match `s64` in the WIT even though
/// values are non-negative for post-epoch times).
#[no_mangle]
pub extern "C" fn wasi_clocks_system_now_seconds() -> i64 {
    let ns = unsafe { host_primitives::clock_wall_now_ns() };
    (ns / 1_000_000_000) as i64
}

/// `wasi:clocks/system-clock.now() -> instant.nanoseconds`
#[no_mangle]
pub extern "C" fn wasi_clocks_system_now_nanoseconds() -> u32 {
    let ns = unsafe { host_primitives::clock_wall_now_ns() };
    (ns % 1_000_000_000) as u32
}

/// `wasi:clocks/system-clock.get-resolution() -> duration`
///
/// Reports 1 ns until a dedicated wall-clock resolution primitive
/// lands. Mirrors the wasi-p2-clocks scaffold.
#[no_mangle]
pub extern "C" fn wasi_clocks_system_get_resolution() -> u64 {
    1
}
