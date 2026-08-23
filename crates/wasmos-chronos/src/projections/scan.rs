//! Per-relation `scan_*` functions dispatched from
//! [`ChronosProjectionProvider::scan`]. One function per relation
//! (`jobs`, `occurrences`, `executions`, `failures`, `job_revisions`,
//! `attempts`); the failures scan is a projected filter over the
//! same store method the executions scan uses, restricted to
//! [`ExecutionState::Failed`].
//!
//! Each function parses the caller-supplied `filter` via
//! [`super::filter::parse_filter_clauses`], loads rows from the store,
//! applies any in-Rust predicates the store cannot push down,
//! consults the optional [`CapabilityAuthority`] via
//! [`super::auth`], and materializes [`Row`]s using the shared
//! [`super::convert`] helpers.

use std::collections::HashMap;
use std::sync::Arc;

use uuid::Uuid;
use wasmos_capability_authority::{CapabilityAuthority, Principal};
use wasmos_sql_types::projections::{ProjectionError, Row, RowStream};
use wasmos_sql_types::value::Value;

use crate::store::{ChronosStore, JobsFilter};
use crate::types::{ExecutionState, JobId, JobState, OccurrenceState, PageRequest};

use super::auth::{is_namespace_visible, resolve_namespace};
use super::convert::{
    dt_to_int_value, execution_state_str, occurrence_state_str, result_kind_value,
};
use super::filter::{
    parse_attempt_outcome, parse_execution_state, parse_filter_clauses, parse_job_state,
    parse_occurrence_state, parse_uuid,
};

pub(super) fn scan_jobs(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
    auth: Option<&(Arc<CapabilityAuthority>, Principal)>,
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
        // Row-level auth: drop jobs the caller is not authorized to
        // see in the namespace they live in. `namespace` is on the
        // row itself, so this is a straight per-row check with no
        // store lookups.
        .filter(|s| {
            auth.is_none_or(|(authority, principal)| {
                is_namespace_visible(authority, principal, &s.namespace)
            })
        })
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

pub(super) fn scan_occurrences(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
    auth: Option<&(Arc<CapabilityAuthority>, Principal)>,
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
    // Per-scan namespace cache. Occurrences do not carry `namespace`
    // directly, so a naive per-row `get_job` would be O(rows). The
    // cache keeps it O(distinct(job_id)) which is what "N+1 avoidance"
    // means here.
    let mut ns_cache: HashMap<JobId, Option<String>> = HashMap::new();
    let rows = occurrences
        .into_iter()
        .filter(|o| state.is_none_or(|s| s == o.state))
        .filter(|o| job_id.is_none_or(|j| j == o.job_id))
        .filter(|o| {
            auth.is_none_or(|(authority, principal)| {
                resolve_namespace(store, &mut ns_cache, o.job_id)
                    .as_deref()
                    .is_some_and(|ns| is_namespace_visible(authority, principal, ns))
            })
        })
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

pub(super) fn scan_executions(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
    auth: Option<&(Arc<CapabilityAuthority>, Principal)>,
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
    // Per-scan namespace cache; see `scan_occurrences` for rationale.
    let mut ns_cache: HashMap<JobId, Option<String>> = HashMap::new();
    let rows = executions
        .into_iter()
        .filter(|e| state.is_none_or(|s| s == e.state))
        .filter(|e| job_id.is_none_or(|j| j == e.job_id))
        .filter(|e| {
            auth.is_none_or(|(authority, principal)| {
                resolve_namespace(store, &mut ns_cache, e.job_id)
                    .as_deref()
                    .is_some_and(|ns| is_namespace_visible(authority, principal, ns))
            })
        })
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

/// Scan `wasmos.chronos.failures`.
///
/// Projected filter over [`ChronosStore::scan_all_executions`]
/// restricted to executions whose [`ExecutionState`] is
/// [`ExecutionState::Failed`]. Same column shape as
/// [`scan_executions`]; the intrinsic `state = Failed` pre-filter is
/// what makes this the "failures" view.
///
/// # Filter pushdown
///
/// Accepts the same shape of clauses as `executions` plus two
/// additional row-identifier predicates:
///
/// - `state = '...'` — layered on top of the intrinsic `Failed`
///   pre-filter. Passing `state = 'succeeded'` therefore yields zero
///   rows (`Failed AND Succeeded` is the empty set) rather than
///   silently overriding the intrinsic filter.
/// - `execution_id = '<uuid>'`
/// - `job_id = '<uuid>'`
/// - `occurrence_id = '<uuid>'`
///
/// Unknown keys / malformed UUIDs return
/// [`ProjectionError::UnsupportedFilter`], matching the sibling scan
/// functions. Row-level authorization uses the same
/// `HashMap<JobId, String>` namespace cache that
/// [`scan_executions`] uses — same rationale.
pub(super) fn scan_failures(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
    auth: Option<&(Arc<CapabilityAuthority>, Principal)>,
) -> Result<RowStream, ProjectionError> {
    let mut state: Option<ExecutionState> = None;
    let mut execution_id: Option<Uuid> = None;
    let mut job_id: Option<Uuid> = None;
    let mut occurrence_id: Option<Uuid> = None;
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
                "execution_id" => {
                    if execution_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'execution_id' clause".into(),
                        ));
                    }
                    execution_id = Some(parse_uuid(&value)?);
                }
                "job_id" => {
                    if job_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'job_id' clause".into(),
                        ));
                    }
                    job_id = Some(parse_uuid(&value)?);
                }
                "occurrence_id" => {
                    if occurrence_id.is_some() {
                        return Err(ProjectionError::UnsupportedFilter(
                            "duplicate 'occurrence_id' clause".into(),
                        ));
                    }
                    occurrence_id = Some(parse_uuid(&value)?);
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.failures"
                    )));
                }
            }
        }
    }
    let executions = store
        .scan_all_executions(limit)
        .map_err(|e| ProjectionError::Internal(e.to_string()))?;
    // Per-scan namespace cache; see `scan_occurrences` for rationale.
    let mut ns_cache: HashMap<JobId, Option<String>> = HashMap::new();
    let rows = executions
        .into_iter()
        // Intrinsic pre-filter — this is what makes the relation
        // "failures" rather than "executions".
        .filter(|e| e.state == ExecutionState::Failed)
        // Caller-supplied `state = '...'` is applied on top: if it
        // conflicts with the intrinsic pre-filter (e.g. 'succeeded'),
        // the intersection is empty and the caller sees zero rows.
        .filter(|e| state.is_none_or(|s| s == e.state))
        .filter(|e| execution_id.is_none_or(|id| id == e.id))
        .filter(|e| job_id.is_none_or(|j| j == e.job_id))
        .filter(|e| occurrence_id.is_none_or(|o| o == e.occurrence_id))
        .filter(|e| {
            auth.is_none_or(|(authority, principal)| {
                resolve_namespace(store, &mut ns_cache, e.job_id)
                    .as_deref()
                    .is_some_and(|ns| is_namespace_visible(authority, principal, ns))
            })
        })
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

pub(super) fn scan_job_revisions(
    store: &dyn ChronosStore,
    limit: u32,
    filter: Option<&str>,
    auth: Option<&(Arc<CapabilityAuthority>, Principal)>,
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
    // Per-scan namespace cache; see `scan_occurrences` for rationale.
    let mut ns_cache: HashMap<JobId, Option<String>> = HashMap::new();
    let rows = revisions
        .into_iter()
        .filter(|r| job_id.is_none_or(|j| j == r.job_id))
        .filter(|r| revision.is_none_or(|v| v == r.revision))
        .filter(|r| {
            auth.is_none_or(|(authority, principal)| {
                resolve_namespace(store, &mut ns_cache, r.job_id)
                    .as_deref()
                    .is_some_and(|ns| is_namespace_visible(authority, principal, ns))
            })
        })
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

/// Scan `wasmos.chronos.attempts`.
///
/// Attempts persistence is pending — the store carries no per-attempt
/// rows today (the dispatcher rolls attempt state into
/// [`crate::types::Execution::attempt_count`]). The schema is
/// advertised so operators can write
/// `SELECT ... FROM wasmos.chronos.attempts` without a
/// "relation not found" error; this scan therefore returns an empty
/// [`RowStream`]. Filter parsing still runs against the recognized
/// keys so schema-level typos surface as
/// [`ProjectionError::UnsupportedFilter`] rather than silently
/// producing zero rows for a "would-have-matched" query — but parsed
/// filters are otherwise dropped on the floor because there is nothing
/// to filter yet.
///
/// See the module-level "Attempts persistence — pending" note.
pub(super) fn scan_attempts(filter: Option<&str>) -> Result<RowStream, ProjectionError> {
    if let Some(raw) = filter {
        for (key, value) in parse_filter_clauses(raw)? {
            match key.as_str() {
                "execution_id" => {
                    // Parse to validate shape even though the value is
                    // discarded — surfaces malformed UUIDs early.
                    let _ = parse_uuid(&value)?;
                }
                "outcome" => {
                    // Same as above — validate the keyword against the
                    // known kebab-case values so callers see the same
                    // error shape they will once the store is wired.
                    let _ = parse_attempt_outcome(&value)?;
                }
                other => {
                    return Err(ProjectionError::UnsupportedFilter(format!(
                        "unknown filter key '{other}' for wasmos.chronos.attempts"
                    )));
                }
            }
        }
    }
    Ok(RowStream { rows: Vec::new() })
}
