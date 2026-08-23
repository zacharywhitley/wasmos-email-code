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


mod in_memory;
pub use in_memory::InMemoryStore;

#[cfg(test)]
mod tests;
