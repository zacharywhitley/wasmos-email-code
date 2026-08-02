//! Async firing driver — periodic pump for [`Planner::tick`] and
//! [`Dispatcher::tick`].
//!
//! The rest of Chronos is synchronous: [`Planner`] and [`Dispatcher`]
//! expose `tick()` methods that read due jobs / eligible occurrences
//! from the store, materialize/invoke, and return a report. Someone
//! has to call them periodically. ADR-0015 §Rollout deferred that
//! wiring to a follow-up step — this module is that step.
//!
//! # Shape
//!
//! [`ChronosDriver::spawn`] spawns a tokio task on the ambient
//! runtime that:
//!
//! 1. Loops on [`tokio::select!`] over two `sleep(period)` futures
//!    (one per component) and a [`mpsc::UnboundedReceiver`] of
//!    [`DriverCommand`]s.
//! 2. When the planner sleep resolves: calls [`Planner::tick`],
//!    increments a counter, resets the sleep, loops.
//! 3. Same for the dispatcher sleep.
//! 4. On [`DriverCommand::TickNow`]: fires both once out-of-band.
//! 5. On [`DriverCommand::Shutdown`] (or channel close): breaks the
//!    loop and returns.
//!
//! Errors from either `tick()` are logged at `error!` level but do
//! **not** stop the loop — the whole point of a periodic pump is
//! that a transient store failure gets retried on the next tick.
//! Error counters are exposed via [`ChronosDriver::metrics`] so
//! callers can alert on rising error rates.
//!
//! # Ticks run inline on the driver task
//!
//! The tick methods are sync and typically fast against
//! [`crate::store::InMemoryStore`] and the S1 [`crate::store_sqlite::SqliteStore`].
//! Running them inline (as opposed to
//! [`tokio::task::spawn_blocking`]) keeps the driver a single task
//! and the test control flow deterministic. If a future store
//! substrate makes `tick` slow, this is the place to swap in
//! `spawn_blocking` — the observable behaviour (counters + periodic
//! cadence) does not change.
//!
//! # Cadence
//!
//! Defaults per Chronos spec §42: planner every 30s, dispatcher
//! every 10s. The dispatcher runs more often because eligible
//! occurrences the planner already materialized are latency-visible
//! to the caller; the planner's own horizon is 30s (see
//! [`crate::planner::PlannerConfig`]) so re-running it faster than
//! that just re-reads jobs whose `next_fire_at` hasn't advanced.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::dispatcher::Dispatcher;
use crate::planner::Planner;

/// Cadence configuration for [`ChronosDriver`].
#[derive(Debug, Clone, Copy)]
pub struct DriverConfig {
    /// How often to call [`Planner::tick`].
    pub planner_period: Duration,
    /// How often to call [`Dispatcher::tick`].
    pub dispatcher_period: Duration,
}

impl Default for DriverConfig {
    /// Chronos spec §42 defaults: 30s planner, 10s dispatcher.
    ///
    /// The dispatcher runs more often because it acts on
    /// occurrences the planner has already materialized — its
    /// cadence sets the floor on dispatch latency. The planner's
    /// horizon is 30s (see [`crate::planner::PlannerConfig`]) so
    /// running it faster wastes work on jobs whose `next_fire_at`
    /// cursor has not advanced.
    fn default() -> Self {
        Self {
            planner_period: Duration::from_secs(30),
            dispatcher_period: Duration::from_secs(10),
        }
    }
}

/// Out-of-band commands the driver task accepts on its
/// [`mpsc::UnboundedReceiver`].
#[derive(Debug)]
pub enum DriverCommand {
    /// Break the loop and return from the driver task. Sent by
    /// [`ChronosDriver::shutdown`]. A closed channel (all senders
    /// dropped) is treated as an implicit shutdown so a leaked
    /// driver still terminates on drop.
    Shutdown,
    /// Fire both [`Planner::tick`] and [`Dispatcher::tick`] once
    /// immediately, bypassing the periodic sleeps. Used by the
    /// admin `trigger-now` path so an operator does not have to
    /// wait a full period for a manually-scheduled job to appear.
    TickNow,
}

/// Errors surfaced by [`ChronosDriver::shutdown`] and
/// [`ChronosDriver::tick_now`].
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// The driver task panicked before completing. The inner string
    /// is the display of the [`tokio::task::JoinError`]; use
    /// [`ChronosDriver::metrics`] to inspect what the task did
    /// before dying.
    #[error("driver task panicked: {0}")]
    Panic(String),
    /// The driver's command channel is closed — the task already
    /// exited or the driver was dropped without shutdown.
    #[error("driver command channel closed")]
    Closed,
}

/// Cumulative counters exposed by [`ChronosDriver::metrics`].
///
/// Snapshot-style — reading `metrics()` twice yields two independent
/// snapshots; the driver task keeps updating internal atomics
/// between the reads.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DriverMetrics {
    /// Number of times [`Planner::tick`] returned `Ok`.
    pub planner_ticks: u64,
    /// Number of times [`Planner::tick`] returned `Err`.
    pub planner_errors: u64,
    /// Number of times [`Dispatcher::tick`] returned `Ok`.
    pub dispatcher_ticks: u64,
    /// Number of times [`Dispatcher::tick`] returned `Err`.
    pub dispatcher_errors: u64,
}

#[derive(Debug, Default)]
struct MetricsInner {
    planner_ticks: AtomicU64,
    planner_errors: AtomicU64,
    dispatcher_ticks: AtomicU64,
    dispatcher_errors: AtomicU64,
}

impl MetricsInner {
    fn snapshot(&self) -> DriverMetrics {
        DriverMetrics {
            planner_ticks: self.planner_ticks.load(Ordering::Relaxed),
            planner_errors: self.planner_errors.load(Ordering::Relaxed),
            dispatcher_ticks: self.dispatcher_ticks.load(Ordering::Relaxed),
            dispatcher_errors: self.dispatcher_errors.load(Ordering::Relaxed),
        }
    }
}

/// Handle to a spawned Chronos driver task.
///
/// The driver keeps its own `Arc` clones of the planner + dispatcher
/// alive for the task's lifetime, so callers can drop their
/// originals without stopping the driver. Cloning the handle is
/// intentionally not supported: [`ChronosDriver::shutdown`] consumes
/// `self` to join the [`JoinHandle`] exactly once.
pub struct ChronosDriver {
    #[allow(dead_code)]
    planner: Arc<Planner>,
    #[allow(dead_code)]
    dispatcher: Arc<Dispatcher>,
    handle: JoinHandle<()>,
    tx: mpsc::UnboundedSender<DriverCommand>,
    metrics: Arc<MetricsInner>,
}

impl std::fmt::Debug for ChronosDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronosDriver")
            .field("metrics", &self.metrics.snapshot())
            .field("open", &!self.tx.is_closed())
            .finish_non_exhaustive()
    }
}

impl ChronosDriver {
    /// Spawn the driver task on the current tokio runtime handle.
    ///
    /// The task begins its first planner + dispatcher sleeps
    /// immediately — the first fires happen `planner_period` /
    /// `dispatcher_period` after this call returns, not on entry.
    /// Callers that want an immediate initial fire should send
    /// [`DriverCommand::TickNow`] via [`ChronosDriver::tick_now`]
    /// right after spawn.
    ///
    /// # Panics
    ///
    /// Panics if called outside a tokio runtime context — the
    /// implementation calls [`tokio::runtime::Handle::current`] to
    /// spawn on the ambient runtime.
    #[must_use]
    pub fn spawn(
        planner: Arc<Planner>,
        dispatcher: Arc<Dispatcher>,
        config: DriverConfig,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let metrics = Arc::new(MetricsInner::default());
        let planner_for_task = Arc::clone(&planner);
        let dispatcher_for_task = Arc::clone(&dispatcher);
        let metrics_for_task = Arc::clone(&metrics);
        let handle = tokio::runtime::Handle::current().spawn(async move {
            driver_loop(
                planner_for_task,
                dispatcher_for_task,
                config,
                rx,
                metrics_for_task,
            )
            .await;
        });
        Self {
            planner,
            dispatcher,
            handle,
            tx,
            metrics,
        }
    }

    /// Snapshot the tick + error counters.
    #[must_use]
    pub fn metrics(&self) -> DriverMetrics {
        self.metrics.snapshot()
    }

    /// Send [`DriverCommand::TickNow`]. Returns immediately after
    /// enqueueing the command; the actual tick runs on the driver
    /// task.
    ///
    /// # Errors
    ///
    /// [`DriverError::Closed`] when the driver's command channel is
    /// closed — the task has already exited.
    pub fn tick_now(&self) -> Result<(), DriverError> {
        self.tx
            .send(DriverCommand::TickNow)
            .map_err(|_| DriverError::Closed)
    }

    /// Send [`DriverCommand::Shutdown`] and await the join handle.
    ///
    /// Consumes `self`. A dropped [`mpsc::UnboundedSender`] (from
    /// `self` going out of scope) is itself an implicit shutdown
    /// signal — if the send fails the driver is already exiting.
    ///
    /// # Errors
    ///
    /// [`DriverError::Panic`] when the driver task terminated by
    /// panicking. A cancelled join (which cannot happen from this
    /// method — we do not abort the handle) is also surfaced here.
    pub async fn shutdown(self) -> Result<(), DriverError> {
        // Ignore send failure: a closed channel means the task is
        // already exiting, which is what we want anyway.
        let _ = self.tx.send(DriverCommand::Shutdown);
        match self.handle.await {
            Ok(()) => Ok(()),
            Err(e) => Err(DriverError::Panic(e.to_string())),
        }
    }
}

/// The driver task's main loop. Kept as a free async fn (rather
/// than a method) so the `spawn` closure can `move` clones in
/// without borrowing `self`.
async fn driver_loop(
    planner: Arc<Planner>,
    dispatcher: Arc<Dispatcher>,
    config: DriverConfig,
    mut rx: mpsc::UnboundedReceiver<DriverCommand>,
    metrics: Arc<MetricsInner>,
) {
    // Deadlines advance across select! iterations — sleep_until
    // reconstructed each iteration reads the deadline (Copy) so the
    // sleep is re-armed for the same deadline until it fires. When
    // it fires we bump the deadline by one period.
    let now = tokio::time::Instant::now();
    let mut planner_deadline = now + config.planner_period;
    let mut dispatcher_deadline = now + config.dispatcher_period;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(planner_deadline) => {
                run_planner_tick(&planner, &metrics);
                // Anchor from `now()` rather than the previous
                // deadline so a slow tick does not compound into a
                // burst of missed-deadline catch-ups.
                planner_deadline = tokio::time::Instant::now() + config.planner_period;
            }
            () = tokio::time::sleep_until(dispatcher_deadline) => {
                run_dispatcher_tick(&dispatcher, &metrics);
                dispatcher_deadline = tokio::time::Instant::now() + config.dispatcher_period;
            }
            cmd = rx.recv() => {
                match cmd {
                    None | Some(DriverCommand::Shutdown) => {
                        log::debug!(
                            "chronos driver: shutdown (planner_ticks={}, dispatcher_ticks={})",
                            metrics.planner_ticks.load(Ordering::Relaxed),
                            metrics.dispatcher_ticks.load(Ordering::Relaxed),
                        );
                        break;
                    }
                    Some(DriverCommand::TickNow) => {
                        run_planner_tick(&planner, &metrics);
                        run_dispatcher_tick(&dispatcher, &metrics);
                    }
                }
            }
        }
    }
}

fn run_planner_tick(planner: &Planner, metrics: &MetricsInner) {
    match planner.tick() {
        Ok(report) => {
            metrics.planner_ticks.fetch_add(1, Ordering::Relaxed);
            if !report.errors.is_empty() {
                log::warn!(
                    "chronos driver: planner tick returned {} per-job error(s)",
                    report.errors.len(),
                );
            }
        }
        Err(e) => {
            metrics.planner_errors.fetch_add(1, Ordering::Relaxed);
            log::error!("chronos driver: planner tick failed: {e}");
        }
    }
}

fn run_dispatcher_tick(dispatcher: &Dispatcher, metrics: &MetricsInner) {
    match dispatcher.tick() {
        Ok(report) => {
            metrics.dispatcher_ticks.fetch_add(1, Ordering::Relaxed);
            if !report.errors.is_empty() {
                log::warn!(
                    "chronos driver: dispatcher tick returned {} per-item error(s)",
                    report.errors.len(),
                );
            }
        }
        Err(e) => {
            metrics.dispatcher_errors.fetch_add(1, Ordering::Relaxed);
            log::error!("chronos driver: dispatcher tick failed: {e}");
        }
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use wasmos_sql_types::dispatcher::ProcedureDispatcher;
    use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
    use wasmos_sql_types::value::Value as SqlValue;
    use wasmos_time::{Clock, VirtualClock};

    use crate::dispatcher::Dispatcher;
    use crate::planner::Planner;
    use crate::store::{ChronosStore, InMemoryStore};

    /// No-op dispatcher — nothing to dispatch in these tests, but
    /// [`Dispatcher::new`] requires a [`ProcedureDispatcher`].
    #[derive(Debug, Default)]
    struct NoopDispatcher;
    impl ProcedureDispatcher for NoopDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[SqlValue],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            Ok(ProcedureResult::Void)
        }
    }

    fn build_driver_pair() -> (Arc<Planner>, Arc<Dispatcher>) {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
        let procedure_dispatcher: Arc<dyn ProcedureDispatcher> =
            Arc::new(NoopDispatcher);
        let planner = Arc::new(Planner::with_default_config(
            Arc::clone(&store),
            Arc::clone(&clock),
        ));
        let dispatcher = Arc::new(Dispatcher::with_default_config(
            store,
            clock,
            procedure_dispatcher,
        ));
        (planner, dispatcher)
    }

    #[test]
    fn driver_config_default_matches_chronos_spec_defaults() {
        // Spec §42: planner 30s, dispatcher 10s.
        let cfg = DriverConfig::default();
        assert_eq!(cfg.planner_period, Duration::from_secs(30));
        assert_eq!(cfg.dispatcher_period, Duration::from_secs(10));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn driver_ticks_planner_and_dispatcher_on_configured_period() {
        let (planner, dispatcher) = build_driver_pair();
        let driver = ChronosDriver::spawn(
            planner,
            dispatcher,
            DriverConfig {
                planner_period: Duration::from_millis(100),
                dispatcher_period: Duration::from_millis(100),
            },
        );

        // With `start_paused=true` tokio auto-advances the clock
        // whenever the runtime is otherwise idle. Sleeping in the
        // test for 350ms lets the driver's timers fire ~3 times
        // for each of planner and dispatcher.
        tokio::time::sleep(Duration::from_millis(350)).await;

        let m = driver.metrics();
        assert!(
            m.planner_ticks >= 2,
            "planner_ticks={} (expected >= 2)",
            m.planner_ticks,
        );
        assert!(
            m.dispatcher_ticks >= 3,
            "dispatcher_ticks={} (expected >= 3)",
            m.dispatcher_ticks,
        );
        assert_eq!(m.planner_errors, 0);
        assert_eq!(m.dispatcher_errors, 0);

        driver.shutdown().await.expect("shutdown");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn shutdown_completes_within_a_bounded_time() {
        let (planner, dispatcher) = build_driver_pair();
        // Long periods so we know shutdown races the pending sleeps
        // rather than the sleeps racing shutdown.
        let driver = ChronosDriver::spawn(
            planner,
            dispatcher,
            DriverConfig {
                planner_period: Duration::from_mins(10),
                dispatcher_period: Duration::from_mins(10),
            },
        );

        let outcome = tokio::time::timeout(
            Duration::from_millis(500),
            driver.shutdown(),
        )
        .await;
        assert!(outcome.is_ok(), "shutdown did not complete within 500ms");
        outcome.unwrap().expect("shutdown returned err");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn tick_now_command_fires_both_immediately() {
        let (planner, dispatcher) = build_driver_pair();
        // Periods long enough that neither would fire on cadence
        // during the test — any counter increment must have come
        // from the TickNow command.
        let driver = ChronosDriver::spawn(
            planner,
            dispatcher,
            DriverConfig {
                planner_period: Duration::from_mins(10),
                dispatcher_period: Duration::from_mins(10),
            },
        );
        assert_eq!(driver.metrics().planner_ticks, 0);
        assert_eq!(driver.metrics().dispatcher_ticks, 0);

        driver.tick_now().expect("tick_now send");

        // Give the driver task a chance to process the command.
        // Under start_paused, sleeping here yields until all pending
        // work drains.
        tokio::time::sleep(Duration::from_millis(1)).await;

        let m = driver.metrics();
        assert_eq!(m.planner_ticks, 1, "planner_ticks={}", m.planner_ticks);
        assert_eq!(m.dispatcher_ticks, 1, "dispatcher_ticks={}", m.dispatcher_ticks);

        driver.shutdown().await.expect("shutdown");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn tick_now_after_shutdown_returns_closed_error() {
        let (planner, dispatcher) = build_driver_pair();
        let driver = ChronosDriver::spawn(
            planner,
            dispatcher,
            DriverConfig {
                planner_period: Duration::from_mins(10),
                dispatcher_period: Duration::from_mins(10),
            },
        );
        // Send Shutdown out-of-band so we can still call tick_now
        // on the pre-shutdown handle. Wait for the task to actually
        // observe the shutdown by polling the sender's closed state.
        driver.tx.send(DriverCommand::Shutdown).unwrap();
        // Yield until the task has exited and dropped the receiver
        // (which closes the sender). Bounded loop keeps a bug from
        // hanging the test.
        for _ in 0..100 {
            if driver.tx.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(driver.tx.is_closed(), "driver task did not exit");
        match driver.tick_now() {
            Err(DriverError::Closed) => {}
            other => panic!("expected Closed, got {other:?}"),
        }
        driver.shutdown().await.expect("shutdown idempotent");
    }
}
