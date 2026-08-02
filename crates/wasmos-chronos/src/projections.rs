//! `wasmos.chronos.*` SELECT-visible relations via
//! [`ProjectionProvider`].
//!
//! S2g shipped one relation — `wasmos.chronos.jobs` — enough to
//! answer the operator-facing "what's scheduled and when's it firing
//! next?" query through the same SQL pipeline the CALL surface uses.
//! This module extends that surface with `wasmos.chronos.occurrences`,
//! `wasmos.chronos.executions`, and `wasmos.chronos.job_revisions` so
//! operators can also ask "what's materialized right now?", "what's
//! actually running / just ran?", and "what was this job's history?"
//! without a bespoke API. The new relations lean on the store's
//! cross-job scan methods ([`ChronosStore::scan_all_occurrences`],
//! [`ChronosStore::scan_all_executions`], and
//! [`ChronosStore::scan_all_job_revisions`]).
//!
//! # Columns (`wasmos.chronos.jobs`)
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `job_id` | String | no | UUIDv7 |
//! | `namespace` | String | no | |
//! | `name` | String | no | |
//! | `revision` | S64 | no | |
//! | `state` | String | no | kebab-case JobState (enabled, paused, ...) |
//! | `next_fire_at_ns` | S64 | yes | Nanoseconds since Unix epoch |
//! | `created_at_ns` | S64 | no | |
//! | `updated_at_ns` | S64 | no | |
//!
//! # Columns (`wasmos.chronos.occurrences`)
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `occurrence_id` | String | no | UUID |
//! | `job_id` | String | no | UUID |
//! | `job_revision` | S64 | no | |
//! | `scheduled_at_ns` | S64 | no | Nanoseconds since Unix epoch |
//! | `eligible_at_ns` | S64 | no | |
//! | `deadline_at_ns` | S64 | yes | |
//! | `state` | String | no | kebab-case [`OccurrenceState`] |
//! | `coalesced_count` | S64 | no | |
//! | `created_at_ns` | S64 | no | |
//!
//! # Columns (`wasmos.chronos.executions`)
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `execution_id` | String | no | UUID |
//! | `occurrence_id` | String | no | UUID |
//! | `job_id` | String | no | UUID |
//! | `state` | String | no | kebab-case [`ExecutionState`] |
//! | `attempt_count` | S64 | no | 1-based attempt number |
//! | `started_at_ns` | S64 | yes | Nanoseconds since Unix epoch |
//! | `completed_at_ns` | S64 | yes | |
//! | `next_attempt_at_ns` | S64 | yes | |
//! | `result_kind` | String | yes | `"success"` \| `"failure"` \| null |
//!
//! # Columns (`wasmos.chronos.job_revisions`)
//!
//! Metadata-only surface — the schedule/target/identity/policy/
//! placement payloads live in the store as JSON blobs and are not
//! exposed as SELECT-visible columns. Callers that need those details
//! should join with `wasmos.chronos.jobs` for the current revision or
//! use the CALL surface's `get-revision` for a historical snapshot.
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `job_id` | String | no | UUID |
//! | `revision` | S64 | no | 1-based revision number |
//! | `effective_at_ns` | S64 | no | Nanoseconds since Unix epoch |
//!
//! # Row-level authorization (deferred)
//!
//! Every row is exposed to every caller — matches wasmos-scheduler +
//! wasmos-capability-authority's Slice-S4 posture, where row-level
//! auth waits for the capability-authority S7 enforcement flip.
//! Chronos will layer own-namespace filtering here when the flip
//! lands.
//!
//! # Filter pushdown (partial)
//!
//! `scan()` parses a small subset of `request.filter` — single- and
//! two-clause `key = 'value' [AND key = 'value']` WHERE fragments with
//! quoted string values (or bare non-negative integer literals) — and
//! forwards it to the store. For `wasmos.chronos.jobs` the parsed
//! filter reaches [`ChronosStore::list_jobs`] via [`JobsFilter`], so
//! predicates on `namespace` and `state` are truly pushed down. For
//! `wasmos.chronos.occurrences`, `wasmos.chronos.executions`, and
//! `wasmos.chronos.job_revisions` the store's cross-job scan methods
//! don't yet take a filter, so `state`, `job_id`, and `revision`
//! clauses are applied in-Rust after the scan. Unknown filter keys or
//! unparseable filters return [`ProjectionError::UnsupportedFilter`];
//! anything else the SQL layer filters atop as before.

use std::sync::Arc;

use uuid::Uuid;
use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::value::Value;

use crate::store::{ChronosStore, JobsFilter};
use crate::types::{
    Datetime, ExecutionResult, ExecutionState, JobState, OccurrenceState, PageRequest,
};

/// Fully-qualified schema for Chronos projections.
pub const SCHEMA: &str = "wasmos.chronos";
/// Relation exposing jobs.
pub const RELATION_JOBS: &str = "jobs";
/// Relation exposing materialized occurrences.
pub const RELATION_OCCURRENCES: &str = "occurrences";
/// Relation exposing executions.
pub const RELATION_EXECUTIONS: &str = "executions";
/// Relation exposing the job-revision timeline.
pub const RELATION_JOB_REVISIONS: &str = "job_revisions";

/// [`ProjectionProvider`] impl for Chronos.
pub struct ChronosProjectionProvider {
    store: Arc<dyn ChronosStore>,
}

impl std::fmt::Debug for ChronosProjectionProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosProjectionProvider").finish()
    }
}

impl ChronosProjectionProvider {
    /// Construct a projection provider over the given store.
    pub fn new(store: Arc<dyn ChronosStore>) -> Self {
        Self { store }
    }
}

impl ProjectionProvider for ChronosProjectionProvider {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![SchemaDefinition {
            schema_name: SCHEMA.into(),
            relations: vec![
                RelationDefinition {
                    relation_name: RELATION_JOBS.into(),
                    columns: vec![
                        ColumnDefinition::required("job_id", ColumnType::String),
                        ColumnDefinition::required("namespace", ColumnType::String),
                        ColumnDefinition::required("name", ColumnType::String),
                        ColumnDefinition::required("revision", ColumnType::S64),
                        ColumnDefinition::required("state", ColumnType::String),
                        ColumnDefinition::nullable("next_fire_at_ns", ColumnType::S64),
                        ColumnDefinition::required("created_at_ns", ColumnType::S64),
                        ColumnDefinition::required("updated_at_ns", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                },
                RelationDefinition {
                    relation_name: RELATION_OCCURRENCES.into(),
                    columns: vec![
                        ColumnDefinition::required("occurrence_id", ColumnType::String),
                        ColumnDefinition::required("job_id", ColumnType::String),
                        ColumnDefinition::required("job_revision", ColumnType::S64),
                        ColumnDefinition::required("scheduled_at_ns", ColumnType::S64),
                        ColumnDefinition::required("eligible_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("deadline_at_ns", ColumnType::S64),
                        ColumnDefinition::required("state", ColumnType::String),
                        ColumnDefinition::required("coalesced_count", ColumnType::S64),
                        ColumnDefinition::required("created_at_ns", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                },
                RelationDefinition {
                    relation_name: RELATION_EXECUTIONS.into(),
                    columns: vec![
                        ColumnDefinition::required("execution_id", ColumnType::String),
                        ColumnDefinition::required("occurrence_id", ColumnType::String),
                        ColumnDefinition::required("job_id", ColumnType::String),
                        ColumnDefinition::required("state", ColumnType::String),
                        ColumnDefinition::required("attempt_count", ColumnType::S64),
                        ColumnDefinition::nullable("started_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("completed_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("next_attempt_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("result_kind", ColumnType::String),
                    ],
                    kind: RelationKind::Snapshot,
                },
                RelationDefinition {
                    relation_name: RELATION_JOB_REVISIONS.into(),
                    columns: vec![
                        ColumnDefinition::required("job_id", ColumnType::String),
                        ColumnDefinition::required("revision", ColumnType::S64),
                        ColumnDefinition::required("effective_at_ns", ColumnType::S64),
                    ],
                    kind: RelationKind::Snapshot,
                },
            ],
        }]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        if request.schema_name != SCHEMA {
            return Err(ProjectionError::SchemaNotFound);
        }
        let limit = request
            .limit
            .and_then(|l| u32::try_from(l).ok())
            .unwrap_or(u32::MAX);
        let filter = request.filter.as_deref();
        match request.relation_name.as_str() {
            RELATION_JOBS => scan_jobs(self.store.as_ref(), limit, filter),
            RELATION_OCCURRENCES => scan_occurrences(self.store.as_ref(), limit, filter),
            RELATION_EXECUTIONS => scan_executions(self.store.as_ref(), limit, filter),
            RELATION_JOB_REVISIONS => scan_job_revisions(self.store.as_ref(), limit, filter),
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}

fn scan_jobs(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
) -> Result<RowStream, ProjectionError> {
    let mut namespace: Option<String> = None;
    let mut state: Option<JobState> = None;
    if let Some(raw) = filter {
        for (key, value) in parse_filter_clauses(raw)? {
            match key.as_str() {
                "namespace" => {
                    if namespace.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'namespace' clause".into(),
                        ));
                    }
                    namespace = Some(value);
                }
                "state" => {
                    if state.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'state' clause".into(),
                        ));
                    }
                    state = Some(parse_job_state(&value)?);
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.jobs"
                    )));
                }
            }
        }
    }
    let page = store
        .list_jobs(JobsFilter {
            namespace,
            state,
            page: Some(PageRequest {
                cursor: None,
                limit,
            }),
        })
        .map_err(|e| ProjectionError::Internal(e.to_string()))?;
    let rows = page
        .jobs
        .into_iter()
        .map(|s| Row {
            columns: vec![
                Value::String(s.id.to_string()),
                Value::String(s.namespace),
                Value::String(s.name),
                Value::S64(s.revision as i64),
                Value::String(s.state.to_string()),
                s.next_fire_at.map_or(Value::Null, dt_to_int_value),
                dt_to_int_value(s.created_at),
                dt_to_int_value(s.updated_at),
            ],
        })
        .collect();
    Ok(RowStream { rows })
}

fn scan_occurrences(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
) -> Result<RowStream, ProjectionError> {
    let mut state: Option<OccurrenceState> = None;
    let mut job_id: Option<Uuid> = None;
    if let Some(raw) = filter {
        for (key, value) in parse_filter_clauses(raw)? {
            match key.as_str() {
                "state" => {
                    if state.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'state' clause".into(),
                        ));
                    }
                    state = Some(parse_occurrence_state(&value)?);
                }
                "job_id" => {
                    if job_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'job_id' clause".into(),
                        ));
                    }
                    job_id = Some(parse_uuid(&value)?);
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.occurrences"
                    )));
                }
            }
        }
    }
    let occurrences = store
        .scan_all_occurrences(limit)
        .map_err(|e| ProjectionError::Internal(e.to_string()))?;
    let rows = occurrences
        .into_iter()
        .filter(|o| state.is_none_or(|s| s == o.state))
        .filter(|o| job_id.is_none_or(|j| j == o.job_id))
        .map(|o| Row {
            columns: vec![
                Value::String(o.id.to_string()),
                Value::String(o.job_id.to_string()),
                Value::S64(o.job_revision as i64),
                dt_to_int_value(o.scheduled_at),
                dt_to_int_value(o.eligible_at),
                o.deadline_at.map_or(Value::Null, dt_to_int_value),
                Value::String(occurrence_state_str(o.state).into()),
                Value::S64(o.coalesced_count as i64),
                dt_to_int_value(o.created_at),
            ],
        })
        .collect();
    Ok(RowStream { rows })
}

fn scan_executions(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
) -> Result<RowStream, ProjectionError> {
    let mut state: Option<ExecutionState> = None;
    let mut job_id: Option<Uuid> = None;
    if let Some(raw) = filter {
        for (key, value) in parse_filter_clauses(raw)? {
            match key.as_str() {
                "state" => {
                    if state.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'state' clause".into(),
                        ));
                    }
                    state = Some(parse_execution_state(&value)?);
                }
                "job_id" => {
                    if job_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'job_id' clause".into(),
                        ));
                    }
                    job_id = Some(parse_uuid(&value)?);
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.executions"
                    )));
                }
            }
        }
    }
    let executions = store
        .scan_all_executions(limit)
        .map_err(|e| ProjectionError::Internal(e.to_string()))?;
    let rows = executions
        .into_iter()
        .filter(|e| state.is_none_or(|s| s == e.state))
        .filter(|e| job_id.is_none_or(|j| j == e.job_id))
        .map(|e| Row {
            columns: vec![
                Value::String(e.id.to_string()),
                Value::String(e.occurrence_id.to_string()),
                Value::String(e.job_id.to_string()),
                Value::String(execution_state_str(e.state).into()),
                Value::S64(i64::from(e.attempt_count)),
                e.started_at.map_or(Value::Null, dt_to_int_value),
                e.completed_at.map_or(Value::Null, dt_to_int_value),
                e.next_attempt_at.map_or(Value::Null, dt_to_int_value),
                result_kind_value(e.result.as_ref()),
            ],
        })
        .collect();
    Ok(RowStream { rows })
}

fn scan_job_revisions(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
) -> Result<RowStream, ProjectionError> {
    let mut job_id: Option<Uuid> = None;
    let mut revision: Option<u64> = None;
    if let Some(raw) = filter {
        for (key, value) in parse_filter_clauses(raw)? {
            match key.as_str() {
                "job_id" => {
                    if job_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'job_id' clause".into(),
                        ));
                    }
                    job_id = Some(parse_uuid(&value)?);
                }
                "revision" => {
                    if revision.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'revision' clause".into(),
                        ));
                    }
                    revision = Some(value.parse::<u64>().map_err(|e| {
                        ProjectionError::UnsupportedFilter(format!(
                            "invalid revision '{value}': {e}"
                        ))
                    })?);
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.job_revisions"
                    )));
                }
            }
        }
    }
    let revisions = store
        .scan_all_job_revisions(limit)
        .map_err(|e| ProjectionError::Internal(e.to_string()))?;
    let rows = revisions
        .into_iter()
        .filter(|r| job_id.is_none_or(|j| j == r.job_id))
        .filter(|r| revision.is_none_or(|v| v == r.revision))
        .map(|r| Row {
            columns: vec![
                Value::String(r.job_id.to_string()),
                Value::S64(r.revision as i64),
                dt_to_int_value(r.effective_at),
            ],
        })
        .collect();
    Ok(RowStream { rows })
}

/// Parse the supported subset of SQL WHERE clauses:
///
/// - `key = 'value'`
/// - `key='value'`
/// - `key = <integer>` (unquoted non-negative decimal literal)
/// - `key = 'x' AND key = 'y'` (chain of `AND`)
///
/// Case-insensitive on the `AND` keyword; values are single-quoted
/// strings, or bare non-negative decimal integer literals. In both
/// cases the value is returned as an owned `String` — callers that
/// need a typed value (e.g. `u64` for `revision`) parse it themselves.
/// Malformed input yields [`ProjectionError::UnsupportedFilter`].
fn parse_filter_clauses(filter: &str) -> Result<Vec<(String, String)>, ProjectionError> {
    let bytes = filter.as_bytes();
    let mut pos = 0usize;
    let mut clauses = Vec::new();

    loop {
        pos = skip_ws(bytes, pos);
        if pos >= bytes.len() {
            break;
        }

        // Identifier
        let ident_start = pos;
        while pos < bytes.len() {
            let c = bytes[pos];
            if c.is_ascii_alphanumeric() || c == b'_' {
                pos += 1;
            } else {
                break;
            }
        }
        if pos == ident_start {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected identifier at position {ident_start}"
            )));
        }
        let key = filter[ident_start..pos].to_ascii_lowercase();

        pos = skip_ws(bytes, pos);

        // '='
        if pos >= bytes.len() || bytes[pos] != b'=' {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected '=' after '{key}'"
            )));
        }
        pos += 1;
        pos = skip_ws(bytes, pos);

        // Value: quoted string or bare non-negative integer literal.
        let value = if pos < bytes.len() && bytes[pos] == b'\'' {
            pos += 1;
            let value_start = pos;
            while pos < bytes.len() && bytes[pos] != b'\'' {
                pos += 1;
            }
            if pos >= bytes.len() {
                return Err(ProjectionError::UnsupportedFilter(format!(
                    "unterminated quoted string for '{key}'"
                )));
            }
            let v = filter[value_start..pos].to_string();
            pos += 1; // consume closing quote
            v
        } else if pos < bytes.len() && bytes[pos].is_ascii_digit() {
            let value_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            filter[value_start..pos].to_string()
        } else {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected quoted string or integer literal for '{key}'"
            )));
        };

        clauses.push((key, value));

        pos = skip_ws(bytes, pos);
        if pos >= bytes.len() {
            break;
        }

        // 'AND' (case-insensitive), followed by whitespace or EOI.
        let and_end = pos + 3;
        if and_end > bytes.len() || !filter[pos..and_end].eq_ignore_ascii_case("AND") {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected 'AND' at position {pos}"
            )));
        }
        // Must be followed by whitespace to form a word boundary.
        if and_end < bytes.len() && !bytes[and_end].is_ascii_whitespace() {
            return Err(ProjectionError::UnsupportedFilter(format!(
                "expected whitespace after 'AND' at position {pos}"
            )));
        }
        pos = and_end;
    }

    Ok(clauses)
}

fn skip_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn parse_job_state(s: &str) -> Result<JobState, ProjectionError> {
    match s {
        "enabled" => Ok(JobState::Enabled),
        "paused" => Ok(JobState::Paused),
        "blocked" => Ok(JobState::Blocked),
        "exhausted" => Ok(JobState::Exhausted),
        "completed" => Ok(JobState::Completed),
        "failed" => Ok(JobState::Failed),
        "deleted" => Ok(JobState::Deleted),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown job state '{other}'"
        ))),
    }
}

fn parse_occurrence_state(s: &str) -> Result<OccurrenceState, ProjectionError> {
    match s {
        "pending" => Ok(OccurrenceState::Pending),
        "eligible" => Ok(OccurrenceState::Eligible),
        "claimed" => Ok(OccurrenceState::Claimed),
        "running" => Ok(OccurrenceState::Running),
        "retry-wait" => Ok(OccurrenceState::RetryWait),
        "succeeded" => Ok(OccurrenceState::Succeeded),
        "failed" => Ok(OccurrenceState::Failed),
        "skipped" => Ok(OccurrenceState::Skipped),
        "cancelled" => Ok(OccurrenceState::Cancelled),
        "expired" => Ok(OccurrenceState::Expired),
        "blocked" => Ok(OccurrenceState::Blocked),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown occurrence state '{other}'"
        ))),
    }
}

fn parse_execution_state(s: &str) -> Result<ExecutionState, ProjectionError> {
    match s {
        "pending" => Ok(ExecutionState::Pending),
        "claimed" => Ok(ExecutionState::Claimed),
        "running" => Ok(ExecutionState::Running),
        "succeeded" => Ok(ExecutionState::Succeeded),
        "failed" => Ok(ExecutionState::Failed),
        "cancelled" => Ok(ExecutionState::Cancelled),
        "expired" => Ok(ExecutionState::Expired),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown execution state '{other}'"
        ))),
    }
}

fn parse_uuid(s: &str) -> Result<Uuid, ProjectionError> {
    Uuid::parse_str(s).map_err(|e| {
        ProjectionError::UnsupportedFilter(format!("invalid UUID '{s}': {e}"))
    })
}

fn dt_to_int_value(dt: Datetime) -> Value {
    let ns = dt
        .seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds));
    Value::S64(ns)
}

/// Kebab-case string matching the [`OccurrenceState`] serde
/// representation.
fn occurrence_state_str(s: OccurrenceState) -> &'static str {
    match s {
        OccurrenceState::Pending => "pending",
        OccurrenceState::Eligible => "eligible",
        OccurrenceState::Claimed => "claimed",
        OccurrenceState::Running => "running",
        OccurrenceState::RetryWait => "retry-wait",
        OccurrenceState::Succeeded => "succeeded",
        OccurrenceState::Failed => "failed",
        OccurrenceState::Skipped => "skipped",
        OccurrenceState::Cancelled => "cancelled",
        OccurrenceState::Expired => "expired",
        OccurrenceState::Blocked => "blocked",
    }
}

/// Kebab-case string matching the [`ExecutionState`] serde
/// representation.
fn execution_state_str(s: ExecutionState) -> &'static str {
    match s {
        ExecutionState::Pending => "pending",
        ExecutionState::Claimed => "claimed",
        ExecutionState::Running => "running",
        ExecutionState::Succeeded => "succeeded",
        ExecutionState::Failed => "failed",
        ExecutionState::Cancelled => "cancelled",
        ExecutionState::Expired => "expired",
    }
}

/// Discriminant for the terminal-result column. `None` before the
/// execution reaches a terminal state; otherwise `"success"` or
/// `"failure"` matching the [`ExecutionResult`] variant.
fn result_kind_value(result: Option<&ExecutionResult>) -> Value {
    match result {
        Some(ExecutionResult::Success(_)) => Value::String("success".into()),
        Some(ExecutionResult::Failure(_)) => Value::String("failure".into()),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::store::InMemoryStore;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec, LocalityPolicy,
        MisfirePolicy, Occurrence, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget,
        TimeoutPolicy,
    };

    fn scan_ctx(schema: &str, relation: &str) -> ScanRequest {
        ScanRequest {
            schema_name: schema.into(),
            relation_name: relation.into(),
            filter: None,
            limit: None,
            principal: "operator".into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn sample_spec(name: &str) -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: name.into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_060),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.components".into(),
                operation: "start".into(),
                request: vec![],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wasmos-chronos".into(),
                },
                grants: vec![],
                interface_hash: None,
            },
            policies: JobPolicies {
                misfire_grace_period: crate::types::Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: crate::types::Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: crate::types::Duration::from_secs(604_800),
                    failed_executions: crate::types::Duration::from_secs(2_592_000),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: vec![],
                preferred_features: vec![],
                required_labels: vec![],
                preferred_labels: vec![],
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Wait,
            },
            metadata: vec![],
            enabled: true,
        }
    }

    fn make_occurrence(job_id: uuid::Uuid, scheduled_secs: i64) -> Occurrence {
        let scheduled = Datetime::from_unix_secs(scheduled_secs);
        Occurrence {
            id: occurrence_id(job_id, 1, scheduled),
            job_id,
            job_revision: 1,
            scheduled_at: scheduled,
            eligible_at: scheduled,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: Datetime::from_unix_secs(1_000),
            coalesced_count: 1,
        }
    }

    #[test]
    fn schemas_advertises_wasmos_chronos_jobs_with_expected_columns() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let schemas = projections.schemas();
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].schema_name, "wasmos.chronos");
        let jobs = &schemas[0].relations[0];
        assert_eq!(jobs.relation_name, "jobs");
        assert_eq!(jobs.kind, RelationKind::Snapshot);
        let names: Vec<&str> = jobs.columns.iter().map(|c| c.column_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "job_id",
                "namespace",
                "name",
                "revision",
                "state",
                "next_fire_at_ns",
                "created_at_ns",
                "updated_at_ns",
            ]
        );
    }

    #[test]
    fn schemas_advertises_four_relations() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let schemas = projections.schemas();
        assert_eq!(schemas.len(), 1);
        let names: Vec<&str> = schemas[0]
            .relations
            .iter()
            .map(|r| r.relation_name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["jobs", "occurrences", "executions", "job_revisions"]
        );
        for rel in &schemas[0].relations {
            assert_eq!(rel.kind, RelationKind::Snapshot);
        }
        let occurrences = &schemas[0].relations[1];
        let occ_cols: Vec<&str> = occurrences
            .columns
            .iter()
            .map(|c| c.column_name.as_str())
            .collect();
        assert_eq!(
            occ_cols,
            vec![
                "occurrence_id",
                "job_id",
                "job_revision",
                "scheduled_at_ns",
                "eligible_at_ns",
                "deadline_at_ns",
                "state",
                "coalesced_count",
                "created_at_ns",
            ]
        );
        let deadline_col = occurrences
            .columns
            .iter()
            .find(|c| c.column_name == "deadline_at_ns")
            .unwrap();
        assert!(deadline_col.nullable);
        let executions = &schemas[0].relations[2];
        let exec_cols: Vec<&str> = executions
            .columns
            .iter()
            .map(|c| c.column_name.as_str())
            .collect();
        assert_eq!(
            exec_cols,
            vec![
                "execution_id",
                "occurrence_id",
                "job_id",
                "state",
                "attempt_count",
                "started_at_ns",
                "completed_at_ns",
                "next_attempt_at_ns",
                "result_kind",
            ]
        );
        let result_col = executions
            .columns
            .iter()
            .find(|c| c.column_name == "result_kind")
            .unwrap();
        assert!(result_col.nullable);
        let revisions = &schemas[0].relations[3];
        let rev_cols: Vec<&str> = revisions
            .columns
            .iter()
            .map(|c| c.column_name.as_str())
            .collect();
        assert_eq!(rev_cols, vec!["job_id", "revision", "effective_at_ns"]);
        for col in &revisions.columns {
            assert!(!col.nullable, "{} should be required", col.column_name);
        }
    }

    #[test]
    fn scan_returns_empty_on_fresh_store() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "jobs"))
            .unwrap();
        assert!(rows.rows.is_empty());
    }

    #[test]
    fn scan_returns_a_row_per_job() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "jobs"))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        // First column is job_id (UUIDv7 string).
        for row in &rows.rows {
            match &row.columns[0] {
                Value::String(s) => assert!(uuid::Uuid::parse_str(s).is_ok()),
                other => panic!("expected UUID string in column 0, got {other:?}"),
            }
        }
    }

    #[test]
    fn scan_occurrences_returns_a_row_per_occurrence() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occs = vec![
            make_occurrence(job.id, 2_000),
            make_occurrence(job.id, 3_000),
            make_occurrence(job.id, 4_000),
        ];
        inmem
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "occurrences"))
            .unwrap();
        assert_eq!(rows.rows.len(), 3);
        // Ordered scheduled_at DESC — first row is the 4_000-second one.
        let first = &rows.rows[0];
        // occurrence_id + job_id are UUID strings.
        match &first.columns[0] {
            Value::String(s) => assert!(uuid::Uuid::parse_str(s).is_ok()),
            other => panic!("expected UUID string, got {other:?}"),
        }
        match &first.columns[1] {
            Value::String(s) => assert_eq!(s, &job.id.to_string()),
            other => panic!("expected UUID string, got {other:?}"),
        }
        // scheduled_at_ns of first row corresponds to 4_000 seconds.
        assert_eq!(
            first.columns[3],
            Value::S64(4_000i64 * 1_000_000_000)
        );
        // deadline_at_ns is null for the fixture.
        assert_eq!(first.columns[5], Value::Null);
        // state column is kebab-case.
        assert_eq!(first.columns[6], Value::String("pending".into()));
    }

    #[test]
    fn scan_executions_returns_a_row_per_execution() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        inmem
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        inmem
            .create_execution(occ_id, job.id, 2, None, Datetime::from_unix_secs(2_001))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "executions"))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        let first = &rows.rows[0];
        // execution_id is a UUID string.
        match &first.columns[0] {
            Value::String(s) => assert!(uuid::Uuid::parse_str(s).is_ok()),
            other => panic!("expected UUID string, got {other:?}"),
        }
        // Pending state.
        assert_eq!(first.columns[3], Value::String("pending".into()));
        // Not yet started / completed / awaiting-retry.
        assert_eq!(first.columns[5], Value::Null);
        assert_eq!(first.columns[6], Value::Null);
        assert_eq!(first.columns[7], Value::Null);
        // No result yet.
        assert_eq!(first.columns[8], Value::Null);
    }

    #[test]
    fn scan_executions_result_kind_is_success_when_execution_succeeded() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        let exec = inmem
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        inmem
            .mark_execution_running(exec.id, Datetime::from_unix_secs(2_100))
            .unwrap();
        inmem
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                Datetime::from_unix_secs(2_200),
            )
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "executions"))
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        let row = &rows.rows[0];
        assert_eq!(row.columns[3], Value::String("succeeded".into()));
        // started_at + completed_at populated.
        assert_eq!(
            row.columns[5],
            Value::S64(2_100i64 * 1_000_000_000)
        );
        assert_eq!(
            row.columns[6],
            Value::S64(2_200i64 * 1_000_000_000)
        );
        // result_kind = success.
        assert_eq!(row.columns[8], Value::String("success".into()));
    }

    #[test]
    fn scan_unknown_schema_returns_schema_not_found() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let err = projections
            .scan(&scan_ctx("wasmos.other", "jobs"))
            .unwrap_err();
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn scan_unknown_relation_returns_relation_not_found() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let err = projections
            .scan(&scan_ctx("wasmos.chronos", "not_a_relation"))
            .unwrap_err();
        assert_eq!(err, ProjectionError::RelationNotFound);
    }

    fn spec_in(namespace: &str, name: &str) -> JobSpec {
        let mut s = sample_spec(name);
        s.namespace = namespace.into();
        s
    }

    fn scan_ctx_with_filter(schema: &str, relation: &str, filter: &str) -> ScanRequest {
        ScanRequest {
            schema_name: schema.into(),
            relation_name: relation.into(),
            filter: Some(filter.into()),
            limit: None,
            principal: "operator".into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        }
    }

    #[test]
    fn scan_jobs_with_namespace_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        inmem
            .create_job(spec_in("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(spec_in("prod", "b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(spec_in("staging", "c"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "jobs",
                "namespace = 'prod'",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        for row in &rows.rows {
            match &row.columns[1] {
                Value::String(ns) => assert_eq!(ns, "prod"),
                other => panic!("expected namespace string, got {other:?}"),
            }
        }
    }

    #[test]
    fn scan_jobs_with_state_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let a = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .set_job_state(
                a.id,
                a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "jobs",
                "state='paused'",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].columns[4], Value::String("paused".into()));
    }

    #[test]
    fn scan_jobs_with_namespace_and_state_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let prod_a = inmem
            .create_job(spec_in("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(spec_in("prod", "b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let staging_c = inmem
            .create_job(spec_in("staging", "c"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .set_job_state(
                prod_a.id,
                prod_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        inmem
            .set_job_state(
                staging_c.id,
                staging_c.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "jobs",
                "namespace = 'prod' AND state = 'paused'",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].columns[1], Value::String("prod".into()));
        assert_eq!(rows.rows[0].columns[2], Value::String("a".into()));
        assert_eq!(rows.rows[0].columns[4], Value::String("paused".into()));
    }

    #[test]
    fn scan_occurrences_with_state_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let mut occ_eligible = make_occurrence(job.id, 3_000);
        occ_eligible.state = OccurrenceState::Eligible;
        let occs = vec![
            make_occurrence(job.id, 2_000),
            occ_eligible,
            make_occurrence(job.id, 4_000),
        ];
        inmem
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "occurrences",
                "state = 'eligible'",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].columns[6], Value::String("eligible".into()));
    }

    #[test]
    fn scan_occurrences_with_job_id_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job_a = inmem
            .create_job(spec_in("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let job_b = inmem
            .create_job(spec_in("prod", "b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .materialize_occurrences(
                job_a.id,
                1,
                vec![make_occurrence(job_a.id, 2_000), make_occurrence(job_a.id, 3_000)],
                None,
            )
            .unwrap();
        inmem
            .materialize_occurrences(job_b.id, 1, vec![make_occurrence(job_b.id, 4_000)], None)
            .unwrap();
        let filter = format!("job_id = '{}'", job_a.id);
        let rows = projections
            .scan(&scan_ctx_with_filter("wasmos.chronos", "occurrences", &filter))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        for row in &rows.rows {
            match &row.columns[1] {
                Value::String(s) => assert_eq!(s, &job_a.id.to_string()),
                other => panic!("expected job_id string, got {other:?}"),
            }
        }
    }

    #[test]
    fn scan_executions_with_state_filter_pushdown_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        // Pending execution.
        inmem
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        // Succeeded execution.
        let succeeded = inmem
            .create_execution(occ_id, job.id, 2, None, Datetime::from_unix_secs(2_001))
            .unwrap();
        inmem
            .mark_execution_running(succeeded.id, Datetime::from_unix_secs(2_100))
            .unwrap();
        inmem
            .complete_execution(
                succeeded.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                Datetime::from_unix_secs(2_200),
            )
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "executions",
                "state = 'succeeded'",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].columns[3], Value::String("succeeded".into()));
    }

    #[test]
    fn scan_job_revisions_returns_a_row_per_revision() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        // First job with two revisions (create + update).
        let job_a = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        // Second job with one revision.
        inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_200))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "job_revisions"))
            .unwrap();
        assert_eq!(rows.rows.len(), 3);
        // Columns are (job_id, revision, effective_at_ns).
        for row in &rows.rows {
            assert_eq!(row.columns.len(), 3);
            match &row.columns[0] {
                Value::String(s) => assert!(uuid::Uuid::parse_str(s).is_ok()),
                other => panic!("expected UUID string, got {other:?}"),
            }
            match &row.columns[1] {
                Value::S64(_) => {}
                other => panic!("expected S64 revision, got {other:?}"),
            }
        }
        // Ordered by effective_at DESC — first row is the newest
        // (job_b create @ 1_200s).
        assert_eq!(
            rows.rows[0].columns[2],
            Value::S64(1_200i64 * 1_000_000_000)
        );
        // Last row is the oldest (job_a revision 1 @ 1_000s).
        assert_eq!(
            rows.rows[2].columns[2],
            Value::S64(1_000i64 * 1_000_000_000)
        );
    }

    #[test]
    fn scan_job_revisions_with_job_id_filter_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job_a = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let _job_b = inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_200))
            .unwrap();
        let filter = format!("job_id = '{}'", job_a.id);
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "job_revisions",
                &filter,
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        for row in &rows.rows {
            match &row.columns[0] {
                Value::String(s) => assert_eq!(s, &job_a.id.to_string()),
                other => panic!("expected job_id string, got {other:?}"),
            }
        }
        // Revisions 1 and 2 (order: effective_at DESC → rev 2 first).
        assert_eq!(rows.rows[0].columns[1], Value::S64(2));
        assert_eq!(rows.rows[1].columns[1], Value::S64(1));
    }

    #[test]
    fn scan_job_revisions_with_revision_integer_filter_returns_matching() {
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job_a = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let job_b = inmem
            .create_job(sample_spec("b"), creator(), Datetime::from_unix_secs(1_200))
            .unwrap();
        // revision = 1 (integer literal, unquoted) matches both job_a
        // rev 1 and job_b rev 1.
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "job_revisions",
                "revision = 1",
            ))
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        let seen: std::collections::HashSet<String> = rows
            .rows
            .iter()
            .map(|r| match &r.columns[0] {
                Value::String(s) => s.clone(),
                other => panic!("expected job_id string, got {other:?}"),
            })
            .collect();
        assert!(seen.contains(&job_a.id.to_string()));
        assert!(seen.contains(&job_b.id.to_string()));
        for row in &rows.rows {
            assert_eq!(row.columns[1], Value::S64(1));
        }
    }

    #[test]
    fn scan_with_unknown_filter_key_returns_unsupported_filter() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let err = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "jobs",
                "not_a_column = 'x'",
            ))
            .unwrap_err();
        match err {
            ProjectionError::UnsupportedFilter(_) => {}
            other => panic!("expected UnsupportedFilter, got {other:?}"),
        }
    }
}
