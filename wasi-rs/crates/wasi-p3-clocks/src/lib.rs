//! `wasi:clocks@0.3.0` (monotonic-clock + system-clock) implemented
//! over `wasip2:host/primitives` + `wasmos:runtime/timers`.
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
//! - `wait-until` / `wait-for` are `async func`s in the WIT. They
//!   route through the `wasmos:runtime/timers` capability (§5.4
//!   signoff — sleep at the wasmos:runtime layer, not host-primitives).
//!   Adapters that back the timers cap with a real sleep make these
//!   block; adapters that stub it return immediately.

use wasi_p2_common::host_primitives;

// wit-bindgen import for the wasmos:runtime/timers capability. Only
// enables real bindings when compiling to wasm — on host builds
// (unit tests, IDE checks) the timers module is a no-op alias so
// the extern-C wait_* bodies fall back to immediate-return.
#[cfg(target_family = "wasm")]
mod bindings {
    #![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
use bindings::wasmos::runtime::timers;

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
/// Routes through `wasmos:runtime/timers.wait-until-nanos`. Adapters
/// that back the timers cap with a real sleep make this block; stubbed
/// adapters return immediately with an unsupported error, which we
/// swallow (the extern-C signature is `-> ()`).
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_wait_until(when: u64) {
    #[cfg(target_family = "wasm")]
    let _ = timers::wait_until_nanos(when);
    #[cfg(not(target_family = "wasm"))]
    let _ = when;
}

/// `wasi:clocks/monotonic-clock.wait-for: async func(how-long: duration)`.
///
/// Same pattern as `wait-until`, via `timers.wait-for-nanos`.
#[no_mangle]
pub extern "C" fn wasi_clocks_monotonic_wait_for(how_long: u64) {
    #[cfg(target_family = "wasm")]
    let _ = timers::wait_for_nanos(how_long);
    #[cfg(not(target_family = "wasm"))]
    let _ = how_long;
}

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
