//! Re-export shim over [`wasmos_sql_types::procedures`].
//!
//! Phase 0 of the unified ProcedureProvider roadmap moved the
//! canonical types out into the standalone `wasmos-sql-types` crate
//! so downstream provider crates (component-manager, scheduler,
//! capability-authority) can implement [`ProcedureProvider`]
//! without pulling this root runtime crate. The historical
//! `wasmos_runtime::procedures::*` path is preserved for existing
//! embedders — this module simply re-exports the shared surface.
//!
//! New consumers SHOULD depend on `wasmos-sql-types` directly.

pub use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult, ReturnShape,
};
