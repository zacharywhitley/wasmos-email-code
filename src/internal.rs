//! Permanent low-level API surface.
//!
//! This module is the supported home for the `HostState`-shaped
//! primitives (`HostState`, `GuestStoreState`, `HostData`, `GuestData`,
//! `caps::*`, `add_to_linker`, `add_all_to_linker`) a custom
//! `LinkerBuilder<HostState>` impl needs to reach for. Items here are
//! re-exports of the same names at the crate root — the crate-root
//! aliases carry `#[deprecated]` to steer new callers toward
//! `bootstrap::init_with`, while `wasmos_runtime::internal::X` is the
//! `#[allow(deprecated)]`-free supported route.
//!
//! ## Two routes, two roles (ADR-0027)
//!
//! **`bootstrap::init_with(BootstrapOptions)`** — the top-level
//! embedder API. Custom-linker consumers that want to boot through
//! the supported entry point pass their own
//! `Arc<dyn LinkerBuilder<HostState>>`; the returned `System`
//! carries the fully-wired CM, SqlService, scheduler, and Chronos.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use wasmos_component_manager::LinkerBuilder;
//! # use wasmos_runtime::bootstrap::{init_with, BootstrapOptions};
//! # use wasmos_runtime::internal::HostState;
//! # async fn demo(my_builder: Arc<dyn LinkerBuilder<HostState>>)
//! # -> Result<(), wasmos_runtime::bootstrap::InitError> {
//! let system = init_with(
//!     BootstrapOptions::default().with_linker_builder(my_builder),
//! ).await?;
//! // system.sql() / system.description() / system.components()…
//! # Ok(())
//! # }
//! ```
//!
//! **`wasmos_runtime::internal::*`** — the permanent low-level
//! primitives that `LinkerBuilder` impl bodies reach for (or that
//! consumers building their own store outside `System` reach for).
//! Not on any removal path. Use these when you are writing a custom
//! `LinkerBuilder<HostState>`:
//!
//! ```no_run
//! use wasmos_runtime::internal::{caps, HostState};
//! use wasmos_component_manager::LinkerBuilder;
//! use wasmtime::component::Linker;
//!
//! struct MyBuilder;
//! impl LinkerBuilder<HostState> for MyBuilder {
//!     fn add_to_linker(&self, linker: &mut Linker<HostState>)
//!         -> wasmtime::Result<()>
//!     {
//!         caps::host_timers(linker, |s| s)?;
//!         caps::host_http(linker, |s| s)?;
//!         // ...pick the caps this embedder actually needs
//!         Ok(())
//!     }
//!     fn build_store_state(&self) -> HostState { HostState::new() }
//! }
//! # fn _sink(_b: MyBuilder) {}
//! ```
//!
//! The two are complementary: `init_with` is the supported *entry
//! point*; `internal::*` is the supported *toolbox a `LinkerBuilder`
//! reaches for*. Neither replaces the other.
//!
//! ## Why not physically move the definitions?
//!
//! wasmos-runtime's `lib.rs` is ~5000 lines of intricately
//! interoperating bindgen! + Host trait impls + HostState state.
//! Physically relocating the definitions into `internal.rs` is a
//! refactor several times larger than the architectural intent this
//! module carries. The re-export pattern gets 90% of the value; a
//! physical move is deferred to ADR-0027 §Rollout Step 4, which
//! only fires if the migration counts from Step 3 make the
//! crate-root aliases look truly vestigial.

#[allow(deprecated)]
pub use crate::{GuestStoreState, HostState};

#[allow(deprecated)]
pub use crate::caps;

// ---------------------------------------------------------------------
// Physically-owned definitions (ADR-0027 §Rollout Step 4).
//
// The 7 low-level items were originally defined at the crate root and
// re-exported here.  Step 4 inverts that so the un-deprecated shape is
// real: definitions live here; crate root carries a `#[deprecated]
// pub use` alias for the steer.  Rustc reports the ORIGINAL name in
// deprecation warnings, so having the real definition here is the
// only way `internal::X` imports are warning-free.
//
// Migrated so far:
//   - HostData, GuestData (ADR-0027 Step 4a — 2026-08-20)
//   - add_to_linker, add_all_to_linker (ADR-0027 Step 4b — 2026-08-20)
//
// Pending migration (still re-exported above):
//   - caps, GuestStoreState, HostState
// ---------------------------------------------------------------------

/// Marker used to plumb `&mut HostState` through `bindgen!`'s `HasData` layer.
pub struct HostData;

impl wasmtime::component::HasData for HostData {
    type Data<'a> = &'a mut crate::HostState;
}

/// HasData variant for INNER stores whose state type is
/// `GuestStoreState`. See the crate-root alias for the wire-up story.
pub struct GuestData;

impl wasmtime::component::HasData for GuestData {
    type Data<'a> = &'a mut crate::GuestStoreState;
}

/// Adds the *minimum* host-side surface a guest needs to compile and run
/// pure-computational core-wasm modules: value types, trap classification,
/// engine, store, module compilation & introspection, instance + its
/// exports (func / memory / table / global), linker (safe — imports it
/// resolves come from the guest's own instances), and engine-config.
///
/// Explicitly excluded (opt in via [`caps`]): wasi (I/O), component (nesting),
/// cache (disk), logging (side channel), and every other extension. Match
/// what the guest actually needs to do; anything beyond that is capability
/// that should be granted deliberately.
///
/// For a full-trust convenience use [`add_all_to_linker`].
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut crate::HostState,
) -> wasmtime::Result<()> {
    #[allow(deprecated)]
    use crate::caps;
    caps::types(linker, getter)?;
    caps::trap(linker, getter)?;
    caps::runtime_info(linker, getter)?;
    caps::bootstrap(linker, getter)?;
    caps::caps_query(linker, getter)?;
    caps::config(linker, getter)?;
    caps::engine(linker, getter)?;
    caps::store(linker, getter)?;
    caps::module(linker, getter)?;
    // module_wat is in the bootstrap because "compile and run" is the whole
    // point; the WAT surface is the smaller attack surface than raw binary.
    // module_compile (raw wasm binary) stays opt-in.
    caps::module_wat(linker, getter)?;
    caps::refs(linker, getter)?;
    caps::instance(linker, getter)?;
    caps::linker(linker, getter)?;
    // ADR 0004 Layer-1 uniform host primitives. Bundled with the
    // phase-1 set because sleep + HTTP-with-host-owned-TLS are
    // available on any host that has tokio + reqwest (which this
    // crate carries unconditionally). An adapter never has to
    // check whether the cap was granted before calling them —
    // adapter-wasm-cm's Layer-2 impls assume the primitives are
    // there.
    caps::host_timers(linker, getter)?;
    caps::host_http(linker, getter)?;
    // ADR-0003 §Streaming Layer-1 — `wasmos:host/http-streaming`.
    // Reqwest-async + `wasmtime::component::StreamReader/Producer/
    // Consumer` pump.  Registered in the bootstrap set alongside
    // buffered `http` so components that import either variant
    // find their imports.  Nested-store lane is unsupported (see
    // the impl-site ADR block).
    caps::host_http_streaming(linker, getter)?;
    // ADR-0007 — WebSocket Layer-1. `tungstenite::connect` inside
    // `spawn_blocking` matches the reqwest-blocking pattern used for
    // wasmos:host/http; no async runtime is required.
    caps::host_websocket(linker, getter)?;
    Ok(())
}

/// Adds every interface in the world. Equivalent to full trust — the guest
/// gets I/O, disk cache, nested components, host logger access, and
/// everything else. Use only when the guest is fully trusted; prefer
/// [`add_to_linker`] plus specific [`caps`] otherwise.
///
/// Also wires the continuity + Layer-1 KV surfaces
/// (`wasmos:host/kv`, `wasmos:continuity/substrate`,
/// `wasmos:continuity/kv`) because they live outside the
/// `runtime-host` world and would otherwise be missed by a caller
/// intending "full trust". The impls degrade to an `internal` error
/// when the corresponding ctx has not been attached via
/// [`crate::HostState::with_continuity`] / [`crate::HostState::with_host_kv`],
/// so existing embedders that don't wire the new fields are unaffected.
///
/// Also wires `wasip2:host/primitives` and `wasmos:runtime/timers`
/// via [`caps::wasip2_host`] / [`caps::wasmos_runtime_timers`] so
/// `wasi-p3-*-cm` componentized adapters from the sibling `wasi-rs`
/// repo can be instantiated on the resulting linker without the
/// caller having to know the interface names by hand. Both surfaces
/// are backed by the native impls in [`crate::wasip2_host`]; the
/// only per-embedder input is the optional preopen list configured
/// via [`crate::HostState::with_preopens`].
pub fn add_all_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut crate::HostState,
) -> wasmtime::Result<()> {
    #[allow(deprecated)]
    use crate::caps;
    crate::RuntimeHost::add_to_linker::<T, HostData>(linker, getter)?;
    caps::host_kv(linker, getter)?;
    caps::continuity(linker, getter)?;
    caps::wasip2_host(linker, getter)?;
    caps::wasmos_runtime_timers(linker, getter)?;
    // ADR-0018 runtime-attested surfaces —
    // `wasmos:host/invocation-context` +
    // `wasmos:host/audit-scope`. Wired here so any composed
    // wasm-guest that transitively imports either (notably
    // `wasmos-audit-provider` and anything downstream of it)
    // resolves its imports cleanly. The linker registration
    // always succeeds; a guest that calls `current()` before
    // the runtime binds a scope sees the documented empty-
    // value defaults per ADR-0018 §Fallback shape.
    caps::host_invocation(linker, getter)?;
    Ok(())
}
