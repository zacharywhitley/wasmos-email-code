//! Chronos persistence abstraction.
//!
//! [`ChronosStore`] is the backend-neutral trait the planner,
//! dispatcher, and procedure surface all sit on. It exposes just
//! enough operations for S1: job CRUD, revision-scoped reads, due-
//! job scan, atomic occurrence materialization, occurrence listing.
//! Execution / attempt / claim operations arrive in a follow-up
//! sub-slice (S1b3) when the dispatcher needs them.
//!
//! # Implementations
//!
//! - [`InMemoryStore`] — the S1b implementation. `HashMap`-backed
//!   behind a single [`std::sync::Mutex`]. Fast, transactional by
//!   virtue of coarse locking, and used by every unit + integration
//!   test that doesn't specifically exercise SQLite. Loses
//!   everything on drop.
//! - `SqliteStore` — lands in S1b2 via `sqlite-component-core` per
//!   ADR-0015 §Persistence. Same trait, same tests.
//!
//! # Atomicity contract
//!
//! [`ChronosStore::materialize_occurrences`] must insert the new
//! occurrences *and* advance the job's `next_fire_at` cursor in one
//! atomic step (spec §20.3). Advancing first can lose an
//! occurrence; inserting first can duplicate one after recovery.
//! Deterministic occurrence-ids ([`super::types::occurrence_id`])
//! provide an additional dedup layer, but the store still owes the
//! atomicity — the id only catches duplicate *materialization
//! attempts*, not a lost cursor advance.
//!
//! # Optimistic concurrency
//!
//! Every mutating method that takes `expected_revision: u64` returns
//! [`SchedulerError::Conflict`] if the job's current revision
//! differs. Callers should re-read the job and retry.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobPolicies, JobRevision, JobSpec, JobState, JobSummary, Occurrence, OccurrenceId,
    OccurrenceState, OccurrenceSummary, PageInfo, PageRequest, PrincipalRef, SchedulerError,
};

// ---------------------------------------------------------------------
// Filter + page + result types the trait references
// ---------------------------------------------------------------------

/// Filter shape accepted by [`ChronosStore::list_jobs`].
#[derive(Debug, Clone, Default)]
pub struct JobsFilter {
    /// If set, restrict to jobs in this namespace.
    pub namespace: Option<String>,
    /// If set, restrict to jobs in this state.
    pub state: Option<JobState>,
    /// Page cursor.
    pub page: Option<PageRequest>,
}

/// A page of [`JobSummary`] rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobPage {
    /// Rows.
    pub jobs: Vec<JobSummary>,
    /// Cursor for the next page.
    pub page: PageInfo,
}

/// A page of [`OccurrenceSummary`] rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrencePage {
    /// Rows.
    pub occurrences: Vec<OccurrenceSummary>,
    /// Cursor for the next page.
    pub page: PageInfo,
}

/// Per-occurrence outcome from [`ChronosStore::materialize_occurrences`].
///
/// `Serialize`/`Deserialize` derives were added so downstream Raft-
/// gated store implementations (see the sibling
/// `crates/wasmos-chronos-openraft-store/`) can carry the outcome
/// back through the Raft log without a serde-mirror type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InsertResult {
    /// The occurrence was inserted.
    Inserted,
    /// An occurrence with the same deterministic id already existed;
    /// the insert was a no-op. Expected under recovery + leader change.
    AlreadyExists,
}

// ---------------------------------------------------------------------
// The trait
// ---------------------------------------------------------------------

/// Backend-neutral persistence surface for Chronos.
///
/// All methods are synchronous. Async is layered above at the
/// dispatcher / procedure boundary via the same `mpsc + oneshot +
/// block_in_place` bridge `wasmos-scheduler` uses (ADR-0013
/// §Sync-invoke → async-tokio bridging).
pub trait ChronosStore: Send + Sync + std::fmt::Debug {
    // --- Jobs ---

    /// Insert a new job. Assigns a fresh [`JobId`] (UUIDv7), sets
    /// revision to 1, marks it Enabled if `spec.enabled` is true
    /// (Paused otherwise), and returns the full [`Job`] row plus the
    /// initial [`JobRevision`] persisted alongside.
    ///
    /// Uniqueness of `(namespace, name)` is enforced —
    /// [`SchedulerError::Conflict`] if it collides.
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError>;

    /// Update a job's spec with optimistic concurrency. Bumps the
    /// revision and persists a new [`JobRevision`] snapshot.
    /// Occurrences already materialized keep referencing their
    /// original revision.
    fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError>;

    /// Fetch a job by id. `Ok(None)` for missing; error only on
    /// backend failures.
    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError>;

    /// Fetch a job's full detail (summary + spec + optional blocked
    /// reason).
    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError>;

    /// Transition a job's state with optimistic concurrency. Used
    /// by pause/resume/block/etc. Bumps revision on any state
    /// transition (state is part of the job's material shape).
    fn set_job_state(
        &self,
        id: JobId,
        expected_revision: u64,
        state: JobState,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError>;

    /// Tombstone a job. Historical occurrences and executions remain
    /// subject to retention policy — this call does not erase them.
    /// Returns [`SchedulerError::NotFound`] if the id is unknown,
    /// [`SchedulerError::Conflict`] if the revision is stale.
    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError>;

    /// List jobs matching a filter. Returned rows are sorted by
    /// `(namespace, name)` for stability. Pagination is opaque; the
    /// cursor format is store-defined but must round-trip identity
    /// on unmodified data.
    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError>;

    /// Scan for enabled jobs whose `next_fire_at` is at or before
    /// `before`, up to `limit`. Used by the planner. Returns them
    /// sorted by ascending `next_fire_at`.
    fn scan_due_jobs(&self, before: Datetime, limit: u32) -> Result<Vec<Job>, SchedulerError>;

    /// Fetch a specific frozen job revision (the snapshot occurrences
    /// reference).
    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError>;

    // --- Occurrences (planner) ---

    /// Atomically insert `occurrences` and advance the job's
    /// `next_fire_at` cursor.
    ///
    /// The two operations MUST commit together — see the
    /// atomicity-contract note in the module docs. Deterministic
    /// occurrence-ids dedup insert-side race conditions: a duplicate
    /// insert returns [`InsertResult::AlreadyExists`] for that row.
    ///
    /// `expected_revision` gates the cursor advance so a concurrent
    /// `update_job` cannot bump the revision between the planner's
    /// scan and its write. Returns [`SchedulerError::Conflict`] on
    /// mismatch.
    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError>;

    /// Fetch an occurrence by id.
    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError>;

    /// List occurrences for a job. Sorted by descending
    /// `scheduled_at` (most recent first) so the default page shows
    /// what happened lately.
    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError>;

    /// Update an occurrence's state.
    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state: OccurrenceState,
    ) -> Result<(), SchedulerError>;

    /// Merge into an existing occurrence — bumps its `coalesced_count`
    /// by `count_delta`. Used by [`ConcurrencyPolicy::Queue`]'s
    /// [`QueueOverflowPolicy::Coalesce`] overflow to fold a newly
    /// materialized occurrence into an already-queued Pending one
    /// rather than dispatching / skipping it.
    ///
    /// Returns [`SchedulerError::NotFound`] if `id` is unknown.
    /// The row's `state` field is not inspected — callers own the
    /// invariant that `id` is Pending (or otherwise a valid coalesce
    /// target). Returns the updated [`Occurrence`] so callers can log
    /// the new count without a follow-up read.
    ///
    /// [`ConcurrencyPolicy::Queue`]: crate::types::ConcurrencyPolicy::Queue
    /// [`QueueOverflowPolicy::Coalesce`]: crate::types::QueueOverflowPolicy::Coalesce
    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError>;

    /// Scan for occurrences ready to be dispatched — currently
    /// `Pending` with `eligible_at <= before`. Returned sorted by
    /// ascending `eligible_at`. Used by the dispatcher (S1f2).
    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError>;

    // --- Executions (dispatcher) ---

    /// Create a new [`Execution`] for an occurrence.
    ///
    /// `attempt_count` is 1 for the first execution of an occurrence,
    /// 2 for the first retry, etc. `next_attempt_at = None` means the
    /// execution is ready immediately; `Some(t)` gates the execution
    /// until `t` (retry backoff). Initial state is
    /// [`ExecutionState::Pending`].
    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        now: Datetime,
    ) -> Result<Execution, SchedulerError>;

    /// Insert an [`Execution`] verbatim — the row's `id`, `state`,
    /// `attempt_count`, and every other field are honoured as
    /// supplied.
    ///
    /// Used by the ADR-0015 §Rollout S7 continuity-migration accept
    /// path ([`crate::dispatcher::Dispatcher::resume_from_migration`])
    /// so a destination worker can materialise the SAME execution the
    /// source was running rather than minting a fresh row with a new
    /// UUID + attempt-count. [`create_execution`] cannot be reused
    /// here because it mints its own `id`.
    ///
    /// Idempotency contract: if a row with `exec.id` already exists
    /// the store MUST return [`InsertResult::AlreadyExists`] without
    /// mutating the existing row — a duplicate-delivered migration
    /// payload is a legitimate operating condition, not an error.
    /// A fresh insert returns [`InsertResult::Inserted`].
    ///
    /// # Default implementation
    ///
    /// The default returns
    /// [`SchedulerError::InternalError`]. Store backends that intend
    /// to support the migration-accept path must override it. The
    /// per-store follow-ups are tracked against ADR-0015 §S7 —
    /// [`crate::store::InMemoryStore`] implements it today; SQLite +
    /// OpenRaft-backed stores need matching landings alongside their
    /// distributed-migration wire-up.
    ///
    /// [`create_execution`]: Self::create_execution
    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        let _ = exec;
        Err(SchedulerError::InternalError(
            "insert_execution: this ChronosStore backend does not yet implement the \
             ADR-0015 §S7 migration-accept path (override insert_execution to enable)"
                .into(),
        ))
    }

    /// Serialize the entire store state as canonical bytes.
    ///
    /// Consumed by ADR-0015 §S6(b): the OpenRaft state-machine's
    /// `RaftSnapshotBuilder::build_snapshot` calls this once per
    /// `SnapshotPolicy` trigger, ships the bytes to lagging
    /// followers, and hands them to their
    /// [`restore_from_snapshot`] on the receive side. Only
    /// [`InMemoryStore`] implements it today; SQLite +
    /// OpenRaft-backed stores return `InternalError` so an
    /// embedder wiring snapshot policy against them gets a clear
    /// diagnostic rather than silent data loss.
    ///
    /// The byte layout is a version-prefixed envelope; the exact
    /// codec is an implementation detail of each backend.
    ///
    /// [`restore_from_snapshot`]: Self::restore_from_snapshot
    fn snapshot_bytes(&self) -> Result<Vec<u8>, SchedulerError> {
        Err(SchedulerError::InternalError(
            "snapshot_bytes: this ChronosStore backend does not implement \
             ADR-0015 §S6(b) snapshotting (override snapshot_bytes + \
             restore_from_snapshot to enable)"
                .into(),
        ))
    }

    /// Replace all store state with the decoded snapshot bytes.
    ///
    /// Symmetric with [`snapshot_bytes`]. Bytes MUST come from a
    /// call to `snapshot_bytes` on the SAME backend type — mixing
    /// codecs across backend types returns
    /// [`SchedulerError::StorageError`]. Version mismatch,
    /// corrupt payload, or missing envelope prefix all surface as
    /// `StorageError` with a diagnostic message; the store's
    /// pre-existing state is left UNCHANGED on error.
    ///
    /// [`snapshot_bytes`]: Self::snapshot_bytes
    fn restore_from_snapshot(&self, bytes: &[u8]) -> Result<(), SchedulerError> {
        let _ = bytes;
        Err(SchedulerError::InternalError(
            "restore_from_snapshot: this ChronosStore backend does not implement \
             ADR-0015 §S6(b) snapshotting (override snapshot_bytes + \
             restore_from_snapshot to enable)"
                .into(),
        ))
    }

    /// Fetch an execution by id.
    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError>;

    /// Transition an execution to [`ExecutionState::Running`]. Stamps
    /// `started_at = now`.
    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError>;

    /// Terminal-transition an execution. `state` must be
    /// [`ExecutionState::Succeeded`], `Failed`, `Cancelled`, or
    /// `Expired`. Stamps `completed_at = now` and stores `result`.
    fn complete_execution(
        &self,
        id: ExecutionId,
        state: ExecutionState,
        result: ExecutionResult,
        now: Datetime,
    ) -> Result<Execution, SchedulerError>;

    /// Scan for pending executions ready to run — currently
    /// [`ExecutionState::Pending`] with `next_attempt_at IS NULL OR
    /// next_attempt_at <= before`. Returned sorted by ascending
    /// eligibility. Used by the dispatcher for retry pickup.
    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError>;

    /// All executions for an occurrence, ordered by ascending
    /// attempt_count. Used by the procedures surface to render
    /// execution history.
    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError>;

    /// True if the job has any execution currently in an active state
    /// (`Pending`, `Claimed`, or `Running`). Used by the dispatcher
    /// to enforce concurrency policies like `ForbidOverlap`.
    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError>;

    /// All active executions for a job — those in `Pending`, `Claimed`,
    /// or `Running`. Used by the dispatcher's `Replace` concurrency
    /// path to enumerate what to cancel before starting a new
    /// execution, and by the `Queue` path when it needs to inspect
    /// the queue for `DropOldest`. Ordering is not guaranteed —
    /// callers that need the oldest execution should walk the returned
    /// list explicitly.
    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError>;

    /// Number of active executions for a job — same filter as
    /// [`ChronosStore::list_active_executions_for_job`]. Used by the
    /// dispatcher's `Queue` concurrency path to compare against
    /// `QueuePolicy::maximum_depth` without materializing the full
    /// list of executions.
    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError>;

    // --- Cross-job scans (projections) ---

    /// Scan up to `limit` occurrences across all jobs, most-recent
    /// first (ordered by `scheduled_at DESC`). Used by the
    /// `wasmos.chronos.occurrences` projection relation. State-agnostic:
    /// returns rows in every lifecycle state.
    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError>;

    /// Scan up to `limit` executions across all jobs, most-recent
    /// first (ordered by `started_at DESC NULLS LAST`, then by
    /// created-time DESC as a tiebreaker so pending-and-never-started
    /// executions still sort by newest first). Used by the
    /// `wasmos.chronos.executions` projection relation. State-agnostic:
    /// returns rows in every lifecycle state.
    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError>;

    /// Scan up to `limit` job-revisions across all jobs, most-recent
    /// first (ordered by `effective_at DESC`). Used by the
    /// `wasmos.chronos.job_revisions` projection relation. All
    /// historical revisions are returned — the projection exposes the
    /// full revision timeline so operators can audit `update_job`
    /// history.
    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError>;

    // --- Retention (compactor) ---

    /// Delete an execution row + any terminal state attached to it.
    ///
    /// Terminal-only precondition: refuses to delete an execution in
    /// [`ExecutionState::Pending`], [`ExecutionState::Claimed`], or
    /// [`ExecutionState::Running`] — those represent live in-flight
    /// work and deleting them would silently drop it. Returns
    /// [`SchedulerError::Conflict`] in that case.
    ///
    /// Returns [`SchedulerError::NotFound`] if the id is unknown.
    /// Idempotency: repeated calls on an already-deleted id return
    /// `NotFound` — callers upstream (the retention compactor) treat
    /// that as a benign race.
    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError>;

    /// Delete an occurrence row and cascade-delete every execution
    /// that references it.
    ///
    /// Terminal-only precondition on the occurrence itself: refuses
    /// to delete an occurrence in [`OccurrenceState::Pending`],
    /// [`OccurrenceState::Eligible`], [`OccurrenceState::Claimed`],
    /// [`OccurrenceState::Running`], or [`OccurrenceState::RetryWait`].
    /// Returns [`SchedulerError::Conflict`] in that case.
    ///
    /// The cascade does not require the child executions to be
    /// terminal — an active execution rooted at a terminal occurrence
    /// is a shape the store shouldn't create in the first place, and
    /// the compactor prefers to delete evidence of retention decisions
    /// atomically rather than partially.
    ///
    /// Returns [`SchedulerError::NotFound`] if the id is unknown.
    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError>;
}

// ---------------------------------------------------------------------
// InMemoryStore
// ---------------------------------------------------------------------

/// Thread-safe in-memory [`ChronosStore`]. HashMap-backed under one
/// [`Mutex`]; every method acquires the lock for the duration of the
/// call, which is what gives us the [atomicity
/// contract](self#atomicity-contract) for free.
///
/// Loses everything on drop. Use `SqliteStore` (S1b2) for anything
/// that needs to survive restart.
#[derive(Debug, Default)]
pub struct InMemoryStore {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    jobs: HashMap<JobId, Job>,
    /// `(namespace, name) -> job_id` uniqueness index.
    names: HashMap<(String, String), JobId>,
    /// `(job_id, revision) -> JobRevision`.
    revisions: HashMap<(JobId, u64), JobRevision>,
    occurrences: HashMap<OccurrenceId, Occurrence>,
    executions: HashMap<ExecutionId, Execution>,
}

/// Versioned envelope prefix for `InMemoryStore::snapshot_bytes`.
/// A snapshot's first byte is this version; the rest is a
/// `serde_json`-encoded [`SnapshotV1`]. Bumping the prefix
/// invalidates all older snapshots — consumers get
/// [`SchedulerError::StorageError`] rather than a silent
/// misparse. The JSON payload itself is forward-compatible for
/// additive field changes; a version bump is only required when
/// the codec or the on-wire shape of the versioned envelope
/// itself changes.
const SNAPSHOT_VERSION_V1: u8 = 1;

/// On-wire snapshot shape for [`InMemoryStore::snapshot_bytes`] v1.
///
/// [`State`] holds three `HashMap`s whose keys are non-string
/// tuples (`(namespace, name)`, `(job_id, revision)`). JSON only
/// allows string map keys, so we flatten each map to a `Vec` and
/// rebuild the maps on restore. The `names` index is fully
/// derived from `jobs` (each job carries its own namespace + name
/// + id), so we do NOT persist it — [`InMemoryStore::restore_from_snapshot`]
/// rebuilds it from the `jobs` list.
#[derive(serde::Serialize, serde::Deserialize)]
struct SnapshotV1 {
    jobs: Vec<Job>,
    revisions: Vec<JobRevision>,
    occurrences: Vec<Occurrence>,
    executions: Vec<Execution>,
}

impl InMemoryStore {
    /// Construct an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn snapshot_revision(job: &Job) -> JobRevision {
        JobRevision {
            job_id: job.id,
            revision: job.revision,
            schedule: job.schedule.clone(),
            target: job.target.clone(),
            identity: job.identity.clone(),
            policies: job.policies.clone(),
            placement: job.placement.clone(),
            effective_at: job.updated_at,
        }
    }

    fn build_job(
        id: JobId,
        revision: u64,
        spec: JobSpec,
        state: JobState,
        created_at: Datetime,
        created_by: PrincipalRef,
        updated_at: Datetime,
        updated_by: PrincipalRef,
        next_fire_at: Option<Datetime>,
    ) -> Job {
        Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision,
            state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at,
            created_by,
            updated_at,
            updated_by,
            next_fire_at,
        }
    }

    fn to_summary(job: &Job) -> JobSummary {
        JobSummary {
            id: job.id,
            namespace: job.namespace.clone(),
            name: job.name.clone(),
            revision: job.revision,
            state: job.state,
            next_fire_at: job.next_fire_at,
            created_at: job.created_at,
            updated_at: job.updated_at,
        }
    }

    fn to_occurrence_summary(occ: &Occurrence) -> OccurrenceSummary {
        OccurrenceSummary {
            id: occ.id,
            job_id: occ.job_id,
            job_revision: occ.job_revision,
            scheduled_at: occ.scheduled_at,
            eligible_at: occ.eligible_at,
            state: occ.state,
            coalesced_count: occ.coalesced_count,
        }
    }

    fn spec_from_job(job: &Job) -> JobSpec {
        JobSpec {
            namespace: job.namespace.clone(),
            name: job.name.clone(),
            schedule: job.schedule.clone(),
            target: job.target.clone(),
            identity: job.identity.clone(),
            policies: job.policies.clone(),
            placement: job.placement.clone(),
            metadata: job.metadata.clone(),
            enabled: matches!(job.state, JobState::Enabled),
        }
    }
}

impl ChronosStore for InMemoryStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let key = (spec.namespace.clone(), spec.name.clone());
        if state.names.contains_key(&key) {
            return Err(SchedulerError::Conflict(format!(
                "job {}.{} already exists",
                spec.namespace, spec.name
            )));
        }
        let id = Uuid::now_v7();
        let job_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let job = Self::build_job(
            id,
            1,
            spec,
            job_state,
            now,
            created_by.clone(),
            now,
            created_by,
            None,
        );
        state.revisions.insert((id, 1), Self::snapshot_revision(&job));
        state.names.insert(key, id);
        state.jobs.insert(id, job.clone());
        Ok(job)
    }

    fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        // Rename check: if (namespace, name) is changing, verify the
        // new key is free.
        let old_key = (existing.namespace.clone(), existing.name.clone());
        let new_key = (spec.namespace.clone(), spec.name.clone());
        if new_key != old_key && state.names.contains_key(&new_key) {
            return Err(SchedulerError::Conflict(format!(
                "job {}.{} already exists",
                spec.namespace, spec.name
            )));
        }
        let new_revision = existing.revision + 1;
        // Enabled → keep state; Paused → keep Paused. Terminal states
        // (Completed, Failed, Deleted) refuse updates.
        let new_state = match existing.state {
            JobState::Enabled | JobState::Paused | JobState::Blocked | JobState::Exhausted => {
                if spec.enabled {
                    JobState::Enabled
                } else {
                    JobState::Paused
                }
            }
            JobState::Completed | JobState::Failed | JobState::Deleted => {
                return Err(SchedulerError::Conflict(format!(
                    "job {} is in terminal state {} and cannot be updated",
                    id, existing.state
                )));
            }
        };
        let job = Self::build_job(
            id,
            new_revision,
            spec,
            new_state,
            existing.created_at,
            existing.created_by,
            now,
            updated_by,
            existing.next_fire_at,
        );
        state.revisions.insert((id, new_revision), Self::snapshot_revision(&job));
        if new_key != old_key {
            state.names.remove(&old_key);
            state.names.insert(new_key, id);
        }
        state.jobs.insert(id, job.clone());
        Ok(job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.jobs.get(&id).cloned())
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let Some(job) = state.jobs.get(&id) else {
            return Ok(None);
        };
        Ok(Some(JobDetail {
            summary: Self::to_summary(job),
            spec: Self::spec_from_job(job),
            blocked_reason: None,
        }))
    }

    fn set_job_state(
        &self,
        id: JobId,
        expected_revision: u64,
        new_state: JobState,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let mut updated = existing.clone();
        updated.state = new_state;
        updated.revision = existing.revision + 1;
        updated.updated_at = now;
        updated.updated_by = updated_by;
        state
            .revisions
            .insert((id, updated.revision), Self::snapshot_revision(&updated));
        state.jobs.insert(id, updated.clone());
        Ok(updated)
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        state.names.remove(&(existing.namespace, existing.name));
        state.jobs.remove(&id);
        // Occurrences and revisions retained for retention policy.
        // A separate compactor removes them per JobPolicies.retention.
        Ok(())
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Job> = state
            .jobs
            .values()
            .filter(|j| {
                filter
                    .namespace
                    .as_ref()
                    .is_none_or(|ns| ns == &j.namespace)
                    && filter.state.is_none_or(|s| s == j.state)
            })
            .collect();
        matching.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
        let page = filter.page.unwrap_or(PageRequest {
            cursor: None,
            limit: 50,
        });
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(matching.len());
        let slice = &matching[start.min(matching.len())..end];
        let next_cursor = if end < matching.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(JobPage {
            jobs: slice.iter().map(|j| Self::to_summary(j)).collect(),
            page: PageInfo { next_cursor },
        })
    }

    fn scan_due_jobs(&self, before: Datetime, limit: u32) -> Result<Vec<Job>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut due: Vec<&Job> = state
            .jobs
            .values()
            .filter(|j| j.state == JobState::Enabled)
            .filter(|j| {
                j.next_fire_at
                    .is_some_and(|t| datetime_le(t, before))
            })
            .collect();
        due.sort_by(|a, b| a.next_fire_at.cmp(&b.next_fire_at));
        Ok(due
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.revisions.get(&(job_id, revision)).cloned())
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .jobs
            .get(&job_id)
            .ok_or_else(|| SchedulerError::NotFound(format!("job {job_id}")))?
            .clone();
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {} (planner cursor stale)",
                job_id, existing.revision, expected_revision
            )));
        }
        let mut results = Vec::with_capacity(occurrences.len());
        for occ in occurrences {
            if state.occurrences.contains_key(&occ.id) {
                results.push(InsertResult::AlreadyExists);
            } else {
                state.occurrences.insert(occ.id, occ);
                results.push(InsertResult::Inserted);
            }
        }
        // Advance the cursor. Note: we do NOT bump the job revision
        // here — advancing next_fire_at is a planner-owned field
        // whose changes shouldn't be visible as a revision bump to
        // callers.
        let mut updated = existing;
        updated.next_fire_at = new_next_fire;
        state.jobs.insert(job_id, updated);
        Ok(results)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.occurrences.get(&id).cloned())
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Occurrence> = state
            .occurrences
            .values()
            .filter(|o| o.job_id == job_id)
            .collect();
        matching.sort_by(|a, b| b.scheduled_at.seconds.cmp(&a.scheduled_at.seconds)
            .then(b.scheduled_at.nanoseconds.cmp(&a.scheduled_at.nanoseconds)));
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(matching.len());
        let slice = &matching[start.min(matching.len())..end];
        let next_cursor = if end < matching.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(OccurrencePage {
            occurrences: slice.iter().map(|o| Self::to_occurrence_summary(o)).collect(),
            page: PageInfo { next_cursor },
        })
    }

    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state_val: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let occ = state
            .occurrences
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        occ.state = state_val;
        Ok(())
    }

    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let occ = state
            .occurrences
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        occ.coalesced_count = occ.coalesced_count.saturating_add(count_delta);
        Ok(occ.clone())
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Occurrence> = state
            .occurrences
            .values()
            .filter(|o| o.state == OccurrenceState::Pending)
            .filter(|o| datetime_le(o.eligible_at, before))
            .collect();
        matching.sort_by(|a, b| a.eligible_at.cmp(&b.eligible_at));
        Ok(matching
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        _now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let exec = Execution {
            id: Uuid::now_v7(),
            occurrence_id,
            job_id,
            state: ExecutionState::Pending,
            attempt_count,
            assigned_worker: None,
            claim_id: None,
            started_at: None,
            completed_at: None,
            next_attempt_at,
            result: None,
        };
        state.executions.insert(exec.id, exec.clone());
        Ok(exec)
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        if state.executions.contains_key(&exec.id) {
            return Ok(InsertResult::AlreadyExists);
        }
        state.executions.insert(exec.id, exec);
        Ok(InsertResult::Inserted)
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.executions.get(&id).cloned())
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let exec = state
            .executions
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        exec.state = ExecutionState::Running;
        exec.started_at = Some(now);
        Ok(exec.clone())
    }

    fn complete_execution(
        &self,
        id: ExecutionId,
        state_val: ExecutionState,
        result: ExecutionResult,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        if !matches!(
            state_val,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "complete_execution requires a terminal state, got {state_val:?}"
            )));
        }
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let exec = state
            .executions
            .get_mut(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        exec.state = state_val;
        exec.completed_at = Some(now);
        exec.result = Some(result);
        Ok(exec.clone())
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<&Execution> = state
            .executions
            .values()
            .filter(|e| e.state == ExecutionState::Pending)
            .filter(|e| {
                e.next_attempt_at
                    .is_none_or(|t| datetime_le(t, before))
            })
            .collect();
        // Sort by next_attempt_at (None first — ready immediately).
        matching.sort_by(|a, b| a.next_attempt_at.cmp(&b.next_attempt_at));
        Ok(matching
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut matching: Vec<Execution> = state
            .executions
            .values()
            .filter(|e| e.occurrence_id == occurrence_id)
            .cloned()
            .collect();
        matching.sort_by_key(|e| e.attempt_count);
        Ok(matching)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state.executions.values().any(|e| {
            e.job_id == job_id
                && matches!(
                    e.state,
                    ExecutionState::Pending
                        | ExecutionState::Claimed
                        | ExecutionState::Running
                )
        }))
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state
            .executions
            .values()
            .filter(|e| {
                e.job_id == job_id
                    && matches!(
                        e.state,
                        ExecutionState::Pending
                            | ExecutionState::Claimed
                            | ExecutionState::Running
                    )
            })
            .cloned()
            .collect())
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        Ok(state
            .executions
            .values()
            .filter(|e| {
                e.job_id == job_id
                    && matches!(
                        e.state,
                        ExecutionState::Pending
                            | ExecutionState::Claimed
                            | ExecutionState::Running
                    )
            })
            .count())
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<Occurrence> = state.occurrences.values().cloned().collect();
        all.sort_by(|a, b| b.scheduled_at.cmp(&a.scheduled_at));
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<Execution> = state.executions.values().cloned().collect();
        // Sort by started_at DESC NULLS LAST; break ties by execution
        // id DESC (UUIDv7 is time-ordered, so id ordering mirrors the
        // SQLite `created_at DESC` tiebreaker).
        all.sort_by(|a, b| match (a.started_at, b.started_at) {
            (Some(av), Some(bv)) => bv.cmp(&av).then_with(|| b.id.cmp(&a.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b.id.cmp(&a.id),
        });
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let mut all: Vec<JobRevision> = state.revisions.values().cloned().collect();
        // Descending effective_at; tiebreak on (job_id, revision) DESC
        // for stable ordering when two revisions share a timestamp.
        all.sort_by(|a, b| {
            b.effective_at
                .cmp(&a.effective_at)
                .then_with(|| b.job_id.cmp(&a.job_id))
                .then_with(|| b.revision.cmp(&a.revision))
        });
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .executions
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id}")))?;
        if matches!(
            existing.state,
            ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running
        ) {
            return Err(SchedulerError::Conflict(format!(
                "execution {id} is in active state {:?}; retention refuses to delete live work",
                existing.state
            )));
        }
        state.executions.remove(&id);
        Ok(())
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        let existing = state
            .occurrences
            .get(&id)
            .ok_or_else(|| SchedulerError::NotFound(format!("occurrence {id}")))?;
        if matches!(
            existing.state,
            OccurrenceState::Pending
                | OccurrenceState::Eligible
                | OccurrenceState::Claimed
                | OccurrenceState::Running
                | OccurrenceState::RetryWait
        ) {
            return Err(SchedulerError::Conflict(format!(
                "occurrence {id} is in active state {:?}; retention refuses to delete live work",
                existing.state
            )));
        }
        state.executions.retain(|_, e| e.occurrence_id != id);
        state.occurrences.remove(&id);
        Ok(())
    }

    fn snapshot_bytes(&self) -> Result<Vec<u8>, SchedulerError> {
        let state = self.state.lock().map_err(|_| poisoned())?;
        let snap = SnapshotV1 {
            jobs: state.jobs.values().cloned().collect(),
            revisions: state.revisions.values().cloned().collect(),
            occurrences: state.occurrences.values().cloned().collect(),
            executions: state.executions.values().cloned().collect(),
        };
        let payload = serde_json::to_vec(&snap).map_err(|e| {
            SchedulerError::InternalError(format!("snapshot_bytes: JSON encode failed: {e}"))
        })?;
        let mut out = Vec::with_capacity(payload.len() + 1);
        out.push(SNAPSHOT_VERSION_V1);
        out.extend_from_slice(&payload);
        Ok(out)
    }

    fn restore_from_snapshot(&self, bytes: &[u8]) -> Result<(), SchedulerError> {
        let (&version, payload) = bytes.split_first().ok_or_else(|| {
            SchedulerError::StorageError(
                "restore_from_snapshot: empty payload (need at least 1 version byte)".into(),
            )
        })?;
        if version != SNAPSHOT_VERSION_V1 {
            return Err(SchedulerError::StorageError(format!(
                "restore_from_snapshot: unknown version prefix {version} \
                 (this build understands v{SNAPSHOT_VERSION_V1})"
            )));
        }
        let snap: SnapshotV1 = serde_json::from_slice(payload).map_err(|e| {
            SchedulerError::StorageError(format!(
                "restore_from_snapshot: JSON decode failed: {e}"
            ))
        })?;
        // Build the new state entirely OUTSIDE the mutex so an
        // error above leaves the store's pre-existing state
        // untouched (the trait contract). The names index is
        // rebuilt from `jobs` since it's derivable.
        let mut fresh = State::default();
        for job in snap.jobs {
            fresh.names.insert((job.namespace.clone(), job.name.clone()), job.id);
            fresh.jobs.insert(job.id, job);
        }
        for rev in snap.revisions {
            fresh.revisions.insert((rev.job_id, rev.revision), rev);
        }
        for occ in snap.occurrences {
            fresh.occurrences.insert(occ.id, occ);
        }
        for exec in snap.executions {
            fresh.executions.insert(exec.id, exec);
        }
        let mut state = self.state.lock().map_err(|_| poisoned())?;
        *state = fresh;
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn poisoned() -> SchedulerError {
    SchedulerError::InternalError("in-memory store mutex poisoned".to_string())
}

fn datetime_le(a: Datetime, b: Datetime) -> bool {
    (a.seconds, a.nanoseconds) <= (b.seconds, b.nanoseconds)
}

// Unused-import-suppressor for JobPolicies until it's referenced in a
// helper that the S1b3 dispatcher slice will add. The type is used by
// callers (via the JobSpec / Job records) but not by any store method
// signature directly — keeping the import documented so a later
// refactor doesn't remove it and then re-add it.
#[allow(dead_code)]
type _KeepPoliciesImport = JobPolicies;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, LocalityPolicy,
        MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind,
        RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };
    use crate::types::{ExecutionResult, ExecutionState};

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn sample_spec(namespace: &str, name: &str) -> JobSpec {
        JobSpec {
            namespace: namespace.into(),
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
                misfire_grace_period: Duration_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: Some(Duration_secs(30)),
                    execution_timeout: Some(Duration_secs(600)),
                    cancellation_grace_period: Duration_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration_secs(604_800),
                    failed_executions: Duration_secs(2_592_000),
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

    #[allow(non_snake_case)]
    fn Duration_secs(s: u64) -> crate::types::Duration {
        crate::types::Duration::from_secs(s)
    }

    #[test]
    fn create_then_get_roundtrips() {
        let store = InMemoryStore::new();
        let created = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert_eq!(created.namespace, "prod");
        assert_eq!(created.revision, 1);
        assert_eq!(created.state, JobState::Enabled);
        let fetched = store.get_job(created.id).unwrap().unwrap();
        assert_eq!(fetched, created);
    }

    #[test]
    fn create_conflicts_on_duplicate_name() {
        let store = InMemoryStore::new();
        store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn update_bumps_revision_and_snapshots() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mut new_spec = sample_spec("prod", "nightly");
        new_spec.enabled = false;
        let updated = store
            .update_job(job.id, 1, new_spec, creator(), now())
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.state, JobState::Paused);
        // Both revisions are queryable.
        assert!(store.get_revision(job.id, 1).unwrap().is_some());
        assert!(store.get_revision(job.id, 2).unwrap().is_some());
    }

    #[test]
    fn update_conflicts_on_stale_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .update_job(job.id, 999, sample_spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn set_job_state_bumps_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let paused = store
            .set_job_state(job.id, 1, JobState::Paused, creator(), now())
            .unwrap();
        assert_eq!(paused.state, JobState::Paused);
        assert_eq!(paused.revision, 2);
    }

    #[test]
    fn delete_conflicts_on_stale_revision_then_succeeds() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.delete_job(job.id, 999),
            Err(SchedulerError::Conflict(_))
        ));
        store.delete_job(job.id, 1).unwrap();
        assert!(store.get_job(job.id).unwrap().is_none());
    }

    #[test]
    fn list_jobs_filters_and_paginates() {
        let store = InMemoryStore::new();
        for i in 0..5 {
            store
                .create_job(
                    sample_spec("prod", &format!("job-{i}")),
                    creator(),
                    now(),
                )
                .unwrap();
        }
        for i in 0..3 {
            store
                .create_job(
                    sample_spec("staging", &format!("job-{i}")),
                    creator(),
                    now(),
                )
                .unwrap();
        }
        let page = store
            .list_jobs(JobsFilter {
                namespace: Some("prod".into()),
                state: Some(JobState::Enabled),
                page: Some(PageRequest {
                    cursor: None,
                    limit: 3,
                }),
            })
            .unwrap();
        assert_eq!(page.jobs.len(), 3);
        assert_eq!(page.page.next_cursor, Some("3".into()));
        let page2 = store
            .list_jobs(JobsFilter {
                namespace: Some("prod".into()),
                state: Some(JobState::Enabled),
                page: Some(PageRequest {
                    cursor: Some("3".into()),
                    limit: 3,
                }),
            })
            .unwrap();
        assert_eq!(page2.jobs.len(), 2);
        assert!(page2.page.next_cursor.is_none());
    }

    #[test]
    fn scan_due_jobs_returns_only_enabled_with_next_fire_le_horizon() {
        let store = InMemoryStore::new();
        let j1 = store
            .create_job(sample_spec("prod", "a"), creator(), now())
            .unwrap();
        let _j2 = store
            .create_job(sample_spec("prod", "b"), creator(), now())
            .unwrap();
        // Set next_fire_at on j1 only.
        let cursor = Datetime::from_unix_secs(1_800_000_030);
        store
            .materialize_occurrences(j1.id, 1, vec![], Some(cursor))
            .unwrap();
        let due = store
            .scan_due_jobs(Datetime::from_unix_secs(1_800_000_060), 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, j1.id);
    }

    #[test]
    fn materialize_dedups_on_deterministic_id() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let scheduled = Datetime::from_unix_secs(1_800_000_100);
        let id = occurrence_id(job.id, 1, scheduled);
        let occ = Occurrence {
            id,
            job_id: job.id,
            job_revision: 1,
            scheduled_at: scheduled,
            eligible_at: scheduled,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        let r1 = store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], Some(scheduled))
            .unwrap();
        assert_eq!(r1, vec![InsertResult::Inserted]);
        // Second call with same occurrence-id is a no-op (recovery
        // path, per the atomicity contract).
        let r2 = store
            .materialize_occurrences(job.id, 1, vec![occ], Some(scheduled))
            .unwrap();
        assert_eq!(r2, vec![InsertResult::AlreadyExists]);
    }

    #[test]
    fn materialize_conflicts_on_stale_revision() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.materialize_occurrences(job.id, 999, vec![], None),
            Err(SchedulerError::Conflict(_))
        ));
    }

    #[test]
    fn scan_eligible_occurrences_returns_pending_within_horizon() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "j"), creator(), now())
            .unwrap();
        let mk = |secs: i64, state: OccurrenceState| Occurrence {
            id: occurrence_id(job.id, 1, Datetime::from_unix_secs(secs)),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state,
            created_at: now(),
            coalesced_count: 1,
        };
        let occs = vec![
            mk(100, OccurrenceState::Pending),
            mk(200, OccurrenceState::Pending),
            mk(150, OccurrenceState::Succeeded),
        ];
        store
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let eligible = store
            .scan_eligible_occurrences(Datetime::from_unix_secs(150), 10)
            .unwrap();
        // Only the Pending occurrence at 100 is eligible; 200 is
        // past horizon, 150 is not Pending.
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].scheduled_at.seconds, 100);
    }

    #[test]
    fn create_execution_and_get_roundtrip() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        assert_eq!(exec.state, ExecutionState::Pending);
        assert_eq!(exec.attempt_count, 1);
        assert_eq!(exec.next_attempt_at, None);
        let fetched = store.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(fetched, exec);
    }

    #[test]
    fn complete_execution_requires_terminal_state() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store
            .complete_execution(
                exec.id,
                ExecutionState::Running,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap_err();
        assert!(matches!(err, SchedulerError::InvalidPolicy(_)));
    }

    #[test]
    fn scan_ready_executions_returns_pending_within_horizon() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Immediate-ready execution.
        let e1 = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        // Retry-waiting execution.
        let e2 = store
            .create_execution(
                occ_id,
                job_id,
                2,
                Some(Datetime::from_unix_secs(1_800_000_100)),
                now(),
            )
            .unwrap();
        // Past-horizon retry.
        let _e3 = store
            .create_execution(
                occ_id,
                job_id,
                3,
                Some(Datetime::from_unix_secs(1_800_000_500)),
                now(),
            )
            .unwrap();
        let ready = store
            .scan_ready_executions(Datetime::from_unix_secs(1_800_000_200), 10)
            .unwrap();
        assert_eq!(ready.len(), 2);
        let ready_ids: Vec<_> = ready.iter().map(|e| e.id).collect();
        assert!(ready_ids.contains(&e1.id));
        assert!(ready_ids.contains(&e2.id));
    }

    #[test]
    fn list_executions_for_occurrence_orders_by_attempt() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        for n in [3, 1, 2] {
            store.create_execution(occ_id, job_id, n, None, now()).unwrap();
        }
        let all = store.list_executions_for_occurrence(occ_id).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].attempt_count, 1);
        assert_eq!(all[1].attempt_count, 2);
        assert_eq!(all[2].attempt_count, 3);
    }

    #[test]
    fn list_active_executions_for_job_returns_only_active() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let other_job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Active executions for our job.
        let e_pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(e_running.id, now()).unwrap();
        // Terminal execution for the same job — should be filtered out.
        let e_done = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .complete_execution(
                e_done.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        // Active execution for a different job — should be filtered out.
        store
            .create_execution(Uuid::now_v7(), other_job_id, 1, None, now())
            .unwrap();

        let active = store.list_active_executions_for_job(job_id).unwrap();
        assert_eq!(active.len(), 2);
        let ids: Vec<_> = active.iter().map(|e| e.id).collect();
        assert!(ids.contains(&e_pending.id));
        assert!(ids.contains(&e_running.id));
        assert!(!ids.contains(&e_done.id));
    }

    #[test]
    fn count_active_executions_for_job_matches_len() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 0);
        for _ in 0..3 {
            store
                .create_execution(occ_id, job_id, 1, None, now())
                .unwrap();
        }
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 3);
        assert_eq!(
            store.count_active_executions_for_job(job_id).unwrap(),
            store.list_active_executions_for_job(job_id).unwrap().len()
        );
    }

    #[test]
    fn has_active_execution_for_job_reflects_state_transitions() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert!(!store.has_active_execution_for_job(job_id).unwrap());
        let exec = store.create_execution(occ_id, job_id, 1, None, now()).unwrap();
        // Pending counts as active.
        assert!(store.has_active_execution_for_job(job_id).unwrap());
        store.mark_execution_running(exec.id, now()).unwrap();
        // Running counts as active.
        assert!(store.has_active_execution_for_job(job_id).unwrap());
        store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        // Terminal — no longer active.
        assert!(!store.has_active_execution_for_job(job_id).unwrap());
    }

    #[test]
    fn mark_running_then_complete_records_lifecycle() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let started = Datetime::from_unix_secs(1_800_000_050);
        let running = store.mark_execution_running(exec.id, started).unwrap();
        assert_eq!(running.state, ExecutionState::Running);
        assert_eq!(running.started_at, Some(started));
        let completed = Datetime::from_unix_secs(1_800_000_100);
        let done = store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(b"ok".to_vec()),
                completed,
            )
            .unwrap();
        assert_eq!(done.state, ExecutionState::Succeeded);
        assert_eq!(done.completed_at, Some(completed));
    }

    #[test]
    fn scan_all_occurrences_returns_all_ordered_by_scheduled_at_desc() {
        let store = InMemoryStore::new();
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), now())
            .unwrap();
        let job_b = store
            .create_job(sample_spec("prod", "b"), creator(), now())
            .unwrap();
        let mk = |job: JobId, secs: i64| Occurrence {
            id: occurrence_id(job, 1, Datetime::from_unix_secs(secs)),
            job_id: job,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job_a.id, 1, vec![mk(job_a.id, 100), mk(job_a.id, 300)], None)
            .unwrap();
        store
            .materialize_occurrences(job_b.id, 1, vec![mk(job_b.id, 200), mk(job_b.id, 400)], None)
            .unwrap();
        let all = store.scan_all_occurrences(100).unwrap();
        assert_eq!(all.len(), 4);
        // Descending scheduled_at across all jobs.
        let secs: Vec<i64> = all.iter().map(|o| o.scheduled_at.seconds).collect();
        assert_eq!(secs, vec![400, 300, 200, 100]);
    }

    #[test]
    fn scan_all_occurrences_respects_limit() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "j"), creator(), now())
            .unwrap();
        let occs: Vec<_> = (0..5)
            .map(|i| Occurrence {
                id: occurrence_id(job.id, 1, Datetime::from_unix_secs(1_000 + i * 60)),
                job_id: job.id,
                job_revision: 1,
                scheduled_at: Datetime::from_unix_secs(1_000 + i * 60),
                eligible_at: Datetime::from_unix_secs(1_000 + i * 60),
                deadline_at: None,
                state: OccurrenceState::Pending,
                created_at: now(),
                coalesced_count: 1,
            })
            .collect();
        store
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let limited = store.scan_all_occurrences(2).unwrap();
        assert_eq!(limited.len(), 2);
        // Newest two.
        assert_eq!(limited[0].scheduled_at.seconds, 1_240);
        assert_eq!(limited[1].scheduled_at.seconds, 1_180);
    }

    #[test]
    fn scan_all_job_revisions_returns_all_ordered_by_effective_at_desc() {
        let store = InMemoryStore::new();
        // Two jobs, one bumped to two revisions.
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let _job_b = store
            .create_job(sample_spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let all = store.scan_all_job_revisions(100).unwrap();
        assert_eq!(all.len(), 3);
        // Descending effective_at across all revisions.
        let secs: Vec<i64> = all.iter().map(|r| r.effective_at.seconds).collect();
        assert_eq!(secs, vec![1_100, 1_050, 1_000]);
    }

    #[test]
    fn scan_all_job_revisions_respects_limit() {
        let store = InMemoryStore::new();
        let job_a = store
            .create_job(sample_spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        store
            .create_job(sample_spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let limited = store.scan_all_job_revisions(2).unwrap();
        assert_eq!(limited.len(), 2);
        // Newest two.
        assert_eq!(limited[0].effective_at.seconds, 1_100);
        assert_eq!(limited[1].effective_at.seconds, 1_050);
    }

    #[test]
    fn scan_all_executions_returns_all_ordered_by_started_at_desc_nulls_last() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Two started + one still pending.
        let e_early = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_late = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        let _e_pending = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .mark_execution_running(e_early.id, Datetime::from_unix_secs(1_800_000_100))
            .unwrap();
        store
            .mark_execution_running(e_late.id, Datetime::from_unix_secs(1_800_000_200))
            .unwrap();
        let all = store.scan_all_executions(100).unwrap();
        assert_eq!(all.len(), 3);
        // Later-started execution comes first; pending (null started_at)
        // is last.
        assert_eq!(all[0].id, e_late.id);
        assert_eq!(all[1].id, e_early.id);
        assert!(all[2].started_at.is_none());
    }

    #[test]
    fn list_occurrences_sorted_descending_and_paginated() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mk = |secs: i64| -> Occurrence {
            let scheduled = Datetime::from_unix_secs(secs);
            Occurrence {
                id: occurrence_id(job.id, 1, scheduled),
                job_id: job.id,
                job_revision: 1,
                scheduled_at: scheduled,
                eligible_at: scheduled,
                deadline_at: None,
                state: OccurrenceState::Succeeded,
                created_at: now(),
                coalesced_count: 1,
            }
        };
        let occs: Vec<_> = (0..5).map(|i| mk(1_800_000_100 + i * 60)).collect();
        store
            .materialize_occurrences(job.id, 1, occs.clone(), None)
            .unwrap();
        let page = store
            .list_occurrences(
                job.id,
                PageRequest {
                    cursor: None,
                    limit: 3,
                },
            )
            .unwrap();
        assert_eq!(page.occurrences.len(), 3);
        // Descending by scheduled_at.
        assert!(
            page.occurrences[0].scheduled_at.seconds
                > page.occurrences[1].scheduled_at.seconds
        );
        assert_eq!(page.page.next_cursor, Some("3".into()));
    }

    // ------------------------------------------------------------
    // coalesce_occurrence (Queue overflow — Coalesce)
    // ------------------------------------------------------------

    fn seed_pending_occurrence_with_count(
        store: &InMemoryStore,
        count: u64,
    ) -> (JobId, OccurrenceId) {
        let job = store
            .create_job(sample_spec("prod", "coalesce"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_500);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: count,
        };
        let occ_id = occ.id;
        store
            .materialize_occurrences(job.id, 1, vec![occ], None)
            .unwrap();
        (job.id, occ_id)
    }

    #[test]
    fn coalesce_occurrence_bumps_coalesced_count() {
        let store = InMemoryStore::new();
        let (_job_id, occ_id) = seed_pending_occurrence_with_count(&store, 1);
        store.coalesce_occurrence(occ_id, 1).unwrap();
        let after_one = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_one.coalesced_count, 2);
        store.coalesce_occurrence(occ_id, 3).unwrap();
        let after_three = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_three.coalesced_count, 5);
    }

    #[test]
    fn coalesce_occurrence_returns_updated_occurrence() {
        let store = InMemoryStore::new();
        let (_job_id, occ_id) = seed_pending_occurrence_with_count(&store, 2);
        let returned = store.coalesce_occurrence(occ_id, 4).unwrap();
        assert_eq!(returned.id, occ_id);
        assert_eq!(returned.coalesced_count, 6);
        // Returned value must match a subsequent read.
        let refetched = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(returned.coalesced_count, refetched.coalesced_count);
        assert_eq!(returned.state, refetched.state);
    }

    #[test]
    fn coalesce_occurrence_on_missing_id_returns_not_found() {
        let store = InMemoryStore::new();
        let ghost = Uuid::now_v7();
        let err = store.coalesce_occurrence(ghost, 1).unwrap_err();
        assert!(
            matches!(err, SchedulerError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    // ------------------------------------------------------------
    // delete_execution / delete_occurrence (retention compactor)
    // ------------------------------------------------------------

    #[test]
    fn delete_execution_removes_terminal_execution() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                exec.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store.delete_execution(exec.id).unwrap();
        assert!(store.get_execution(exec.id).unwrap().is_none());
    }

    #[test]
    fn delete_execution_refuses_active_execution() {
        let store = InMemoryStore::new();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        // Pending — active.
        let pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store.delete_execution(pending.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Pending, got {err:?}",
        );
        assert!(store.get_execution(pending.id).unwrap().is_some());
        // Running — active.
        let running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(running.id, now()).unwrap();
        let err = store.delete_execution(running.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Running, got {err:?}",
        );
        assert!(store.get_execution(running.id).unwrap().is_some());
    }

    #[test]
    fn delete_occurrence_cascades_to_executions() {
        let store = InMemoryStore::new();
        let job = store
            .create_job(sample_spec("prod", "cascade"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Succeeded,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        // Two terminal executions attached; one execution for a
        // different occurrence that must survive.
        let e1 = store
            .create_execution(occ.id, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e1.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let e2 = store
            .create_execution(occ.id, job.id, 2, None, now())
            .unwrap();
        store
            .complete_execution(
                e2.id,
                ExecutionState::Failed,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let unrelated_occ = Uuid::now_v7();
        let e_other = store
            .create_execution(unrelated_occ, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e_other.id,
                ExecutionState::Succeeded,
                ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();

        store.delete_occurrence(occ.id).unwrap();

        assert!(store.get_occurrence(occ.id).unwrap().is_none());
        assert!(store.get_execution(e1.id).unwrap().is_none());
        assert!(store.get_execution(e2.id).unwrap().is_none());
        assert!(store.get_execution(e_other.id).unwrap().is_some());
    }

    // -----------------------------------------------------------------
    // ADR-0015 §S6(b) snapshot bytes.
    // -----------------------------------------------------------------

    fn seed_snapshot_fixture() -> (InMemoryStore, Job, Occurrence, Execution) {
        let store = InMemoryStore::new();
        let spec = sample_spec("snap-ns", "snap-job");
        let job = store.create_job(spec, creator(), now()).unwrap();
        let scheduled = Datetime::from_unix_secs(1_800_000_060);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, scheduled),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: scheduled,
            eligible_at: scheduled,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        let exec = store
            .create_execution(occ.id, job.id, 1, None, now())
            .unwrap();
        (store, job, occ, exec)
    }

    #[test]
    fn snapshot_bytes_round_trip_preserves_all_entities() {
        let (src, job, occ, exec) = seed_snapshot_fixture();
        let bytes = src.snapshot_bytes().unwrap();
        assert_eq!(bytes[0], SNAPSHOT_VERSION_V1, "version prefix");

        let dst = InMemoryStore::new();
        dst.restore_from_snapshot(&bytes).unwrap();
        assert_eq!(dst.get_job(job.id).unwrap().unwrap().id, job.id);
        assert_eq!(
            dst.get_revision(job.id, 1).unwrap().unwrap().revision,
            1
        );
        assert_eq!(dst.get_occurrence(occ.id).unwrap().unwrap().id, occ.id);
        assert_eq!(dst.get_execution(exec.id).unwrap().unwrap().id, exec.id);
    }

    #[test]
    fn snapshot_restore_rebuilds_names_index() {
        // The `names` map is derived; verify it's actually populated
        // on restore by exercising create_job's duplicate-name path.
        let (src, job, _occ, _exec) = seed_snapshot_fixture();
        let bytes = src.snapshot_bytes().unwrap();
        let dst = InMemoryStore::new();
        dst.restore_from_snapshot(&bytes).unwrap();
        let dup = dst
            .create_job(sample_spec("snap-ns", "snap-job"), creator(), now());
        match dup {
            Err(SchedulerError::Conflict(_)) => {}
            other => panic!(
                "expected Conflict from duplicate name after restore, got {other:?}; \
                 names index was not rebuilt (job.id = {})",
                job.id
            ),
        }
    }

    #[test]
    fn snapshot_restore_replaces_prior_state() {
        let (src, _, _, _) = seed_snapshot_fixture();
        let bytes = src.snapshot_bytes().unwrap();

        // Destination store already has DIFFERENT state; restore
        // must replace it entirely.
        let dst = InMemoryStore::new();
        let prior_job = dst
            .create_job(sample_spec("prior", "prior"), creator(), now())
            .unwrap();
        dst.restore_from_snapshot(&bytes).unwrap();
        assert!(
            dst.get_job(prior_job.id).unwrap().is_none(),
            "prior state must be dropped on restore"
        );
    }

    #[test]
    fn snapshot_restore_rejects_wrong_version_and_leaves_state_untouched() {
        let (src, job, _, _) = seed_snapshot_fixture();
        let mut bytes = src.snapshot_bytes().unwrap();
        bytes[0] = 0xFF; // corrupt the version prefix
        let dst = InMemoryStore::new();
        let untouched = dst
            .create_job(sample_spec("untouched", "untouched"), creator(), now())
            .unwrap();
        let err = dst.restore_from_snapshot(&bytes).unwrap_err();
        assert!(
            matches!(err, SchedulerError::StorageError(_)),
            "wrong version must surface as StorageError, got {err:?}"
        );
        assert!(
            dst.get_job(untouched.id).unwrap().is_some(),
            "state must NOT change on version-rejection"
        );
        // And src is unaffected too.
        assert!(src.get_job(job.id).unwrap().is_some());
    }

    #[test]
    fn snapshot_restore_rejects_corrupt_payload() {
        let dst = InMemoryStore::new();
        let bytes = vec![SNAPSHOT_VERSION_V1, b'{', b'z']; // valid version, junk JSON
        let err = dst.restore_from_snapshot(&bytes).unwrap_err();
        assert!(matches!(err, SchedulerError::StorageError(_)));
    }

    #[test]
    fn snapshot_restore_rejects_empty_bytes() {
        let dst = InMemoryStore::new();
        let err = dst.restore_from_snapshot(&[]).unwrap_err();
        assert!(matches!(err, SchedulerError::StorageError(_)));
    }
}
