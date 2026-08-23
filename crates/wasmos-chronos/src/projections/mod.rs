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

use std::sync::Arc;

use wasmos_capability_authority::CapabilityAuthority;
use wasmos_sql_types::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, RowStream, ScanRequest, SchemaDefinition,
};

use crate::store::ChronosStore;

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

mod auth;
mod convert;
mod filter;
mod scan;
#[cfg(test)]
mod tests;

use auth::parse_principal_wire;
use scan::{
    scan_attempts, scan_executions, scan_failures, scan_job_revisions, scan_jobs,
    scan_occurrences,
};

