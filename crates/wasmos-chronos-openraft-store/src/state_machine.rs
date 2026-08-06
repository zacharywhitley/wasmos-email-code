//! `ChronosStateMachine` — openraft-side glue.
//!
//! # What lives here
//!
//! - The [`RaftStateMachine`] impl that pulls one Chronos mutation
//!   per log entry, dispatches it onto an inner
//!   `wasmos_chronos::store::InMemoryStore`, and hands the resulting
//!   `Result` back via the entry's `Responder`.
//! - A stub [`RaftSnapshotBuilder`] impl. The MVP smoke path uses
//!   `SnapshotPolicy::Never` + no cluster-membership changes so no
//!   snapshot is ever built or installed. If a follower needs to
//!   catch up via snapshot, `install_snapshot` will refuse — see the
//!   [snapshotting]{#snapshotting} note below.
//!
//! # Read-side handle
//!
//! Every state machine exposes a `reader()` handle — an
//! `Arc<Mutex<InMemoryStore>>` — that the `OpenRaftChronosStore`
//! wrapper uses for local, non-raft reads. Because the mutex is
//! `std::sync::Mutex` (not tokio's async one), read-side callers
//! don't need a tokio runtime and don't collide with the raft-side
//! apply loop's own `.await` points.
//!
//! # Snapshotting
//!
//! Implemented. `build_snapshot` calls
//! [`ChronosStore::snapshot_bytes`] on the inner `InMemoryStore` and
//! wraps the versioned-envelope bytes in a `ChronosSnapshotData`;
//! `install_snapshot` unwraps and calls
//! [`ChronosStore::restore_from_snapshot`] on a fresh mutex-locked
//! store. ADR-0015 §S6(b): a follower whose `commit_index` trails
//! the leader's `SnapshotPolicy` threshold can now catch up via
//! snapshot install rather than log replay from the beginning of
//! time.
//!
//! The crate is Raft-config-agnostic: the caller supplies the
//! `openraft::Config` (including `snapshot_policy`) via their
//! `Raft::new` invocation. Existing embedders using
//! `SnapshotPolicy::Never` (no snapshotting) continue to work
//! unchanged; embedders opting into `SnapshotPolicy::LogsSinceLast(N)`
//! now get real snapshot-based follower catch-up.

use std::io;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;

use openraft::entry::RaftEntry;
use openraft::storage::{
    EntryResponder, RaftSnapshotBuilder, RaftStateMachine, Snapshot, SnapshotMeta,
};
use openraft::{
    Entry, EntryPayload, LogId, OptionalSend, RaftTypeConfig, StoredMembership,
};

use wasmos_chronos::store::{ChronosStore, InMemoryStore};

use crate::config::ChronosRaftConfig;
use crate::mutation::{
    ChronosMutation, ChronosResponse, ChronosSnapshotData, SerializableSchedulerError,
};

/// Reader-side handle to the applied Chronos state. Cloned into
/// `OpenRaftChronosStore` so read methods bypass the raft actor
/// thread.
///
/// # Consistency
///
/// Reads through this handle are **sequential-consistent per node**:
/// they observe every mutation the local state machine has applied,
/// in Raft-log order. They are NOT linearizable across the cluster —
/// a follower whose `commit_index` trails the leader will observe an
/// older view. See [`OpenRaftChronosStore`](crate::store::OpenRaftChronosStore)
/// for the full consistency-model discussion.
pub type ChronosStateReader = Arc<Mutex<InMemoryStore>>;

/// The Chronos state machine. Holds:
///
/// - `inner`: the `Arc<Mutex<InMemoryStore>>` that stores every
///   applied job / occurrence / execution / revision row.
/// - `last_applied` + `last_membership`: the openraft bookkeeping
///   every state machine owes.
pub struct ChronosStateMachine<C = ChronosRaftConfig>
where
    C: RaftTypeConfig,
{
    inner: ChronosStateReader,
    last_applied: Option<LogId<C>>,
    last_membership: StoredMembership<C>,
}

impl<C: RaftTypeConfig> std::fmt::Debug for ChronosStateMachine<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosStateMachine")
            .field("last_applied", &self.last_applied)
            .finish_non_exhaustive()
    }
}

impl<C: RaftTypeConfig> Default for ChronosStateMachine<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: RaftTypeConfig> ChronosStateMachine<C> {
    /// Construct a fresh state machine backed by a new
    /// `InMemoryStore`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(InMemoryStore::new())),
            last_applied: None,
            last_membership: StoredMembership::default(),
        }
    }

    /// Cheap handle onto the inner store. Cloning bumps the `Arc`;
    /// no data is copied.
    #[must_use]
    pub fn reader(&self) -> ChronosStateReader {
        Arc::clone(&self.inner)
    }
}

// -----------------------------------------------------------------------
// Apply dispatch — one `ChronosMutation` → one `InMemoryStore` call
// -----------------------------------------------------------------------

fn apply_mutation(store: &InMemoryStore, m: ChronosMutation) -> ChronosResponse {
    use ChronosMutation as M;
    match m {
        M::CreateJob {
            spec,
            created_by,
            now,
        } => ChronosResponse::Job(
            store
                .create_job(spec, created_by, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::UpdateJob {
            id,
            expected_revision,
            spec,
            updated_by,
            now,
        } => ChronosResponse::Job(
            store
                .update_job(id, expected_revision, spec, updated_by, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::SetJobState {
            id,
            expected_revision,
            state,
            updated_by,
            now,
        } => ChronosResponse::Job(
            store
                .set_job_state(id, expected_revision, state, updated_by, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::DeleteJob {
            id,
            expected_revision,
        } => ChronosResponse::Unit(
            store
                .delete_job(id, expected_revision)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::MaterializeOccurrences {
            job_id,
            expected_revision,
            occurrences,
            new_next_fire,
        } => ChronosResponse::Materialize(
            store
                .materialize_occurrences(job_id, expected_revision, occurrences, new_next_fire)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::SetOccurrenceState { id, state } => ChronosResponse::Unit(
            store
                .set_occurrence_state(id, state)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::CoalesceOccurrence { id, count_delta } => ChronosResponse::Occurrence(
            store
                .coalesce_occurrence(id, count_delta)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::CreateExecution {
            occurrence_id,
            job_id,
            attempt_count,
            next_attempt_at,
            now,
        } => ChronosResponse::Execution(
            store
                .create_execution(occurrence_id, job_id, attempt_count, next_attempt_at, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::InsertExecution { exec } => ChronosResponse::Insert(
            store
                .insert_execution(exec)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::MarkExecutionRunning { id, now } => ChronosResponse::Execution(
            store
                .mark_execution_running(id, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::CompleteExecution {
            id,
            state,
            result,
            now,
        } => ChronosResponse::Execution(
            store
                .complete_execution(id, state, result, now)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::DeleteExecution { id } => ChronosResponse::Unit(
            store
                .delete_execution(id)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
        M::DeleteOccurrence { id } => ChronosResponse::Unit(
            store
                .delete_occurrence(id)
                .map_err(|e| SerializableSchedulerError::from_scheduler_error(&e)),
        ),
    }
}

// -----------------------------------------------------------------------
// RaftSnapshotBuilder — ADR-0015 §S6(b), wired through
// `ChronosStore::snapshot_bytes`.
// -----------------------------------------------------------------------

impl<C> RaftSnapshotBuilder<C> for ChronosStateMachine<C>
where
    C: RaftTypeConfig<Entry = Entry<C>>,
    C::SnapshotData: From<ChronosSnapshotData>,
{
    async fn build_snapshot(&mut self) -> Result<Snapshot<C>, io::Error> {
        let bytes = {
            let store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            store
                .snapshot_bytes()
                .map_err(|e| io::Error::other(format!("build_snapshot: {e}")))?
        };
        let data = ChronosSnapshotData { bytes };
        let meta = SnapshotMeta {
            last_log_id: self.last_applied.clone(),
            last_membership: self.last_membership.clone(),
            snapshot_id: format!(
                "chronos-{}",
                self.last_applied
                    .as_ref()
                    .map_or(0, openraft::LogId::index)
            ),
        };
        Ok(Snapshot {
            meta,
            snapshot: data.into(),
        })
    }
}

// -----------------------------------------------------------------------
// RaftStateMachine — the meat
// -----------------------------------------------------------------------

impl<C> RaftStateMachine<C> for ChronosStateMachine<C>
where
    C: RaftTypeConfig<Entry = Entry<C>, D = ChronosMutation, R = ChronosResponse>,
    C::SnapshotData: From<ChronosSnapshotData> + Into<ChronosSnapshotData>,
{
    type SnapshotBuilder = Self;

    async fn applied_state(
        &mut self,
    ) -> Result<(Option<LogId<C>>, StoredMembership<C>), io::Error> {
        Ok((self.last_applied.clone(), self.last_membership.clone()))
    }

    async fn apply<Strm>(&mut self, mut entries: Strm) -> Result<(), io::Error>
    where
        Strm: futures_util::Stream<Item = Result<EntryResponder<C>, io::Error>>
            + Unpin
            + OptionalSend,
    {
        while let Some(item) = entries.next().await {
            let (entry, responder) = item?;
            self.last_applied = Some(entry.log_id());

            let response = match &entry.payload {
                EntryPayload::Blank => ChronosResponse::Unit(Ok(())),
                EntryPayload::Normal(mutation) => {
                    // Lock is short-lived: one InMemoryStore call, no
                    // .await inside. std::sync::Mutex is fine here.
                    let store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    apply_mutation(&store, mutation.clone())
                }
                EntryPayload::Membership(membership) => {
                    self.last_membership =
                        StoredMembership::new(Some(entry.log_id()), membership.clone());
                    ChronosResponse::Unit(Ok(()))
                }
            };

            if let Some(r) = responder {
                r.send(response);
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        // MVP: hand out a stub with empty state. Real snapshotting is
        // deferred — see module doc. The clone here is cheap: the
        // stub only carries the last_applied / last_membership fields
        // used to fill in SnapshotMeta.
        Self {
            inner: Arc::clone(&self.inner),
            last_applied: self.last_applied.clone(),
            last_membership: self.last_membership.clone(),
        }
    }

    async fn begin_receiving_snapshot(&mut self) -> Result<C::SnapshotData, io::Error> {
        Ok(ChronosSnapshotData::default().into())
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMeta<C>,
        snapshot: C::SnapshotData,
    ) -> Result<(), io::Error> {
        let data: ChronosSnapshotData = snapshot.into();
        {
            let store = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            store.restore_from_snapshot(&data.bytes).map_err(|e| {
                io::Error::other(format!("install_snapshot: {e}"))
            })?;
        }
        // Advance openraft bookkeeping to match the installed
        // snapshot's frontier. Subsequent apply entries pick up
        // strictly after `meta.last_log_id`.
        self.last_applied = meta.last_log_id.clone();
        self.last_membership = meta.last_membership.clone();
        Ok(())
    }

    async fn get_current_snapshot(&mut self) -> Result<Option<Snapshot<C>>, io::Error> {
        Ok(None)
    }
}
