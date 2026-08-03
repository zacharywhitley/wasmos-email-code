//! Shared SQL surface types for the WasmOS control-plane.
//!
//! Phase 0 of the unified ProcedureProvider roadmap. The planned
//! provider crates (component-manager, scheduler, capability-authority)
//! all want to implement `ProcedureProvider` / `ProjectionProvider`
//! from `wasmos-runtime` without depending on the runtime root crate
//! — which would create a workspace-member → root-crate cycle. This
//! crate carries the minimum surface those providers need:
//!
//! * [`Value`] — cell value shared by [`procedures`], [`projections`],
//!   and any future SQL-surface trait.
//! * [`procedures`] — the full `ProcedureProvider` contract that
//!   used to live at `wasmos_runtime::procedures`. Downstream
//!   crates now depend on `wasmos-sql-types` for this trait; the
//!   root runtime re-exports the same items at the historical
//!   `wasmos_runtime::procedures::*` path to keep existing embedders
//!   compiling untouched.
//! * [`projections`] — the `ProjectionProvider` contract + its
//!   supporting shapes (`SchemaDefinition`, `RelationDefinition`,
//!   `ScanRequest`, `RowStream`, `ProjectionError`, …). Extracted
//!   from `wasmos_runtime::projections` in ADR-0011 Slice-S4 so the
//!   capability-authority crate (and later scheduler + component-
//!   manager) can publish `SELECT`-visible projections without
//!   dragging the runtime root crate into the dep graph. The root
//!   runtime re-exports the trait and its contract types at the
//!   historical `wasmos_runtime::projections::*` path so existing
//!   test / provider imports keep compiling. Concrete providers
//!   authored inside `wasmos-runtime` itself
//!   (`SystemProjections`, `AnalyticsProjections`) stay in the
//!   root crate.
//! * [`dispatcher`] — [`dispatcher::ProcedureDispatcher`], the
//!   re-entrant CALL callback that a `SqlService` will implement so
//!   providers (a scheduled cron firing, a component-manager
//!   workflow finalizer) can dispatch back into the same catalog
//!   without a WIT round-trip. Stub only — no impl lives here yet;
//!   Phase 3 wires the real `SqlService` behind it.
//!
//! The crate deliberately depends on nothing but `std`. Providers
//! that want to speak SQL against the WasmOS catalog pick up this
//! one dep and no more.

pub mod cancel;
pub mod dispatcher;
pub mod procedures;
pub mod projections;
pub mod value;

pub use cancel::CancelToken;
pub use dispatcher::ProcedureDispatcher;
pub use value::Value;
