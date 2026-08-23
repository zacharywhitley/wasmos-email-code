//! Public value + error types the `SqlService` surfaces.
//!
//! Split out of `sql.rs` unchanged: same `pub` visibility, same
//! variants, same `Display` / `Error` derivations. Re-exported from
//! [`super`] so downstream `crate::sql::{Engine, engine_for_schema,
//! QueryResult, SqlError}` paths stay stable.

use crate::projections::Value;

/// One of the two SQL execution engines the SqlService fronts.
/// Ownership of a relation is fixed at materialization time via
/// [`engine_for_schema`]; the query router uses the same rule to
/// pick which engine gets a given SELECT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Engine {
    /// SQLite via SQLink's sqlite-component-core. Owns wasmos.*
    /// schemas — control-plane state, small row counts, cross-
    /// service joins the norm.
    Sqlite,
    /// DuckDB via the `duckdb` crate (bundled). Owns
    /// wasmos_history.* + telemetry.* — analytical / append-only /
    /// columnar-friendly workloads.
    DuckDb,
}

/// Schema-prefix ownership rule. Stable per spec §24; adding new
/// analytical namespaces means growing the DuckDb arm rather than
/// changing the routing model.
pub fn engine_for_schema(schema_name: &str) -> Engine {
    if schema_name.starts_with("wasmos_history")
        || schema_name.starts_with("telemetry")
    {
        Engine::DuckDb
    } else {
        Engine::Sqlite
    }
}

/// Owned mirror of the WIT `wasmos:sql/types.query-result` record.
#[derive(Debug, Clone)]
pub struct QueryResult {
    pub column_names: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub rows_affected: u64,
}

/// Failure taxonomy — mirrors `wasmos:sql/types.sql-error`.
///
/// `PermissionDenied` is a native-only variant beyond the WIT taxonomy —
/// it distinguishes central capability-authority denials (ADR-0011 §S7)
/// from provider-level `Unauthorized` returns. The WIT bridge (when
/// the SqlService gets one) can coalesce both into the WIT's
/// `unauthorized(string)` arm since callers act on class, not source.
#[derive(Debug)]
pub enum SqlError {
    Syntax(String),
    NotFound(String),
    Unauthorized(String),
    /// The central capability check (S7) refused the CALL. The
    /// `reason` string is operator-facing and MUST NOT be
    /// programmatically parsed; distinct from provider-level
    /// [`SqlError::Unauthorized`] so audit + telemetry can attribute
    /// the denial to the central authority rather than a provider's
    /// own domain check.
    PermissionDenied(String),
    InvalidArgument(String),
    Conflict(String),
    ResourceExhausted(String),
    Internal(String),
    /// ADR-0011 Slice-S7 M-1 — a `ProcedureProvider` being registered
    /// declares a `(schema_name, procedure_name)` pair already claimed
    /// by an earlier-registered provider. Surfaced by
    /// [`super::SqlService::try_register_procedure_provider`]; the
    /// infallible [`super::SqlService::register_procedure_provider`]
    /// entry point panics on the same condition. The registration is
    /// refused — the existing provider remains bound — so the
    /// boot path can either swap the shadowed provider out or
    /// abort startup rather than let `execute_call` silently pick
    /// the first-registered one at dispatch time. See
    /// `docs/design/s7-capability-audit.md` §M-1 for the
    /// `wasmos-scheduler` vs `wasmos-scheduler-compat` footgun this
    /// closes.
    ProcedureCollision {
        schema: String,
        procedure: String,
        /// Index into `SqlService::procedure_providers` of the
        /// already-registered provider that owns the pair. Zero-
        /// based; useful for operator-side observability but MUST NOT
        /// be treated as a stable public identifier — providers'
        /// registration order is a boot-sequence detail.
        existing_provider_index: usize,
    },
}

impl std::fmt::Display for SqlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(s) => write!(f, "syntax: {s}"),
            Self::NotFound(s) => write!(f, "not found: {s}"),
            Self::Unauthorized(s) => write!(f, "unauthorized: {s}"),
            Self::PermissionDenied(s) => write!(f, "permission denied: {s}"),
            Self::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            Self::Conflict(s) => write!(f, "conflict: {s}"),
            Self::ResourceExhausted(s) => write!(f, "resource exhausted: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
            Self::ProcedureCollision {
                schema,
                procedure,
                existing_provider_index,
            } => write!(
                f,
                "procedure collision: ({schema}, {procedure}) already \
                 owned by procedure provider at index {existing_provider_index}"
            ),
        }
    }
}

impl std::error::Error for SqlError {}
