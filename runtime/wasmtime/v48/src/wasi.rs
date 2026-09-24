//! Explicit engine-specific escape hatch for consumers that own
//! their own [`wasmtime::component::Linker`] and need to install
//! WASI onto it without going through the wasmos-runtime-api
//! `Runtime::instantiate` path.
//!
//! This is the honest §23 shape from
//! `docs/design/wasmos-api-redesign/` — consumers who need to
//! wire a raw `wasmtime_wasi::p2::add_to_linker_{async,sync}` on a
//! Linker they own (sqlink-host's compose_provider, ducklink-runtime's
//! extension.rs, and their peers) get a portable
//! [`WasiEnvironment`]-shaped input to feed into the wasmtime
//! machinery — instead of importing `wasmtime_wasi::WasiCtxBuilder`
//! directly and rebuilding every knob mapping by hand.
//!
//! ## Escape-hatch policy
//!
//! Per §23 of the redesign doc:
//! 1. Using this module MUST be marked as sacrificing portability
//!    — a wasmos consumer that uses [`build_wasi_ctx`] cannot pretend
//!    to be engine-independent. This is why the module name is
//!    `wasi` (a wasmtime-family concept) rather than something
//!    generic — the import site says exactly what's happening.
//! 2. No `wasmos-*` crate that isn't an engine adapter may depend
//!    on this module.
//! 3. SQLite/DuckDB wasmos services SHOULD NOT use it. When the
//!    core `Runtime::instantiate` path suffices, prefer it.
//! 4. Escape-hatch usage should be tracked. A grep for
//!    `wasmos_runtime_wasmtime_v48::wasi::build_wasi_ctx` inventories
//!    every remaining leak site.
//! 5. Repeated use by the same shape of workload is evidence of a
//!    missing wasmos-runtime-api abstraction. Feed such findings
//!    back into the design doc.

use wasmos_runtime_api::{RuntimeResult, WasiEnvironment};
use wasmtime_wasi::WasiCtx;

/// Build a wasmtime-wasi [`WasiCtx`] from a portable
/// [`WasiEnvironment`]. Applies every wasmos-side knob the
/// full `Runtime::instantiate` path applies (stdio, preopens,
/// env, args, inherit-network, inherit-ip-name-lookup, http
/// filter, socket allowlist opt-in) via the same internal
/// builder used by the adapter's own store construction —
/// consumers get the same behaviour they would get had they
/// gone through `Runtime::instantiate`.
///
/// The socket-allowlist knob is NOT exposed here — consumers
/// who need per-instance socket filtering should build the
/// full `ExecutionContext` and instantiate through
/// [`wasmos_runtime_api::Runtime`] instead of the escape hatch.
///
/// # Failure
///
/// Bubbles up any [`RuntimeResult`] failure from the underlying
/// `WasiCtxBuilder` — typically a preopen path that fails to
/// canonicalise on the host filesystem.
pub fn build_wasi_ctx(env: &WasiEnvironment) -> RuntimeResult<WasiCtx> {
    crate::host_state::build_wasi_ctx_for_wrapper(Some(env))
}

/// Default (fully-sandboxed) WASI context — no stdio inherited,
/// no preopens, no env, no args, no network. Equivalent to
/// [`build_wasi_ctx`] with [`WasiEnvironment::sandboxed`] but
/// avoids the intermediate construction.
pub fn build_default_wasi_ctx() -> RuntimeResult<WasiCtx> {
    crate::host_state::build_wasi_ctx_for_wrapper(None)
}
