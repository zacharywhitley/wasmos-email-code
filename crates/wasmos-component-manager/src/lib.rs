//! `wasmos-component-manager` — Slice C of ADR-0010.
//!
//! Publishes seven administrative procedures under the
//! `wasmos.components` schema as a native Rust [`ProcedureProvider`]
//! **and** two read-only relations as a native Rust
//! [`ProjectionProvider`] so operators can `SELECT` component +
//! instance state alongside the CALL-mutable surface:
//!
//! | Procedure | Class | Required capability |
//! |---|---|---|
//! | `wasmos.components.list()` | `idempotent` | `wasmos:component-manager/read` |
//! | `wasmos.components.load(name, source, provenance)` | `idempotent` | `wasmos:component-manager/load` |
//! | `wasmos.components.unload(component_id)` | `atomic` | `wasmos:component-manager/unload` |
//! | `wasmos.components.instantiate(component_id, config)` | `idempotent` | `wasmos:component-manager/instantiate` |
//! | `wasmos.components.instances(component_id?)` | `idempotent` | `wasmos:component-manager/read` |
//! | `wasmos.components.stop(instance_id)` | `atomic` | `wasmos:component-manager/stop` |
//! | `wasmos.components.start(name, source, config)` | `workflow` | `wasmos:component-manager/start` |
//!
//! | Relation | Kind | Row grain |
//! |---|---|---|
//! | `wasmos.components.components` | snapshot | one row per loaded [`ComponentRecord`] |
//! | `wasmos.instances.instances` | snapshot | one row per live [`InstanceRecord`] |
//!
//! # Slice C boundary
//!
//! - `list`, `instances`, `unload` mutate the in-memory registry
//!   directly (unchanged from Slice A/B).
//! - `load` compiles the resolved source into a real
//!   `wasmtime::component::Component::from_binary`, populates
//!   sha256 (hex) + byte size on the record, and stores the
//!   compiled artifact under `ComponentRecord.compiled`
//!   (Slice B; unchanged).
//! - `instantiate` **now builds a real
//!   `wasmtime::component::Instance` in a fresh sub-store** via
//!   [`loader::instantiate_component`], parks the
//!   `Arc<Mutex<Store<CmStoreState>>>` + `Instance` pair on the
//!   [`InstanceRecord`], and returns a UUIDv7 handle. Missing
//!   component ids now surface as
//!   [`wasmos_sql_types::procedures::ProcedureError::NotFound`]
//!   (Slice A/B collapsed this into `InvalidArgument`).
//! - `stop` **now actually drops the Store** — removing the record
//!   from the registry releases the last `Arc<Mutex<Store>>` and
//!   the wasmtime resources go with it.
//! - `start` still returns a synthetic terminal workflow-id and
//!   routes through the fabricating `load_into_registry` stub so
//!   opaque source strings continue to work — Slice E rewires
//!   `start` on the workflow substrate.
//! - [`projections::ComponentManagerProjections`] is the **unblocked
//!   half of Slice E** — a small wrapper around
//!   `Arc<ComponentManager>` that publishes
//!   `wasmos.components.components` + `wasmos.instances.instances`
//!   as [`ProjectionProvider`] snapshots by walking the same in-
//!   memory [`registry::Registry`] the CALL surface reads. The other
//!   half of Slice E — rewiring `start` on the workflow substrate —
//!   stays deferred until the workflow service lands.
//!
//! ## Capability wiring boundary
//!
//! The linker Slice C builds is a plain
//! `wasmtime::component::Linker::<CmStoreState>::new(&engine)` —
//! nothing linked. This ships the mechanism (Store + Instance +
//! drop chain) without co-shipping the linker-sharing design that
//! Slice B deferred (whether the component manager reuses
//! `wasmos-runtime`'s `caps::wasmcm_host::add_to_linker` machinery
//! or owns its own copy). Consequences:
//!
//! - `instantiate` succeeds on components with zero imports (the
//!   10-byte `wat::parse_str("(component)")` fixture, plus any
//!   real component that talks over exports only).
//! - `instantiate` fails with
//!   [`wasmos_sql_types::procedures::ProcedureError::InvalidArgument`]
//!   carrying the unresolved-import name for any component that
//!   imports `wasmos:host/*`.
//!
//! Full Layer-1 capability wiring is Slice C.2 (or Slice D
//! depending on WasmCM-lane priority). See
//! [`loader::instantiate_component`]'s doc for the rationale.
//!
//! # Capability grammar
//!
//! ADR-0010 was authored before ADR-0012 fixed the capability
//! grammar as `<ns>:<subsystem>/<action>[@<version>]`. This crate
//! ships the migrated names — `wasmos:component-manager/load`,
//! `wasmos:component-manager/read`, etc. — that ADR-0012 §Migration
//! called out.
//!
//! # Installation pattern
//!
//! The crate deliberately does **not** depend on `wasmos-runtime`
//! (owner of `SqlService`) to preserve the future
//! `wasmos-runtime` → `wasmos-component-manager` arrow boot wiring
//! will close without a workspace cycle. Both the CALL surface and
//! the SELECT surface travel through separate `install*` helpers so
//! a caller can wire one or the other independently:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_component_manager::{install, install_projections, ComponentManager};
//!
//! let cm = Arc::new(ComponentManager::new(Default::default())?);
//! sql_service.register_procedure_provider(install(cm.clone()));
//! sql_service.register_provider(install_projections(cm));
//! ```
//!
//! # Central capability enforcement
//!
//! The `required_capability` strings are shipped so a future
//! capability authority can bind grants against a stable set of
//! names, but the central check in `SqlService::execute_call` is
//! still permissive as of Slice 11 — any principal can invoke any
//! `wasmos.components.*` procedure. Enforcement lands with the
//! capability-authority service (the second of the three named
//! `ProcedureProvider` consumers in ADR-0010's roadmap).

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]

pub mod loader;
pub mod procedures;
pub mod projections;
pub mod provider;
pub mod registry;
pub mod workflow_provider;

pub use workflow_provider::{
    ComponentManagerWorkflowProvider, WorkflowRecord, WorkflowState, CM_WORKFLOW_PREFIX,
};

use std::sync::Arc;
use wasmos_sql_types::procedures::ProcedureProvider;
use wasmos_sql_types::projections::ProjectionProvider;

pub use loader::{
    instantiate_component, instantiate_component_async,
    instantiate_component_scoped, instantiate_component_scoped_with_grants,
    InstantiateResult, LaneDispatcher, LinkerBuilder, NullLaneDispatcher,
    NullLinkerBuilder, RequestedCap, WasmCmInstance,
};
pub use projections::{
    ComponentManagerProjections, RELATION_COMPONENTS, RELATION_INSTANCES,
    SCHEMA_COMPONENTS, SCHEMA_INSTANCES,
};
pub use provider::{ComponentManager, Config, EngineInitError};
pub use registry::{CmStoreState, ComponentRecord, InstanceRecord, LaneHint};

/// Upcast a [`ComponentManager`] into an `Arc<dyn ProcedureProvider>`
/// so the caller can hand it to `SqlService::register_procedure_provider`
/// without naming the trait object type at the call site.
///
/// This is the "install fn" ADR-0010 §Where the code lives references:
/// the SqlService-typed convenience wrapper cannot live here without
/// creating a workspace cycle with `wasmos-runtime`, so the shipped
/// shape is a cycle-free upcast — the caller performs the actual
/// `register_procedure_provider` call.
///
/// ADR-0021 C.2b — generic on `S` so a manager wired via
/// [`ComponentManager::new_with_linker`] with a real
/// `RuntimeLinkerBuilder<HostState>` installs through the same
/// helper as an unparameterised `ComponentManager` (`S = ()`) —
/// the trait-object erasure hides `S`.
#[must_use]
pub fn install<S: Send + 'static>(
    manager: Arc<ComponentManager<S>>,
) -> Arc<dyn ProcedureProvider> {
    manager
}

/// Sibling of [`install`] — wraps the manager in a
/// [`ComponentManagerProjections`] adapter and upcasts to
/// `Arc<dyn ProjectionProvider>` so the caller can hand it to
/// `SqlService::register_provider` under the same cycle-free
/// discipline. Two traits, two wrappers: keeps the CALL-side impl on
/// the manager itself while letting the projection wrapper evolve
/// (row-level auth, filter pushdown, subscribe delivery) without
/// touching the manager handle.
///
/// ADR-0010 Slice-E (the unblocked half — a projection surface on
/// the existing registry state, without waiting for the workflow
/// substrate that Slice E's `start`-rewiring also asks for).
///
/// ADR-0021 C.2b — generic on `S`, matching [`install`].
#[must_use]
pub fn install_projections<S: Send + 'static>(
    manager: Arc<ComponentManager<S>>,
) -> Arc<dyn ProjectionProvider> {
    Arc::new(ComponentManagerProjections::new(manager))
}
