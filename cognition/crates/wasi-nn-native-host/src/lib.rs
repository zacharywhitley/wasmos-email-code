//! `wasi-nn-native-host` (library face) — reusable primitive registrar
//! for embedders who want the trilateral+ satisfier set on their own
//! wasmtime Linker without shipping the CLI shell.
//!
//! ## What you get
//!
//! - [`add_all_wasi_nn_primitives`] — one call registers
//!   `host:executorch-runtime`, `host:onnx-runtime`, `host:tvm-runtime`,
//!   `host:litert-runtime`, `wasmos:image`, and `host:graph-loader`
//!   on a wasmtime Linker. Caller-provided accessor closures let the
//!   Linker reach into whatever HostState struct the embedder holds.
//! - [`install_artifact_service_abstraction`] — separately installs
//!   the wasmos ADR-0029 abstraction-side satisfier for
//!   `host:artifact-service`. Split out from `add_all_wasi_nn_primitives`
//!   because as of wasmos v0.3.0 the crate's wasmtime bindgen path is
//!   retired; the abstraction handler is bridged onto the linker via
//!   `wasmos_runtime_select::sync_bridge_resource::install_host_call`,
//!   which requires a `Component` reference (so it must be called AFTER
//!   `Component::from_file` and BEFORE `Linker::instantiate_pre`).
//! - [`HostState`] + [`build_host_state`] — cognition's own HostState
//!   shape + a builder, for embedders happy to reuse it.
//!
//! ## What the CLI binary does with this
//!
//! `src/main.rs` (the `wasi-nn-native-host` bin) is a thin CLI shell
//! over these library entry points — it parses argv, calls
//! `build_host_state`, calls `add_all_wasi_nn_primitives`, then runs
//! the composed wasm's `wasi:cli/run.run()`. Embedders can either use
//! the bin directly or wire the library into their own host binary.
//!
//! ## Scope in v0.1
//!
//! Public surface tracks the exact set of primitives cognition's own
//! wasi-nn-native-host registers today (docs/wasi-nn-native-lanes.md).
//! A future embedder that wants a subset (e.g. ExecuTorch-only) can
//! call the individual crate-level `add_*_to_linker` fns directly
//! from `executorch-runtime-native` / `wasmos-host-primitives-w48` /
//! etc — this crate's aggregate call is a convenience for the
//! "all four wasi:nn runtimes" default.

// Native-only. The bin gates the same way; the library follows suit
// so `cargo build --target wasm32-wasip1 --workspace` stays green.

#[cfg(not(target_family = "wasm"))]
mod native;

// Public so `bindgen!`-generated code that references
// `crate::model_store_stub::ArtifactStub` resolves. Consumers should
// call the primitive through [`add_all_wasi_nn_primitives`] instead of
// touching the stub types directly.
#[cfg(not(target_family = "wasm"))]
pub mod model_store_stub;

#[cfg(not(target_family = "wasm"))]
pub use native::{
    HostState, add_all_wasi_nn_primitives, build_host_state,
    build_host_state_default, install_artifact_service_abstraction,
};
