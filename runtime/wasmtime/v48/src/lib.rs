//! `wasmos-runtime-wasmtime-v48` — the LTS adapter for
//! `wasmos-runtime-api`. Backs the LTS channel with wasmtime 48.x.
//!
//! See
//! [`docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`](../../../../docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
//! for the design.
//!
//! ## The one place wasmtime is allowed
//!
//! This crate is the ONE place in the wasmos workspace (alongside the
//! future `wasmos-runtime-wasmtime-edge` and
//! `wasmos-runtime-wasmtime-native` crates) authorised to import
//! `wasmtime::*`. Every wasmtime call site in the six inventoried
//! repos migrates here during Phase 4.
//!
//! ## Public API surface rule
//!
//! **No `wasmtime`-owned type may appear in this crate's public API.**
//! All fallible methods return
//! [`wasmos_runtime_api::RuntimeResult<T>`]; all inputs + outputs use
//! `wasmos_runtime_api` types. If a future edit adds a `pub fn foo() ->
//! wasmtime::Something`, the CI public-API scan (ADR section 27) will
//! catch it. The whole point of the abstraction is that this rule
//! holds mechanically.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]
// Workspace policy is `unsafe_code = deny` with per-crate opt-outs
// documented in the top-level Cargo.toml. This adapter's opt-out
// surface is the `wasmtime::component::Component::deserialize` call
// in `src/runtime.rs`, guarded by an (adapter, runtime, version)
// triple-check: the source's declared runtime name + version must
// match this adapter's compile-time constants before deserialisation
// is attempted, so the safety obligation ("bytes came from a
// compatible wasmtime build") is discharged by construction.
//
// Any additional `unsafe` block added to this crate must carry a
// SAFETY comment naming the invariant it upholds, per the workspace
// pattern (see wasmos-init, wasmos-chronos allowlist entries).
#![allow(unsafe_code)]

// ------------------------------------------------------------------
// Internal-adapter gate (ADR-0029 §6.5 abstraction contract).
//
// `wasmos-runtime-wasmtime-v48` is an INTERNAL wasmos adapter crate.
// The entire point of the wasmos-runtime layer is that consumer
// source contains ZERO adapter-crate names — the adapter is a
// build-time feature choice of `wasmos-runtime-select` (or a
// legitimate wasmos-internal consumer like the differential-test
// harness).
//
// This crate refuses to compile unless the caller sets the
// `wasmos-facade-authorized` feature. `wasmos-runtime-select`
// (and other sanctioned consumers) enable it via feature
// passthrough. Direct external depends fail with the message
// below.
//
// Cargo's feature unification: a workspace that already pulls
// `wasmos-runtime-select` AND additionally depends on this
// adapter crate directly will see the feature enabled by select,
// so the direct dep silently compiles. That is a known
// enforcement gap that Cargo's design imposes; the target case
// this gate catches is a pure-adapter direct-depend with no
// facade in the graph.
// ------------------------------------------------------------------
// Maintainer workflow: for a direct check/test of this adapter
// (`cargo check|test -p wasmos-runtime-wasmtime-v48`), pass
// `--features wasmos-facade-authorized`. That flag is the same
// authorisation that `wasmos-runtime-select`'s feature-passthrough
// grants automatically for the sanctioned consumer path.
#[cfg(not(feature = "wasmos-facade-authorized"))]
compile_error!(
    "wasmos-runtime-wasmtime-v48 is an INTERNAL wasmos adapter crate — the \
     wasmos-runtime abstraction (ADR-0029 §6.5) requires consumer source to \
     contain ZERO adapter-crate names. \n\n\
     If you are building a consumer: depend on `wasmos-runtime-select` \
     (features = [\"sync-facade\"]) and program against the \
     `SelectedRuntime`/`SelectedSyncRuntime` type aliases + \
     `wasmos-runtime-api` types re-exported from select. See ADR-0029 §6.5 \
     and `runtime/selector/README.md`.\n\n\
     If you are a wasmos-internal consumer that legitimately needs direct \
     adapter access (differential testing, sibling-adapter re-exports): \
     enable the `wasmos-facade-authorized` feature explicitly in your \
     Cargo.toml with a comment explaining why the facade is not applicable."
);

pub mod async_bridge;
pub mod async_bridge_resource;
pub mod compiled;
pub mod core_import_bridge;
mod core_import_ctx;
mod dylink;
mod dylink_pair;
mod error;
mod host_imports;
mod host_state;
// Category-2 follow-on signpost for the Item 4 (WASI 0.3
// stream<batch>) v48-adapter production wiring. Zero-code today;
// the module docs give the next author a concrete starting point.
mod host_stream;
mod http_hooks;
mod instance;
mod preemption;
mod runtime;
mod shared_memory;
pub mod sync_bridge;
pub mod sync_bridge_resource;
pub mod sync_export_bridge;
#[cfg(feature = "sync-facade")]
pub mod sync_runtime;
pub mod sync_store_state;
mod tuning;
mod value;
/// Escape hatch: build a raw `wasmtime_wasi::WasiCtx` from a portable
/// [`wasmos_runtime_api::WasiEnvironment`]. See the module for the
/// §23 usage policy.
pub mod wasi;

pub use sync_store_state::SyncStoreState;

#[cfg(feature = "sync-facade")]
pub use sync_runtime::{SyncCrossInstanceHandle, SyncInstance, SyncRuntime};

pub use compiled::{WasmtimeCompiledComponent, WasmtimeCompiledModule};
pub use runtime::{WasmtimeV48Runtime, precompile_component};
pub use tuning::WasmtimeV48Tuning;

/// The wasmtime crate version this adapter is built against. Reported
/// via [`wasmos_runtime_api::RuntimeMetadata::implementation_version`].
///
/// Bumped in lockstep with the adapter's wasmtime pin. `CARGO_PKG_VERSION`
/// tracks the adapter version separately (see the ADR section 25
/// discussion of adapter identity).
pub const WASMTIME_VERSION: &str = "48.0.1";

/// The adapter crate identity string, used for
/// [`wasmos_runtime_api::RuntimeMetadata::adapter`]. Includes the
/// version so bug reports carry both.
pub const ADAPTER_IDENTITY: &str =
    concat!("wasmos-runtime-wasmtime-v48 ", env!("CARGO_PKG_VERSION"));
