//! Substrate-triggered cooperative checkpointing — the Track #2 flavour of
//! preemption described in `docs/design-preemption-and-lifecycle.md`.
//!
//! The workload still exports the same cooperative
//! [`lifecycle::freeze`](wasm_continuity_driver::Substrate::begin_freeze)
//! contract every migration path uses. What changes here is *who decides
//! when* to freeze. A [`CheckpointScheduler`] runs in a background thread,
//! periodically (or on demand) locking the workload, snapshotting it via
//! the [`CheckpointableWorkload`] trait, driving
//! [`Substrate::begin_freeze`](wasm_continuity_driver::Substrate::begin_freeze)
//! against a caller-supplied [`FenceGuard`], writing the sealed envelope to
//! disk via [`EnvelopeSink`], and then aborting the freeze so the workload
//! keeps running in the same instance.
//!
//! This is same-substrate durability: crash recovery, snapshot-on-demand,
//! time-travel replay. It is *not* migration — there is no destination
//! substrate, no handoff, and the source instance keeps authority.
//!
//! ## Why `abort_freeze` and not `commit_fence`
//!
//! `commit_fence` transitions the fence to the terminal `Fenced` state,
//! which is correct for a handoff (source releases authority to a fresh
//! destination) but wrong for a checkpoint-in-place (source keeps
//! authority). We call `abort_freeze` after each successful envelope write
//! with a reason string that identifies the "abort" as a checkpoint-in-
//! place, so downstream audit consumers can distinguish it from a
//! genuine handoff rejection.
//!
//! The [`thaw`](CheckpointableWorkload::thaw) hook on the workload is
//! invoked *after* the envelope is written and the fence has resumed —
//! this mirrors the WIT-level `lifecycle::thaw` verb, which fires only on
//! the checkpoint-in-place path (never on migration, where the source is
//! torn down and the destination runs `restore` on a fresh instance).
//!
//! ## Restore path
//!
//! [`CheckpointRestorer::restore_latest`] reads the envelope written by
//! the scheduler and drives [`Substrate::restore`] against it. The caller
//! reconstructs the workload from `envelope.body.logical_state` themselves
//! — the substrate has no idea what shape the workload takes.

#![forbid(unsafe_code)]

// Track #1(b) shared runner machinery — engine-independent
// primitives the -preemption-wasmtime + -preemption-wasmos
// adapter crates share.
pub mod runner_shared;
pub use runner_shared::{
    drive_freeze_cycle, PostFreezeAction, ResumePolicy, RunOutcome, TerminationCause,
};

use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc::{self, RecvTimeoutError, Sender},
    Arc, Mutex, PoisonError,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;

use wasm_continuity::{
    ComponentIdentity, ContinuityEnvelope, EffectState, Generation, LogicalState, WorkloadId,
};
use wasm_continuity_driver::{DriverError, FreezeRequest, RestoreOutcome, Substrate};
use wasm_continuity_example_durable_continuation::{EnvelopeSink, EnvelopeSinkError};
use wasm_continuity_fencing::{FenceError, FenceGuard};

// ---------------------------------------------------------------------------
// Trigger + outcome
// ---------------------------------------------------------------------------

/// Reason a checkpoint was triggered — surfaced in [`CheckpointOutcome`]
/// for audit and diagnostics. The scheduler's own periodic wake-ups fire
/// with [`Interval`](Self::Interval); external signal handlers and RPC
/// pipelines that call [`CheckpointScheduler::checkpoint_now`] pick
/// [`External`](Self::External); workloads that call
/// [`request_checkpoint`](CheckpointableWorkload) themselves pick
/// [`WorkloadRequest`](Self::WorkloadRequest).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointTrigger {
    /// The scheduler's interval elapsed.
    Interval,
    /// External signal (SIGUSR1, RPC, etc.) requested an immediate freeze.
    External,
    /// The workload asked for a checkpoint (via `request_checkpoint`).
    WorkloadRequest,
}

/// What one successful checkpoint produced. Returned by
/// [`CheckpointScheduler::checkpoint_now`] and captured internally by the
/// background thread for [`CheckpointSchedulerHandle::checkpoint_count`].
#[derive(Clone, Copy, Debug)]
pub struct CheckpointOutcome {
    /// Which of the [`CheckpointTrigger`] causes fired this checkpoint.
    pub trigger: CheckpointTrigger,
    /// Sealed envelope size in bytes as written to the [`EnvelopeSink`].
    pub envelope_bytes: usize,
    /// Wall-clock duration of the freeze + sink write for this checkpoint.
    pub wallclock: Duration,
}

// ---------------------------------------------------------------------------
// CheckpointableWorkload trait
// ---------------------------------------------------------------------------

/// The workload-side handle the scheduler drives.
///
/// A workload implements this to plug into the periodic checkpointer
/// without the scheduler having to know its shape. The four
/// state-producing methods build the [`FreezeRequest`] the substrate
/// consumes; [`thaw`](Self::thaw) is the workload's callback for the
/// checkpoint-in-place case where the workload continues in the same
/// instance right after the snapshot.
pub trait CheckpointableWorkload: Send + Sync {
    /// Snapshot the workload's current logical state + in-flight
    /// effects — the same shape a caller would pass to
    /// [`FreezeRequest::logical_state`] / [`FreezeRequest::effects`].
    fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>);

    /// The resource handles this workload holds. Passed as
    /// [`FreezeRequest::resource_handles`]. Empty vec is fine for
    /// workloads whose entire state is in [`LogicalState`].
    fn resource_handles(&self) -> Vec<(String, String)>;

    /// The workload's stable identity — must match the [`FenceGuard`]
    /// the scheduler is given.
    fn workload_id(&self) -> WorkloadId;

    /// The component identity to stamp into the [`FreezeRequest`].
    fn component(&self) -> ComponentIdentity;

    /// The generation the workload currently believes it is at. Must
    /// match the fence's active generation, otherwise
    /// [`Substrate::begin_freeze`] rejects the request with
    /// [`DriverError::FenceRejected`].
    fn current_generation(&self) -> Generation;

    /// Called after a successful checkpoint whose bytes were persisted
    /// (thaw path — workload continues in the same instance). Default
    /// is a no-op; workloads that need to react (invalidate caches,
    /// requeue in-flight work) override this. Mirrors the WIT
    /// `lifecycle::thaw` verb, which is *only* invoked on the
    /// checkpoint-in-place path — never on a migration, where the
    /// destination gets `restore` on a fresh instance instead.
    fn thaw(&mut self) {}
}

// ---------------------------------------------------------------------------
// CheckpointScheduler
// ---------------------------------------------------------------------------

/// Configured-but-not-yet-running checkpoint driver. Consumed by
/// [`start`](Self::start) which returns a running
/// [`CheckpointSchedulerHandle`].
///
/// One workload per scheduler for MVP; a production scheduler could
/// multiplex, but the shape of that API is left open pending a real
/// multi-workload use case.
pub struct CheckpointScheduler {
    interval: Duration,
    sink: Arc<EnvelopeSink>,
    substrate: Arc<Substrate>,
}

impl CheckpointScheduler {
    /// Construct a scheduler that will fire a periodic checkpoint every
    /// `interval`, writing sealed envelopes to `sink` via `substrate`.
    /// The scheduler is inert until [`start`](Self::start) is called.
    #[must_use]
    pub fn new(interval: Duration, sink: Arc<EnvelopeSink>, substrate: Arc<Substrate>) -> Self {
        Self {
            interval,
            sink,
            substrate,
        }
    }

    /// Start the background thread. Every `interval` the thread locks
    /// `workload`, runs [`checkpoint_now`](Self::checkpoint_now) with
    /// [`CheckpointTrigger::Interval`], and records the outcome in the
    /// returned handle's counters. Errors from the checkpoint itself are
    /// logged to `stderr` and the loop continues — a transient freeze
    /// failure is not treated as a fatal condition for the whole
    /// scheduler.
    ///
    /// The returned [`CheckpointSchedulerHandle`] can trigger a clean
    /// shutdown via [`CheckpointSchedulerHandle::stop`] and observe the
    /// last-checkpoint timestamp / count.
    pub fn start<W: CheckpointableWorkload + 'static>(
        self,
        workload: Arc<Mutex<W>>,
        fence: FenceGuard,
    ) -> Result<CheckpointSchedulerHandle, PreemptionError> {
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
        let counters = Arc::new(SchedulerCounters::new());
        let counters_thread = Arc::clone(&counters);
        let sink = self.sink.clone();
        let substrate = self.substrate.clone();
        let interval = self.interval;

        let thread = thread::Builder::new()
            .name("wasm-continuity-preemption-scheduler".into())
            .spawn(move || {
                loop {
                    // Wait for either the shutdown signal or the tick.
                    match shutdown_rx.recv_timeout(interval) {
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    let mut guard = match workload.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    match Self::checkpoint_now(
                        &substrate,
                        &sink,
                        &mut *guard,
                        &fence,
                        CheckpointTrigger::Interval,
                    ) {
                        Ok(outcome) => counters_thread.record(outcome),
                        Err(e) => {
                            eprintln!(
                                "wasm-continuity-preemption: checkpoint failed: {e} (continuing)"
                            );
                        }
                    }
                }
            })
            .map_err(|e| PreemptionError::ThreadPanic(e.to_string()))?;

        Ok(CheckpointSchedulerHandle {
            shutdown: Some(shutdown_tx),
            thread: Some(thread),
            counters,
        })
    }

    /// Trigger an immediate checkpoint. Blocks until the checkpoint has
    /// been written to disk (or errored). Safe to call from any thread;
    /// concurrent callers serialize via the caller-owned lock on the
    /// workload (they must each hold `&mut W` when they call this, so
    /// wrapping the workload in `Arc<Mutex<_>>` is the recommended
    /// pattern).
    ///
    /// Steps, in order:
    ///
    /// 1. Snapshot the workload via [`CheckpointableWorkload`].
    /// 2. Build a [`FreezeRequest`] with the workload's identity and
    ///    the snapshotted state.
    /// 3. [`Substrate::begin_freeze`] — moves the fence
    ///    `Active → Quiescing`, seals the envelope, emits
    ///    `FreezeRequested` / `SafePointReached` / `SnapshotGenerated`
    ///    audit events.
    /// 4. Write the sealed envelope to disk via [`EnvelopeSink`].
    /// 5. [`Substrate::abort_freeze`] with a "checkpoint-in-place"
    ///    reason — moves the fence back `Quiescing → Active` so the
    ///    workload keeps running, and emits `MigrationRejected` with a
    ///    reason string identifying this as a checkpoint, not a real
    ///    rejection.
    /// 6. Call [`CheckpointableWorkload::thaw`] on the workload.
    /// 7. Return a [`CheckpointOutcome`] describing the trigger, byte
    ///    count, and wall-clock duration.
    ///
    /// If step 3 fails the fence is already rolled back internally by
    /// [`Substrate::begin_freeze`] (see its docs). If step 4 fails the
    /// fence is aborted before the error is returned so the workload
    /// stays runnable. If step 5 fails the underlying
    /// [`DriverError::FenceRejected`] surfaces (rare — indicates the
    /// fence was mutated externally during the checkpoint).
    pub fn checkpoint_now<W: CheckpointableWorkload>(
        substrate: &Substrate,
        sink: &EnvelopeSink,
        workload: &mut W,
        fence: &FenceGuard,
        trigger: CheckpointTrigger,
    ) -> Result<CheckpointOutcome, PreemptionError> {
        let start = Instant::now();
        let (logical_state, effects) = workload.snapshot_for_freeze();
        let resource_handles = workload.resource_handles();
        let workload_id = workload.workload_id();
        let component = workload.component();
        let source_generation = workload.current_generation();

        let request = FreezeRequest {
            workload_id,
            source_generation,
            component,
            logical_state,
            resource_handles,
            effects,
            reason: Some(format!("checkpoint-in-place: {trigger:?}")),
        };

        // Step 3: begin_freeze. On error the fence is already rolled
        // back by the driver.
        let (envelope, handle) = substrate.begin_freeze(request, fence)?;
        let envelope_bytes = serde_json::to_vec(&envelope).map_or(0, |v| v.len());

        // Step 4: persist. If the sink fails, abort the freeze before
        // returning so the workload remains runnable.
        if let Err(sink_err) = sink.write(&envelope) {
            let _ = substrate.abort_freeze(
                handle,
                fence,
                format!("checkpoint-in-place: sink write failed: {sink_err}"),
            );
            return Err(PreemptionError::Sink(sink_err));
        }

        // Step 5: release the fence back to Active. The reason string
        // documents that this is not a real migration rejection.
        substrate.abort_freeze(
            handle,
            fence,
            format!("checkpoint-in-place: {trigger:?}"),
        )?;

        // Step 6: workload-side thaw hook.
        workload.thaw();

        Ok(CheckpointOutcome {
            trigger,
            envelope_bytes,
            wallclock: start.elapsed(),
        })
    }
}

// ---------------------------------------------------------------------------
// CheckpointSchedulerHandle
// ---------------------------------------------------------------------------

/// Handle to a running scheduler.
///
/// Dropping the handle *without* calling [`stop`](Self::stop) sends the
/// shutdown signal but does not wait for the background thread — the
/// thread will exit at the next tick. Callers that want deterministic
/// shutdown should call [`stop`](Self::stop) which joins the thread.
pub struct CheckpointSchedulerHandle {
    shutdown: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
    counters: Arc<SchedulerCounters>,
}

impl CheckpointSchedulerHandle {
    /// Signal the background thread to stop and wait for it to exit.
    /// Returns [`PreemptionError::ThreadPanic`] if the thread panicked
    /// (should be impossible under the current implementation but
    /// surfaced as a hard error rather than silently swallowed).
    pub fn stop(mut self) -> Result<(), PreemptionError> {
        if let Some(tx) = self.shutdown.take() {
            // Sending may fail if the thread already dropped its rx —
            // treated as an already-stopped scheduler, not an error.
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|e| PreemptionError::ThreadPanic(format!("{e:?}")))?;
        }
        Ok(())
    }

    /// Wall-clock instant the last successful checkpoint completed.
    /// `None` if no checkpoint has completed yet.
    #[must_use]
    pub fn last_checkpoint_at(&self) -> Option<Instant> {
        self.counters.last_checkpoint()
    }

    /// Total successful checkpoints since [`start`](CheckpointScheduler::start).
    #[must_use]
    pub fn checkpoint_count(&self) -> u64 {
        self.counters.count()
    }
}

impl Drop for CheckpointSchedulerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        // Deliberately do NOT join here — a Drop that blocks is a
        // subtle debugging hazard. Callers that want to observe join
        // must call stop().
    }
}

/// Internal counters shared between the background thread and the
/// handle. `last_at` is stored as nanoseconds-since-scheduler-start (via
/// the `origin` reference `Instant`) because `Instant` is not `Atomic`.
struct SchedulerCounters {
    origin: Instant,
    // Nanoseconds-since-origin of the last checkpoint, or `0` if none.
    last_at_ns: AtomicU64,
    count: AtomicU64,
}

impl SchedulerCounters {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_at_ns: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }

    fn record(&self, _outcome: CheckpointOutcome) {
        let now_ns = u64::try_from(self.origin.elapsed().as_nanos())
            // Saturating cast: 584 years of scheduler uptime before we'd
            // overflow u64 nanoseconds; the saturation is a paranoid
            // guardrail rather than a plausible runtime path.
            .unwrap_or(u64::MAX);
        // 0 is our sentinel for "no checkpoint yet" — bump to 1 so a
        // checkpoint that happens exactly at t=origin (impossible in
        // practice, but the invariant is easier to reason about) is
        // still observable.
        let stamped = now_ns.max(1);
        self.last_at_ns.store(stamped, Ordering::Release);
        self.count.fetch_add(1, Ordering::AcqRel);
    }

    fn last_checkpoint(&self) -> Option<Instant> {
        let ns = self.last_at_ns.load(Ordering::Acquire);
        if ns == 0 {
            None
        } else {
            Some(self.origin + Duration::from_nanos(ns))
        }
    }

    fn count(&self) -> u64 {
        self.count.load(Ordering::Acquire)
    }
}

// ---------------------------------------------------------------------------
// CheckpointRestorer
// ---------------------------------------------------------------------------

/// Restores a workload from the latest on-disk checkpoint written by a
/// [`CheckpointScheduler`].
///
/// The restorer's job is to read the envelope, verify its integrity,
/// preflight it against the destination generation, and return the
/// envelope + [`RestoreOutcome`] so the caller can hydrate the workload
/// from `envelope.body.logical_state` themselves. This is deliberately
/// symmetrical with the migration restore path; the substrate does not
/// know the shape of the workload.
pub struct CheckpointRestorer {
    sink: Arc<EnvelopeSink>,
    substrate: Arc<Substrate>,
}

impl CheckpointRestorer {
    /// Construct a restorer that reads envelopes back from `sink` and
    /// drives them through `substrate`'s restore pipeline. Pair with a
    /// [`CheckpointScheduler`] constructed against the same sink to
    /// close the checkpoint → restart loop.
    #[must_use]
    pub fn new(sink: Arc<EnvelopeSink>, substrate: Arc<Substrate>) -> Self {
        Self { sink, substrate }
    }

    /// Read the latest envelope from the sink and drive
    /// [`Substrate::restore`] against it. Returns `Ok(None)` if the
    /// sink has no envelope (a fresh substrate with no prior
    /// checkpoint). Otherwise returns the envelope alongside the
    /// substrate's [`RestoreOutcome`] — the caller uses
    /// `envelope.body.logical_state` to hydrate a fresh workload
    /// instance and treats `outcome.activated_generation` as the
    /// generation the destination fence should be constructed at.
    pub fn restore_latest(
        &self,
        destination_generation: Generation,
    ) -> Result<Option<(ContinuityEnvelope, RestoreOutcome)>, PreemptionError> {
        let envelope = match self.sink.read() {
            Ok(e) => e,
            Err(EnvelopeSinkError::Io(io_err))
                if io_err.kind() == std::io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(e) => return Err(PreemptionError::Sink(e)),
        };

        let outcome = self.substrate.restore(&envelope, destination_generation, None)?;
        Ok(Some((envelope, outcome)))
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors returned by [`CheckpointScheduler`] / [`CheckpointRestorer`].
///
/// Wraps failures from the substrate driver, the fence guard, and the
/// envelope sink so callers can react uniformly to any layer refusing
/// a checkpoint or restore.
#[derive(Debug, Error)]
pub enum PreemptionError {
    /// A [`Substrate`] call refused the freeze or restore.
    #[error("substrate driver error: {0}")]
    Driver(#[from] DriverError),
    /// The caller-supplied [`FenceGuard`] rejected the transition —
    /// most often a generation or state mismatch.
    #[error("fence error: {0}")]
    Fence(#[from] FenceError),
    /// The [`EnvelopeSink`] failed to read or write the checkpoint bytes.
    #[error("envelope sink error: {0}")]
    Sink(#[from] EnvelopeSinkError),
    /// [`CheckpointScheduler::start`] refused because another scheduler
    /// is already driving the same workload.
    #[error("scheduler already running")]
    AlreadyRunning,
    /// The scheduler's background thread panicked; the payload carries
    /// the panic's `Debug` string.
    #[error("scheduler background thread panicked: {0}")]
    ThreadPanic(String),
}

// Poison-recovery convenience so callers holding an `Arc<Mutex<W>>` don't
// have to write the `.unwrap_or_else(PoisonError::into_inner)` boilerplate
// every time they lock. Not exposed publicly — an implementation detail
// of the test suite (kept `pub(crate)` so future integration tests can
// share it).
#[allow(dead_code)]
pub(crate) fn lock_ignore_poison<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering as AtomicOrdering;

    use serde::{Deserialize, Serialize};
    use tempfile::TempDir;

    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, Generation, LogicalEncoding, LogicalState,
        ProfileRegistry, WorkloadId,
    };
    use wasm_continuity_driver::{AuditSink, Substrate, VecAuditSink};
    use wasm_continuity_fencing::FenceGuard;

    // ------------------------------------------------------------------
    // Test workload — an in-memory counter that speaks the trait.
    // ------------------------------------------------------------------

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct TinyCounterState {
        value: u64,
    }

    struct TinyCounter {
        state: TinyCounterState,
        workload_id: WorkloadId,
        generation: Generation,
        thaw_counter: Arc<AtomicUsize>,
        // If true, snapshot_for_freeze panics — kept as a
        // future-proofing hook for exercising a guest-side freeze
        // failure. The trait's snapshot_for_freeze can't return an
        // error, so a workload that fails at freeze time would panic
        // out of the scheduler's lock; the sink-write failure path
        // (see `checkpoint_now_propagates_sink_error`) is a cleaner
        // way to observe the error-propagation contract, so no test
        // currently flips this to true.
        #[allow(dead_code)]
        break_on_freeze: bool,
    }

    impl TinyCounter {
        fn new(workload_id: WorkloadId) -> Self {
            Self {
                state: TinyCounterState { value: 0 },
                workload_id,
                generation: Generation::new(1),
                thaw_counter: Arc::new(AtomicUsize::new(0)),
                break_on_freeze: false,
            }
        }

        fn increment(&mut self) {
            self.state.value += 1;
        }
    }

    impl CheckpointableWorkload for TinyCounter {
        fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>) {
            assert!(!self.break_on_freeze, "test-injected freeze failure");
            let bytes =
                serde_json::to_vec(&self.state).expect("tiny counter serializes infallibly");
            (LogicalState::new(LogicalEncoding::Json, bytes), Vec::new())
        }

        fn resource_handles(&self) -> Vec<(String, String)> {
            Vec::new()
        }

        fn workload_id(&self) -> WorkloadId {
            self.workload_id
        }

        fn component(&self) -> ComponentIdentity {
            ComponentIdentity {
                name: "tiny-counter".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"tiny-counter"),
            }
        }

        fn current_generation(&self) -> Generation {
            self.generation
        }

        fn thaw(&mut self) {
            self.thaw_counter.fetch_add(1, AtomicOrdering::AcqRel);
        }
    }

    fn make_substrate() -> (Arc<Substrate>, Arc<VecAuditSink>) {
        let audit = Arc::new(VecAuditSink::new());
        let audit_dyn: Arc<dyn AuditSink> = audit.clone();
        let substrate = Substrate::new(ProfileRegistry::new()).with_audit(audit_dyn);
        (Arc::new(substrate), audit)
    }

    fn make_sink(dir: &std::path::Path) -> Arc<EnvelopeSink> {
        Arc::new(EnvelopeSink::new(dir.join("checkpoint.envelope")))
    }

    fn make_fence(id: WorkloadId) -> FenceGuard {
        FenceGuard::new(id, Generation::new(1))
    }

    // ------------------------------------------------------------------
    // 1. checkpoint_now writes envelope + invokes thaw.
    // ------------------------------------------------------------------

    #[test]
    fn checkpoint_now_writes_envelope_and_invokes_thaw() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let mut workload = TinyCounter::new(workload_id);
        workload.increment();
        workload.increment();

        let thaw_counter = workload.thaw_counter.clone();

        let outcome = CheckpointScheduler::checkpoint_now(
            &substrate,
            &sink,
            &mut workload,
            &fence,
            CheckpointTrigger::External,
        )
        .expect("checkpoint_now succeeds");

        assert!(outcome.envelope_bytes > 0, "envelope has non-zero bytes");
        assert_eq!(outcome.trigger, CheckpointTrigger::External);
        assert!(
            sink.path().exists(),
            "envelope file exists on disk after checkpoint"
        );
        assert_eq!(
            thaw_counter.load(AtomicOrdering::Acquire),
            1,
            "thaw invoked exactly once"
        );
        // Fence must be resumed to Active so the workload can keep
        // mutating.
        assert!(
            matches!(
                fence.state(),
                wasm_continuity_fencing::FenceState::Active { .. }
            ),
            "fence returned to Active after checkpoint, got {:?}",
            fence.state()
        );
    }

    // ------------------------------------------------------------------
    // 2. restore_latest on an empty sink returns None.
    // ------------------------------------------------------------------

    #[test]
    fn restore_latest_returns_none_on_empty_sink() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let restorer = CheckpointRestorer::new(sink, substrate);
        let result = restorer
            .restore_latest(Generation::new(1))
            .expect("empty sink is not an error");
        assert!(result.is_none(), "no envelope → None");
    }

    // ------------------------------------------------------------------
    // 3. restore_latest after checkpoint_now returns the same envelope.
    // ------------------------------------------------------------------

    #[test]
    fn restore_latest_after_checkpoint_returns_envelope() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let mut workload = TinyCounter::new(workload_id);
        workload.increment();
        workload.increment();
        workload.increment();

        CheckpointScheduler::checkpoint_now(
            &substrate,
            &sink,
            &mut workload,
            &fence,
            CheckpointTrigger::WorkloadRequest,
        )
        .expect("checkpoint");

        let restorer = CheckpointRestorer::new(sink, substrate);
        // The source generation in the envelope is 1 (workload's current
        // generation when frozen); the destination must sit strictly
        // *below* source.next() = 2. Passing Generation::new(1) is the
        // "same-substrate restore" case (matches the source).
        let (envelope, outcome) = restorer
            .restore_latest(Generation::new(1))
            .expect("restore ok")
            .expect("envelope present");

        assert_eq!(
            envelope.body.workload_id, workload_id,
            "restored envelope names the same workload"
        );
        assert_eq!(
            envelope.body.source_generation,
            Generation::new(1),
            "envelope carries workload generation"
        );
        assert_eq!(
            outcome.activated_generation,
            Generation::new(2),
            "restore activates source_generation + 1"
        );
        // The bytes decode back to the same counter state.
        let decoded: TinyCounterState =
            serde_json::from_slice(&envelope.body.logical_state.bytes).unwrap();
        assert_eq!(decoded.value, 3);
    }

    // ------------------------------------------------------------------
    // 4. Scheduler runs, produces at least 2 checkpoints in 300ms,
    //    stops cleanly.
    // ------------------------------------------------------------------

    #[test]
    fn scheduler_runs_and_produces_multiple_checkpoints() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let workload = Arc::new(Mutex::new(TinyCounter::new(workload_id)));

        let scheduler =
            CheckpointScheduler::new(Duration::from_millis(80), sink, substrate);
        let handle = scheduler.start(workload.clone(), fence).expect("start");

        // Sleep long enough for at least ~3 ticks (80ms interval × 3 =
        // 240ms; give ourselves headroom to 300ms).
        thread::sleep(Duration::from_millis(300));

        handle.stop().expect("clean stop");

        // Reload the count from the workload's thaw counter — one thaw
        // per successful checkpoint.
        let thaw_count = {
            let g = workload.lock().unwrap();
            g.thaw_counter.load(AtomicOrdering::Acquire)
        };
        assert!(
            thaw_count >= 2,
            "expected >= 2 checkpoints in 300ms at 80ms interval, got {thaw_count}"
        );
    }

    // ------------------------------------------------------------------
    // 5. Scheduler propagates a workload-side freeze error.
    // ------------------------------------------------------------------

    #[test]
    fn checkpoint_now_propagates_sink_error() {
        // We simulate a workload-side freeze failure by pointing the
        // sink at a non-existent directory — the envelope will be
        // produced but the write will fail. `checkpoint_now` must
        // surface the sink error (not silently swallow it) AND leave
        // the fence back at Active so subsequent checkpoints are still
        // possible.
        let (substrate, _audit) = make_substrate();
        let sink = Arc::new(EnvelopeSink::new(
            "/nonexistent-dir-for-preemption-tests/checkpoint.envelope",
        ));

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let mut workload = TinyCounter::new(workload_id);

        let err = CheckpointScheduler::checkpoint_now(
            &substrate,
            &sink,
            &mut workload,
            &fence,
            CheckpointTrigger::Interval,
        )
        .expect_err("nonexistent sink dir must fail");

        assert!(matches!(err, PreemptionError::Sink(_)), "got {err:?}");
        // Fence must be back at Active so the loop can continue.
        assert!(
            matches!(
                fence.state(),
                wasm_continuity_fencing::FenceState::Active { .. }
            ),
            "fence returned to Active even after write failure, got {:?}",
            fence.state()
        );
        // thaw NOT called on a failed checkpoint.
        assert_eq!(workload.thaw_counter.load(AtomicOrdering::Acquire), 0);
    }

    // ------------------------------------------------------------------
    // 6. Two concurrent checkpoint_now calls serialize via the workload
    //    lock. Both succeed; count increments to 2.
    //
    //    Design note: `checkpoint_now` takes `&mut W`, so concurrent
    //    callers must hold the workload mutex. Serialization is
    //    entirely lock-driven — neither call errors, both write valid
    //    envelopes (the second overwrites the first atomically), and
    //    thaw fires twice.
    // ------------------------------------------------------------------

    #[test]
    fn concurrent_checkpoint_now_serialize_via_workload_lock() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let workload = Arc::new(Mutex::new(TinyCounter::new(workload_id)));

        let mut handles = Vec::new();
        for _ in 0..2 {
            let workload = workload.clone();
            let fence = fence.clone();
            let sink = sink.clone();
            let substrate = substrate.clone();
            handles.push(thread::spawn(move || {
                let mut g = workload.lock().unwrap();
                CheckpointScheduler::checkpoint_now(
                    &substrate,
                    &sink,
                    &mut *g,
                    &fence,
                    CheckpointTrigger::External,
                )
            }));
        }

        let outcomes: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("thread join").expect("checkpoint ok"))
            .collect();
        assert_eq!(outcomes.len(), 2);
        let g = workload.lock().unwrap();
        assert_eq!(
            g.thaw_counter.load(AtomicOrdering::Acquire),
            2,
            "both checkpoints completed → thaw called twice"
        );
    }

    // ------------------------------------------------------------------
    // 7. Trigger variants survive the round-trip into CheckpointOutcome.
    // ------------------------------------------------------------------

    #[test]
    fn checkpoint_trigger_variants_are_distinct_in_outcome() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let mut workload = TinyCounter::new(workload_id);

        for &trigger in &[
            CheckpointTrigger::Interval,
            CheckpointTrigger::External,
            CheckpointTrigger::WorkloadRequest,
        ] {
            let outcome = CheckpointScheduler::checkpoint_now(
                &substrate,
                &sink,
                &mut workload,
                &fence,
                trigger,
            )
            .expect("checkpoint");
            assert_eq!(outcome.trigger, trigger, "trigger survives");
        }
    }

    // ------------------------------------------------------------------
    // 8. thaw counter grows by N after N checkpoint_now calls.
    // ------------------------------------------------------------------

    #[test]
    fn thaw_counter_matches_checkpoint_count() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let mut workload = TinyCounter::new(workload_id);

        for _ in 0..5 {
            CheckpointScheduler::checkpoint_now(
                &substrate,
                &sink,
                &mut workload,
                &fence,
                CheckpointTrigger::Interval,
            )
            .expect("checkpoint");
        }

        assert_eq!(workload.thaw_counter.load(AtomicOrdering::Acquire), 5);
    }

    // ------------------------------------------------------------------
    // Trait shape assertions.
    // ------------------------------------------------------------------

    #[test]
    fn scheduler_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<CheckpointScheduler>();
        assert_send::<CheckpointSchedulerHandle>();
        assert_send::<CheckpointRestorer>();
        assert_send::<CheckpointOutcome>();
    }

    // ------------------------------------------------------------------
    // Handle counters expose last_checkpoint_at + checkpoint_count.
    // ------------------------------------------------------------------

    #[test]
    fn scheduler_handle_exposes_counters() {
        let tmp = TempDir::new().unwrap();
        let (substrate, _audit) = make_substrate();
        let sink = make_sink(tmp.path());

        let workload_id = WorkloadId::new();
        let fence = make_fence(workload_id);
        let workload = Arc::new(Mutex::new(TinyCounter::new(workload_id)));

        let scheduler =
            CheckpointScheduler::new(Duration::from_millis(50), sink, substrate);
        let handle = scheduler.start(workload.clone(), fence).expect("start");

        // Before the first tick fires we should observe zero.
        assert_eq!(handle.checkpoint_count(), 0);
        assert!(handle.last_checkpoint_at().is_none());

        thread::sleep(Duration::from_millis(200));
        let count_after = handle.checkpoint_count();
        assert!(count_after >= 1, "at least 1 tick fired: got {count_after}");
        assert!(handle.last_checkpoint_at().is_some());

        handle.stop().unwrap();
    }
}
