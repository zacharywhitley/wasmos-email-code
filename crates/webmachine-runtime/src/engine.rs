//! wasmtime `Engine` construction.
//!
//! Kept separate from `runtime.rs` so Phase 2 can flip
//! `async_support(true)` (needed for async host bindings) in exactly
//! one place — without touching the runtime's public methods or the
//! integration tests.

use anyhow::Context;
use wasmtime::{Config, Engine};

/// Build the wasmtime `Engine` used by [`crate::Runtime`].
///
/// Phase 1 uses fully synchronous host bindings.  wasmtime 45's
/// `Config::async_support` is deprecated (async-vs-sync is now a
/// per-instantiation choice via `bindings::sync::Command` vs
/// `bindings::Command`), so this function only sets the two flags
/// that still matter here: enabling the component model and choosing
/// Cranelift's optimisation level.
///
/// Kept separate from `runtime.rs` so Phase 2 can add any async-side
/// engine flags (worker-thread counts for `component-model-async`,
/// GC configuration, etc.) in exactly one place — without touching
/// the runtime's public methods or the integration tests.
pub(crate) fn build_engine() -> anyhow::Result<Engine> {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .cranelift_opt_level(wasmtime::OptLevel::Speed)
        .consume_fuel(false);

    // `wasmtime::Error` deliberately does NOT implement
    // `std::error::Error` (see the "our hands are tied here" comment
    // in wasmtime-internal-core), so `.context()` from anyhow's
    // blanket impl doesn't apply.  Convert first, then decorate.
    Engine::new(&config)
        .map_err(anyhow::Error::from)
        .context("build wasmtime engine")
}
