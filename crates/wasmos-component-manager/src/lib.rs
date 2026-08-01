//! `wasmos-component-manager` — Slice B of ADR-0010.
//!
//! Publishes seven administrative procedures under the
//! `wasmos.components` schema as a native Rust [`ProcedureProvider`]:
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
//! # Slice B boundary
//!
//! - `list`, `instances`, `unload`, `stop` mutate the in-memory
//!   registry directly (unchanged from Slice A).
//! - `load` now compiles the resolved source into a real
//!   `wasmtime::component::Component::from_binary`, populates
//!   sha256 (hex) + byte size on the record, and stores the
//!   compiled artifact under `ComponentRecord.compiled` for
//!   Slice-C `instantiate` to pick up. The `source` argument is
//!   resolved via a path-first / base64-fallback heuristic
//!   documented on `loader::resolve_source`.
//! - `instantiate` still fabricates a UUIDv7 instance id and
//!   never touches the compiled component — Slice C wires the
//!   `HostComponentLinker` path.
//! - `start` still returns a synthetic terminal workflow-id and
//!   routes through the fabricating `load_into_registry` stub so
//!   opaque source strings continue to work — Slice E rewires
//!   `start` on the workflow substrate.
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
//! will close without a workspace cycle. Register the manager at the
//! `wasmos-runtime` call site or in test harnesses:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_component_manager::ComponentManager;
//! use wasmos_sql_types::procedures::ProcedureProvider;
//!
//! let cm = Arc::new(ComponentManager::new(Default::default())?);
//! let provider: Arc<dyn ProcedureProvider> = wasmos_component_manager::install(cm);
//! sql_service.register_procedure_provider(provider);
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
pub mod provider;
pub mod registry;

use std::sync::Arc;
use wasmos_sql_types::procedures::ProcedureProvider;

pub use provider::{ComponentManager, Config, EngineInitError};
pub use registry::{ComponentRecord, InstanceRecord, LaneHint};

/// Upcast a [`ComponentManager`] into an `Arc<dyn ProcedureProvider>`
/// so the caller can hand it to `SqlService::register_procedure_provider`
/// without naming the trait object type at the call site.
///
/// This is the "install fn" ADR-0010 §Where the code lives references:
/// the SqlService-typed convenience wrapper cannot live here without
/// creating a workspace cycle with `wasmos-runtime`, so the shipped
/// shape is a cycle-free upcast — the caller performs the actual
/// `register_procedure_provider` call.
#[must_use]
pub fn install(manager: Arc<ComponentManager>) -> Arc<dyn ProcedureProvider> {
    manager
}
