//! Retention compactor.
//!
//! Enforces each job's [`RetentionPolicy`] by scanning terminal
//! executions and deleting anything past its retention horizon,
//! then enforcing the per-job `maximum_executions` cap by dropping
//! the oldest terminal surplus. Ticks on its own period via
//! [`spawn_retention`] (per Chronos spec §42 defaults: 1 hour).
//!
//! The compactor is deliberately independent of the planner and
//! dispatcher: retention is a background housekeeping concern that
//! runs on a much longer cadence than firing (planner 30s,
//! dispatcher 10s, retention 1h) and its errors must not stall
//! firing. Keeping it on its own tokio task also means a slow
//! retention pass (large scan, many deletes) cannot block the next
//! dispatcher tick — the design choice noted in the driver module
//! docs.
//!
//! # What gets deleted
//!
//! A terminal execution ([`ExecutionState::Succeeded`],
//! [`ExecutionState::Failed`], [`ExecutionState::Cancelled`],
//! [`ExecutionState::Expired`]) with a `completed_at` timestamp is
//! eligible for deletion when
//! `completed_at + horizon < now` where `horizon` comes from the
//! owning job's [`RetentionPolicy`]:
//!
//! - [`RetentionPolicy::successful_executions`] for
//!   [`ExecutionState::Succeeded`].
//! - [`RetentionPolicy::failed_executions`] for the other terminals.
//!
//! Executions whose owning job has been deleted are skipped —
//! [`crate::store::ChronosStore::delete_job`] intentionally retains
//! occurrences and executions so the retention compactor is the
//! single deletion path. A later slice will layer job-level
//! retention on top; for S7 the compactor only walks per-job
//! history via the policy on the still-present job row.
//!
//! # `maximum_executions` cap
//!
//! After the horizon pass, the compactor counts remaining executions
//! per job. If the count exceeds
//! [`RetentionPolicy::maximum_executions`], the oldest *terminal*
//! executions (by `completed_at`) are deleted until the count fits.
//! Active executions (`Pending`, `Claimed`, `Running`) are never
//! deleted — [`crate::store::ChronosStore::delete_execution`]
//! enforces that precondition and returns [`SchedulerError::Conflict`]
//! if a compactor bug ever asked it to.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use uuid::Uuid;

use wasmos_time::Clock;

use crate::store::ChronosStore;
use crate::types::{
    Datetime, Duration, Execution, ExecutionState, Job, JobId, RetentionPolicy, SchedulerError,
};

/// Belt-and-suspenders cap on how many executions one retention tick
/// will pull off the store's `scan_all_executions` cursor. Matches
/// the "generous limit" guidance in the module spec: a 10k batch is
/// far larger than any healthy workload's per-hour terminal-execution
/// churn, but small enough to keep a pathological store from OOM'ing
/// the compactor.
pub const SCAN_LIMIT: u32 = 10_000;

/// Summary of one [`RetentionCompactor::tick`] pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RetentionReport {
    /// Executions the compactor successfully deleted.
    pub executions_deleted: usize,
    /// Occurrences the compactor successfully deleted.
    ///
    /// Reserved for a later slice — S7 only deletes executions.
    /// Kept in the report shape so the driver + install-side wiring
    /// stays stable when occurrence-level retention lands.
    pub occurrences_deleted: usize,
    /// Per-item errors that didn't stop the tick. Each pair is
    /// `(execution_or_occurrence_id, error)`. Empty on success.
    pub errors: Vec<(Uuid, SchedulerError)>,
}

/// Retention compactor. See module docs.
pub struct RetentionCompactor {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for RetentionCompactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetentionCompactor").finish_non_exhaustive()
    }
}

impl RetentionCompactor {
    /// Construct a compactor. Cheap — the compactor is state-free
    /// beyond its store + clock handles.
    #[must_use]
    pub fn new(store: Arc<dyn ChronosStore>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    /// Run one compaction pass. See module docs for semantics.
    ///
    /// # Errors
    ///
    /// Returns [`SchedulerError`] only for a top-level store failure
    /// (e.g. the initial `scan_all_executions` errors). Per-execution
    /// deletion failures are recorded on
    /// [`RetentionReport::errors`] and do not abort the pass — the
    /// point of a periodic compactor is that a transient failure gets
    /// retried on the next tick.
    pub fn tick(&self) -> Result<RetentionReport, SchedulerError> {
        let now = self.datetime_now();
        let executions = self.store.scan_all_executions(SCAN_LIMIT)?;

        // Group by job so we fetch each job (and its RetentionPolicy)
        // exactly once, and can enforce `maximum_executions` on the
        // grouped set.
        let mut by_job: HashMap<JobId, Vec<Execution>> = HashMap::new();
        for exec in executions {
            by_job.entry(exec.job_id).or_default().push(exec);
        }

        let mut report = RetentionReport::default();
        for (job_id, execs) in by_job {
            let job = match self.store.get_job(job_id) {
                Ok(Some(j)) => j,
                Ok(None) => {
                    // Job deleted — S7 keeps the "compactor is the
                    // deletion path" invariant simple by skipping
                    // orphaned executions. A follow-up slice can
                    // layer orphan cleanup on top.
                    continue;
                }
                Err(e) => {
                    report.errors.push((job_id, e));
                    continue;
                }
            };
            self.compact_job(&job, execs, now, &mut report);
        }
        Ok(report)
    }

    fn compact_job(
        &self,
        job: &Job,
        execs: Vec<Execution>,
        now: Datetime,
        report: &mut RetentionReport,
    ) {
        let policy = &job.policies.retention;

        // Horizon pass: delete terminal executions past their policy
        // horizon. Track which survive for the maximum_executions
        // pass below — we need the total-per-job count including
        // still-active executions, since the policy is a total cap.
        let mut survivors: Vec<Execution> = Vec::with_capacity(execs.len());
        for exec in execs {
            if let Some(horizon) = horizon_for(exec.state, policy) {
                if let Some(completed_at) = exec.completed_at {
                    if is_past_horizon(completed_at, horizon, now) {
                        match self.store.delete_execution(exec.id) {
                            Ok(()) => {
                                report.executions_deleted += 1;
                                continue;
                            }
                            Err(e) => {
                                report.errors.push((exec.id, e));
                                // Fall through: keep the execution
                                // in the survivor set so the cap
                                // pass sees it too.
                            }
                        }
                    }
                }
            }
            survivors.push(exec);
        }

        // Maximum-executions cap: enforce a total-per-job ceiling by
        // deleting the oldest *terminal* survivors first.
        if let Some(max) = policy.maximum_executions {
            let max_usize = usize::try_from(max).unwrap_or(usize::MAX);
            if survivors.len() > max_usize {
                let surplus = survivors.len() - max_usize;
                // Terminal survivors sorted by completed_at ASC
                // (oldest first). Non-terminal survivors are never
                // touched by the cap — delete_execution would refuse
                // anyway and it would just noise the report.
                let mut terminal: Vec<&Execution> = survivors
                    .iter()
                    .filter(|e| is_terminal(e.state) && e.completed_at.is_some())
                    .collect();
                terminal.sort_by_key(|e| e.completed_at.expect("filtered on is_some"));
                for exec in terminal.iter().take(surplus) {
                    match self.store.delete_execution(exec.id) {
                        Ok(()) => report.executions_deleted += 1,
                        Err(e) => report.errors.push((exec.id, e)),
                    }
                }
            }
        }
    }

    fn datetime_now(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }
}

// ---------------------------------------------------------------------
// Retention driver
// ---------------------------------------------------------------------

/// Cadence configuration for [`spawn_retention`].
#[derive(Debug, Clone, Copy)]
pub struct RetentionConfig {
    /// How often to call [`RetentionCompactor::tick`].
    pub period: StdDuration,
}

impl Default for RetentionConfig {
    /// Chronos spec §42 default: retention compaction every 1 hour.
    fn default() -> Self {
        Self {
            period: StdDuration::from_hours(1),
        }
    }
}

/// Out-of-band commands the retention task accepts on its channel.
#[derive(Debug)]
enum RetentionCommand {
    Shutdown,
    TickNow,
}

/// Errors surfaced by [`RetentionDriver::shutdown`] and
/// [`RetentionDriver::tick_now`].
#[derive(Debug, thiserror::Error)]
pub enum RetentionDriverError {
    /// The retention task panicked before completing.
    #[error("retention driver task panicked: {0}")]
    Panic(String),
    /// The retention driver's command channel is closed.
    #[error("retention driver command channel closed")]
    Closed,
}

/// Cumulative counters exposed by [`RetentionDriver::metrics`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RetentionMetrics {
    /// Number of times [`RetentionCompactor::tick`] returned `Ok`.
    pub ticks: u64,
    /// Number of times [`RetentionCompactor::tick`] returned `Err`.
    pub errors: u64,
}

#[derive(Debug, Default)]
struct MetricsInner {
    ticks: AtomicU64,
    errors: AtomicU64,
}

impl MetricsInner {
    fn snapshot(&self) -> RetentionMetrics {
        RetentionMetrics {
            ticks: self.ticks.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
        }
    }
}

/// Handle to a spawned retention task. Sibling of
/// [`crate::driver::ChronosDriver`], separated so a slow retention
/// pass cannot delay planner/dispatcher ticks and so the two loops
/// can be shut down independently.
pub struct RetentionDriver {
    #[allow(dead_code)]
    compactor: Arc<RetentionCompactor>,
    handle: JoinHandle<()>,
    tx: mpsc::UnboundedSender<RetentionCommand>,
    metrics: Arc<MetricsInner>,
}

impl std::fmt::Debug for RetentionDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetentionDriver")
            .field("metrics", &self.metrics.snapshot())
            .field("open", &!self.tx.is_closed())
            .finish_non_exhaustive()
    }
}

impl RetentionDriver {
    /// Snapshot the tick + error counters.
    #[must_use]
    pub fn metrics(&self) -> RetentionMetrics {
        self.metrics.snapshot()
    }

    /// Fire a retention tick out of band.
    ///
    /// # Errors
    ///
    /// [`RetentionDriverError::Closed`] when the retention task's
    /// command channel is closed — the task already exited.
    pub fn tick_now(&self) -> Result<(), RetentionDriverError> {
        self.tx
            .send(RetentionCommand::TickNow)
            .map_err(|_| RetentionDriverError::Closed)
    }

    /// Shut down the retention task and await the join handle.
    ///
    /// # Errors
    ///
    /// [`RetentionDriverError::Panic`] when the retention task
    /// terminated by panicking.
    pub async fn shutdown(self) -> Result<(), RetentionDriverError> {
        let _ = self.tx.send(RetentionCommand::Shutdown);
        match self.handle.await {
            Ok(()) => Ok(()),
            Err(e) => Err(RetentionDriverError::Panic(e.to_string())),
        }
    }
}

/// Spawn a retention compactor task on the current tokio runtime.
///
/// Loops on [`tokio::select!`] over a periodic sleep (per
/// [`RetentionConfig::period`]) and a command channel accepting
/// [`RetentionDriverError`] shutdown / tick-now signals. Errors from
/// [`RetentionCompactor::tick`] are logged at `error!` and increment
/// a metrics counter but do not stop the loop — the whole point of a
/// periodic compactor is that a transient failure retries next tick.
///
/// # Panics
///
/// Panics if called outside a tokio runtime context —
/// [`tokio::runtime::Handle::current`] is called to spawn the task.
#[must_use]
pub fn spawn_retention(
    compactor: Arc<RetentionCompactor>,
    config: RetentionConfig,
) -> RetentionDriver {
    let (tx, rx) = mpsc::unbounded_channel();
    let metrics = Arc::new(MetricsInner::default());
    let compactor_for_task = Arc::clone(&compactor);
    let metrics_for_task = Arc::clone(&metrics);
    let handle = tokio::runtime::Handle::current().spawn(async move {
        retention_loop(compactor_for_task, config, rx, metrics_for_task).await;
    });
    RetentionDriver {
        compactor,
        handle,
        tx,
        metrics,
    }
}

async fn retention_loop(
    compactor: Arc<RetentionCompactor>,
    config: RetentionConfig,
    mut rx: mpsc::UnboundedReceiver<RetentionCommand>,
    metrics: Arc<MetricsInner>,
) {
    let mut deadline = tokio::time::Instant::now() + config.period;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                run_tick(&compactor, &metrics);
                deadline = tokio::time::Instant::now() + config.period;
            }
            cmd = rx.recv() => {
                match cmd {
                    None | Some(RetentionCommand::Shutdown) => {
                        log::debug!(
                            "chronos retention: shutdown (ticks={}, errors={})",
                            metrics.ticks.load(Ordering::Relaxed),
                            metrics.errors.load(Ordering::Relaxed),
                        );
                        break;
                    }
                    Some(RetentionCommand::TickNow) => {
                        run_tick(&compactor, &metrics);
                    }
                }
            }
        }
    }
}

fn run_tick(compactor: &RetentionCompactor, metrics: &MetricsInner) {
    match compactor.tick() {
        Ok(report) => {
            metrics.ticks.fetch_add(1, Ordering::Relaxed);
            if !report.errors.is_empty() {
                log::warn!(
                    "chronos retention: {} per-item error(s) this tick",
                    report.errors.len(),
                );
            }
        }
        Err(e) => {
            metrics.errors.fetch_add(1, Ordering::Relaxed);
            log::error!("chronos retention: tick failed: {e}");
        }
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn is_terminal(state: ExecutionState) -> bool {
    matches!(
        state,
        ExecutionState::Succeeded
            | ExecutionState::Failed
            | ExecutionState::Cancelled
            | ExecutionState::Expired
    )
}

fn horizon_for(state: ExecutionState, policy: &RetentionPolicy) -> Option<Duration> {
    match state {
        ExecutionState::Succeeded => Some(policy.successful_executions),
        ExecutionState::Failed | ExecutionState::Cancelled | ExecutionState::Expired => {
            Some(policy.failed_executions)
        }
        ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running => None,
    }
}

/// True iff `completed_at + horizon < now`. Uses saturating math so a
/// nonsense `completed_at + huge horizon` overflow does not trigger a
/// spurious "expired past horizon" verdict.
fn is_past_horizon(completed_at: Datetime, horizon: Duration, now: Datetime) -> bool {
    let expiry = add_duration_saturating(completed_at, horizon);
    (expiry.seconds, expiry.nanoseconds) < (now.seconds, now.nanoseconds)
}

fn add_duration_saturating(t: Datetime, d: Duration) -> Datetime {
    let total_secs = t
        .seconds
        .saturating_add(i64::try_from(d.seconds).unwrap_or(i64::MAX));
    let total_nanos = t.nanoseconds.saturating_add(d.nanoseconds);
    let overflow_secs = i64::from(total_nanos / 1_000_000_000);
    Datetime {
        seconds: total_secs.saturating_add(overflow_secs),
        nanoseconds: total_nanos % 1_000_000_000,
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use wasmos_time::VirtualClock;

    use crate::store::{ChronosStore, InMemoryStore};
    use crate::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy, ExecutionIdentity,
        ExecutionResult, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies, JobSpec,
        LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn spec_with_retention(retention: RetentionPolicy) -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "retention-test".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_000_000),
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
                misfire_grace_period: Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration::from_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration::from_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention,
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

    /// Build a store + clock + compactor with `now = 1_800_000_000`.
    /// Returns (store, clock, compactor) so tests can mutate the store
    /// through the concrete `InMemoryStore` handle.
    fn setup(
        retention: RetentionPolicy,
    ) -> (
        Arc<InMemoryStore>,
        Arc<VirtualClock>,
        RetentionCompactor,
        JobId,
    ) {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_800_000_000);
        let job = store
            .create_job(
                spec_with_retention(retention),
                creator(),
                Datetime::from_unix_secs(1_000),
            )
            .unwrap();
        let compactor = RetentionCompactor::new(
            Arc::clone(&store) as Arc<dyn ChronosStore>,
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        (store, clock, compactor, job.id)
    }

    fn complete(
        store: &InMemoryStore,
        job_id: JobId,
        state: ExecutionState,
        completed_secs: i64,
    ) -> Uuid {
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(
                occ_id,
                job_id,
                1,
                None,
                Datetime::from_unix_secs(completed_secs - 1),
            )
            .unwrap();
        store
            .complete_execution(
                exec.id,
                state,
                ExecutionResult::Success(vec![]),
                Datetime::from_unix_secs(completed_secs),
            )
            .unwrap();
        exec.id
    }

    #[test]
    fn tick_deletes_succeeded_execution_past_horizon() {
        let retention = RetentionPolicy {
            successful_executions: Duration::from_secs(3_600), // 1h
            failed_executions: Duration::from_secs(86_400 * 30),
            maximum_executions: None,
        };
        let (store, _clock, compactor, job_id) = setup(retention);
        // Completed 2h ago — past horizon.
        let old = complete(
            &store,
            job_id,
            ExecutionState::Succeeded,
            1_800_000_000 - 7_200,
        );
        let report = compactor.tick().unwrap();
        assert_eq!(report.executions_deleted, 1);
        assert_eq!(report.errors, vec![]);
        assert!(store.get_execution(old).unwrap().is_none());
    }

    #[test]
    fn tick_keeps_succeeded_execution_within_horizon() {
        let retention = RetentionPolicy {
            successful_executions: Duration::from_secs(3_600),
            failed_executions: Duration::from_secs(86_400 * 30),
            maximum_executions: None,
        };
        let (store, _clock, compactor, job_id) = setup(retention);
        // Completed 30 min ago — within horizon.
        let fresh = complete(
            &store,
            job_id,
            ExecutionState::Succeeded,
            1_800_000_000 - 1_800,
        );
        let report = compactor.tick().unwrap();
        assert_eq!(report.executions_deleted, 0);
        assert!(store.get_execution(fresh).unwrap().is_some());
    }

    #[test]
    fn tick_deletes_failed_execution_past_horizon() {
        let retention = RetentionPolicy {
            successful_executions: Duration::from_secs(86_400 * 30),
            failed_executions: Duration::from_secs(3_600), // 1h
            maximum_executions: None,
        };
        let (store, _clock, compactor, job_id) = setup(retention);
        let old = complete(
            &store,
            job_id,
            ExecutionState::Failed,
            1_800_000_000 - 7_200,
        );
        // A concurrent Succeeded execution with a huge horizon must
        // NOT be swept alongside it — verifies the per-state horizon
        // discrimination.
        let ok_recent = complete(
            &store,
            job_id,
            ExecutionState::Succeeded,
            1_800_000_000 - 60,
        );
        let report = compactor.tick().unwrap();
        assert_eq!(report.executions_deleted, 1);
        assert!(store.get_execution(old).unwrap().is_none());
        assert!(store.get_execution(ok_recent).unwrap().is_some());
    }

    #[test]
    fn tick_enforces_maximum_executions_cap() {
        let retention = RetentionPolicy {
            // Both horizons huge — the cap is what drives deletion.
            successful_executions: Duration::from_secs(86_400 * 365),
            failed_executions: Duration::from_secs(86_400 * 365),
            maximum_executions: Some(2),
        };
        let (store, _clock, compactor, job_id) = setup(retention);
        // 5 succeeded executions, all within the horizon. Cap is 2 —
        // 3 oldest should get swept.
        let mut ids = Vec::new();
        for i in 0..5 {
            ids.push(complete(
                &store,
                job_id,
                ExecutionState::Succeeded,
                1_800_000_000 - i64::from(500 - i * 10),
            ));
        }
        // ids[0] is oldest (completed_at = 1_800_000_000 - 500),
        // ids[4] is newest (completed_at = 1_800_000_000 - 460).
        let report = compactor.tick().unwrap();
        assert_eq!(report.executions_deleted, 3, "report: {report:?}");
        // Oldest three gone; newest two survive.
        assert!(store.get_execution(ids[0]).unwrap().is_none());
        assert!(store.get_execution(ids[1]).unwrap().is_none());
        assert!(store.get_execution(ids[2]).unwrap().is_none());
        assert!(store.get_execution(ids[3]).unwrap().is_some());
        assert!(store.get_execution(ids[4]).unwrap().is_some());
    }

    #[test]
    fn tick_leaves_active_executions_alone() {
        let retention = RetentionPolicy {
            successful_executions: Duration::from_secs(1),
            failed_executions: Duration::from_secs(1),
            maximum_executions: Some(0), // Would delete everything if it could
        };
        let (store, _clock, compactor, job_id) = setup(retention);
        // Two Pending (never terminal) executions — the cap pass
        // must not touch them, and the horizon pass short-circuits
        // on the missing completed_at.
        let occ_id = Uuid::now_v7();
        let pending = store
            .create_execution(occ_id, job_id, 1, None, Datetime::from_unix_secs(1_500))
            .unwrap();
        let running = store
            .create_execution(occ_id, job_id, 2, None, Datetime::from_unix_secs(1_500))
            .unwrap();
        store
            .mark_execution_running(running.id, Datetime::from_unix_secs(1_600))
            .unwrap();
        let report = compactor.tick().unwrap();
        assert_eq!(report.executions_deleted, 0, "report: {report:?}");
        assert_eq!(report.errors, vec![]);
        assert!(store.get_execution(pending.id).unwrap().is_some());
        assert!(store.get_execution(running.id).unwrap().is_some());
    }

    // ---------------- driver plumbing ----------------

    #[test]
    fn retention_config_default_matches_chronos_spec_default() {
        // Spec §42: retention every 1 hour.
        let cfg = RetentionConfig::default();
        assert_eq!(cfg.period, StdDuration::from_hours(1));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn retention_driver_ticks_on_configured_period() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
        let compactor = Arc::new(RetentionCompactor::new(store, clock));
        let driver = spawn_retention(
            compactor,
            RetentionConfig {
                period: StdDuration::from_millis(100),
            },
        );
        tokio::time::sleep(StdDuration::from_millis(350)).await;
        let m = driver.metrics();
        assert!(m.ticks >= 2, "ticks={} (expected >= 2)", m.ticks);
        assert_eq!(m.errors, 0);
        driver.shutdown().await.expect("shutdown");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn retention_tick_now_fires_immediately() {
        let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
        let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
        let compactor = Arc::new(RetentionCompactor::new(store, clock));
        // Long period — any tick that lands is from tick_now.
        let driver = spawn_retention(
            compactor,
            RetentionConfig {
                period: StdDuration::from_hours(1),
            },
        );
        assert_eq!(driver.metrics().ticks, 0);
        driver.tick_now().expect("tick_now send");
        tokio::time::sleep(StdDuration::from_millis(1)).await;
        assert_eq!(driver.metrics().ticks, 1);
        driver.shutdown().await.expect("shutdown");
    }
}
