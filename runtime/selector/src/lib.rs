//! `wasmos-runtime-select` — the feature-gated adapter selector
//! (ADR-0029 §6.5).
//!
//! Consumers program against [`wasmos_runtime_api`]; this crate is the
//! narrow bridge that picks WHICH runtime backend satisfies the
//! contract at build time. Exactly one adapter feature must be
//! enabled — the crate's `SelectedRuntime` type alias resolves to the
//! selected backend, and consumers construct it via
//! [`SelectedRuntime::new`].
//!
//! ## Usage
//!
//! ```ignore
//! use wasmos_runtime_select::SelectedRuntime;
//! use wasmos_runtime_api::{Runtime, RuntimeConfig};
//!
//! let runtime = SelectedRuntime::new(RuntimeConfig::default())?;
//! // runtime satisfies `Runtime` trait; use it uniformly
//! ```
//!
//! The consumer's source has ZERO adapter-specific names — swap
//! `wasmtime-lts` for `wamr` (or whichever future adapter) in
//! `Cargo.toml` features, source unchanged.
//!
//! ## Adapter roster
//!
//! Today only the wasmtime 48.x LTS adapter is implemented. Future
//! adapters land here as feature flags:
//!
//! | Feature flag  | Adapter crate                    | Status           |
//! |---------------|----------------------------------|------------------|
//! | `wasmtime-lts`| `wasmos-runtime-wasmtime-v48`    | shipped (2026-08-26) |
//! | `wasmtime-edge`| `wasmos-runtime-wasmtime-edge`  | Phase 6          |
//! | `wamr`        | `wasmos-runtime-wamr`            | Phase 7 (planned)|
//! | `browser`     | `wasmos-runtime-browser`         | Phase 7 (planned)|
//! | `endive`      | `wasmos-runtime-endive`          | Phase 7 (planned)|
//!
//! See [`docs/design/runtime-abstraction/ADAPTER_GUIDE.md`](../../../../docs/design/runtime-abstraction/ADAPTER_GUIDE.md)
//! for the pattern to follow when adding one.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

// Compile-time check: exactly one adapter feature must be selected.
// `wasmtime-lts` is the default (see Cargo.toml). Because Cargo
// features are additive, a downstream consumer could accidentally
// enable multiple adapters simultaneously — the mutual-exclusion
// check catches that at compile time.
//
// When adding a new adapter feature: (1) add it to the "at least one"
// alternation below, (2) add every 2-combination to the mutex
// alternation below.
#[cfg(not(any(feature = "wasmtime-lts", feature = "wasmtime-edge")))]
compile_error!(
    "wasmos-runtime-select: at least one adapter feature must be enabled. \
     Enable exactly one of: `wasmtime-lts` (default), `wasmtime-edge`. Future: \
     `wamr`, `browser`, `endive` — see the adapter-development guide at \
     docs/design/runtime-abstraction/ADAPTER_GUIDE.md."
);

#[cfg(all(feature = "wasmtime-lts", feature = "wasmtime-edge"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-lts` and `wasmtime-edge` are mutually exclusive — the two \
     adapters ship distinct wasmtime versions (or will, once wasmtime \
     49+ lands and edge bumps first). Enabling both would leave the \
     `SelectedRuntime` type alias ambiguous."
);

// Re-export the runtime-api entry points so consumers only import
// from `wasmos_runtime_select::*` and get every type they need. Keeps
// the Cargo.toml [dependencies] block small on the consumer side.
pub use wasmos_runtime_api::capability::well_known;
pub use wasmos_runtime_api::{
    CapabilityId, CompileOptions, CompiledComponent, CompiledModule, ComponentSource,
    ExecutionContext, ExecutionLimits, HostCall, HostImports, Instance, InstanceImpl, Preopen,
    Resource, ResourceAny, ResourceTable, Runtime, RuntimeApiVersion, RuntimeCapabilities,
    RuntimeChannel, RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, Value,
    WasiEnvironment,
};
pub use wasmos_runtime_api::{error, host_imports, runtime, wasi};

/// The concrete [`Runtime`] implementation this build selected.
///
/// Resolves via feature flag:
///
/// - `wasmtime-lts` → `wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime`
/// - future adapters → their concrete types
///
/// Consumers use this type alias — never the concrete adapter type —
/// so a build-time adapter swap doesn't ripple through consumer code.
#[cfg(feature = "wasmtime-lts")]
pub type SelectedRuntime = wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[cfg(feature = "wasmtime-edge")]
pub type SelectedRuntime = wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;

/// A short label describing which adapter was selected. Consumers
/// use this only for diagnostics; behaviour is dictated by the
/// [`Runtime`] trait, not by this string.
#[cfg(feature = "wasmtime-lts")]
pub const SELECTED_ADAPTER_LABEL: &str = "wasmtime-lts";

/// See [`SELECTED_ADAPTER_LABEL`].
#[cfg(feature = "wasmtime-edge")]
pub const SELECTED_ADAPTER_LABEL: &str = "wasmtime-edge";
