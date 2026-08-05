//! Chronos-flavoured raft log payload + snapshot vocabulary.
//!
//! `ChronosMutation` is the wire shape every Chronos write travels
//! through — one variant per mutating `ChronosStore` method. Each
//! variant carries exactly the arguments the sync trait method takes
//! (minus `&self`), so `ChronosStateMachine::apply` can call
//! straight through to a local `InMemoryStore` mirror.
//!
//! `ChronosResponse` is the reply shape — one variant per mutation's
//! `Result` type. Encoding results (not just `Ok(())`) is what lets
//! the leader's `client_write` return, say, the assigned `JobId` or
//! the freshly-created `Execution` without a follow-up read against
//! the leader-side state machine.
//!
//! Reject the temptation to reuse `SchedulerError` as a serde-derived
//! type on the wire directly — we serialize errors as their
//! stringified `Display` form (through `SerializableSchedulerError`),
//! matching how every other openraft-wasm sample state machine handles
//! non-`Serialize` error surfaces.

use std::fmt;

use serde::{Deserialize, Serialize};

use wasmos_chronos::store::{InsertResult, JobPage, OccurrencePage};
use wasmos_chronos::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobRevision, JobSpec, JobState, Occurrence, OccurrenceId, OccurrenceState, PageRequest,
    PrincipalRef, SchedulerError,
};

// -----------------------------------------------------------------------
// Filter mirror
// -----------------------------------------------------------------------

/// Serializable mirror of `wasmos_chronos::store::JobsFilter`. The
/// upstream type isn't `Serialize`, so we ferry an equivalent shape
/// through the log — the state machine converts back at apply time.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SerializableJobsFilter {
    /// Namespace filter — see the upstream field.
    pub namespace: Option<String>,
    /// State filter.
    pub state: Option<JobState>,
    /// Page cursor.
    pub page: Option<PageRequest>,
}

// -----------------------------------------------------------------------
// Mutation vocabulary — one variant per ChronosStore write method
// -----------------------------------------------------------------------

/// Everything a Chronos client can push into the Raft log.
///
/// Read-only operations do NOT appear here. They hit the local
/// replica's `InMemoryStore` mirror directly (see
/// `crate::store::OpenRaftChronosStore` doc for the read-consistency
/// model). Only mutations require quorum.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum ChronosMutation {
    // --- Jobs ---
    /// See `ChronosStore::create_job`.
    CreateJob {
        /// Job specification.
        spec: JobSpec,
        /// Principal that authored the create.
        created_by: PrincipalRef,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::update_job`.
    UpdateJob {
        /// Target job id.
        id: JobId,
        /// Expected revision (optimistic concurrency).
        expected_revision: u64,
        /// New job specification.
        spec: JobSpec,
        /// Principal that authored the update.
        updated_by: PrincipalRef,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::set_job_state`.
    SetJobState {
        /// Target job id.
        id: JobId,
        /// Expected revision.
        expected_revision: u64,
        /// New job state.
        state: JobState,
        /// Principal that authored the transition.
        updated_by: PrincipalRef,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::delete_job`.
    DeleteJob {
        /// Target job id.
        id: JobId,
        /// Expected revision.
        expected_revision: u64,
    },

    // --- Occurrences ---
    /// See `ChronosStore::materialize_occurrences`.
    MaterializeOccurrences {
        /// Target job id.
        job_id: JobId,
        /// Expected job revision (planner cursor gate).
        expected_revision: u64,
        /// Occurrences to insert.
        occurrences: Vec<Occurrence>,
        /// New `next_fire_at` for the job.
        new_next_fire: Option<Datetime>,
    },
    /// See `ChronosStore::set_occurrence_state`.
    SetOccurrenceState {
        /// Target occurrence id.
        id: OccurrenceId,
        /// New state.
        state: OccurrenceState,
    },
    /// See `ChronosStore::coalesce_occurrence`.
    CoalesceOccurrence {
        /// Target occurrence id.
        id: OccurrenceId,
        /// Amount to add to `coalesced_count`.
        count_delta: u64,
    },

    // --- Executions ---
    /// See `ChronosStore::create_execution`.
    CreateExecution {
        /// Parent occurrence.
        occurrence_id: OccurrenceId,
        /// Parent job.
        job_id: JobId,
        /// Attempt number (1-based).
        attempt_count: u32,
        /// Optional backoff gate.
        next_attempt_at: Option<Datetime>,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::insert_execution` — the ADR-0015 §S7
    /// migration-accept path. Carries the destination-materialised
    /// `Execution` verbatim so the row lands on every replica under
    /// the SAME UUID the source assigned. Quorum-committed like
    /// every other write, so a migrated execution durably replicates
    /// before `restore_and_resume` returns.
    InsertExecution {
        /// The Execution row to insert verbatim.
        exec: Execution,
    },
    /// See `ChronosStore::mark_execution_running`.
    MarkExecutionRunning {
        /// Target execution id.
        id: ExecutionId,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::complete_execution`.
    CompleteExecution {
        /// Target execution id.
        id: ExecutionId,
        /// Terminal state.
        state: ExecutionState,
        /// Terminal result payload.
        result: ExecutionResult,
        /// Wall-clock timestamp assigned by the client.
        now: Datetime,
    },
    /// See `ChronosStore::delete_execution`.
    DeleteExecution {
        /// Target execution id.
        id: ExecutionId,
    },
    /// See `ChronosStore::delete_occurrence`.
    DeleteOccurrence {
        /// Target occurrence id.
        id: OccurrenceId,
    },
}

// `openraft::AppData` requires `Debug + Display + 'static +
// OptionalFeatures` (the last of which reduces to `Serialize +
// DeserializeOwned` under `serde`). Debug is derived; Display is a
// hand-written short-tag form so log lines identifying an in-flight
// mutation stay compact.
impl fmt::Display for ChronosMutation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ChronosMutation as M;
        match self {
            M::CreateJob { spec, .. } => {
                write!(f, "CreateJob({}.{})", spec.namespace, spec.name)
            }
            M::UpdateJob { id, expected_revision, .. } => {
                write!(f, "UpdateJob({id}@r{expected_revision})")
            }
            M::SetJobState { id, state, expected_revision, .. } => {
                write!(f, "SetJobState({id}@r{expected_revision}={state:?})")
            }
            M::DeleteJob { id, expected_revision } => {
                write!(f, "DeleteJob({id}@r{expected_revision})")
            }
            M::MaterializeOccurrences {
                job_id, expected_revision, occurrences, ..
            } => {
                write!(
                    f,
                    "MaterializeOccurrences({job_id}@r{expected_revision},n={})",
                    occurrences.len()
                )
            }
            M::SetOccurrenceState { id, state } => {
                write!(f, "SetOccurrenceState({id}={state:?})")
            }
            M::CoalesceOccurrence { id, count_delta } => {
                write!(f, "CoalesceOccurrence({id}+={count_delta})")
            }
            M::CreateExecution {
                occurrence_id, job_id, attempt_count, ..
            } => {
                write!(
                    f,
                    "CreateExecution(job={job_id},occ={occurrence_id},attempt={attempt_count})"
                )
            }
            M::InsertExecution { exec } => {
                write!(
                    f,
                    "InsertExecution(id={},job={},occ={},attempt={})",
                    exec.id, exec.job_id, exec.occurrence_id, exec.attempt_count,
                )
            }
            M::MarkExecutionRunning { id, .. } => {
                write!(f, "MarkExecutionRunning({id})")
            }
            M::CompleteExecution { id, state, .. } => {
                write!(f, "CompleteExecution({id}={state:?})")
            }
            M::DeleteExecution { id } => write!(f, "DeleteExecution({id})"),
            M::DeleteOccurrence { id } => write!(f, "DeleteOccurrence({id})"),
        }
    }
}

// -----------------------------------------------------------------------
// Response vocabulary
// -----------------------------------------------------------------------

/// Reply carried back through openraft's `client_write`.
///
/// Every variant here is a serialized image of what the corresponding
/// sync `ChronosStore` method returns. `Err` variants ferry a
/// stringified `SchedulerError`; the actor thread reconstitutes the
/// closest matching variant when it hands the result back to the
/// caller.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum ChronosResponse {
    /// A single `Job`.
    Job(Result<Job, SerializableSchedulerError>),
    /// Just an `Ok(())` acknowledgement (delete, set-state, etc.).
    Unit(Result<(), SerializableSchedulerError>),
    /// `materialize_occurrences` per-row result.
    Materialize(Result<Vec<InsertResult>, SerializableSchedulerError>),
    /// A single `Occurrence` (coalesce_occurrence).
    Occurrence(Result<Occurrence, SerializableSchedulerError>),
    /// A single `Execution`.
    Execution(Result<Execution, SerializableSchedulerError>),
    /// A single [`InsertResult`] — reply shape for
    /// [`ChronosMutation::InsertExecution`]. Distinct from
    /// [`ChronosResponse::Materialize`] because that variant carries
    /// a per-row `Vec<InsertResult>` and `insert_execution` is
    /// scalar.
    Insert(Result<InsertResult, SerializableSchedulerError>),
}

// -----------------------------------------------------------------------
// Serializable error carrier
// -----------------------------------------------------------------------

/// Wire-serializable version of `SchedulerError` — the upstream type
/// isn't `Serialize` (would pull `thiserror::Error` derive noise into
/// the serde surface for no gain). Round-trips through the log by
/// tag+string; the actor thread reconstitutes the matching variant
/// via [`Self::into_scheduler_error`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializableSchedulerError {
    /// Which `SchedulerError` variant.
    pub kind: SchedulerErrorKind,
    /// Human-readable message body.
    pub message: String,
}

/// Discriminant for [`SerializableSchedulerError`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SchedulerErrorKind {
    /// See `SchedulerError::InvalidSchedule`.
    InvalidSchedule,
    /// See `SchedulerError::InvalidTarget`.
    InvalidTarget,
    /// See `SchedulerError::InvalidPolicy`.
    InvalidPolicy,
    /// See `SchedulerError::Unauthorized`.
    Unauthorized,
    /// See `SchedulerError::NotFound`.
    NotFound,
    /// See `SchedulerError::Conflict`.
    Conflict,
    /// See `SchedulerError::CapabilityRevoked`.
    CapabilityRevoked,
    /// See `SchedulerError::UnsupportedGuarantee`.
    UnsupportedGuarantee,
    /// See `SchedulerError::UnsupportedTarget`.
    UnsupportedTarget,
    /// See `SchedulerError::PlacementUnavailable`.
    PlacementUnavailable,
    /// See `SchedulerError::InterfaceHashMismatch`.
    InterfaceHashMismatch,
    /// See `SchedulerError::StorageError`.
    StorageError,
    /// See `SchedulerError::InternalError`.
    InternalError,
}

impl SerializableSchedulerError {
    /// Reduce a `SchedulerError` to its wire shape.
    #[must_use]
    pub fn from_scheduler_error(err: &SchedulerError) -> Self {
        use SchedulerError as E;
        let (kind, message) = match err {
            E::InvalidSchedule(m) => (SchedulerErrorKind::InvalidSchedule, m.clone()),
            E::InvalidTarget(m) => (SchedulerErrorKind::InvalidTarget, m.clone()),
            E::InvalidPolicy(m) => (SchedulerErrorKind::InvalidPolicy, m.clone()),
            E::Unauthorized(m) => (SchedulerErrorKind::Unauthorized, m.clone()),
            E::NotFound(m) => (SchedulerErrorKind::NotFound, m.clone()),
            E::Conflict(m) => (SchedulerErrorKind::Conflict, m.clone()),
            E::CapabilityRevoked(m) => (SchedulerErrorKind::CapabilityRevoked, m.clone()),
            E::UnsupportedGuarantee(m) => (SchedulerErrorKind::UnsupportedGuarantee, m.clone()),
            E::UnsupportedTarget(m) => (SchedulerErrorKind::UnsupportedTarget, m.clone()),
            E::PlacementUnavailable(m) => (SchedulerErrorKind::PlacementUnavailable, m.clone()),
            E::InterfaceHashMismatch(m) => (SchedulerErrorKind::InterfaceHashMismatch, m.clone()),
            E::StorageError(m) => (SchedulerErrorKind::StorageError, m.clone()),
            E::InternalError(m) => (SchedulerErrorKind::InternalError, m.clone()),
        };
        Self { kind, message }
    }

    /// Rebuild a `SchedulerError` from its wire shape. The specific
    /// variant is preserved; the message string is verbatim.
    #[must_use]
    pub fn into_scheduler_error(self) -> SchedulerError {
        use SchedulerErrorKind as K;
        match self.kind {
            K::InvalidSchedule => SchedulerError::InvalidSchedule(self.message),
            K::InvalidTarget => SchedulerError::InvalidTarget(self.message),
            K::InvalidPolicy => SchedulerError::InvalidPolicy(self.message),
            K::Unauthorized => SchedulerError::Unauthorized(self.message),
            K::NotFound => SchedulerError::NotFound(self.message),
            K::Conflict => SchedulerError::Conflict(self.message),
            K::CapabilityRevoked => SchedulerError::CapabilityRevoked(self.message),
            K::UnsupportedGuarantee => SchedulerError::UnsupportedGuarantee(self.message),
            K::UnsupportedTarget => SchedulerError::UnsupportedTarget(self.message),
            K::PlacementUnavailable => SchedulerError::PlacementUnavailable(self.message),
            K::InterfaceHashMismatch => SchedulerError::InterfaceHashMismatch(self.message),
            K::StorageError => SchedulerError::StorageError(self.message),
            K::InternalError => SchedulerError::InternalError(self.message),
        }
    }
}

// Unused-import-suppressors for types the public mutation surface refers
// to only inside variant bodies — the compiler already sees them via the
// nested types but keeping the imports named documents the surface.
#[allow(dead_code)]
type _KeepJobDetailImport = JobDetail;
#[allow(dead_code)]
type _KeepJobPageImport = JobPage;
#[allow(dead_code)]
type _KeepOccurrencePageImport = OccurrencePage;
#[allow(dead_code)]
type _KeepJobRevisionImport = JobRevision;

// -----------------------------------------------------------------------
// Snapshot data
// -----------------------------------------------------------------------

/// Snapshot payload for the Chronos state machine.
///
/// A snapshot is a JSON-encoded blob of the local `InMemoryStore`'s
/// full state — small enough to fit in one Raft message even for
/// large clusters, and self-describing enough to survive an on-disk
/// state-machine format change.
///
/// Kept as raw bytes here (not a strongly-typed struct) because
/// `InMemoryStore::State` is private in `wasmos-chronos` and we don't
/// want to fork the shape; the state machine serializes/deserializes
/// through a small `SnapshotView` that mirrors the public fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChronosSnapshotData {
    /// JSON-encoded `SnapshotView`.
    pub bytes: Vec<u8>,
}
