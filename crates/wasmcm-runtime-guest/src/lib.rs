//! WasmCM runtime, packaged as a `cdylib` for `wasm32-unknown-unknown`.
//!
//! This crate is the guest half of the WasmCM story: the portable
//! runtime ([`wasmcm_runtime`], [`wasmcm_parser`], [`wasmcm_validator`],
//! [`wasmcm_canonical`], [`wasmcm_host_api`]) compiled into a single
//! `.wasm` module a host loader can drop into any core-Wasm engine.
//!
//! Two contracts sit at the module boundary:
//!
//! 1. **Guest exports (`wasmcm_*`).** Any embedder — Endive, WAMR,
//!    Wasmtime, V8, WebAssembly.sh, ... — calls into the runtime via
//!    these functions to parse components, instantiate them, and drive
//!    exports. See [`exports`]. The dispatcher-frame v1 wire format
//!    (`docs/dispatcher-frame.md`) is honoured for the
//!    `wasmcm_alloc` / `wasmcm_free` / `wasmcm_dispatch` trio.
//! 2. **Host imports (`env::host_*`).** The runtime calls back out
//!    through the [`wasmcm:host/core-engine`](../../../wit/core-engine.wit)
//!    interface. Each embedder implements those primitives in its own
//!    host language (Java for Endive; Rust for wasmtime; ...). See
//!    [`host_imports`].
//!
//! The glue between them is [`host_engine::HostEngineWasm`], a
//! [`wasmcm_host_api::HostEngine`] implementation whose method bodies
//! turn into calls to the extern imports declared in [`host_imports`].
//! Once wired, [`wasmcm_runtime::Runtime`] runs unchanged: it does not
//! know anything about the C ABI, only that it has a `HostEngine`.
//!
//! # Building
//!
//! ```sh
//! cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
//! ```
//!
//! Artifact:
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`.
//!
//! # Onboarding a new core engine
//!
//! See `docs/engine-onboarding.md`.
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. Ships its
//! own dispatch-scratch stack ([`allocator`]) but delegates the
//! global allocator and panic handler to whatever the crate graph
//! already supplies — `thiserror` transitively brings a tiny `std`
//! slice on `wasm32-unknown-unknown` which is enough for both. That
//! transitive `std` is the reason this crate does NOT set its own
//! `#[global_allocator]` or `#[panic_handler]`: doing so races the
//! lang items `std` also defines and fails to link with
//! `error[E0152]: found duplicate lang item`.
//!
//! When a future milestone drops `thiserror` for a hand-rolled
//! `core::error::Error` shim, restore the `#[global_allocator]` +
//! `#[panic_handler]` blocks the git history at the commit that adds
//! this crate.
//!
//! The workspace-level `unsafe_code = "deny"` lint is overridden in
//! this crate's manifest — the C ABI boundary needs `unsafe`
//! everywhere by construction.

#![no_std]
#![cfg_attr(target_arch = "wasm32", allow(clippy::missing_panics_doc))]

extern crate alloc;

pub mod allocator;
// Codec moved to the standalone `wasmcm-value-codec` crate (2026-09-06)
// so native embedders (adapter-wasmtime, compose-dynlink-adapter,
// other wasmos runtime guests) can lift/lower structured values
// through the wasmos:runtime `v-canonical` channel using the same
// wire format the runtime-guest consumes at export dispatch time.
// Re-exported at the old path for consumers already importing
// `wasmcm_runtime_guest::codec`.
pub use wasmcm_value_codec::codec;
pub mod diag;
pub mod dispatch;
pub mod exports;
pub mod host_engine;
pub mod host_func_registry;
pub mod host_imports;
pub mod precompiled_registry;
pub mod runtime_state;
// ADR-008 §Decision — wit-bindgen guest-role scaffold exporting the
// `wasmos:host/embedder@0.1.0` WIT world alongside the raw externs.
// Additive; the raw externs stay unchanged for existing embedders.
pub mod wit_bindings;

// Re-export the runtime types the exports use.
pub use host_engine::HostEngineWasm;
pub use runtime_state::{
    ComponentHandle, HostProviderEntry, HostProviderHandle, InstanceHandleGuest, RuntimeState,
    ABI_VERSION,
};
