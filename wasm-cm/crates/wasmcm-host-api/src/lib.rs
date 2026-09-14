//! Rust bindings for the `wasmcm:host/core-engine` WIT interface.
//!
//! Hand-written to match [`wit/core-engine.wit`](../../../wit/core-engine.wit).
//! The interface has six resource kinds and roughly 38 operations
//! (24 "primitives" from ADR-002 plus 14 typed memory load/store
//! helpers); at that scale hand-written bindings are simpler than
//! generated ones and let us stay `no_std` and dependency-light
//! (only `thiserror`, and even that is optional at the derive site).
//!
//! # Consumers
//!
//! - `wasmcm-runtime` (the portable runtime) — programs against
//!   [`HostEngine`] and never sees engine-specific types.
//! - Engine adapters (`adapters/mock`, `adapters/wasmtime-core`,
//!   `adapters/endive/...`) — implement [`HostEngine`] and the
//!   dispatcher-frame helpers.
//!
//! # Boundary rules (from ADR-002)
//!
//! 1. **No Component Model concepts.** No WIT, no canon, no CM
//!    resources, no own/borrow, no post-return, no CM type identity.
//!    The types in this crate are strictly core-Wasm shapes.
//! 2. **No raw pointers.** Every host reference is an opaque
//!    generation-checked [`Handle`], see the [`handle`] module.
//! 3. **Six resource kinds.** Module, instance, function, memory,
//!    table, global — one Rust newtype (via `Handle<K>`) per kind.
//! 4. **Enumerated trap surface.** Adapters that cannot classify a
//!    trap emit [`TrapCode::Other`] and preserve the message rather
//!    than growing the enum.
//! 5. **Numeric callback dispatch, not `funcref` install.** Function
//!    imports carry a `u64` callback id (see [`FuncBinding`]); the
//!    dispatcher-frame wire format is frozen in the [`dispatcher`]
//!    module.
//!
//! # `no_std`
//!
//! The crate compiles under `#![no_std]` with `extern crate alloc`,
//! matching the rest of the wasmcm-* crates. `thiserror` is used
//! only for `Display` derives; the generated `Error` impl relies on
//! `core::error::Error`, stabilised in Rust 1.81.

#![no_std]

extern crate alloc;

pub mod capabilities;
pub mod dispatcher;
pub mod engine;
pub mod error;
pub mod extern_import;
pub mod handle;
pub mod value;

// Re-exports form the crate's public surface. Everything a downstream
// runtime or adapter needs is reachable from the crate root.
pub use capabilities::EngineCapabilities;
pub use engine::{HostEngine, HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
pub use error::{Error, TrapCode};
pub use extern_import::{ExternBinding, ExternImport, FuncBinding};
pub use handle::{
    FuncHandle, FuncKind, GlobalHandle, GlobalKind, Handle, HandleKind, HandleTable,
    InstanceHandle, InstanceKind, MemoryHandle, MemoryKind, ModuleHandle, ModuleKind, TableHandle,
    TableKind,
};
pub use value::{
    ExternalType, FuncType, GlobalType, ImportKey, MemoryType, TableType, ValType, Value,
};

/// Semantic version this crate targets from `wit/core-engine.wit`.
/// Adapters may cross-check against this at construction time.
pub const CORE_ENGINE_WIT_VERSION: (u16, u16, u16) = (0, 1, 0);
