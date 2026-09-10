//! Scheduler engine — Slice-S2 real async firing engine + sync-invoke
//! bridge.
//!
//! Slice S1 shipped [`SchedulerEngine`] as a plain store handle. Slice
//! S2 promotes it to an actually-scheduling engine per ADR-0013
//! §Sync-invoke → async-tokio bridging:
//!
//! - [`SchedulerEngine::spawn`] boots a driver task on the ambient
//!   tokio runtime that maintains a min-heap of `(next_fire, job_id)`
//!   entries and calls `tokio::time::sleep_until(...)` on the head.
//! - [`SchedulerEngine::trigger_now`] is the sync-→-async bridge: the
//!   provider path (running synchronously on the caller's thread)
//!   sends a [`Command::FireNow`] over an `mpsc::UnboundedSender`
//!   and awaits the reply through `oneshot::Receiver::blocking_recv`,
//!   guarded by [`tokio::task::block_in_place`] on multi-thread
//!   runtimes so tokio can migrate other tasks off the worker while
//!   this thread parks. Single-thread deployments panic under
//!   `block_in_place` — ADR-0013 §Consequences flags this as a
//!   known limitation to fix with a `LocalSet` bridge when a
//!   single-thread deployment target lands.
//! - Firings flow through
//!   [`crate::store::SchedulerStore::append_firing`] uniformly
//!   regardless of whether they came from the sync `trigger-now` path
//!   or the timer-driven driver task, so `describe` sees an
//!   indistinguishable history.
//!
//! The metadata-only [`SchedulerEngine::new`] constructor is preserved
//! for tests that only need to poke at the store (e.g. the unit tests
//! in `store.rs`); in that mode the engine has no driver task,
//! `trigger_now` returns [`ProcedureError::Internal`], and the driver
//! never fires cron/at/after triggers. Real production use goes
//! through `spawn`.
//!
//! # Cron
//!
//! Slice S3 wires in real cron parsing via the `cron` crate
//! (`crate::cron_parse`). The driver arms `Trigger::Cron(expr)`
//! jobs by re-parsing on every next-fire computation — the
//! parse cost is microseconds and the fire cadence never
//! justifies a per-job schedule cache. Invalid expressions are
//! rejected at [`crate::procedures::dispatch`] `schedule` time
//! (see [`crate::cron_parse::parse_cron`]) so a job that made it
//! into the store always has a parseable trigger.

use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
use wasmos_sql_types::Value;

use crate::jobs::{Firing, Job, JobState, Trigger};
use crate::procedures::WORKFLOW_ID_PREFIX;
use crate::store::SchedulerStore;

/// Trait matching ADR-0013 §Sync-invoke — provides `now_unix()` +
/// the tokio-shaped `instant_at()` the driver uses to compute
/// `sleep_until` deadlines. Same `now_unix` shape the capability
/// authority's `Clock` uses (nanoseconds since Unix epoch), extended
/// with `instant_at()` so the driver's timer path can convert a
/// stored wall-clock `at` trigger into a tokio [`Instant`] without
/// the caller doing its own delta math.
///
/// A test clock can override both methods to make timer-driven
/// firing deterministic; [`SystemClock`] is the production default
/// and reads `SystemTime::now()` / `Instant::now()`.
pub trait Clock: std::fmt::Debug + Send + Sync {
    /// Wall-clock seconds since Unix epoch. Used to compute the
    /// deadline for `Trigger::At` / `Trigger::After` triggers and
    /// to stamp firing timestamps at nanosecond resolution via
    /// [`Clock::now_ns`].
    fn now_unix(&self) -> u64;

    /// Wall-clock nanoseconds since Unix epoch. Default impl scales
    /// [`Clock::now_unix`] into nanoseconds; production `SystemClock`
    /// overrides for higher-precision firing timestamps.
    fn now_ns(&self) -> u64 {
        self.now_unix().saturating_mul(1_000_000_000)
    }

    /// Convert a stored wall-clock timestamp (Unix seconds) into a
    /// tokio [`Instant`] the driver task can hand to
    /// `tokio::time::sleep_until`. The default impl anchors on
    /// `Instant::now()` + the wall-clock delta so tests using a
    /// test clock can subclass without also owning a tokio Instant
    /// factory.
    fn instant_at(&self, ts_unix: u64) -> Instant {
        let now_unix = self.now_unix();
        let now_instant = Instant::now();
        if ts_unix <= now_unix {
            now_instant
        } else {
            now_instant + Duration::from_secs(ts_unix - now_unix)
        }
    }
}

/// Production [`Clock`] — reads `SystemTime::now()`.
///
/// Saturates at 0 on a pre-epoch clock and at `u64::MAX` on a
/// past-2554 overflow so the driver never panics on a broken host
/// clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn now_ns(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
    }
}

/// Commands the sync `invoke` path sends to the driver task.
///
/// The variants match ADR-0013 §Sync-invoke's list of provider
/// methods that need to talk to the async engine: `trigger-now`
/// (`FireNow`) and `schedule` (`RegisterJob`, so a new job's timer
/// arms without waiting for the next driver tick). `Shutdown`
/// drains the driver task on graceful shutdown.
#[derive(Debug)]
pub enum Command {
    /// Fire a job **now** rather than at its next trigger. Returns
    /// the fabricated `sched:{uuid}` workflow-id after the job
    /// lookup succeeds. The dispatch itself runs on a task the
    /// driver spawns off-thread, so the caller's reply arrives
    /// before the dispatched procedure completes — ADR-0013
    /// §Rationale workflow-id-semantics.
    FireNow {
        /// The job to fire.
        job_id: Uuid,
        /// Oneshot for the workflow-id reply. `Err(NotFound)` when
        /// the job does not exist; `Err(Internal)` when the driver
        /// task cannot spawn the dispatch.
        response: oneshot::Sender<Result<String, ProcedureError>>,
    },
    /// Notify the driver that a new (or resumed) job's next-fire
    /// time should be armed. The driver recomputes the deadline
    /// from the store record and inserts it into the min-heap.
    RegisterJob {
        /// The job whose timer to arm. If the job does not exist
        /// (raced with `cancel`) the driver silently drops the
        /// register — the eventual dispatch would `NotFound` at
        /// fire time anyway.
        job_id: Uuid,
        /// Ack — the sync caller waits on this so `schedule`
        /// returns only after the driver has observed the new job.
        response: oneshot::Sender<()>,
    },
    /// Graceful shutdown — the driver drains its heap and exits.
    /// In-flight dispatch tasks the driver already spawned run to
    /// completion (they are not joined here — the tokio runtime
    /// they live on handles that).
    Shutdown,
}

/// Errors the engine surfaces to the sync provider path.
///
/// Kept intentionally narrow — the sync `trigger_now` path only
/// returns [`ProcedureError`] because the caller is a
/// [`crate::procedures`] handler that must map to `ProcedureError`
/// anyway. This enum exists for the shutdown path (which does not
/// speak `ProcedureError`).
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The driver task terminated before servicing the command.
    /// Applies to shutdown/timeout paths only — the sync provider
    /// path maps this to `ProcedureError::Internal`.
    #[error("scheduler driver task is not running")]
    DriverClosed,
    /// `shutdown(drain)` waited but the driver did not join in time.
    #[error("scheduler driver did not shut down within {0:?}")]
    ShutdownTimeout(Duration),
}

/// Shareable swap-slot for the driver's dispatcher. The sync-side
/// [`SchedulerEngine::set_dispatcher`] writes here; the driver task
/// reads on every fire so a post-spawn swap takes effect on the very
/// next dispatch without a driver restart. A single mutex is fine
/// (swaps happen once at boot; reads happen at fire cadence, which
/// is orders of magnitude below the mutex's uncontended cost) — the
/// slot's write pattern doesn't need lock-free reads or arc-swap.
type DispatcherSlot = Arc<Mutex<Arc<dyn ProcedureDispatcher>>>;

/// The scheduler's public handle. Cloneable — all fields are `Arc`
/// or share via `Arc<Mutex<_>>` — so both the sync provider path
/// and the driver task can hold copies without contention.
///
/// Slice S2 fields, per ADR-0013:
///
/// - `store` — the [`SchedulerStore`] read/mutated by every
///   procedure handler; also cloned into the driver task so fires
///   can append firings without a round-trip.
/// - `dispatcher_slot` — the swappable re-entrant
///   `ProcedureDispatcher` slot. `None` for the metadata-only
///   [`SchedulerEngine::new`] constructor; populated by
///   [`SchedulerEngine::spawn`] and mutated in place by
///   [`SchedulerEngine::set_dispatcher`] so the driver task picks up
///   post-boot dispatcher swaps without a restart.
/// - `cmd_tx` — the sync-→-async bridge sender. `None` for
///   metadata-only engines.
/// - `clock` — abstracted so tests can inject a test clock.
/// - `driver_handle` — the join handle for the spawned driver task.
///   Held under `Arc<Mutex<Option<_>>>` so [`SchedulerEngine::shutdown`]
///   can consume it exactly once even from a cloned handle.
#[derive(Clone)]
pub struct SchedulerEngine {
    store: Arc<dyn SchedulerStore>,
    dispatcher_slot: Option<DispatcherSlot>,
    cmd_tx: Option<mpsc::UnboundedSender<Command>>,
    /// Held on the engine even though the driver task owns a
    /// separate `Arc<dyn Clock>` — future non-driver operations
    /// (e.g. Slice-S4 `list` filter with `next_fire`) will need to
    /// compute deadlines synchronously without the driver.
    #[allow(dead_code)]
    clock: Arc<dyn Clock>,
    driver_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl std::fmt::Debug for SchedulerEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately omit `clock` (trait-object, `Debug` bound is
        // present but a runtime-injected clock's Debug is uninformative)
        // and `driver_handle` (JoinHandle's Debug is not readable). The
        // sentinel booleans below cover the meaningful state; use
        // `finish_non_exhaustive` so clippy's missing-fields lint stays
        // quiet.
        f.debug_struct("SchedulerEngine")
            .field("store", &self.store)
            .field("has_dispatcher", &self.dispatcher_slot.is_some())
            .field("has_driver", &self.cmd_tx.is_some())
            .finish_non_exhaustive()
    }
}

impl SchedulerEngine {
    /// Construct a metadata-only engine — no driver task, no
    /// dispatcher, no timer. Retained for tests that only exercise
    /// the store surface (Slice-S1 shape).
    ///
    /// `trigger_now` on a metadata-only engine returns
    /// `ProcedureError::Internal("scheduler engine not spawned")` —
    /// callers who want real firing must go through
    /// [`SchedulerEngine::spawn`].
    #[must_use]
    pub fn new(store: Arc<dyn SchedulerStore>) -> Self {
        Self {
            store,
            dispatcher_slot: None,
            cmd_tx: None,
            clock: Arc::new(SystemClock),
            driver_handle: Arc::new(Mutex::new(None)),
        }
    }

    /// Spawn the driver task on the given tokio runtime handle.
    /// Returns an engine handle carrying the sync-invoke bridge
    /// (`cmd_tx`) + a join handle for graceful shutdown.
    ///
    /// The driver task:
    ///
    /// 1. Rebuilds a min-heap of `(next_fire, job_id)` from the
    ///    store's current jobs on entry. `Trigger::At` /
    ///    `Trigger::After` / `Trigger::OnceOnBoot` all get armed;
    ///    `Trigger::Cron(_)` is silently skipped in S2 (see
    ///    module-docstring §Cron).
    /// 2. Loops on `tokio::select!` between the mpsc receiver and
    ///    a `sleep_until(next_fire)`.
    /// 3. On timer wake, fires every job whose deadline is
    ///    non-future, spawning each dispatch on the same runtime.
    /// 4. On `Command::FireNow`, looks up the job, mints a
    ///    workflow-id, spawns the dispatch, and replies with the
    ///    workflow-id.
    /// 5. On `Command::Shutdown`, exits.
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn spawn(
        rt_handle: Handle,
        store: Arc<dyn SchedulerStore>,
        dispatcher: Arc<dyn ProcedureDispatcher>,
    ) -> Self {
        Self::spawn_with_clock(rt_handle, store, dispatcher, Arc::new(SystemClock))
    }

    /// Spawn variant that takes an injected [`Clock`]. Used by tests
    /// that need to advance time deterministically.
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn spawn_with_clock(
        rt_handle: Handle,
        store: Arc<dyn SchedulerStore>,
        dispatcher: Arc<dyn ProcedureDispatcher>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let driver_store = Arc::clone(&store);
        // Wrap the initial dispatcher in the shared swap-slot so both
        // the driver task and any future `set_dispatcher` caller
        // observe the same live cell. The driver reads through this
        // slot on every fire — no restart is needed to pick up a swap.
        let dispatcher_slot: DispatcherSlot = Arc::new(Mutex::new(dispatcher));
        let driver_slot: DispatcherSlot = Arc::clone(&dispatcher_slot);
        let driver_clock = Arc::clone(&clock);
        let rt_for_driver = rt_handle.clone();
        let join = rt_handle.spawn(async move {
            driver_loop(
                cmd_rx,
                driver_store,
                driver_slot,
                driver_clock,
                rt_for_driver,
            )
            .await;
        });
        Self {
            store,
            dispatcher_slot: Some(dispatcher_slot),
            cmd_tx: Some(cmd_tx),
            clock,
            driver_handle: Arc::new(Mutex::new(Some(join))),
        }
    }

    /// ADR-0013 follow-on — swap the driver's re-entrant dispatcher
    /// after spawn. The intended boot pattern is:
    ///
    /// ```ignore
    /// // 1. Spawn the driver with a boot-stub dispatcher — required
    /// //    because the real dispatcher needs a SqlService that
    /// //    doesn't exist yet.
    /// let engine = SchedulerEngine::spawn(rt, store, Arc::new(BootStub));
    /// // 2. Build the SqlService (which owns the scheduler provider
    /// //    that owns this engine).
    /// let sql = build_sql_service(...);
    /// // 3. Construct a dispatcher backed by a Weak<SqlService> so
    /// //    the swap doesn't create a strong cycle, then swap.
    /// engine.set_dispatcher(sql_service_dispatcher);
    /// ```
    ///
    /// The next firing (timer-driven OR from `trigger-now`) picks up
    /// the swapped dispatcher — no driver restart required. The old
    /// dispatcher's `Arc` drops when the last outstanding driver read
    /// (which cloned the Arc out of the slot) completes.
    ///
    /// Returns [`EngineError::DriverClosed`] on a metadata-only
    /// engine (never spawned) — swapping a nonexistent slot is
    /// meaningless. Idempotent under repeated calls: the last write
    /// wins.
    ///
    /// # Errors
    ///
    /// [`EngineError::DriverClosed`] when the engine has no driver
    /// (metadata-only [`SchedulerEngine::new`]) or its dispatcher
    /// slot has been poisoned.
    pub fn set_dispatcher(
        &self,
        dispatcher: Arc<dyn ProcedureDispatcher>,
    ) -> Result<(), EngineError> {
        let slot = self
            .dispatcher_slot
            .as_ref()
            .ok_or(EngineError::DriverClosed)?;
        let mut guard = slot.lock().map_err(|_| EngineError::DriverClosed)?;
        *guard = dispatcher;
        Ok(())
    }

    /// The backing store. Every procedure handler reads through this.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn SchedulerStore> {
        &self.store
    }

    /// True when a driver task was spawned. Used by handlers that
    /// only work under the async engine (`trigger-now`,
    /// `schedule` when it wants to notify the driver).
    #[must_use]
    pub fn has_driver(&self) -> bool {
        self.cmd_tx.is_some()
    }

    /// Sync-invoke bridge for `trigger-now`. Sends a
    /// [`Command::FireNow`] and blocks the caller thread on the
    /// reply.
    ///
    /// The blocking recv is wrapped in
    /// [`tokio::task::block_in_place`] when we are on a multi-thread
    /// runtime — that lets tokio migrate other tasks off the worker
    /// while this thread parks. Single-thread runtimes panic under
    /// `block_in_place`; ADR-0013 §Consequences records this as a
    /// known limitation.
    ///
    /// # Errors
    ///
    /// - [`ProcedureError::Internal`] when the engine has no driver
    ///   (metadata-only mode) or the driver task terminated.
    /// - [`ProcedureError::NotFound`] when the job is missing.
    pub fn trigger_now(&self, job_id: Uuid) -> Result<String, ProcedureError> {
        let cmd_tx = self.cmd_tx.as_ref().ok_or_else(|| {
            ProcedureError::Internal("scheduler engine not spawned (no driver)".into())
        })?;
        let (tx, rx) = oneshot::channel();
        cmd_tx
            .send(Command::FireNow {
                job_id,
                response: tx,
            })
            .map_err(|_| ProcedureError::Internal("scheduler driver task is not running".into()))?;
        block_recv(rx).map_err(|_| {
            ProcedureError::Internal("scheduler driver dropped the reply channel".into())
        })?
    }

    /// Sync-invoke bridge for `schedule`. Notifies the driver that a
    /// new (or resumed) job's timer should be armed. Fire-and-return
    /// path for callers who do not want to block on the ack;
    /// [`SchedulerEngine::notify_and_wait`] blocks for the ack.
    ///
    /// Returns immediately with `Ok(())` even if the driver has been
    /// shut down — a job persisted to the store while the driver is
    /// down will simply not fire on time. The store record still
    /// survives.
    pub fn notify_job_registered(&self, job_id: Uuid) {
        let Some(cmd_tx) = self.cmd_tx.as_ref() else {
            return;
        };
        // Ack is discarded — the sender-side does not need to know
        // when the driver observed the new job for the `schedule`
        // handler to return.
        let (tx, _rx) = oneshot::channel();
        let _ = cmd_tx.send(Command::RegisterJob {
            job_id,
            response: tx,
        });
    }

    /// Blocking variant of [`Self::notify_job_registered`] — waits
    /// for the driver's ack before returning. Test-facing;
    /// production `schedule` should not have to block.
    ///
    /// # Errors
    ///
    /// [`EngineError::DriverClosed`] when the driver terminated
    /// before acknowledging.
    pub fn notify_and_wait(&self, job_id: Uuid) -> Result<(), EngineError> {
        let cmd_tx = self.cmd_tx.as_ref().ok_or(EngineError::DriverClosed)?;
        let (tx, rx) = oneshot::channel();
        cmd_tx
            .send(Command::RegisterJob {
                job_id,
                response: tx,
            })
            .map_err(|_| EngineError::DriverClosed)?;
        block_recv(rx).map_err(|_| EngineError::DriverClosed)
    }

    /// Graceful shutdown — signals the driver, then waits up to
    /// `drain` for the join handle to complete. Idempotent: a
    /// second call after successful shutdown returns immediately.
    ///
    /// # Errors
    ///
    /// [`EngineError::ShutdownTimeout`] when the driver does not
    /// join within `drain`.
    pub fn shutdown(&self, drain: Duration) -> Result<(), EngineError> {
        // Drop the take'd JoinHandle out of the guard early so we do
        // not hold the mutex across the block_in_place / awaits
        // below (a re-entrant shutdown from another thread would
        // then just observe None and return Ok).
        let join = {
            let mut guard = self
                .driver_handle
                .lock()
                .map_err(|_| EngineError::DriverClosed)?;
            guard.take()
        };
        let Some(join) = join else {
            return Ok(());
        };
        if let Some(cmd_tx) = self.cmd_tx.as_ref() {
            // Best-effort — if send fails the driver already exited
            // (Command::Shutdown loop-break), which is what we want
            // anyway.
            let _ = cmd_tx.send(Command::Shutdown);
        }
        // Wait for the driver to join within `drain`.
        let outcome = block_in_multi_thread(|| {
            Handle::current().block_on(async move { tokio::time::timeout(drain, join).await })
        });
        match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(join_err)) => Err(EngineError::DriverClosed).or_else(|_| {
                // A JoinError from a panicked driver task still
                // counts as shutdown for our purposes — the driver
                // is gone. Log and treat as Ok.
                log::warn!("scheduler driver panicked on shutdown: {join_err}");
                Ok(())
            }),
            Err(_) => Err(EngineError::ShutdownTimeout(drain)),
        }
    }
}

/// The driver task's main loop. Owns the min-heap of scheduled
/// firings, receives commands from the sync bridge, and fires jobs
/// whose deadlines have elapsed.
///
/// The `dispatcher_slot` is a shared cell — each fire clones the
/// current inner `Arc` out under a short-lived mutex guard so a
/// post-spawn [`SchedulerEngine::set_dispatcher`] takes effect on
/// the next fire without restarting the driver. The lock lives
/// only for the clone, not the dispatch, so a slow provider does
/// not block a concurrent swap.
async fn driver_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    store: Arc<dyn SchedulerStore>,
    dispatcher_slot: DispatcherSlot,
    clock: Arc<dyn Clock>,
    rt: Handle,
) {
    let mut heap: BinaryHeap<HeapEntry> = BinaryHeap::new();
    rebuild_heap(&store, &clock, &mut heap);
    loop {
        // Peek the earliest deadline; if none, sleep an effectively-
        // infinite duration. `select!` will still wake on incoming
        // commands.
        let next_deadline = heap.peek().map(|e| e.instant);
        let sleep = match next_deadline {
            Some(instant) => Sleep::Until(instant),
            None => Sleep::Forever,
        };
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    None | Some(Command::Shutdown) => {
                        log::debug!(
                            "scheduler driver: shutdown (heap size={})",
                            heap.len(),
                        );
                        break;
                    }
                    Some(Command::FireNow { job_id, response }) => {
                        let dispatcher = current_dispatcher(&dispatcher_slot);
                        let outcome = fire_now(
                            &store, &dispatcher, &clock, &rt, job_id,
                        );
                        let _ = response.send(outcome);
                    }
                    Some(Command::RegisterJob { job_id, response }) => {
                        rearm(&store, &clock, &mut heap, job_id);
                        let _ = response.send(());
                    }
                }
            }
            () = sleep.wait() => {
                // Fire everything with a due deadline. Multiple jobs
                // can share a deadline; drain all of them at once so
                // the caller does not observe out-of-order firing.
                let now = Instant::now();
                while let Some(entry) = heap.peek() {
                    if entry.instant > now { break; }
                    let entry = heap.pop().expect("peek returned Some");
                    // Silently skip jobs that were cancelled/paused
                    // between arming and firing — a stale heap entry
                    // is not an error.
                    let Ok(job) = store.get_job(entry.job_id) else {
                        continue;
                    };
                    if job.state != JobState::Scheduled {
                        continue;
                    }
                    let dispatcher = current_dispatcher(&dispatcher_slot);
                    let _ = fire_now(
                        &store, &dispatcher, &clock, &rt, entry.job_id,
                    );
                    // Slice-S3: cron jobs stay Scheduled after
                    // firing; re-arm the next occurrence from the
                    // fresh `Schedule::after(now)` so the driver
                    // keeps firing them. `next_fire_instant`
                    // returns `None` for a schedule with no future
                    // firing (once-only cron expression), which is
                    // silently dropped — a subsequent restart /
                    // register would re-arm if the situation
                    // changes.
                    if matches!(job.trigger, Trigger::Cron(_)) {
                        rearm(&store, &clock, &mut heap, entry.job_id);
                    }
                }
            }
        }
    }
}

/// Snapshot the current dispatcher from the swap-slot. Short-lived
/// mutex guard — the clone is cheap (an Arc bump) and the guard
/// releases immediately so a concurrent
/// [`SchedulerEngine::set_dispatcher`] never contends with a fire.
///
/// A poisoned slot is treated as an internal-error dispatcher: the
/// only writer is `set_dispatcher`, and its panic would be a bug we
/// want to surface at the next firing (as `err:internal` in the
/// firing summary) rather than crashing the driver loop.
fn current_dispatcher(slot: &DispatcherSlot) -> Arc<dyn ProcedureDispatcher> {
    match slot.lock() {
        Ok(guard) => Arc::clone(&guard),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}

/// Compute a job's next-fire tokio [`Instant`], if any. Returns
/// `None` for terminal / paused states, or for a cron expression
/// with no future firings.
fn next_fire_instant(job: &Job, clock: &Arc<dyn Clock>) -> Option<Instant> {
    if job.state != JobState::Scheduled {
        return None;
    }
    match &job.trigger {
        Trigger::At(ts) => Some(clock.instant_at(*ts)),
        Trigger::After(secs) => {
            // Interpret `After` as "N seconds after schedule time"
            // rather than "N seconds after driver observation" so
            // repeated driver restarts do not re-arm the trigger
            // indefinitely. Slice S3 would tighten this by
            // persisting the computed deadline into the store.
            let anchor_ns = if job.created_at == 0 {
                clock.now_ns()
            } else {
                job.created_at
            };
            let anchor_secs = anchor_ns / 1_000_000_000;
            Some(clock.instant_at(anchor_secs.saturating_add(*secs)))
        }
        Trigger::OnceOnBoot => {
            // Fire on the next driver tick — anchor at now.
            Some(clock.instant_at(clock.now_unix()))
        }
        Trigger::Cron(expr) => crate::cron_parse::next_fire_from(expr, clock),
    }
}

fn rebuild_heap(
    store: &Arc<dyn SchedulerStore>,
    clock: &Arc<dyn Clock>,
    heap: &mut BinaryHeap<HeapEntry>,
) {
    heap.clear();
    let Ok(jobs) = store.list_jobs() else {
        log::warn!("scheduler driver: rebuild failed to list jobs");
        return;
    };
    for job in jobs {
        if let Some(instant) = next_fire_instant(&job, clock) {
            heap.push(HeapEntry {
                instant,
                job_id: job.id,
            });
        }
    }
}

fn rearm(
    store: &Arc<dyn SchedulerStore>,
    clock: &Arc<dyn Clock>,
    heap: &mut BinaryHeap<HeapEntry>,
    job_id: Uuid,
) {
    let Ok(job) = store.get_job(job_id) else {
        return;
    };
    if let Some(instant) = next_fire_instant(&job, clock) {
        heap.push(HeapEntry { instant, job_id });
    }
}

/// Common firing path used by both `Command::FireNow` and the
/// timer-driven path. Looks up the job, validates it can fire,
/// mints a workflow-id, and spawns the actual dispatch on the
/// runtime — the dispatched CALL runs off-thread so the driver
/// loop stays responsive to further commands / timer wakes.
fn fire_now(
    store: &Arc<dyn SchedulerStore>,
    dispatcher: &Arc<dyn ProcedureDispatcher>,
    clock: &Arc<dyn Clock>,
    rt: &Handle,
    job_id: Uuid,
) -> Result<String, ProcedureError> {
    let job = store
        .get_job(job_id)
        .map_err(|_| ProcedureError::NotFound)?;
    if job.state.is_terminal() {
        return Err(ProcedureError::Conflict(format!(
            "cannot fire job in terminal state {:?}",
            job.state
        )));
    }
    let firing_uuid = Uuid::now_v7();
    let workflow_id = format!("{WORKFLOW_ID_PREFIX}{firing_uuid}");
    let (schema, procedure) = parse_target(&job.target)?;
    let arguments = parse_arguments(&job.arguments_json)?;

    // Spawn the dispatch off the driver thread so the timer keeps
    // ticking. The dispatch task owns cloned Arcs into store +
    // dispatcher, so the driver can move on immediately.
    let store_task = Arc::clone(store);
    let dispatcher_task = Arc::clone(dispatcher);
    let clock_task = Arc::clone(clock);
    let workflow_id_task = workflow_id.clone();
    rt.spawn(async move {
        run_dispatch(
            store_task,
            dispatcher_task,
            clock_task,
            job_id,
            workflow_id_task,
            schema,
            procedure,
            arguments,
        );
    });
    Ok(workflow_id)
}

/// Run one dispatched CALL and record the firing. Called on a
/// tokio-spawned task so the driver loop is not blocked by the
/// dispatch. The dispatcher itself is sync (`ProcedureDispatcher`
/// is a sync trait), so this fn is sync inside a spawned async
/// task; no `.await`s here today.
///
/// Values pass in by-value because the caller (`fire_now`) has
/// already cloned + moved them into the spawning `async move` — the
/// `needless_pass_by_value` lint fires on the local shape but a
/// reference would extend borrows past the spawn boundary.
#[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)]
fn run_dispatch(
    store: Arc<dyn SchedulerStore>,
    dispatcher: Arc<dyn ProcedureDispatcher>,
    clock: Arc<dyn Clock>,
    job_id: Uuid,
    workflow_id: String,
    schema: String,
    procedure: String,
    arguments: Vec<Value>,
) {
    let started_at = clock.now_ns();
    let context = InvocationContext {
        principal: "wasmos:scheduler".into(),
        capabilities: vec![],
        correlation_id: workflow_id.clone(),
        operation_id: Some(workflow_id.clone()),
        cancel: Default::default(),
    };
    let outcome = dispatcher.dispatch(&schema, &procedure, &arguments, &context);
    let completed_at = clock.now_ns();
    let summary = summarize(&outcome);
    let firing = Firing::new(
        job_id,
        workflow_id.clone(),
        started_at,
        completed_at,
        summary,
    );
    if let Err(e) = store.append_firing(job_id, firing) {
        log::warn!("scheduler: append_firing({job_id}, wf={workflow_id}) failed: {e}");
    }
    // Slice-S2: after a successful firing of a one-shot trigger
    // (`OnceOnBoot`, `At`, `After`), transition Scheduled → Completed
    // so the driver does not re-arm the same job on restart. Cron
    // triggers stay Scheduled since S3 will re-arm them; a failed
    // firing also stays Scheduled so an operator can inspect and
    // retry.
    if outcome.is_ok() {
        if let Ok(job) = store.get_job(job_id) {
            if matches!(
                job.trigger,
                Trigger::At(_) | Trigger::After(_) | Trigger::OnceOnBoot
            ) && job.state == JobState::Scheduled
            {
                // Ignore the transition error — a concurrent
                // pause/cancel is legitimate and does not need to
                // fail the firing record.
                let _ = force_complete(&store, job_id);
            }
        }
    }
}

/// Force a Scheduled job to Completed. Bypasses the JobState
/// transition graph (which does not include `Scheduled ->
/// Completed`) by rewriting the record directly — the "job's own
/// trigger just fired" case is the one legitimate producer of
/// `Completed` and only the engine gets to do it.
fn force_complete(
    store: &Arc<dyn SchedulerStore>,
    job_id: Uuid,
) -> Result<(), crate::store::StoreError> {
    let mut job = store.get_job(job_id)?;
    job.state = JobState::Completed;
    store.put_job(job)
}

fn summarize(res: &Result<ProcedureResult, ProcedureError>) -> String {
    match res {
        Ok(ProcedureResult::Void) => "ok:void".into(),
        Ok(ProcedureResult::Rows(rows)) => format!("ok:rows[{}]", rows.len()),
        Ok(ProcedureResult::WorkflowId(_)) => "ok:workflow-id".into(),
        Err(ProcedureError::NotFound) => "err:not-found".into(),
        Err(ProcedureError::Unauthorized) => "err:unauthorized".into(),
        Err(ProcedureError::InvalidArgument(_)) => "err:invalid-argument".into(),
        Err(ProcedureError::Conflict(_)) => "err:conflict".into(),
        Err(ProcedureError::Internal(_)) => "err:internal".into(),
    }
}

fn parse_target(target: &str) -> Result<(String, String), ProcedureError> {
    // ADR-0013 §Notes: target is `<schema>.<procedure>` where schema
    // is itself a dotted path (e.g. `wasmos.system.refresh` →
    // schema `wasmos.system`, procedure `refresh`). Split at the
    // last dot.
    match target.rsplit_once('.') {
        Some((schema, procedure)) if !schema.is_empty() && !procedure.is_empty() => {
            Ok((schema.to_string(), procedure.to_string()))
        }
        _ => Err(ProcedureError::InvalidArgument(format!(
            "target must be `<schema>.<procedure>`, got: {target}"
        ))),
    }
}

fn parse_arguments(arguments_json: &str) -> Result<Vec<Value>, ProcedureError> {
    // S1 stored the arguments as a JSON array of primitives. S2
    // decodes them into `Value` cells for dispatch. Support the
    // shapes S1 already accepted:
    // - `[]` -> empty args
    // - `["s", 1, null, true]` -> String/S64/Null/Bool cells
    // - `[{"k":"v"}]` -> Json cell (preserved as JSON string)
    let parsed: serde_json::Value = serde_json::from_str(arguments_json)
        .map_err(|e| ProcedureError::InvalidArgument(format!("arguments_json: {e}")))?;
    let arr = parsed.as_array().ok_or_else(|| {
        ProcedureError::InvalidArgument("arguments_json: expected JSON array".into())
    })?;
    arr.iter().map(json_value_to_cell).collect()
}

fn json_value_to_cell(v: &serde_json::Value) -> Result<Value, ProcedureError> {
    match v {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Value::S64)
            .or_else(|| n.as_f64().map(Value::F64))
            .ok_or_else(|| {
                ProcedureError::InvalidArgument(format!(
                    "arguments_json: unsupported numeric literal {n}"
                ))
            }),
        serde_json::Value::String(s) => Ok(Value::String(s.clone())),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            Ok(Value::Json(v.to_string()))
        }
    }
}

// ---------------------------------------------------------------------
// Heap / sleep helpers.
// ---------------------------------------------------------------------

/// Min-heap entry — reverse-ordered `Instant` so the smallest
/// deadline sits at the top of `BinaryHeap` (which is a max-heap
/// by default).
#[derive(Debug, Clone, Copy)]
struct HeapEntry {
    instant: Instant,
    job_id: Uuid,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reverse: earlier deadlines are "greater" so BinaryHeap's
        // `pop` returns them first.
        other
            .instant
            .cmp(&self.instant)
            .then_with(|| self.job_id.cmp(&other.job_id))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.instant == other.instant && self.job_id == other.job_id
    }
}

impl Eq for HeapEntry {}

/// Two-arm sleep: `Until(instant)` sleeps to the deadline; `Forever`
/// is a never-completing future used when the heap is empty so the
/// `select!` arm still yields to the cmd receiver.
enum Sleep {
    Until(Instant),
    Forever,
}

impl Sleep {
    async fn wait(self) {
        match self {
            Self::Until(instant) => tokio::time::sleep_until(instant).await,
            Self::Forever => std::future::pending::<()>().await,
        }
    }
}

// ---------------------------------------------------------------------
// Sync-invoke → async bridge.
// ---------------------------------------------------------------------

/// Blocking-recv on a oneshot, guarded by `block_in_place` when we
/// are on a multi-thread tokio runtime. On single-thread runtimes
/// the caller path panics; ADR-0013 §Consequences records this as
/// a known limitation.
fn block_recv<T>(rx: oneshot::Receiver<T>) -> Result<T, oneshot::error::RecvError> {
    block_in_multi_thread(|| rx.blocking_recv())
}

/// Wrap `f` in [`tokio::task::block_in_place`] when we are on a
/// multi-thread tokio runtime; otherwise run `f` directly. The
/// direct-run branch covers the "no tokio context" case (tests that
/// construct a metadata-only engine, blocking main threads, etc.);
/// the single-thread-runtime case would panic in `block_in_place`
/// and is called out in ADR-0013 §Consequences.
fn block_in_multi_thread<T>(f: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::InMemoryStore;
    use std::sync::Mutex as StdMutex;

    /// Test dispatcher — captures every dispatch call for assertion.
    #[derive(Debug, Default)]
    struct TestDispatcher {
        calls: StdMutex<Vec<(String, String, Vec<Value>)>>,
        outcome: StdMutex<Option<Result<ProcedureResult, ProcedureError>>>,
    }
    impl TestDispatcher {
        fn calls(&self) -> Vec<(String, String, Vec<Value>)> {
            self.calls.lock().unwrap().clone()
        }
    }
    impl ProcedureDispatcher for TestDispatcher {
        fn dispatch(
            &self,
            schema: &str,
            procedure: &str,
            arguments: &[Value],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            self.calls
                .lock()
                .unwrap()
                .push((schema.into(), procedure.into(), arguments.to_vec()));
            self.outcome
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Ok(ProcedureResult::Void))
        }
    }

    #[test]
    fn engine_new_exposes_store_no_driver() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = SchedulerEngine::new(store.clone());
        assert!(!engine.has_driver());
        let job = Job::new(
            Uuid::now_v7(),
            "n".into(),
            "wasmos.system.refresh".into(),
            "[]".into(),
            Trigger::OnceOnBoot,
            0,
        );
        engine.store().put_job(job).unwrap();
        assert_eq!(store.list_jobs().unwrap().len(), 1);
    }

    #[test]
    fn engine_new_trigger_now_errors_internal() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = SchedulerEngine::new(store);
        let err = engine.trigger_now(Uuid::now_v7()).unwrap_err();
        match err {
            ProcedureError::Internal(msg) => {
                assert!(msg.contains("not spawned"), "{msg}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
    }

    #[test]
    fn parse_target_splits_on_last_dot() {
        assert_eq!(
            parse_target("wasmos.system.refresh").unwrap(),
            ("wasmos.system".into(), "refresh".into())
        );
        assert_eq!(
            parse_target("wasmos.scheduler.list").unwrap(),
            ("wasmos.scheduler".into(), "list".into())
        );
        assert!(parse_target("nope").is_err());
        assert!(parse_target(".").is_err());
        assert!(parse_target("a.").is_err());
    }

    #[test]
    fn parse_arguments_decodes_json_array_to_cells() {
        let out = parse_arguments(r#"["hi", 42, null, true]"#).unwrap();
        assert_eq!(out.len(), 4);
        assert!(matches!(out[0], Value::String(ref s) if s == "hi"));
        assert!(matches!(out[1], Value::S64(42)));
        assert!(matches!(out[2], Value::Null));
        assert!(matches!(out[3], Value::Bool(true)));
    }

    #[test]
    fn parse_arguments_wraps_objects_and_arrays_as_json() {
        let out = parse_arguments(r#"[{"k":1},[1,2]]"#).unwrap();
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], Value::Json(s) if s.contains("\"k\":1")));
        assert!(matches!(&out[1], Value::Json(s) if s.contains("[1,2]")));
    }

    #[test]
    fn summarize_terminal_shapes() {
        assert_eq!(summarize(&Ok(ProcedureResult::Void)), "ok:void");
        assert_eq!(
            summarize(&Ok(ProcedureResult::Rows(vec![Value::Null, Value::Null]))),
            "ok:rows[2]"
        );
        assert_eq!(
            summarize(&Ok(ProcedureResult::WorkflowId("x".into()))),
            "ok:workflow-id"
        );
        assert_eq!(summarize(&Err(ProcedureError::NotFound)), "err:not-found");
    }

    #[test]
    fn systemclock_now_ns_matches_now_unix_seconds() {
        let c = SystemClock;
        let s = c.now_unix();
        let ns = c.now_ns();
        // ns should be within 1 second of `s * 1e9`.
        let s_ns = u128::from(s) * 1_000_000_000;
        let delta = (u128::from(ns)).abs_diff(s_ns);
        assert!(delta < 1_000_000_000, "delta = {delta}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_trigger_now_dispatches_and_records_firing() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let dispatcher: Arc<TestDispatcher> = Arc::new(TestDispatcher::default());
        let engine = SchedulerEngine::spawn(
            Handle::current(),
            store.clone(),
            Arc::clone(&dispatcher) as Arc<dyn ProcedureDispatcher>,
        );

        let id = Uuid::now_v7();
        let job = Job::new(
            id,
            "n".into(),
            "test.echo".into(),
            r#"["hi",1]"#.into(),
            Trigger::Cron("* * * * *".into()), // suppress timer-driven fire
            0,
        );
        store.put_job(job).unwrap();

        // Cross-thread trigger-now via the sync bridge.
        let engine_clone = engine.clone();
        let wf = tokio::task::spawn_blocking(move || engine_clone.trigger_now(id).unwrap())
            .await
            .unwrap();
        assert!(wf.starts_with("sched:"));

        // Poll until the dispatched task lands the firing (spawned
        // off-thread so we cannot deterministically join it here).
        let calls = wait_for(|| {
            let c = dispatcher.calls();
            if c.is_empty() {
                None
            } else {
                Some(c)
            }
        })
        .await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "test");
        assert_eq!(calls[0].1, "echo");

        let firings = wait_for(|| {
            let f = store.list_firings(id).unwrap();
            if f.is_empty() {
                None
            } else {
                Some(f)
            }
        })
        .await;
        assert_eq!(firings.len(), 1);
        assert_eq!(firings[0].workflow_id, wf);
        assert_eq!(firings[0].result_summary, "ok:void");

        engine.shutdown(Duration::from_secs(2)).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_stops_driver_task() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let dispatcher: Arc<dyn ProcedureDispatcher> = Arc::new(TestDispatcher::default());
        let engine = SchedulerEngine::spawn(Handle::current(), store, dispatcher);
        engine.shutdown(Duration::from_secs(2)).unwrap();
        // A second shutdown is idempotent — no error.
        engine.shutdown(Duration::from_secs(1)).unwrap();
    }

    /// Await a condition — poll every 10ms up to 2 seconds. Returns
    /// the closure's `Some(_)` when it lands; panics on timeout.
    async fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() <= deadline, "wait_for: timed out");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
