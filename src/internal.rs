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
pub use crate::{
    add_all_to_linker, add_to_linker, GuestData, GuestStoreState, HostData, HostState,
};

#[allow(deprecated)]
pub use crate::caps;
