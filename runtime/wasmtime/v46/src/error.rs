//! Minimal error-mapping helpers ported from the v48 adapter.
//!
//! v46 currently ships only the sync bridges (`sync_bridge`,
//! `sync_bridge_resource`, `sync_export_bridge`), so this module
//! only exposes the specific error-mapping functions those bridges
//! call. When the full [`wasmos_runtime_api::Runtime`] impl lands on
//! v46, port the rest of v48's `error.rs` verbatim.

use wasmos_runtime_api::error::InstantiationError;
use wasmos_runtime_api::RuntimeError;

/// Map a wasmtime instantiation failure into
/// [`wasmos_runtime_api::RuntimeError::Instantiation`]. Preserves the
/// wasmtime error message without leaking the wasmtime error type
/// across the crate's public API.
pub(crate) fn instantiation(err: wasmtime::Error) -> RuntimeError {
    RuntimeError::Instantiation(InstantiationError::new(err.to_string()))
}
