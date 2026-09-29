//! The single `bindgen!` invocation for the zerofs-component world.
//!
//! Migrated 2026-09-28 from `wasmtime::component::bindgen!` to
//! `wasmos_runtime_bindgen_macro::bindgen!` per the wasmos-bindgen arc
//! (Slice 7). The emitted code goes through `Instance::call_export`
//! with Value marshalling — no direct wasmtime types cross the API
//! boundary.
//!
//! Previously the wasmtime version used a `with:` clause to identity-
//! bridge the guest's exported wasi:io/streams etc with wasmtime-wasi's
//! own bindings and to remap compression-provider resource types to
//! consumer state. Neither is needed here:
//!
//! - The adapter (wasmtime-v48 under `wasmos-runtime-select`) auto-
//!   wires the WASI 0.2 host set when `ExecutionContext.wasi.is_some()`,
//!   so the guest's WASI imports resolve without an explicit
//!   type-identity bridge.
//! - Resource types are opaque `Resource<T>` handles under wasmos
//!   (Slice 4); the compression/AEAD hosts look up their per-handle
//!   state from `ExecutionContext.consumer_state` on each call.

wasmos_runtime_bindgen_macro::bindgen!({
    path: "../guest/wit",
    world: "zerofs-component",
});
