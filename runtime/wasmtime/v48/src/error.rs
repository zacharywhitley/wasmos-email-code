//! Error translation between wasmtime 48 and `wasmos_runtime_api`
//! (ADR section 16).
//!
//! `wasmtime::Error` NEVER crosses the adapter boundary. Every fallible
//! wasmtime call in this crate maps through the helpers below into a
//! [`wasmos_runtime_api::RuntimeError`] variant. Runtime-specific
//! diagnostic detail is preserved in the
//! [`wasmos_runtime_api::error::RuntimeInternalError`] arm without
//! leaking the underlying type.

use std::borrow::Cow;

use wasmos_runtime_api::error::{CompilationError, InstantiationError, RuntimeInternalError};
use wasmos_runtime_api::{RuntimeError, RuntimeResult};

/// Translate a wasmtime error into a [`RuntimeError::Compilation`].
/// Used at every `Component::from_binary`, `Component::from_file`,
/// `Component::deserialize` call site — the whole compilation surface.
pub(crate) fn compilation(err: wasmtime::Error, anchor: Option<String>) -> RuntimeError {
    // Preserve the anyhow error chain — the top-level wasmtime
    // message alone ("failed to parse WebAssembly module") is
    // generic; the Caused-by chain names the actual parser
    // rejection (invalid leading byte, canon-names offset,
    // component-model version tag, …). `{:#}` renders the chain.
    let mut e = CompilationError::new(format!("{err:#}"));
    if let Some(a) = anchor {
        e = e.with_anchor(a);
    }
    RuntimeError::Compilation(e)
}

/// Translate a wasmtime error into a [`RuntimeError::Instantiation`].
/// Used at `Store::new` + `Linker::instantiate` + `*Pre::instantiate`
/// call sites.
pub(crate) fn instantiation(err: wasmtime::Error) -> RuntimeError {
    RuntimeError::Instantiation(InstantiationError::new(err.to_string()))
}

/// Wasmtime-internal-shaped catchall. When none of the more specific
/// arms applies (a config-time engine construction failure, an
/// unexpected internal), map here — this preserves the wasmtime error
/// message and codes without leaking the type.
pub(crate) fn internal(err: wasmtime::Error, code: Option<&'static str>) -> RuntimeError {
    // Trap-classification pre-pass: wasi:cli/exit.exit (and legacy
    // wasi_snapshot_preview1::proc_exit) surface as an `I32Exit`
    // wasmtime error. That's NOT a real trap — it's how wasip1/p2
    // signal normal termination. Recover the exit code and route it
    // to the `RuntimeError::WasiExit` variant so consumers can catch
    // it without downcasting a wasmtime-specific type.
    if let Some(exit) = err.downcast_ref::<wasmtime_wasi::I32Exit>() {
        return RuntimeError::WasiExit(exit.0);
    }
    // ADR-0029 Phase 6.5.e Session D refresh (2026-09-02):
    // format alt (`{:#}`) walks the anyhow-style source chain,
    // preserving epoch-deadline-callback trap messages and other
    // nested causes that plain `to_string()` would drop. Girder's
    // `classify_wasmos_failure` relies on the callback's trap
    // string reaching the top-level RuntimeError::Internal message.
    RuntimeError::Internal(RuntimeInternalError {
        runtime: Cow::Borrowed("wasmtime"),
        code: code.map(|c| c.to_string()),
        message: Cow::Owned(format!("{err:#}")),
    })
}

/// Same shape as [`internal`] but takes a pre-formatted message —
/// useful when the source error type isn't a `wasmtime::Error`
/// (e.g. wasi-http's own `Error` enum, http_body decode errors).
pub(crate) fn internal_msg(message: String, code: &'static str) -> RuntimeError {
    RuntimeError::Internal(RuntimeInternalError {
        runtime: Cow::Borrowed("wasmtime"),
        code: Some(code.to_string()),
        message: Cow::Owned(message),
    })
}

/// Adapter-level convenience: run a fallible closure that returns
/// `wasmtime::Result<T>`, mapping the error through
/// [`internal`] with a static code tag. Used mostly for engine
/// construction, where a wasmtime error genuinely doesn't fit any
/// other taxonomy arm.
pub(crate) fn map_internal<T>(result: wasmtime::Result<T>, code: &'static str) -> RuntimeResult<T> {
    result.map_err(|e| internal(e, Some(code)))
}
