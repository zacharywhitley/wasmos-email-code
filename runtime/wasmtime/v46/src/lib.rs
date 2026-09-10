//! `wasmos-runtime-wasmtime-v46` — the wasmtime 46.x adapter for
//! `wasmos-runtime-api`. Ships alongside the v48 LTS adapter to
//! serve consumers still pinned to the 46.x line (sqlink and its
//! `component-model-async` coupling).
//!
//! See
//! [`docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`](../../../../docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
//! for the design.
//!
//! ## Scope-in-first-session (Phase 6.2.n Arc 1 kickoff)
//!
//! v46 initially ships ONLY the sync bridges (`sync_bridge`,
//! `sync_bridge_resource`, `sync_export_bridge`) — the surface
//! ADR-0029 Phase 6.2.h consumers need to wire wasmos-native handlers
//! into their own `wasmtime::Linker<S>` without giving up ownership
//! of the Store. Sqlink's actual `WasmtimeV46Runtime` implementation
//! (the full [`wasmos_runtime_api::Runtime`] impl — engine ownership,
//! store-per-instance, wasi-http glue) is deferred; sqlink's current
//! wasmtime 46.0.1 pipeline retains its own `Engine`/`Store`/`Linker`
//! and the bridge alone is enough to install wasmos handlers.
//!
//! When a consumer needs the full runtime, port `runtime.rs`,
//! `instance.rs`, `host_state.rs`, `core_import_ctx.rs`,
//! `preemption.rs`, `shared_memory.rs`, `compiled.rs`,
//! `host_imports.rs`, `value.rs` from the v48 adapter with adjustments
//! for wasmtime 46's `wasmtime-wasi` (`FsPerms` addition in 48) +
//! `wasmtime-wasi-http` (`WasiHttpCtxView` restructure in 48) APIs.
//! The bridges themselves have no wasi-http dependency and port
//! verbatim (verified 2026-09-01: the v48 bridge source compiled
//! against wasmtime 46 with ZERO source-level API changes needed).
//!
//! ## Async bridge follow-up
//!
//! Sqlink's `wasmos_imports.rs` handlers are declared `#[host_iface]`
//! (async default) — they return `Arc<dyn HostCall>` (the async
//! trait), not `Arc<dyn SyncHostCall>`. The bridges shipped here
//! (`sync_bridge*`) install `SyncHostCall` implementations only. A
//! follow-up session must land `async_bridge`,
//! `async_bridge_resource`, `async_export_bridge` modules — sibling
//! shape to the sync bridges, but wired through
//! `wasmtime::component::Linker::instance()?.func_new_async()` (or
//! the resource-aware equivalent) so async handlers dispatch on
//! sqlink's async wasmtime engine. Until that lands, sqlink can
//! either (a) wrap its async handlers as `SyncHostCall` where the
//! handler body doesn't actually await (compression is a candidate)
//! or (b) wait for the async bridges.
//!
//! ## The one place wasmtime is allowed
//!
//! This crate is one of the small set (`wasmos-runtime-wasmtime-v48`,
//! `wasmos-runtime-wasmtime-edge`, and this one) in the wasmos
//! workspace authorised to import `wasmtime::*`. Every wasmtime call
//! site in the six inventoried repos migrates here (or to a sibling
//! adapter) during Phase 4.
//!
//! ## Public API surface rule
//!
//! **No `wasmtime`-owned type may appear in this crate's public API.**
//! All fallible methods return
//! [`wasmos_runtime_api::RuntimeResult<T>`]; all inputs + outputs use
//! `wasmos_runtime_api` types. Same escape-hatch status as v48 for
//! the sync-bridge public surface: those docs annotate the (few) call
//! sites that take a `wasmtime::component::Linker<S>` by design.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod async_bridge;
pub mod core_import_bridge;
pub(crate) mod core_import_ctx;
mod error;
pub mod sync_bridge;
pub mod sync_bridge_resource;
pub mod sync_export_bridge;

/// The wasmtime crate version this adapter is built against. Reported
/// via [`wasmos_runtime_api::RuntimeMetadata::implementation_version`]
/// once the full runtime is ported (see the module-level `Scope-in-
/// first-session` note).
pub const WASMTIME_VERSION: &str = "46.0.1";

/// The adapter crate identity string, used for
/// [`wasmos_runtime_api::RuntimeMetadata::adapter`] when the full
/// runtime lands.
pub const ADAPTER_IDENTITY: &str =
    concat!("wasmos-runtime-wasmtime-v46 ", env!("CARGO_PKG_VERSION"));
