//! `wasi:clocks/monotonic-clock@0.2` and `wasi:clocks/wall-clock@0.2`
//! implemented over `wasip2:host/primitives`.
//!
//! ## Shape proof
//!
//! This crate is the smallest useful test of the wasi-p2-rs sandwich.
//! Its extern-C exports are what the Endive shim calls in the smoke
//! test in `adapters/endive/src/test/java`. Every function here is a
//! straight bounce into a single host primitive, so if a build change
//! silently drops the wasip2_host import from the produced .wasm the
//! Java test fails loudly.
//!
//! When wit-bindgen / cabi-realloc integration lands, the exports here
//! grow to include the CM-shaped `wasi:clocks/*` names. The
//! `#[no_mangle]` extern-C names remain as a stable ABI for the
//! shape-proof test.

use wasi_p2_common::host_primitives;

// -----------------------------------------------------------------------------
// monotonic-clock
// -----------------------------------------------------------------------------

/// `wasi:clocks/monotonic-clock.now() -> instant`
///
/// Guaranteed non-decreasing on any single host session.
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_now() -> u64 {
    unsafe { host_primitives::clock_monotonic_now_ns() }
}

/// `wasi:clocks/monotonic-clock.resolution() -> duration`
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_resolution() -> u64 {
    unsafe { host_primitives::clock_monotonic_resolution_ns() }
}

// -----------------------------------------------------------------------------
// wall-clock
// -----------------------------------------------------------------------------

/// `wasi:clocks/wall-clock.now() -> datetime` — returned here as raw
/// nanoseconds since the Unix epoch. Splitting into `(seconds, nanos)`
/// for the CM lowering is a wit-bindgen-generated concern.
#[no_mangle]
pub extern "C" fn wasi_clocks_wall_now() -> u64 {
    unsafe { host_primitives::clock_wall_now_ns() }
}

/// `wasi:clocks/wall-clock.resolution() -> datetime` — most hosts have
/// nanosecond wall-clock resolution; the scaffold reports 1 ns. When a
/// dedicated primitive lands this becomes another host call.
#[no_mangle]
pub extern "C" fn wasi_clocks_wall_resolution() -> u64 {
    1
}
