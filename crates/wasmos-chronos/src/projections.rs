//! `wasmos.chronos.*` SELECT-visible relations via
//! [`ProjectionProvider`].
//!
//! S2g shipped one relation — `wasmos.chronos.jobs` — enough to
//! answer the operator-facing "what's scheduled and when's it firing
//! next?" query through the same SQL pipeline the CALL surface uses.
//! This module extends that surface with `wasmos.chronos.occurrences`,
//! `wasmos.chronos.executions`, `wasmos.chronos.job_revisions`,
//! `wasmos.chronos.attempts`, and `wasmos.chronos.failures` so
//! operators can also ask "what's materialized right now?", "what's
//! actually running / just ran?", "what was this job's history?",
//! "which per-attempt worker/heartbeat trail do we have?", and "what
//! failed recently?" without a bespoke API. The
//! occurrence/execution/revision relations lean on the store's
//! cross-job scan methods ([`ChronosStore::scan_all_occurrences`],
//! [`ChronosStore::scan_all_executions`], and
//! [`ChronosStore::scan_all_job_revisions`]).
//!
//! Six relations total: `jobs`, `occurrences`, `executions`,
//! `job_revisions`, `attempts`, and `failures`. The `failures` relation
//! is a projected filter over the same rows as `executions` — it
//! reuses [`ChronosStore::scan_all_executions`] and drops every row
//! that isn't in [`ExecutionState::Failed`]. Callers who want just
//! failures do not have to add a `WHERE state = 'failed'` clause
//! themselves.
//!
//! # Attempts persistence — pending
//!
//! `wasmos.chronos.attempts` is advertised in [`ProjectionProvider::schemas`]
//! so operators can write `SELECT ... FROM wasmos.chronos.attempts`
//! today without a "not implemented" error, but its `scan()` currently
//! returns zero rows. [`ChronosStore`] does not yet persist per-attempt
//! records — the dispatcher rolls attempt state into
//! [`crate::types::Execution::attempt_count`] and does not emit
//! discrete [`crate::types::Attempt`] rows. Attempts persistence
//! (a dedicated table + `create_attempt` / `list_attempts_for_execution`
//! / `scan_all_attempts` store methods) lands with the follow-up
//! dispatcher redesign that observes per-attempt state. Shipping the
//! schema early keeps operator-facing queries forward-compatible: once
//! the store writes attempts, this relation lights up automatically.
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
//! # Columns (`wasmos.chronos.attempts`)
//!
//! Schema-only for now — see "Attempts persistence — pending" above.
//! `scan()` returns an empty [`RowStream`]; filter parsing still runs
//! (unknown-key filters return [`ProjectionError::UnsupportedFilter`])
//! so operators surface schema-level typos even before the store
//! carries data.
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `attempt_id` | String | no | UUID |
//! | `execution_id` | String | no | UUID |
//! | `attempt_number` | S64 | no | 1-based sequence within the execution |
//! | `worker_id` | String | no | UUID |
//! | `started_at_ns` | S64 | no | Nanoseconds since Unix epoch |
//! | `heartbeat_at_ns` | S64 | no | Last heartbeat observed from the worker |
//! | `completed_at_ns` | S64 | yes | Populated once the attempt is terminal |
//! | `outcome` | String | yes | kebab-case [`crate::types::AttemptOutcome`] or null |
//!
//! # Columns (`wasmos.chronos.failures`)
//!
//! Projected filter over `wasmos.chronos.executions` restricted to
//! rows in [`ExecutionState::Failed`]. Same column shape as
//! `executions`; the filter is what makes it "failures". A caller
//! that passes `state = 'succeeded'` on this relation gets zero rows
//! (Failed AND Succeeded is empty) — the pre-filter runs first and
//! the parsed `state` filter is applied on top.
//!
//! | Column | Type | Nullable | Semantics |
//! |---|---|---|---|
//! | `execution_id` | String | no | UUID |
//! | `occurrence_id` | String | no | UUID |
//! | `job_id` | String | no | UUID |
//! | `state` | String | no | kebab-case [`ExecutionState`] — always `"failed"` |
//! | `attempt_count` | S64 | no | 1-based attempt number |
//! | `started_at_ns` | S64 | yes | Nanoseconds since Unix epoch |
//! | `completed_at_ns` | S64 | yes | |
//! | `next_attempt_at_ns` | S64 | yes | |
//! | `result_kind` | String | yes | `"success"` \| `"failure"` \| null |
//!
//! # Row-level authorization
//!
//! When constructed via [`ChronosProjectionProvider::new`] alone the
//! provider is permissive — every row is exposed to every caller,
//! matching the pre-S7 posture. Callers that want row-level filtering
//! attach an [`Arc<CapabilityAuthority>`] via
//! [`ChronosProjectionProvider::with_authority`]; `scan()` then
//! consults `authority.check(&caller_principal, wasmos:chronos/read,
//! [namespace = <row.namespace>])` for each candidate row and drops
//! rows the caller is not authorized to see. `jobs` carries the
//! namespace on the row itself; `occurrences`, `executions`, and
//! `job_revisions` carry only `job_id`, so a per-scan
//! `HashMap<JobId, String>` cache resolves each owning job's
//! namespace once per tick to avoid an N+1 hit on the store.
//!
//! # Filter pushdown (partial)
//!
//! `scan()` parses a small subset of `request.filter` — single- and
//! two-clause `key = 'value' [AND key = 'value']` WHERE fragments with
//! quoted string values (or bare non-negative integer literals) — and
//! forwards it to the store. For `wasmos.chronos.jobs` the parsed
//! filter reaches [`ChronosStore::list_jobs`] via [`JobsFilter`], so
//! predicates on `namespace` and `state` are truly pushed down. For
//! `wasmos.chronos.occurrences`, `wasmos.chronos.executions`,
//! `wasmos.chronos.job_revisions`, and `wasmos.chronos.failures` the
//! store's cross-job scan methods don't yet take a filter, so `state`,
//! `job_id`, `execution_id`, `occurrence_id`, and `revision` clauses
//! are applied in-Rust after the scan. For `wasmos.chronos.failures`
//! the intrinsic `state = Failed` pre-filter is applied first, then
//! any caller-supplied `state = '...'` clause is applied on top (so
//! e.g. `state = 'succeeded'` yields zero rows). Unknown filter keys
//! or unparseable filters return [`ProjectionError::UnsupportedFilter`];
//! anything else the SQL layer filters atop as before.

use std::collections::HashMap;
use std::sync::Arc;

use uuid::Uuid;
use wasmos_capability::CapabilityId;
use wasmos_capability_authority::{
    CapabilityAuthority, Constraint, Decision, Principal, PrincipalKind,
};
use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition,
};
use wasmos_sql_types::value::Value;

use crate::store::{ChronosStore, JobsFilter};
use crate::types::{
    AttemptOutcome, Datetime, ExecutionResult, ExecutionState, JobId, JobState, OccurrenceState,
    PageRequest,
};

/// The read capability rows are checked against under the row-level
/// authorization pass — same string the CALL surface's `get-job` /
/// `list-jobs` / `list-occurrences` procedures gate on.
const READ_CAP: &str = "wasmos:chronos/read";
/// The constraint key row-level authorization scopes a grant against.
/// Grants written as `wasmos:chronos/read` + `namespace = "<ns>"` are
/// what limit a caller to jobs in `<ns>`.
const NAMESPACE_CONSTRAINT_KEY: &str = "namespace";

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
/// Relation exposing per-execution attempts. Schema-only for now —
/// see the module docs' "Attempts persistence — pending" note.
pub const RELATION_ATTEMPTS: &str = "attempts";
/// Relation exposing the failure-summary view — a projected filter
/// over [`RELATION_EXECUTIONS`] restricted to
/// [`ExecutionState::Failed`]. Same column shape as `executions`.
pub const RELATION_FAILURES: &str = "failures";

/// [`ProjectionProvider`] impl for Chronos.
pub struct ChronosProjectionProvider {
    store: Arc<dyn ChronosStore>,
    /// Optional row-level authority. When `None`, `scan()` returns
    /// every row the store yields (the pre-S7 permissive posture).
    /// When `Some`, each candidate row is filtered by
    /// [`CapabilityAuthority::check`] against
    /// `(caller_principal, wasmos:chronos/read, namespace = <row.namespace>)`.
    authority: Option<Arc<CapabilityAuthority>>,
}

impl std::fmt::Debug for ChronosProjectionProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosProjectionProvider")
            .field("authority", &self.authority.as_ref().map(|_| "<attached>"))
            .finish_non_exhaustive()
    }
}

impl ChronosProjectionProvider {
    /// Construct a projection provider over the given store.
    ///
    /// The returned provider is *permissive* — every row the store
    /// yields is exposed to every caller. Callers that want the
    /// row-level authorization pass (ADR-0015 §Consequences follow-up,
    /// post-S7) attach a [`CapabilityAuthority`] via
    /// [`Self::with_authority`]. Keeping this constructor
    /// authority-free preserves the pre-S7 posture for callers that
    /// have not yet migrated.
    pub fn new(store: Arc<dyn ChronosStore>) -> Self {
        Self {
            store,
            authority: None,
        }
    }

    /// Attach a [`CapabilityAuthority`] to the provider so `scan()`
    /// enforces row-level authorization.
    ///
    /// For each candidate row, `scan()` calls
    /// `authority.check(&caller_principal, wasmos:chronos/read,
    /// [namespace = <row.namespace>])` and drops rows the caller is
    /// not authorized to see. For `wasmos.chronos.jobs` the row's
    /// namespace is on the row itself; for `occurrences`, `executions`,
    /// and `job_revisions` a per-scan `HashMap<JobId, String>` cache
    /// resolves each owning job's namespace once per tick — the
    /// alternative (an unconditional `get_job` per row) would be an
    /// N+1 hit on the store.
    #[must_use]
    pub fn with_authority(mut self, authority: Arc<CapabilityAuthority>) -> Self {
        self.authority = Some(authority);
        self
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
                RelationDefinition {
                    relation_name: RELATION_ATTEMPTS.into(),
                    columns: vec![
                        ColumnDefinition::required("attempt_id", ColumnType::String),
                        ColumnDefinition::required("execution_id", ColumnType::String),
                        ColumnDefinition::required("attempt_number", ColumnType::S64),
                        ColumnDefinition::required("worker_id", ColumnType::String),
                        ColumnDefinition::required("started_at_ns", ColumnType::S64),
                        ColumnDefinition::required("heartbeat_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("completed_at_ns", ColumnType::S64),
                        ColumnDefinition::nullable("outcome", ColumnType::String),
                    ],
                    kind: RelationKind::Snapshot,
                },
                RelationDefinition {
                    relation_name: RELATION_FAILURES.into(),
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
        // Row-level auth guard. Absent means permissive — the pre-S7
        // posture the plain `new` constructor documents.
        let auth = self
            .authority
            .as_ref()
            .map(|a| (Arc::clone(a), parse_principal_wire(&request.principal)));
        match request.relation_name.as_str() {
            RELATION_JOBS => scan_jobs(self.store.as_ref(), limit, filter, auth.as_ref()),
            RELATION_OCCURRENCES => {
                scan_occurrences(self.store.as_ref(), limit, filter, auth.as_ref())
            }
            RELATION_EXECUTIONS => {
                scan_executions(self.store.as_ref(), limit, filter, auth.as_ref())
            }
            RELATION_JOB_REVISIONS => {
                scan_job_revisions(self.store.as_ref(), limit, filter, auth.as_ref())
            }
            RELATION_ATTEMPTS => scan_attempts(filter),
            RELATION_FAILURES => {
                scan_failures(self.store.as_ref(), limit, filter, auth.as_ref())
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}

/// Return `true` if the caller identified by `principal` is
/// authorized to read a row whose owning job lives in `namespace`.
///
/// Consults `authority.check(&principal, wasmos:chronos/read,
/// [namespace = <namespace>])` and returns `true` on
/// [`Decision::Permit`] / `false` on [`Decision::Deny`]. A malformed
/// `wasmos:chronos/read` constant would be a build-time typo — we
/// treat any construction failure as a deny (fail-closed).
fn is_namespace_visible(
    authority: &CapabilityAuthority,
    principal: &Principal,
    namespace: &str,
) -> bool {
    let Ok(capability) = CapabilityId::new(READ_CAP) else {
        // Defense-in-depth: fail closed if the constant is ever
        // corrupted at build time. Practically unreachable.
        return false;
    };
    let constraints = [Constraint::new(
        NAMESPACE_CONSTRAINT_KEY,
        serde_json::Value::String(namespace.to_string()),
    )];
    matches!(
        authority.check(principal, &capability, &constraints),
        Decision::Permit { .. }
    )
}

/// Look up a job's namespace, memoizing the answer in `cache` so a
/// per-tick scan over N rows costs at most `distinct(job_id)`
/// `get_job` lookups rather than N.
///
/// Returns `None` if the store no longer carries a row for `job_id` —
/// the caller uses that as a signal to drop the row (a dangling
/// occurrence / execution / revision whose parent has been hard-
/// deleted cannot be attributed to any namespace and so cannot pass
/// a namespace-scoped grant check).
fn resolve_namespace(
    store: &dyn ChronosStore,
    cache: &mut HashMap<JobId, Option<String>>,
    job_id: JobId,
) -> Option<String> {
    if let Some(cached) = cache.get(&job_id) {
        return cached.clone();
    }
    let ns = store
        .get_job(job_id)
        .ok()
        .flatten()
        .map(|j| j.namespace);
    cache.insert(job_id, ns.clone());
    ns
}

/// Parse the SqlService wire-form principal into the typed
/// [`Principal`] the authority's `check(...)` API expects.
///
/// Wire form is `"kind:id"` (e.g. `"user:alice"`); bare strings
/// without a recognized `kind:` prefix fall back to
/// [`PrincipalKind::Service`] — matches the shape `src/sql.rs`'s
/// `parse_principal_wire` uses so the projection surface behaves the
/// same way the CALL surface does. Duplicated here (rather than
/// imported from `wasmos-runtime`) so `wasmos-chronos` stays free of
/// the runtime dep (ADR-0015 §Crate layout).
fn parse_principal_wire(raw: &str) -> Principal {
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

fn scan_jobs(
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

fn scan_occurrences(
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

fn scan_executions(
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
fn scan_failures(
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

fn scan_job_revisions(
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
fn scan_attempts(filter: Option<&str>) -> Result<RowStream, ProjectionError> {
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

fn parse_attempt_outcome(s: &str) -> Result<AttemptOutcome, ProjectionError> {
    match s {
        "success" => Ok(AttemptOutcome::Success),
        "retryable-failure" => Ok(AttemptOutcome::RetryableFailure),
        "permanent-failure" => Ok(AttemptOutcome::PermanentFailure),
        "cancelled" => Ok(AttemptOutcome::Cancelled),
        "timeout" => Ok(AttemptOutcome::Timeout),
        other => Err(ProjectionError::UnsupportedFilter(format!(
            "unknown attempt outcome '{other}'"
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
    fn schemas_advertises_six_relations() {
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
            vec![
                "jobs",
                "occurrences",
                "executions",
                "job_revisions",
                "attempts",
                "failures",
            ]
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
        let attempts = &schemas[0].relations[4];
        let attempt_cols: Vec<&str> = attempts
            .columns
            .iter()
            .map(|c| c.column_name.as_str())
            .collect();
        assert_eq!(
            attempt_cols,
            vec![
                "attempt_id",
                "execution_id",
                "attempt_number",
                "worker_id",
                "started_at_ns",
                "heartbeat_at_ns",
                "completed_at_ns",
                "outcome",
            ]
        );
        // completed_at_ns and outcome are the only nullable columns —
        // populated once the attempt reaches a terminal state.
        for col in &attempts.columns {
            let expect_nullable =
                matches!(col.column_name.as_str(), "completed_at_ns" | "outcome");
            assert_eq!(
                col.nullable, expect_nullable,
                "column {} nullable mismatch",
                col.column_name
            );
        }
        // Sixth relation — the failure-summary view. Same column
        // shape as executions; the intrinsic `state = Failed`
        // pre-filter lives in `scan_failures`, not in the schema.
        let failures = &schemas[0].relations[5];
        assert_eq!(failures.relation_name, "failures");
        let failure_cols: Vec<&str> = failures
            .columns
            .iter()
            .map(|c| c.column_name.as_str())
            .collect();
        assert_eq!(failure_cols, exec_cols);
        // Nullability matches executions column-for-column.
        for (fc, ec) in failures.columns.iter().zip(executions.columns.iter()) {
            assert_eq!(
                fc.nullable, ec.nullable,
                "failures column {} nullable must match executions",
                fc.column_name
            );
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
    fn scan_attempts_returns_empty_pending_persistence() {
        // Attempts persistence has not shipped yet — the schema is
        // advertised so operator queries don't error, but scan()
        // returns zero rows regardless of what the store carries.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        // Seed the store with a job + execution to prove the empty
        // result isn't just "nothing to scan" — attempts is empty
        // even when adjacent relations have data.
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let occ_id = uuid::Uuid::now_v7();
        inmem
            .create_execution(occ_id, job.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "attempts"))
            .unwrap();
        assert!(
            rows.rows.is_empty(),
            "attempts scan must be empty until store persists attempts"
        );
    }

    #[test]
    fn scan_attempts_with_unknown_execution_id_filter_returns_empty() {
        // A recognized filter key with a well-formed value parses
        // successfully and yields an empty stream — no rows exist to
        // match, and the parsed filter is dropped on the floor until
        // the store carries attempts. This guards the "parse but
        // ignore" contract the module doc describes.
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let projections = ChronosProjectionProvider::new(store);
        let unknown = uuid::Uuid::now_v7();
        let filter = format!("execution_id = '{unknown}'");
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "attempts",
                &filter,
            ))
            .unwrap();
        assert!(rows.rows.is_empty());
        // Sanity-check the negative side: an unknown filter key still
        // errors, matching the other relations' behavior.
        let err = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "attempts",
                "not_a_column = 'x'",
            ))
            .unwrap_err();
        match err {
            ProjectionError::UnsupportedFilter(_) => {}
            other => panic!("expected UnsupportedFilter, got {other:?}"),
        }
    }

    #[test]
    fn scan_failures_returns_only_failed_executions() {
        // Seed three executions in distinct lifecycle states — Failed,
        // Succeeded, Running — and assert `wasmos.chronos.failures`
        // exposes exactly the Failed one. This pins the intrinsic
        // `state = Failed` pre-filter that makes the relation a
        // failure-summary view rather than the full executions view.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();

        // 1) Failed execution — this is the row that must survive.
        let occ_failed = uuid::Uuid::now_v7();
        let failed = inmem
            .create_execution(occ_failed, job.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        inmem
            .mark_execution_running(failed.id, Datetime::from_unix_secs(2_100))
            .unwrap();
        inmem
            .complete_execution(
                failed.id,
                ExecutionState::Failed,
                ExecutionResult::Failure(crate::types::ExecutionError {
                    domain: "target".into(),
                    code: "boom".into(),
                    message: "kaboom".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                Datetime::from_unix_secs(2_200),
            )
            .unwrap();

        // 2) Succeeded execution — must be filtered out.
        let occ_success = uuid::Uuid::now_v7();
        let succeeded = inmem
            .create_execution(
                occ_success,
                job.id,
                1,
                None,
                Datetime::from_unix_secs(2_300),
            )
            .unwrap();
        inmem
            .mark_execution_running(succeeded.id, Datetime::from_unix_secs(2_350))
            .unwrap();
        inmem
            .complete_execution(
                succeeded.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                Datetime::from_unix_secs(2_400),
            )
            .unwrap();

        // 3) Running (non-terminal) execution — must be filtered out.
        let occ_running = uuid::Uuid::now_v7();
        let running = inmem
            .create_execution(
                occ_running,
                job.id,
                1,
                None,
                Datetime::from_unix_secs(2_500),
            )
            .unwrap();
        inmem
            .mark_execution_running(running.id, Datetime::from_unix_secs(2_550))
            .unwrap();

        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "failures"))
            .unwrap();
        assert_eq!(
            rows.rows.len(),
            1,
            "failures view must expose only the Failed execution"
        );
        let row = &rows.rows[0];
        // execution_id (col 0) matches the Failed row's UUID.
        assert_eq!(row.columns[0], Value::String(failed.id.to_string()));
        // state column is the kebab-case 'failed' — the intrinsic
        // pre-filter guarantees this.
        assert_eq!(row.columns[3], Value::String("failed".into()));
        // result_kind reflects Failure.
        assert_eq!(row.columns[8], Value::String("failure".into()));

        // Sanity-check the "state = 'succeeded' → empty" contract:
        // the caller-supplied filter is applied on top of the intrinsic
        // pre-filter, so `Failed AND Succeeded` is the empty set.
        let rows = projections
            .scan(&scan_ctx_with_filter(
                "wasmos.chronos",
                "failures",
                "state = 'succeeded'",
            ))
            .unwrap();
        assert!(
            rows.rows.is_empty(),
            "state='succeeded' on failures must yield zero rows (Failed AND Succeeded = empty)"
        );
    }

    #[test]
    fn scan_failures_respects_limit() {
        // Seed three Failed executions with strictly-increasing
        // started_at values and assert `limit = 2` returns 2 rows
        // rather than 3 — verifying the `limit` param propagates from
        // the ScanRequest all the way to `scan_all_executions(limit)`.
        // Uses only Failed executions so the pre-filter can't shrink
        // the result independently of the limit under test.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        let job = inmem
            .create_job(sample_spec("a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        for (idx, start_secs) in [(1u32, 2_000i64), (2, 2_100), (3, 2_200)] {
            let occ = uuid::Uuid::now_v7();
            let exec = inmem
                .create_execution(
                    occ,
                    job.id,
                    idx,
                    None,
                    Datetime::from_unix_secs(start_secs),
                )
                .unwrap();
            inmem
                .mark_execution_running(exec.id, Datetime::from_unix_secs(start_secs + 10))
                .unwrap();
            inmem
                .complete_execution(
                    exec.id,
                    ExecutionState::Failed,
                    ExecutionResult::Failure(crate::types::ExecutionError {
                        domain: "target".into(),
                        code: "boom".into(),
                        message: "kaboom".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    Datetime::from_unix_secs(start_secs + 20),
                )
                .unwrap();
        }

        // Baseline: no limit → all three Failed rows.
        let rows = projections
            .scan(&scan_ctx("wasmos.chronos", "failures"))
            .unwrap();
        assert_eq!(rows.rows.len(), 3);

        // limit = 2 must cap the row count. Every row is Failed, so
        // the pre-filter cannot mask a limit bug.
        let request = ScanRequest {
            schema_name: "wasmos.chronos".into(),
            relation_name: "failures".into(),
            filter: None,
            limit: Some(2),
            principal: "operator".into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        };
        let rows = projections.scan(&request).unwrap();
        assert_eq!(
            rows.rows.len(),
            2,
            "limit=2 must propagate to scan_all_executions and cap the result"
        );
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

    // ---- Row-level authorization (S7 follow-up) ----------------------
    //
    // These tests exercise the `.with_authority(...)` builder that
    // layers row-level filtering onto the projection surface. Each
    // test seeds a `CapabilityAuthority` with a grant scoped to a
    // specific namespace, then asserts that a scan by a caller whose
    // grant matches only `prod` sees only `prod` rows even when the
    // store carries rows from other namespaces (`staging` etc.).

    use wasmos_capability::CapabilityId as AuthCapabilityId;
    use wasmos_capability_authority::{
        CapabilityAuthority as Auth, Constraint as AuthConstraint,
        GenesisPolicy, Grant, Principal as AuthPrincipal, SqliteGrantStore,
    };

    fn scan_ctx_as(schema: &str, relation: &str, principal_wire: &str) -> ScanRequest {
        ScanRequest {
            schema_name: schema.into(),
            relation_name: relation.into(),
            filter: None,
            limit: None,
            principal: principal_wire.into(),
            capabilities: vec!["wasmos:chronos/read".into()],
        }
    }

    /// Build a fresh in-memory `CapabilityAuthority` seeded with a
    /// single `wasmos:chronos/read` grant for `user:<name>` scoped to
    /// `namespace = <ns>`. Every other namespace should deny under
    /// this authority.
    fn auth_with_ns_grant(user: &str, ns: &str) -> Arc<Auth> {
        let grant = Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: AuthPrincipal::user(user),
            capability: AuthCapabilityId::new("wasmos:chronos/read").unwrap(),
            constraints: vec![AuthConstraint::new(
                "namespace",
                serde_json::Value::String(ns.into()),
            )],
            expires_at: None,
            granted_by: AuthPrincipal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let store: Arc<dyn wasmos_capability_authority::GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(
            Auth::open(store, GenesisPolicy::Config(vec![grant])).expect("open authority"),
        )
    }

    #[test]
    fn scan_jobs_returns_all_rows_when_no_authority_attached() {
        // Pre-S7 permissive default: without `.with_authority(...)`
        // the provider must expose every row the store carries,
        // regardless of the caller's namespace. Guards the
        // pre-existing behavior every existing embedder relies on.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let projections = ChronosProjectionProvider::new(store);
        inmem
            .create_job(spec_in("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(spec_in("staging", "b"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "jobs", "user:anyone"))
            .unwrap();
        assert_eq!(rows.rows.len(), 2, "permissive default must expose every row");
    }

    #[test]
    fn scan_jobs_filters_rows_when_authority_denies_namespace() {
        // Alice's grant is scoped to `namespace=prod`. A scan by
        // `user:alice` must see the prod job and NOT the staging one.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let authority = auth_with_ns_grant("alice", "prod");
        let projections =
            ChronosProjectionProvider::new(store).with_authority(authority);

        inmem
            .create_job(spec_in("prod", "prod-a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        inmem
            .create_job(
                spec_in("staging", "staging-b"),
                creator(),
                Datetime::from_unix_secs(1_000),
            )
            .unwrap();

        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "jobs", "user:alice"))
            .unwrap();
        assert_eq!(rows.rows.len(), 1, "only the prod row should survive");
        assert_eq!(rows.rows[0].columns[1], Value::String("prod".into()));
        assert_eq!(rows.rows[0].columns[2], Value::String("prod-a".into()));

        // A caller with NO matching grant (bob) sees nothing.
        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "jobs", "user:bob"))
            .unwrap();
        assert!(
            rows.rows.is_empty(),
            "caller without any grant must see zero rows"
        );
    }

    #[test]
    fn scan_occurrences_filters_by_owning_job_namespace() {
        // Occurrences carry `job_id` but not `namespace` directly.
        // The provider must resolve each occurrence's owning job's
        // namespace and filter by that — verifying the per-scan
        // `HashMap<JobId, String>` lookup path.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let authority = auth_with_ns_grant("carol", "prod");
        let projections =
            ChronosProjectionProvider::new(store).with_authority(authority);

        let prod = inmem
            .create_job(spec_in("prod", "prod-a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let staging = inmem
            .create_job(
                spec_in("staging", "staging-b"),
                creator(),
                Datetime::from_unix_secs(1_000),
            )
            .unwrap();
        inmem
            .materialize_occurrences(
                prod.id,
                1,
                vec![
                    make_occurrence(prod.id, 2_000),
                    make_occurrence(prod.id, 3_000),
                ],
                None,
            )
            .unwrap();
        inmem
            .materialize_occurrences(
                staging.id,
                1,
                vec![make_occurrence(staging.id, 4_000)],
                None,
            )
            .unwrap();

        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "occurrences", "user:carol"))
            .unwrap();
        assert_eq!(
            rows.rows.len(),
            2,
            "only the two prod occurrences should survive; staging is denied"
        );
        // Column index 1 is `job_id`; both surviving rows must belong
        // to the prod job.
        for row in &rows.rows {
            match &row.columns[1] {
                Value::String(s) => assert_eq!(s, &prod.id.to_string()),
                other => panic!("expected prod job_id, got {other:?}"),
            }
        }
    }

    #[test]
    fn scan_executions_filters_by_owning_job_namespace() {
        // Same shape as `scan_occurrences_filters_by_owning_job_namespace`
        // but on executions — different store scan method, same
        // namespace-cache-based filter.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let authority = auth_with_ns_grant("dan", "prod");
        let projections =
            ChronosProjectionProvider::new(store).with_authority(authority);

        let prod = inmem
            .create_job(spec_in("prod", "prod-a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        let staging = inmem
            .create_job(
                spec_in("staging", "staging-b"),
                creator(),
                Datetime::from_unix_secs(1_000),
            )
            .unwrap();
        let prod_occ = uuid::Uuid::now_v7();
        let staging_occ = uuid::Uuid::now_v7();
        inmem
            .create_execution(prod_occ, prod.id, 1, None, Datetime::from_unix_secs(2_000))
            .unwrap();
        inmem
            .create_execution(
                staging_occ,
                staging.id,
                1,
                None,
                Datetime::from_unix_secs(2_001),
            )
            .unwrap();

        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "executions", "user:dan"))
            .unwrap();
        assert_eq!(
            rows.rows.len(),
            1,
            "only the prod execution should survive; staging is denied"
        );
        // Column index 2 is `job_id`.
        match &rows.rows[0].columns[2] {
            Value::String(s) => assert_eq!(s, &prod.id.to_string()),
            other => panic!("expected prod job_id, got {other:?}"),
        }
    }

    #[test]
    fn scan_job_revisions_filters_by_owning_job_namespace() {
        // job_revisions carry `job_id` but not `namespace`; same
        // filter shape as occurrences / executions.
        let inmem = Arc::new(InMemoryStore::new());
        let store: Arc<dyn ChronosStore> = inmem.clone();
        let authority = auth_with_ns_grant("erin", "prod");
        let projections =
            ChronosProjectionProvider::new(store).with_authority(authority);

        let prod = inmem
            .create_job(spec_in("prod", "prod-a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        // Bump prod job to revision 2 so job_revisions carries 2 rows
        // for it.
        inmem
            .set_job_state(
                prod.id,
                prod.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let _staging = inmem
            .create_job(
                spec_in("staging", "staging-b"),
                creator(),
                Datetime::from_unix_secs(1_200),
            )
            .unwrap();

        let rows = projections
            .scan(&scan_ctx_as("wasmos.chronos", "job_revisions", "user:erin"))
            .unwrap();
        assert_eq!(
            rows.rows.len(),
            2,
            "prod carries 2 revisions; staging revision must be filtered out"
        );
        for row in &rows.rows {
            match &row.columns[0] {
                Value::String(s) => assert_eq!(s, &prod.id.to_string()),
                other => panic!("expected prod job_id, got {other:?}"),
            }
        }
    }
}
