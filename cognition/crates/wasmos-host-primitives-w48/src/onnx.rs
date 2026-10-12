//! ADR-0029 abstraction-side satisfier for `host:onnx-runtime/
//! runtime@0.1.0`.
//!
//! Migrated 2026-10-11 (Session 1 of the cognition ADR-0029 arc,
//! ONNX half) from `wasmtime::component::bindgen!` to a re-export
//! of the sibling [`wasmos_host_primitives::onnx`] abstraction. The
//! crate's `-w48` suffix is retained per ADR-0029 §25
//! crate-name-immutability but it no longer carries any wasmtime
//! bindgen output — the entire ORT surface lives in the sibling
//! abstraction crate, which has no wasmtime dependency.
//!
//! Raw-wasmtime consumers that used to call `add_onnx_runtime_to_
//! linker(linker, |s| &mut s.ort_table)` now install the handler
//! via the escape-hatch bridge:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_host_primitives_w48::onnx::{HostOrtRuntime, INTERFACE_NAME};
//! use wasmos_runtime_select::sync_bridge_resource::install_host_call;
//!
//! let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
//!     Arc::new(HostOrtRuntime::new());
//! install_host_call::<HostState>(engine, linker, component, INTERFACE_NAME, handler)?;
//! ```

pub use wasmos_host_primitives::onnx::*;

/// Legacy alias so old call-sites that reach for `OrtSession`
/// still compile against the new abstraction-side marker name.
pub type OrtSession = OrtSessionResource;

/// Legacy module alias so bindgen-style call-sites of the form
/// `with: { "host:onnx-runtime/runtime": wasmos_host_primitives_w48::onnx::runtime }`
/// still resolve. Only the WIT TYPES are re-exported here — the
/// generated `Host` / `HostSession` traits and `add_to_linker`
/// helper are gone. Call-sites using the `with:` substitution
/// should drop it and satisfy the import via the bridge-pattern
/// shown in the module doc.
pub mod runtime {
    pub use super::{
        Dim, ElementType, ExecutionProvider, NamedTensor, OrtRuntimeError as RuntimeError,
        OrtSessionResource as Session, SessionOptions, Tensor, TensorData, TensorSchema,
    };
}
