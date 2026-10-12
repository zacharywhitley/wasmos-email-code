//! ADR-0029 abstraction-side satisfiers for the ADR-0004 Layer-1
//! primitives `host:onnx-runtime/runtime@0.1.0` and
//! `host:tvm-runtime/runtime@0.1.0`.
//!
//! Migrated 2026-10-11 (Session 1 of the cognition ADR-0029 arc).
//! Both halves (TVM + ONNX) are now `#[host_iface(sync)]`-based —
//! the TVM half is implemented in-crate; the ONNX half is a thin
//! re-export of the sibling [`wasmos_host_primitives::onnx`]
//! abstraction (which has no wasmtime dependency of its own). This
//! crate's `-w48` suffix is retained per ADR-0029 §25 crate-name-
//! immutability but no longer carries any `wasmtime::component::
//! bindgen!` output.
//!
//! ## Wiring (post-migration)
//!
//! Abstraction-side consumers register handlers on a `HostImports`:
//!
//! ```ignore
//! use wasmos_host_primitives_w48::{tvm::TvmRuntimeHost, onnx::HostOrtRuntime};
//! use wasmos_runtime_api::HostImports;
//!
//! let imports = HostImports::new();
//! let imports = TvmRuntimeHost::new().install_on(imports);
//! let imports = HostOrtRuntime::new().install_on(imports);
//! ```
//!
//! Raw-wasmtime consumers bridge the same handlers onto their
//! linker via the escape-hatch:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_runtime_select::sync_bridge_resource::install_host_call;
//!
//! install_host_call::<HostState>(
//!     engine, linker, component,
//!     wasmos_host_primitives_w48::tvm::INTERFACE_NAME,
//!     Arc::new(TvmRuntimeHost::new()),
//! )?;
//! install_host_call::<HostState>(
//!     engine, linker, component,
//!     wasmos_host_primitives_w48::onnx::INTERFACE_NAME,
//!     Arc::new(HostOrtRuntime::new()),
//! )?;
//! ```

pub mod onnx;
pub mod tvm;

pub use onnx::{HostOrtRuntime, OrtSession, OrtSessionResource, INTERFACE_NAME as ONNX_RUNTIME_IFACE};
pub use tvm::{TvmHostSession, TvmRuntimeHost, INTERFACE_NAME as TVM_RUNTIME_IFACE};
