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
//! | `wamr-cm`     | `wasmos-runtime-wamr-cm`         | shipped (2026-09) |
//! | `browser`     | `wasmos-runtime-browser`         | shipped (2026-09-27, Slice 5) |
//! | `wamr`        | `wasmos-runtime-wamr`            | Phase 7 (planned)|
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
#[cfg(not(any(
    feature = "wasmtime-lts",
    feature = "wasmtime-edge",
    feature = "wamr-cm",
    feature = "browser"
)))]
compile_error!(
    "wasmos-runtime-select: at least one adapter feature must be enabled. \
     Enable exactly one of: `wasmtime-lts` (default), `wasmtime-edge`, `wamr-cm`, \
     `browser`. Future: `wamr` (core-Wasm only), `endive` — see the \
     adapter-development guide at docs/design/runtime-abstraction/ADAPTER_GUIDE.md."
);

#[cfg(all(feature = "wasmtime-lts", feature = "wasmtime-edge"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-lts` and `wasmtime-edge` are mutually exclusive — the two \
     adapters ship distinct wasmtime versions (or will, once wasmtime \
     49+ lands and edge bumps first). Enabling both would leave the \
     `SelectedRuntime` type alias ambiguous."
);

#[cfg(all(feature = "wasmtime-lts", feature = "wamr-cm"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-lts` and `wamr-cm` are mutually exclusive — they are \
     distinct engine implementations, and enabling both would leave the \
     `SelectedRuntime` type alias ambiguous. §25 falsification is proven \
     by BUILDING each adapter separately, not by enabling both at once."
);

#[cfg(all(feature = "wasmtime-edge", feature = "wamr-cm"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-edge` and `wamr-cm` are mutually exclusive."
);

#[cfg(all(feature = "wasmtime-lts", feature = "browser"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-lts` and `browser` are mutually exclusive — the browser \
     adapter targets wasm32-unknown-unknown, wasmtime-lts targets \
     native hosts."
);

#[cfg(all(feature = "wasmtime-edge", feature = "browser"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wasmtime-edge` and `browser` are mutually exclusive."
);

#[cfg(all(feature = "wamr-cm", feature = "browser"))]
compile_error!(
    "wasmos-runtime-select: select exactly ONE adapter feature. \
     `wamr-cm` and `browser` are mutually exclusive — both target \
     the CM-in-guest surface but wamr-cm ships a native WAMR engine \
     while browser ships a wasm-cm runtime-guest bootable in-browser \
     via wasm-bindgen. §25 falsification is proven by BUILDING each \
     adapter separately, not by enabling both."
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

/// See [`SelectedRuntime`] — the `wamr-cm` variant. Component-
/// model over `wamrx` + `wasmcm-runtime` + `WamrPortableRuntime`.
/// Second-adapter arc landing
/// (docs/design/runtime-abstraction/second-adapter-arc.md);
/// closes proposal §25 Test E.
#[cfg(feature = "wamr-cm")]
pub type SelectedRuntime = wasmos_runtime_wamr_cm::WamrCmRuntime;

/// See [`SelectedRuntime`] — the `browser` variant. Component-
/// model over `wasm-cm`'s runtime-guest driven from Rust-in-
/// browser via `wasm-bindgen`. Slice 5 landing
/// (docs/design/runtime-abstraction/second-adapter-path-b-arc.md).
///
/// **Native build note.** The concrete type resolves on both
/// native and `wasm32-unknown-unknown`; on native the crate's
/// `browser-sdk` feature stays off and every capability-gated
/// method returns `CapabilityUnavailable`, so
/// `cargo check --workspace --features browser` on a Linux /
/// macOS box compiles cleanly to a skeleton. Real bodies fire
/// only on wasm32.
#[cfg(feature = "browser")]
pub type SelectedRuntime = wasmos_runtime_browser::BrowserRuntime;

/// A short label describing which adapter was selected. Consumers
/// use this only for diagnostics; behaviour is dictated by the
/// [`Runtime`] trait, not by this string.
#[cfg(feature = "wasmtime-lts")]
pub const SELECTED_ADAPTER_LABEL: &str = "wasmtime-lts";

/// See [`SELECTED_ADAPTER_LABEL`].
#[cfg(feature = "wasmtime-edge")]
pub const SELECTED_ADAPTER_LABEL: &str = "wasmtime-edge";

/// See [`SELECTED_ADAPTER_LABEL`].
#[cfg(feature = "wamr-cm")]
pub const SELECTED_ADAPTER_LABEL: &str = "wamr-cm";

/// See [`SELECTED_ADAPTER_LABEL`].
#[cfg(feature = "browser")]
pub const SELECTED_ADAPTER_LABEL: &str = "browser";

// ------------------------------------------------------------------
// Sync-facade re-exports (opt-in via the `sync-facade` feature).
//
// Consumers whose entire surface is sync — trait chains without
// `.await`, axum handlers, CLI dispatch — reach for `SelectedSync*`
// so they never name the adapter crate. Same shape/semantics as
// `SelectedRuntime`; behaviour is dictated by the adapter's sync
// facade implementation, so different adapters may block-on
// differently.
//
// Compile-time mutex: `sync-facade` requires an adapter that ships
// one. `wasmtime-lts` + `wamr-cm` both qualify — wamr-cm added
// 2026-09-26 (second-adapter arc closure follow-on). wasmtime-edge
// lacks a sync-facade feature today; turning on `sync-facade`
// alongside it (without wasmtime-lts or wamr-cm also enabled)
// fires this diagnostic. Future adapters either expose their
// native sync handles under the `SelectedSync*` names or trigger
// this same compile_error.
// ------------------------------------------------------------------

#[cfg(all(
    feature = "sync-facade",
    not(any(feature = "wasmtime-lts", feature = "wamr-cm"))
))]
compile_error!(
    "wasmos-runtime-select: the `sync-facade` feature requires an adapter that \
     ships a sync facade. Today `wasmtime-lts` and `wamr-cm` qualify. Either \
     add one of those to the enabled adapter features, or drop `sync-facade` \
     and consume the async `SelectedRuntime` directly."
);

/// Sync wrapper over [`SelectedRuntime`]. Owns a private tokio
/// runtime and block-ons every async call — the entry point for
/// consumers whose whole call chain is sync.
#[cfg(all(feature = "sync-facade", feature = "wasmtime-lts"))]
pub type SelectedSyncRuntime = wasmos_runtime_wasmtime_v48::SyncRuntime;

/// wamr-cm variant of [`SelectedSyncRuntime`]. Same shape;
/// wraps `WamrCmRuntime` instead of `WasmtimeV48Runtime`.
#[cfg(all(feature = "sync-facade", feature = "wamr-cm"))]
pub type SelectedSyncRuntime = wasmos_runtime_wamr_cm::SyncRuntime;

/// Sync wrapper over an instantiated component — mirror of
/// [`Instance`] with block-on wrappers. Produced by
/// [`SelectedSyncRuntime::instantiate`].
#[cfg(all(feature = "sync-facade", feature = "wasmtime-lts"))]
pub type SelectedSyncInstance = wasmos_runtime_wasmtime_v48::SyncInstance;

/// wamr-cm variant of [`SelectedSyncInstance`].
#[cfg(all(feature = "sync-facade", feature = "wamr-cm"))]
pub type SelectedSyncInstance = wasmos_runtime_wamr_cm::SyncInstance;

/// Cross-instance reentry handle for sync callers — the sync
/// counterpart to [`Instance::cross_instance_reentry_handle`].
/// Only exposed under the `wasmtime-lts` adapter today — wamr-cm
/// does not implement cross-instance sync reentry (would return
/// `CapabilityUnavailable` if it did).
#[cfg(all(feature = "sync-facade", feature = "wasmtime-lts"))]
pub type SelectedSyncCrossInstanceHandle =
    wasmos_runtime_wasmtime_v48::SyncCrossInstanceHandle;

// ------------------------------------------------------------------
// Bridge-module re-exports — the ADR-0029 §6.5 selector-migration
// arc's Slice 1 addition (docs/design/runtime-abstraction/
// selector-migration-arc.md). Consumers of the sync/async host-call
// bridge helpers reach for these via `wasmos_runtime_select::` so
// they never name the adapter crate. Same shape/semantics as the
// adapter's modules — the selector is a proper superset of the
// adapter's public surface, matching what "sanctioned facade"
// implies.
//
// A future WAMR/browser adapter would either expose modules under
// these same names (preserving portability) or fire the same
// missing-item compile error the SyncCrossInstanceHandle type
// alias would. Behaviour is dictated by the adapter, not by these
// re-exports.
// ------------------------------------------------------------------

/// Sync host-call installation helpers — mirror of the adapter's
/// `sync_bridge` module. Consumers install `SyncHostCall`s onto a
/// `HostImports` composite via
/// `sync_bridge::install_stateless_host_call` etc.
#[cfg(feature = "wasmtime-lts")]
pub use wasmos_runtime_wasmtime_v48::sync_bridge;

/// Sync host-call installation helpers for RESOURCE-typed WIT
/// interfaces (with `[resource]` types).  Sibling of
/// [`sync_bridge`] — same shape, extended with resource-table
/// wiring so a handler like
/// `HostArtifactServiceHost` (whose `install_host_call` requires
/// resource-table hooks) can be installed via the abstracted
/// facade instead of the wasmtime-tied adapter directly.
///
/// Added 2026-09-26 alongside the ADR-0029 §6.5 direct-adapter
/// compile-error tightening — consumers that need this path
/// (cognition's composed-host runners) can now stay on the
/// facade without falling back to `wasmos-facade-authorized`.
#[cfg(feature = "wasmtime-lts")]
pub use wasmos_runtime_wasmtime_v48::sync_bridge_resource;

/// Async host-call installation helpers — mirror of the adapter's
/// `async_bridge` module.
#[cfg(feature = "wasmtime-lts")]
pub use wasmos_runtime_wasmtime_v48::async_bridge;

/// Core-module host-import installation helpers — for core-module
/// (non-component) hosts that install `CoreImportFn`s onto a
/// `CoreImports` composite.
#[cfg(feature = "wasmtime-lts")]
pub use wasmos_runtime_wasmtime_v48::core_import_bridge;
