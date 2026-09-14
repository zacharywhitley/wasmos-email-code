//! Sleep primitive.
//!
//! # Phase 2 status
//!
//! The `wasmos:runtime/timers` capability now exists (WIT contract landed
//! at wasmos/wit/deps/wasmos-runtime/timers.wit). All four adapters
//! (adapter-wasmtime / adapter-wamr / adapter-js / adapter-wasm-cm) export
//! it, but currently return `Unsupported` — each backend needs its own
//! host-side sleep primitive to make it real:
//!
//! - **adapter-wasmtime** needs a new `host:wasmtime/timers` WIT with
//!   `sleep-for-nanos` (routes to `tokio::time::sleep` in wasmos-runtime).
//! - **adapter-js** routes to `setTimeout` + Promise; needs a host:js
//!   sleep binding.
//! - **adapter-wamr** needs a host:wamr sleep binding.
//! - **adapter-wasm-cm** delegates to whichever adapter is composed
//!   beneath it.
//!
//! # This crate's role
//!
//! `wasi-p3-async` is an rlib — it can't independently import a WIT
//! interface. Consumer cdylibs (each wasi-p3-* crate that uses async
//! sleep) declare `import wasmos:runtime/timers@0.2.0` in their own
//! `world.wit`; wit-bindgen generates the extern C bindings; `wait_for_nanos`
//! below is a placeholder that consumers can swap for the generated call
//! by re-exporting through their own bindings module.
//!
//! Until a p3 crate consumer wires this end-to-end, [`wait_for_nanos`]
//! remains an immediate-return facade. Real timing arrives once (a) an
//! adapter grows a working sleep impl AND (b) a p3 crate wires the
//! generated wit-bindgen extern.

/// Wait for `_nanos` nanoseconds. Currently returns immediately — see the
/// module docstring for the Phase 2 status and consumer-wiring approach.
pub async fn wait_for_nanos(_nanos: u64) {
    // Immediate return. Real timing lands when a consumer cdylib imports
    // wasmos:runtime/timers via its own world.wit and threads the generated
    // call through this facade (or replaces it entirely).
}
