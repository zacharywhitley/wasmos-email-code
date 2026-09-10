//! Re-export shim over [`wasmos_sql`] — ADR-0029 Phase 4.3.a
//! extraction.
//!
//! The full `SqlService` implementation now lives in the standalone
//! `wasmos-sql` crate. This module preserves the historical
//! `wasmos_runtime::sql::*` path so every existing consumer
//! (bootstrap, tests, downstream provider crates) keeps compiling
//! untouched. New consumers SHOULD depend on `wasmos-sql` directly —
//! it has zero wasmtime coupling and no need to pull the whole
//! runtime crate.
//!
//! Same shape [`crate::procedures`] and [`crate::projections`] use to
//! re-export from `wasmos-sql-types`; identical pattern.

pub use wasmos_sql::{
    engine_for_schema, is_call_statement, parse_call, parse_call_args, Engine, QueryResult,
    SqlError, SqlExtensionLifecycle, SqlService,
};
