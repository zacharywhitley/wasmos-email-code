//! Small SqlService helpers that do not touch engine connections
//! directly — audit-sink default, principal-wire parsing, primary-
//! engine picker, intrinsic-procedure catalog, and procedure-result
//! plumbing. Extracted from `sql/mod.rs` unchanged.

use std::sync::Arc;

use wasmos_sql_types::procedures::{
    ExecutionClass, ProcedureDefinition, ProcedureError, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;
use wasmos_audit::{AuditSink, NullAuditSink};
use wasmos_capability_authority::{Principal, PrincipalKind};

use super::types::{Engine, QueryResult, SqlError};

/// Construct the default `Arc<dyn AuditSink>` — a [`NullAuditSink`]
/// warning at construction that operator wiring is missing. Returned
/// by the [`super::SqlService::new`] /
/// [`super::SqlService::with_extensions`] constructor path, emitting a
/// WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so the operator sees the default even on a
/// service that never handles a CALL; the record-time warn on
/// `NullAuditSink` fires when something is actually being dropped on
/// the floor. Mirrors the shape `wasmos-component-manager`'s and
/// `wasmos-capability-authority`'s `default_null_audit_sink` ship.
///
/// Callers that supply their own sink through the sibling
/// [`super::SqlService::new_with_audit`] /
/// [`super::SqlService::with_extensions_and_audit`] constructors do
/// NOT hit this helper — that path stays quiet.
pub(crate) fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos.sql.audit",
        "SqlService constructed with NullAuditSink — central-check \
         deny events will be discarded until a real audit sink is \
         wired via SqlService::with_audit (ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// [`Principal`] the authority's `check(...)` API expects. Wire
/// form is `"kind:id"` (e.g. `"user:alice"`); bare strings without
/// a recognized `kind:` prefix fall back to `PrincipalKind::Service`
/// so legacy callers (the default `"wasmos-runtime"` principal
/// SqlService uses when no operator sets one) still produce a
/// well-typed Principal rather than crashing the check.
pub(crate) fn parse_principal_wire(raw: &str) -> Principal {
    if let Some((kind_str, id)) = raw.split_once(':') {
        if !id.is_empty() {
            let kind = match kind_str {
                "boot" => Some(PrincipalKind::Boot),
                "component" => Some(PrincipalKind::Component),
                "session" => Some(PrincipalKind::Session),
                "service" => Some(PrincipalKind::Service),
                "user" => Some(PrincipalKind::User),
                _ => None,
            };
            if let Some(kind) = kind {
                return Principal::new(kind, id);
            }
        }
    }
    Principal::service(raw)
}

/// Pick the primary engine for a cross-engine query. Heuristic:
/// whichever engine owns more of the referenced tables. Ties break
/// toward SQLite for consistency with the zero-known-ref default —
/// callers who need DuckDB as primary can arrange for their query
/// to reference more DuckDB tables (usually the natural shape when
/// analytical data is the query's real target).
pub(crate) fn choose_primary_engine(ref_engines: &[(String, Engine)]) -> Engine {
    let (mut sqlite_count, mut duckdb_count) = (0u32, 0u32);
    for (_, e) in ref_engines {
        match e {
            Engine::Sqlite => sqlite_count += 1,
            Engine::DuckDb => duckdb_count += 1,
        }
    }
    if duckdb_count > sqlite_count {
        Engine::DuckDb
    } else {
        Engine::Sqlite
    }
}

/// Intrinsic procedures the SqlService hosts directly. Slice 11
/// ships `wasmos.system.refresh`; the same list backs both the
/// dispatch table and the eventual `wasmos.sql.procedures`
/// projection.
pub(crate) fn intrinsic_procedures() -> Vec<ProcedureDefinition> {
    vec![ProcedureDefinition {
        schema_name: "wasmos.system".into(),
        procedure_name: "refresh".into(),
        parameters: Vec::new(),
        returns: Some(ReturnShape {
            shape_kind: "void".into(),
        }),
        // ADR-0012 grammar: `<namespace>:<subsystem>/<action>`.
        // The old dotted form `wasmos.system.admin` (a) collides
        // visually with the SQL CALL name and (b) would never match
        // an operator-seeded grant written in the ADR grammar. The
        // `wasmos.system` schema is short-circuited to intrinsic
        // dispatch BEFORE `check_capability`, so the malformed
        // string was inert in production — but authoring it here
        // trained the pattern and broke the `wasmos.sql.procedures`
        // projection contract. See S7 audit H-1
        // (docs/design/s7-capability-audit.md) and the grammar test
        // `every_required_capability_matches_adr_0012_grammar` in
        // this file.
        required_capability: "wasmos:system/admin".into(),
        // Refresh is idempotent — re-materialization is safe to
        // retry; the second call produces the same catalog state.
        execution_class: ExecutionClass::Idempotent,
    }]
}

pub(crate) fn procedure_result_to_query_result(r: ProcedureResult) -> QueryResult {
    match r {
        ProcedureResult::Void => QueryResult {
            column_names: Vec::new(),
            rows: Vec::new(),
            rows_affected: 0,
        },
        ProcedureResult::Rows(values) => QueryResult {
            column_names: vec!["result".into()],
            rows: values.into_iter().map(|v| vec![v]).collect(),
            rows_affected: 0,
        },
        ProcedureResult::WorkflowId(id) => QueryResult {
            column_names: vec!["workflow_id".into()],
            rows: vec![vec![Value::String(id)]],
            rows_affected: 0,
        },
    }
}

pub(crate) fn map_procedure_err(e: ProcedureError, fqn: &str) -> SqlError {
    match e {
        ProcedureError::NotFound => SqlError::NotFound(format!("procedure: {fqn}")),
        ProcedureError::Unauthorized => {
            SqlError::Unauthorized(format!("procedure: {fqn}"))
        }
        ProcedureError::InvalidArgument(s) => SqlError::InvalidArgument(s),
        ProcedureError::Conflict(s) => SqlError::Conflict(s),
        ProcedureError::Internal(s) => SqlError::Internal(s),
    }
}
