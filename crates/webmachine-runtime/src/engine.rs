//! wasmtime `Engine` construction.
//!
//! Kept separate from `runtime.rs` so Phase 3 (cancellation policy,
//! memory tuning per-cell, GC config) can lay in additional options
//! in exactly one place without touching the runtime's public
//! methods or the integration tests.

use anyhow::Context;
use wasmtime::{Config, Engine};

/// Build the wasmtime `Engine` used by [`crate::Runtime`].
///
/// Phase 2 wants:
///
/// * `wasm_component_model(true)` — every guest we run is a
///   component.
/// * async execution — bindgen was flipped to `async: true` in
///   `host.rs`, so the engine MUST be able to enter async fibers.
///   wasmtime 45's `Config::async_support` is deprecated (async is
///   now decided per-bindings), so we just don't need to set it —
///   but we DO set `wasm_component_model_async(false)` explicitly to
///   pin ourselves to wasip2-shape async, not wasip3 streams/futures.
/// * `epoch_interruption(true)` — Phase 3 will use
///   `engine.increment_epoch()` to force-cancel hung guests.  We
///   enable the machinery now (per-store deadline is set to
///   `u64::MAX` in `runtime.rs` so nothing actually triggers) so the
///   Phase 3 flip is a one-line change.
/// * `memory_reservation` / `memory_guard_size` — the pathfinder
///   guest is tiny (<100 KiB) but the runtime crate is downstream's
///   generic wasmtime entrypoint, and a runaway cli-tool should trap
///   on capacity rather than OOM the host.  64 MiB reservation is
///   plenty for wasip2 std + our example guests; 2 MiB guard catches
///   accidental unbounded loads.
pub(crate) fn build_engine() -> anyhow::Result<Engine> {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        // NOTE: `Config::wasm_component_model_async(false)` would be
        // the explicit "pin to wasip2 async shape" call, but it's
        // gated on the `component-model-async` feature we deliberately
        // don't enable — wasip3 stream/future support in wasmtime 45
        // is documented as "unstable ground" (memory:
        // wasip3-migration), so we prefer to keep the feature (and
        // its API) off the compile surface entirely.  The default is
        // false anyway.
        .cranelift_opt_level(wasmtime::OptLevel::Speed)
        .consume_fuel(false)
        // Groundwork for the Phase 3 cancellation policy.  Cheap when
        // no one bumps the epoch — a per-store `set_epoch_deadline(
        // u64::MAX)` in `runtime.rs` prevents accidental interruption
        // until Phase 3 wires an epoch-bumper thread.
        .epoch_interruption(true)
        // Bound host RSS from a runaway guest.  Phase 3 will likely
        // want these tunable per-cell; expose the same shape when
        // that ships.
        .memory_reservation(64 * 1024 * 1024)
        .memory_guard_size(2 * 1024 * 1024);

    // `wasmtime::Error` deliberately does NOT implement
    // `std::error::Error` (see the "our hands are tied here" comment
    // in wasmtime-internal-core), so `.context()` from anyhow's
    // blanket impl doesn't apply.  Convert first, then decorate.
    Engine::new(&config)
        .map_err(anyhow::Error::from)
        .context("build wasmtime engine")
}
