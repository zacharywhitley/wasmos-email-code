//! `OpenRaftChronosStore` — the `Send + Sync` `ChronosStore` impl.
//!
//! # The bridge
//!
//! `wasmos_chronos::store::ChronosStore` is a synchronous
//! `Send + Sync + Debug` trait. `openraft-wasm` compiles openraft with
//! the `single-threaded` feature, which makes every `Raft<C>` handle
//! and every storage / network handle `!Send` (they hold `Rc<RefCell<..>>`
//! internally). The two shapes cannot compose directly.
//!
//! The wrapper closes the gap by owning a dedicated OS thread that
//! hosts a `tokio::runtime::current_thread` runtime + a
//! `tokio::task::LocalSet`. The raft node lives on that thread; the
//! outer `OpenRaftChronosStore` holds:
//!
//! - `writer_tx` — a `std::sync::mpsc::SyncSender` for pushing
//!   [`ChronosMutation`]s into the raft-side actor loop.
//! - `reader` — an `Arc<Mutex<InMemoryStore>>` cloned out of the
//!   state machine; reads bypass the raft actor entirely and hit the
//!   local applied state.
//! - `leader_epoch` — an `AtomicU64` the actor updates whenever
//!   metrics show a new term. `0` means "no leader observed yet".
//! - `is_leader` — an `AtomicBool` the actor updates from the same
//!   metrics watch. The Chronos planner calls
//!   [`OpenRaftChronosStore::is_leader`] to gate its tick.
//!
//! # Consistency model
//!
//! - **Writes**: strictly serializable. `client_write` returns only
//!   after the mutation is committed by a Raft quorum. On success
//!   every follower will apply the same mutation in the same order.
//! - **Reads**: **sequential per node** (not linearizable). A read
//!   observes every mutation applied to *this* replica so far — no
//!   torn reads, no reordering — but a lagging follower may return
//!   an older view than the leader. A linearizable-read barrier
//!   would call `raft.ensure_linearizable()` before the read; that's
//!   a follow-up (see [`ConsistencyMode`] below).
//!
//! # Epoch fencing
//!
//! A `Claim`'s `lease_epoch` (Chronos §Data model) maps to
//! `(term, index)` of the Raft entry that inserted it:
//! - `term`: monotonically strictly increasing across leader
//!   changes. A stale leader whose term is behind loses the next
//!   election-timeout — its `client_write`s fail with
//!   `ForwardToLeader` and never enter the log of the new majority.
//! - `index`: monotonically strictly increasing within a term. The
//!   `(term, index)` pair is thus a total order.
//!
//! `is_leader()` returns `true` only while `metrics.state == Leader`;
//! the epoch published via `leader_epoch()` is the term of the entry
//! this replica last observed. A follower doing planner work (which
//! we forbid — see the Chronos-side follow-up note) would observe an
//! epoch strictly less than the current leader's next commit and
//! therefore lose the CAS-on-epoch fence at apply time.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

use openraft::async_runtime::watch::WatchReceiver;
use openraft::error::{ClientWriteError, RaftError};
use openraft::vote::{RaftLeaderId, RaftVote};
use openraft::{Raft, RaftTypeConfig, ServerState};

use tokio::sync::oneshot;

use wasmos_chronos::leader::LeaderView;
use wasmos_chronos::store::{
    ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage,
};
use wasmos_chronos::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobRevision, JobSpec, JobState, Occurrence, OccurrenceId, OccurrenceState, PageRequest,
    PrincipalRef, SchedulerError,
};

use crate::config::ChronosRaftConfig;
use crate::mutation::{ChronosMutation, ChronosResponse};
use crate::state_machine::ChronosStateReader;

// -----------------------------------------------------------------------
// Actor-side command carrier
// -----------------------------------------------------------------------

/// One in-flight mutation. Sent from a `ChronosStore` write method to
/// the raft-side actor loop; the actor calls `raft.client_write` and
/// answers via the `reply` channel.
struct WriteCommand {
    mutation: ChronosMutation,
    reply: oneshot::Sender<Result<ChronosResponse, SchedulerError>>,
}

/// Consistency selector for read methods. **MVP ships
/// `SequentialPerReplica` only** — the linearizable barrier requires
/// `raft.ensure_linearizable().await` which needs to reach into the
/// actor thread the same way writes do. Kept as a public enum so
/// callers can request the follow-up mode by name once it lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsistencyMode {
    /// Read the local applied state directly. See the crate doc
    /// "Consistency model" section for what this guarantees.
    SequentialPerReplica,
    /// Not implemented yet. Would call `raft.ensure_linearizable()`
    /// before the read. Tracked as a follow-up.
    Linearizable,
}

// -----------------------------------------------------------------------
// The store
// -----------------------------------------------------------------------

/// A `Send + Sync` `ChronosStore` gate around a `!Send` openraft
/// node. See the module docstring for the full contract.
pub struct OpenRaftChronosStore {
    writer_tx: mpsc::SyncSender<WriteCommand>,
    reader: ChronosStateReader,
    leader_epoch: Arc<AtomicU64>,
    is_leader: Arc<AtomicBool>,
    /// The actor-thread handle. Held in an `Option` so `Drop` can
    /// take it out to `join()` on shutdown.
    thread: Option<JoinHandle<()>>,
    /// Sent on drop to signal the actor to exit its loop.
    shutdown_tx: Option<mpsc::SyncSender<()>>,
}

impl std::fmt::Debug for OpenRaftChronosStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRaftChronosStore")
            .field("leader_epoch", &self.leader_epoch.load(Ordering::Acquire))
            .field("is_leader", &self.is_leader.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl OpenRaftChronosStore {
    /// Wrap a raft handle and a state-machine reader on a dedicated
    /// actor thread. Returns the outer `Send + Sync` store ready to
    /// hand to Chronos.
    ///
    /// # Arguments
    ///
    /// - `raft_factory`: A closure that runs on the actor thread and
    ///   returns the `Arc<Raft<C>>` this store will drive. Wrapping
    ///   the raft handoff in a closure is what keeps the `!Send`
    ///   `Raft<C>` off the caller's stack — the caller supplies a
    ///   recipe, the actor thread executes it.
    /// - `reader`: The `Arc<Mutex<InMemoryStore>>` cloned out of the
    ///   state machine BEFORE it was moved into `Raft::new`.
    /// - `channel_depth`: Backpressure knob. `256` is a reasonable
    ///   default for a Chronos cluster processing a handful of
    ///   mutations per second.
    ///
    /// # Errors
    ///
    /// This constructor cannot itself fail — thread spawn is the
    /// only fallible step, and a spawn failure on a modern OS is a
    /// hard-to-recover-from condition callers unwrap on anyway.
    /// Propagating it here would just add a `panic!` at every call
    /// site.
    pub fn spawn<C, F>(raft_factory: F, reader: ChronosStateReader, channel_depth: usize) -> Self
    where
        C: RaftTypeConfig<D = ChronosMutation, R = ChronosResponse>,
        C::AsyncRuntime: openraft::AsyncRuntime,
        F: FnOnce() -> Arc<Raft<C>> + Send + 'static,
        u64: From<C::Term>,
    {
        let (writer_tx, writer_rx) = mpsc::sync_channel::<WriteCommand>(channel_depth);
        let (shutdown_tx, shutdown_rx) = mpsc::sync_channel::<()>(1);
        let leader_epoch = Arc::new(AtomicU64::new(0));
        let is_leader = Arc::new(AtomicBool::new(false));

        let leader_epoch_actor = Arc::clone(&leader_epoch);
        let is_leader_actor = Arc::clone(&is_leader);

        let thread = std::thread::Builder::new()
            .name("chronos-openraft".into())
            .spawn(move || {
                actor_thread_main::<C>(
                    raft_factory,
                    writer_rx,
                    shutdown_rx,
                    leader_epoch_actor,
                    is_leader_actor,
                );
            })
            .expect("chronos-openraft actor thread spawn");

        Self {
            writer_tx,
            reader,
            leader_epoch,
            is_leader,
            thread: Some(thread),
            shutdown_tx: Some(shutdown_tx),
        }
    }

    /// True iff this replica currently believes it is the Raft
    /// leader. The Chronos planner calls this to gate its tick — a
    /// follower's planner is a no-op.
    #[must_use]
    pub fn is_leader(&self) -> bool {
        self.is_leader.load(Ordering::Acquire)
    }

    /// Current leader epoch — the Raft `term` this replica last
    /// observed. `0` means "no leader observed since boot". Chronos
    /// `Claim::lease_epoch` uses this as its `epoch` half; the log
    /// index of the entry that inserted the claim is the second
    /// half of the `(term, index)` fencing pair.
    #[must_use]
    pub fn leader_epoch(&self) -> u64 {
        self.leader_epoch.load(Ordering::Acquire)
    }

    /// Build an `Arc<dyn LeaderView>` backed by this store's
    /// raft-observed leader flag. The returned view holds a shared
    /// [`std::sync::Arc<std::sync::atomic::AtomicBool>`] that the
    /// actor thread continues updating from the raft metrics watch —
    /// the view stays live for the lifetime of the store even after
    /// the underlying atomic is cloned out. Chronos's planner reads
    /// this via [`wasmos_chronos::install::ChronosHandles::set_leader_view`]
    /// so a follower's [`wasmos_chronos::planner::Planner::tick`]
    /// short-circuits before firing a rejected
    /// `Conflict("not leader")` at the raft actor. See the
    /// crate-level ADR-0015 §S6(a) note.
    #[must_use]
    pub fn leader_view(&self) -> Arc<dyn LeaderView> {
        Arc::new(OpenRaftLeaderView {
            is_leader: Arc::clone(&self.is_leader),
        })
    }

    // -------------------------------------------------------------
    // Write path — one channel round-trip per mutation.
    // -------------------------------------------------------------

    fn send_mutation(
        &self,
        mutation: ChronosMutation,
    ) -> Result<ChronosResponse, SchedulerError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let cmd = WriteCommand {
            mutation,
            reply: reply_tx,
        };
        self.writer_tx.send(cmd).map_err(|_| {
            SchedulerError::InternalError(
                "chronos-openraft actor thread has exited; store is unusable".into(),
            )
        })?;
        // Block the caller until the actor answers. The reply channel
        // is a tokio oneshot but we're on a synchronous ChronosStore
        // method — `blocking_recv` is the sanctioned bridge.
        reply_rx.blocking_recv().map_err(|_| {
            SchedulerError::InternalError(
                "chronos-openraft actor dropped the reply channel before answering".into(),
            )
        })?
    }

    fn write_expecting_job(&self, m: ChronosMutation) -> Result<Job, SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Job(r) => r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error),
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Job mutation: {other:?}"
            ))),
        }
    }

    fn write_expecting_unit(&self, m: ChronosMutation) -> Result<(), SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Unit(r) => r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error),
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Unit mutation: {other:?}"
            ))),
        }
    }

    fn write_expecting_materialize(
        &self,
        m: ChronosMutation,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Materialize(r) => {
                r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error)
            }
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Materialize mutation: {other:?}"
            ))),
        }
    }

    fn write_expecting_occurrence(
        &self,
        m: ChronosMutation,
    ) -> Result<Occurrence, SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Occurrence(r) => {
                r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error)
            }
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Occurrence mutation: {other:?}"
            ))),
        }
    }

    fn write_expecting_execution(
        &self,
        m: ChronosMutation,
    ) -> Result<Execution, SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Execution(r) => {
                r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error)
            }
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Execution mutation: {other:?}"
            ))),
        }
    }

    fn write_expecting_insert(
        &self,
        m: ChronosMutation,
    ) -> Result<InsertResult, SchedulerError> {
        match self.send_mutation(m)? {
            ChronosResponse::Insert(r) => {
                r.map_err(crate::mutation::SerializableSchedulerError::into_scheduler_error)
            }
            other => Err(SchedulerError::InternalError(format!(
                "unexpected raft response variant for Insert mutation: {other:?}"
            ))),
        }
    }
}

impl Drop for OpenRaftChronosStore {
    fn drop(&mut self) {
        // Best-effort: signal the actor and join its thread. We
        // ignore send/join errors — the actor may have already
        // exited via a poisoned raft handle, and Drop cannot itself
        // fail.
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

// -----------------------------------------------------------------------
// Actor-thread main loop
// -----------------------------------------------------------------------

fn actor_thread_main<C>(
    raft_factory: impl FnOnce() -> Arc<Raft<C>>,
    writer_rx: mpsc::Receiver<WriteCommand>,
    shutdown_rx: mpsc::Receiver<()>,
    leader_epoch: Arc<AtomicU64>,
    is_leader: Arc<AtomicBool>,
) where
    C: RaftTypeConfig<D = ChronosMutation, R = ChronosResponse>,
    C::AsyncRuntime: openraft::AsyncRuntime,
    u64: From<C::Term>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("chronos-openraft actor: build current_thread runtime");

    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async move {
        let raft = raft_factory();

        // Metrics-watch task: pushes leader-epoch + is-leader changes
        // out to the atomics the outer store exposes.
        let raft_metrics = Arc::clone(&raft);
        let leader_epoch_watch = Arc::clone(&leader_epoch);
        let is_leader_watch = Arc::clone(&is_leader);
        let _metrics_task = tokio::task::spawn_local(async move {
            let mut rx = raft_metrics.metrics();
            loop {
                let snapshot = rx.borrow_watched().clone();
                is_leader_watch.store(
                    matches!(snapshot.state, ServerState::Leader),
                    Ordering::Release,
                );
                // `vote` is always present on `RaftMetrics` (not
                // Optional); `RaftLeaderId::term` is by-value.
                let term: u64 = snapshot.vote.leader_id().term().into();
                leader_epoch_watch.store(term, Ordering::Release);
                if rx.changed().await.is_err() {
                    break;
                }
            }
        });

        // Writer loop. The synchronous mpsc receiver blocks the
        // actor thread's OS thread when empty, which is fine — the
        // metrics-watch task will keep making progress on the
        // LocalSet via wake-ups from the raft node's own tasks.
        //
        // We poll shutdown_rx first so a Drop on the outer store
        // exits the loop even if the writer channel is stuck full.
        loop {
            if shutdown_rx.try_recv().is_ok() {
                break;
            }
            // Non-blocking recv keeps the actor responsive to
            // shutdown; on empty channel we yield to the LocalSet
            // so metrics + raft tasks make progress.
            match writer_rx.try_recv() {
                Ok(cmd) => {
                    let WriteCommand { mutation, reply } = cmd;
                    let raft_c = Arc::clone(&raft);
                    tokio::task::spawn_local(async move {
                        let result = match raft_c.client_write(mutation).await {
                            Ok(resp) => Ok(resp.data),
                            Err(RaftError::APIError(ClientWriteError::ForwardToLeader(fwd))) => {
                                Err(SchedulerError::Conflict(format!(
                                    "not leader; current leader hint: {:?}",
                                    fwd.leader_id
                                )))
                            }
                            Err(other) => Err(SchedulerError::InternalError(format!(
                                "raft client_write failed: {other}"
                            ))),
                        };
                        let _ = reply.send(result);
                    });
                }
                Err(mpsc::TryRecvError::Empty) => {
                    tokio::task::yield_now().await;
                    // Small sleep prevents busy-spinning when the
                    // channel is empty for extended periods. Keeps
                    // the metrics watcher and raft tasks driving.
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }

        // Best-effort clean shutdown of the raft node.
        let _ = raft.shutdown().await;
    });
}

// -----------------------------------------------------------------------
// ChronosStore impl — writes route through the raft actor thread;
// reads hit the local reader directly.
// -----------------------------------------------------------------------

impl ChronosStore for OpenRaftChronosStore {
    // --- Writes ---

    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.write_expecting_job(ChronosMutation::CreateJob {
            spec,
            created_by,
            now,
        })
    }

    fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.write_expecting_job(ChronosMutation::UpdateJob {
            id,
            expected_revision,
            spec,
            updated_by,
            now,
        })
    }

    fn set_job_state(
        &self,
        id: JobId,
        expected_revision: u64,
        state: JobState,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.write_expecting_job(ChronosMutation::SetJobState {
            id,
            expected_revision,
            state,
            updated_by,
            now,
        })
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        self.write_expecting_unit(ChronosMutation::DeleteJob {
            id,
            expected_revision,
        })
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        self.write_expecting_materialize(ChronosMutation::MaterializeOccurrences {
            job_id,
            expected_revision,
            occurrences,
            new_next_fire,
        })
    }

    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        self.write_expecting_unit(ChronosMutation::SetOccurrenceState { id, state })
    }

    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        self.write_expecting_occurrence(ChronosMutation::CoalesceOccurrence { id, count_delta })
    }

    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        self.write_expecting_execution(ChronosMutation::CreateExecution {
            occurrence_id,
            job_id,
            attempt_count,
            next_attempt_at,
            now,
        })
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        // ADR-0015 §S7 migration-accept path — the mutation goes
        // through `raft.client_write` like every other write so the
        // Execution row lands on every replica under the SAME UUID
        // the source assigned. Idempotency (duplicate migration
        // delivery) is handled by the underlying InMemoryStore inside
        // the state machine: it returns InsertResult::AlreadyExists
        // on the second apply.
        self.write_expecting_insert(ChronosMutation::InsertExecution { exec })
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        self.write_expecting_execution(ChronosMutation::MarkExecutionRunning { id, now })
    }

    fn complete_execution(
        &self,
        id: ExecutionId,
        state: ExecutionState,
        result: ExecutionResult,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        self.write_expecting_execution(ChronosMutation::CompleteExecution {
            id,
            state,
            result,
            now,
        })
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        self.write_expecting_unit(ChronosMutation::DeleteExecution { id })
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        self.write_expecting_unit(ChronosMutation::DeleteOccurrence { id })
    }

    // --- Reads — bypass the raft actor, hit local replica directly ---

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        self.reader.lock().unwrap_or_else(|e| e.into_inner()).get_job(id)
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_job_detail(id)
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_jobs(filter)
    }

    fn scan_due_jobs(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Job>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_due_jobs(before, limit)
    }

    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_revision(job_id, revision)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_occurrence(id)
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_occurrences(job_id, page)
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_eligible_occurrences(before, limit)
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_execution(id)
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_ready_executions(before, limit)
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_executions_for_occurrence(occurrence_id)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_active_execution_for_job(job_id)
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list_active_executions_for_job(job_id)
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .count_active_executions_for_job(job_id)
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_all_occurrences(limit)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_all_executions(limit)
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        self.reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scan_all_job_revisions(limit)
    }
}

// SAFETY: `OpenRaftChronosStore` holds only:
// - `mpsc::SyncSender<..>` (Send + Sync)
// - `Arc<Mutex<InMemoryStore>>` (Send + Sync since InMemoryStore is)
// - `Arc<AtomicU64>` / `Arc<AtomicBool>` (Send + Sync)
// - `Option<JoinHandle<()>>` (Send + Sync)
// - `Option<mpsc::SyncSender<()>>` (Send + Sync)
// The raft handle itself is confined to the actor thread and never
// crosses the boundary. `ChronosStore: Send + Sync + Debug` is therefore
// legitimately satisfied.
//
// (Explicit `unsafe impl`s are unnecessary — the compiler infers Send +
// Sync from the auto-Send/Sync of every stored field. Kept as a comment
// so a reviewer sees the argument.)

// -----------------------------------------------------------------------
// Factory helper
// -----------------------------------------------------------------------

/// Convenience wrapper that constructs an `OpenRaftChronosStore` from
/// pre-built raft plumbing. Meant for embedders who already have a
/// `Raft<C>` handle in a factory closure; the smoke test uses this
/// shape.
///
/// # Type parameters
///
/// - `F`: A closure that RUNS ON THE ACTOR THREAD (so it can hold
///   `!Send` raft parts during construction) and returns the
///   `Arc<Raft<ChronosRaftConfig>>` the store will drive.
///
/// # Panics
///
/// Panics only on OS-level thread-spawn failure (see
/// [`OpenRaftChronosStore::spawn`]).
pub fn open_openraft_chronos_store<F>(
    raft_factory: F,
    reader: ChronosStateReader,
) -> Arc<dyn ChronosStore>
where
    F: FnOnce() -> Arc<Raft<ChronosRaftConfig>> + Send + 'static,
{
    open_openraft_chronos_store_with_leader_view(raft_factory, reader).0
}

/// Same as [`open_openraft_chronos_store`] but also returns a
/// [`LeaderView`] backed by this store's raft `is_leader` flag.
///
/// ADR-0015 §S6(a) landing: the two-tuple exists so an embedder can
/// hand the `ChronosStore` into `wasmos_chronos::install::install_all`
/// via `InstallOptions::store` (once that field lands — pre-that seam,
/// via the caller's own boot plumbing) *and* the [`LeaderView`] into
/// `InstallOptions::leader_view` in the same breath. Chronos's
/// planner then gates its per-tick writes on the raft node's
/// leader state — follower ticks return an empty [`PlannerReport`]
/// without a wasted `Conflict("not leader")` round-trip.
///
/// # Panics
///
/// Same conditions as [`open_openraft_chronos_store`] — OS-level
/// thread-spawn failure only.
///
/// [`PlannerReport`]: wasmos_chronos::planner::PlannerReport
#[must_use]
pub fn open_openraft_chronos_store_with_leader_view<F>(
    raft_factory: F,
    reader: ChronosStateReader,
) -> (Arc<dyn ChronosStore>, Arc<dyn LeaderView>)
where
    F: FnOnce() -> Arc<Raft<ChronosRaftConfig>> + Send + 'static,
{
    let store = OpenRaftChronosStore::spawn::<ChronosRaftConfig, _>(raft_factory, reader, 256);
    let leader_view = store.leader_view();
    (Arc::new(store), leader_view)
}

/// Free-function factory returning a [`LeaderView`] backed by the
/// given store's raft-observed leader flag. Sugar over
/// [`OpenRaftChronosStore::leader_view`] for embedders who already
/// hold an `&OpenRaftChronosStore` and want to hand a
/// `LeaderView`-typed handle into
/// [`wasmos_chronos::install::InstallOptions::leader_view`].
#[must_use]
pub fn openraft_leader_view(store: &OpenRaftChronosStore) -> Arc<dyn LeaderView> {
    store.leader_view()
}

// -----------------------------------------------------------------------
// LeaderView impl
// -----------------------------------------------------------------------

/// [`LeaderView`] backed by an `Arc<AtomicBool>` the store's actor
/// thread updates from raft metrics. Cheap to clone (Arc bump); the
/// `is_leader()` read is one relaxed-with-Acquire atomic load.
struct OpenRaftLeaderView {
    is_leader: Arc<AtomicBool>,
}

impl LeaderView for OpenRaftLeaderView {
    fn is_leader(&self) -> bool {
        self.is_leader.load(Ordering::Acquire)
    }
}
