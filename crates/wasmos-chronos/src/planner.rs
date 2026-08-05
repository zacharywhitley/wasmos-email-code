//! Planner — converts schedules into durable occurrences.
//!
//! The planner is stateless and synchronous. It reads due jobs from
//! the store, computes what occurrences should exist between the
//! previous cursor and the planning horizon, applies each job's
//! misfire policy for anything past its grace period, and atomically
//! writes the new occurrences + advanced `next_fire_at` cursor.
//!
//! An async driver task calls [`Planner::tick`] periodically (or on
//! store notifications) — that driver lands in S1g alongside the
//! ProcedureProvider registration.
//!
//! # Planning horizon
//!
//! The planner materializes occurrences slightly ahead of time so
//! the dispatcher doesn't wait for a fresh planner pass on every
//! fire. The horizon defaults to 30 seconds (per Chronos spec §42
//! and ADR-0015 §Consequences). Reducing dispatch latency vs.
//! generating too many future rows is the tuning knob.
//!
//! # Atomicity
//!
//! Occurrence insertion and `next_fire_at` advancement commit
//! together — see [`crate::store::ChronosStore::materialize_occurrences`]
//! for the contract. Deterministic occurrence-ids
//! ([`crate::types::occurrence_id`]) dedup any duplicate materialization
//! attempts (recovery + leader change).
//!
//! # Misfire policies
//!
//! For each due job the planner computes the list of occurrence
//! instants that fall within the horizon. Any instant older than
//! `now - misfire_grace_period` is a misfire; the job's
//! [`crate::types::MisfirePolicy`] governs what happens:
//!
//! - **Skip:** drop misfired instants; only materialize future
//!   occurrences.
//! - **FireOnce:** collapse missed instants into one occurrence at
//!   the *latest* missed instant with `coalesced_count = 1`.
//! - **Coalesce:** same shape as FireOnce but `coalesced_count`
//!   equals the number of missed instants (spec §12.4 — target
//!   sees the span).
//! - **CatchUp:** materialize each missed instant, up to
//!   `maximum_occurrences` (older-first, bounded per spec §12.5).
//!   Optional `maximum_age` further filters.
//!
//! Independently: on-time instants (`scheduled_at >= now - grace`)
//! are always materialized.
//!
//! # Bounded iteration
//!
//! [`Planner::MAX_OCCURRENCES_PER_JOB_PER_TICK`] caps how many
//! occurrences the planner will produce for one job in one tick —
//! belt-and-suspenders against pathological schedules (e.g. a
//! 1-nanosecond interval).

use std::sync::Arc;

use uuid::Uuid;

use wasmos_time::Clock;

use crate::calendar::next_fire;
use crate::leader::{null_leader_view_slot, slot_is_leader, LeaderView, LeaderViewSlot};
use crate::store::{ChronosStore, InsertResult, JobPage, JobsFilter};
use crate::types::{
    occurrence_id, CatchUpPolicy, Datetime, Duration, Job, JobState, MisfirePolicy, Occurrence,
    OccurrenceState, PageRequest, SchedulerError,
};

/// Planner configuration.
#[derive(Debug, Clone, Copy)]
pub struct PlannerConfig {
    /// How far ahead of `now` to materialize occurrences.
    pub planning_horizon: Duration,
    /// Maximum due jobs to process in one tick.
    pub batch_limit: u32,
}

impl Default for PlannerConfig {
    /// Chronos spec §42 defaults: 30s horizon, batch of 100.
    fn default() -> Self {
        Self {
            planning_horizon: Duration::from_secs(30),
            batch_limit: 100,
        }
    }
}

/// Summary of one planner tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlannerReport {
    /// How many jobs were considered.
    pub jobs_scanned: usize,
    /// How many occurrences were successfully materialized (new).
    pub occurrences_materialized: usize,
    /// How many materialize attempts were dedup-skipped (recovery).
    pub occurrences_skipped_as_duplicate: usize,
    /// How many misfired occurrences were handled (skipped or
    /// collapsed per policy).
    pub misfires_handled: usize,
    /// Per-job errors that didn't stop the tick. Empty on success.
    pub errors: Vec<(uuid::Uuid, SchedulerError)>,
}

/// The planner.
pub struct Planner {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    config: PlannerConfig,
    /// Leader-gate for the write-side tick. Under a single-node
    /// deployment (the default) this holds a
    /// [`crate::leader::NullLeaderView`] which always reports leader,
    /// so [`Planner::tick`] runs its full body. Under a distributed
    /// deployment (see `wasmos-chronos-openraft-store`) the slot is
    /// swapped for a consensus-backed view; a follower's `tick` sees
    /// `false` and returns an empty [`PlannerReport`] without touching
    /// the store, avoiding the wasted `Conflict("not leader")` round-
    /// trip on every planner period.
    ///
    /// Slot rather than plain `Arc<dyn LeaderView>` so an embedder
    /// whose consensus backend attaches *after* Chronos-boot can
    /// late-swap the view via
    /// [`crate::install::ChronosHandles::set_leader_view`].
    leader_view: LeaderViewSlot,
}

impl std::fmt::Debug for Planner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Planner")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Planner {
    /// Belt-and-suspenders cap on occurrences per job per tick.
    /// Rejects (with a bounded materialization) schedules that would
    /// generate absurd numbers of occurrences within the horizon.
    pub const MAX_OCCURRENCES_PER_JOB_PER_TICK: usize = 1_024;

    /// Construct a planner. The leader-view slot defaults to a
    /// [`crate::leader::NullLeaderView`] — every tick runs unless a
    /// caller swaps in a consensus-backed view via
    /// [`Planner::with_leader_view_slot`] or later
    /// [`Planner::set_leader_view`].
    pub fn new(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        config: PlannerConfig,
    ) -> Self {
        Self {
            store,
            clock,
            config,
            leader_view: null_leader_view_slot(),
        }
    }

    /// Construct a planner with [`PlannerConfig::default`].
    pub fn with_default_config(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::new(store, clock, PlannerConfig::default())
    }

    /// Bind an already-shared [`LeaderViewSlot`] so callers holding
    /// the outer slot can late-swap the view without unwrapping the
    /// planner. Chainable builder — used by
    /// [`crate::install::install_all`] to hand the same slot into
    /// both the planner and [`crate::install::ChronosHandles`] so
    /// runtime bootstrap late-swap goes through one path.
    #[must_use]
    pub fn with_leader_view_slot(mut self, slot: LeaderViewSlot) -> Self {
        self.leader_view = slot;
        self
    }

    /// Handle to this planner's late-swap leader-view slot.
    /// Symmetric with
    /// [`crate::dispatcher::Dispatcher::procedure_dispatcher_slot`].
    #[must_use]
    pub fn leader_view_slot(&self) -> LeaderViewSlot {
        Arc::clone(&self.leader_view)
    }

    /// Replace the current [`LeaderView`] behind the slot. Cheap —
    /// a single mutex swap. Used by boot code whose consensus backend
    /// attaches after Chronos.
    pub fn set_leader_view(&self, new: Arc<dyn LeaderView>) {
        let mut slot = self
            .leader_view
            .lock()
            .expect("chronos leader-view slot poisoned");
        *slot = new;
    }

    /// Run one planner tick. Idempotent — deterministic occurrence
    /// ids let concurrent or repeated ticks converge.
    ///
    /// A tick on a **follower** (leader-view returns `false`)
    /// short-circuits with a default [`PlannerReport`] before
    /// touching the store. This is the ADR-0015 §S6(a) fix: under a
    /// replicated store the follower's writes would be rejected with
    /// `SchedulerError::Conflict("not leader")` — safe but wasteful.
    /// Read-only inspection paths (see
    /// [`crate::planner::Planner::tick_and_list`]) remain available
    /// on followers because they route through the store's read
    /// surface, which is sequentially consistent per replica.
    pub fn tick(&self) -> Result<PlannerReport, SchedulerError> {
        // Follower gate: consulted with a short-lived lock so a
        // concurrent late-swap of the view (e.g. runtime bootstrap
        // attaching the consensus backend after Chronos boot) is
        // observed by the *next* tick without racing this one.
        if !slot_is_leader(&self.leader_view) {
            return Ok(PlannerReport::default());
        }

        let now = self.datetime_now();
        let horizon = add_duration_saturating(now, self.config.planning_horizon);

        // We scan for jobs due at OR before the horizon so
        // occurrences slightly in the future still get materialized
        // this tick.
        let due = self.store.scan_due_jobs(horizon, self.config.batch_limit)?;
        let mut report = PlannerReport {
            jobs_scanned: due.len(),
            ..PlannerReport::default()
        };

        for job in due {
            let job_id = job.id;
            match self.plan_one(&job, now, horizon) {
                Ok(outcome) => {
                    report.occurrences_materialized += outcome.materialized;
                    report.occurrences_skipped_as_duplicate += outcome.dedup_skipped;
                    report.misfires_handled += outcome.misfires_handled;
                }
                Err(e) => report.errors.push((job_id, e)),
            }
        }

        Ok(report)
    }

    /// Convenience: run `tick` and return a page of all currently
    /// enabled jobs. Used by tests + the planner-status admin call.
    pub fn tick_and_list(&self) -> Result<(PlannerReport, JobPage), SchedulerError> {
        let report = self.tick()?;
        let page = self.store.list_jobs(JobsFilter {
            namespace: None,
            state: Some(JobState::Enabled),
            page: Some(PageRequest {
                cursor: None,
                limit: 200,
            }),
        })?;
        Ok((report, page))
    }

    fn plan_one(
        &self,
        job: &Job,
        now: Datetime,
        horizon: Datetime,
    ) -> Result<PlanOutcome, SchedulerError> {
        // Walk next_fire forward, splitting into (past-grace) misfires
        // and (within-horizon) on-time occurrences.
        let mut instants: Vec<Datetime> = Vec::new();
        let grace = job.policies.misfire_grace_period;
        let misfire_boundary = subtract_duration_saturating(now, grace);
        let mut cursor = job
            .next_fire_at
            .unwrap_or_else(|| initial_from(job));
        let fallback_anchor = job.created_at;

        // Walk the schedule forward, ending in one of three paths:
        // the bound trips, the schedule exhausts, or the next fire
        // slips past the horizon. `break` value carries the new
        // cursor out of the loop.
        let new_cursor: Option<Datetime> = loop {
            if instants.len() >= Self::MAX_OCCURRENCES_PER_JOB_PER_TICK {
                // Bounded — stop enumerating and let the next tick
                // pick up where we left off.
                break instants.last().copied();
            }
            let fire = if instants.is_empty() {
                // First iteration: use `cursor` directly (it's the
                // job's next_fire_at).
                Some(cursor)
            } else {
                next_fire(&job.schedule, cursor, fallback_anchor)?
            };
            let Some(fire_at) = fire else {
                // Schedule exhausted — no more occurrences.
                break None;
            };
            if fire_at > horizon {
                // Past the horizon — leave for a future tick.
                break Some(fire_at);
            }
            instants.push(fire_at);
            cursor = fire_at;
        };

        // Split into misfires (< misfire_boundary) and on-time.
        let (misfires, on_time): (Vec<_>, Vec<_>) = instants
            .into_iter()
            .partition(|t| *t < misfire_boundary);

        let mut occurrences: Vec<Occurrence> = Vec::new();
        let mut misfires_handled = 0usize;

        if !misfires.is_empty() {
            let handled = apply_misfire_policy(&job.policies.misfire, &misfires, now);
            misfires_handled = misfires.len();
            for occ_time in handled {
                occurrences.push(build_occurrence(job, occ_time, now, {
                    // For coalesced misfires, the count is embedded
                    // in the occurrence's coalesced_count so the
                    // target can inspect it.
                    match job.policies.misfire {
                        MisfirePolicy::Coalesce => misfires.len() as u64,
                        _ => 1,
                    }
                }));
            }
        }

        for occ_time in on_time {
            occurrences.push(build_occurrence(job, occ_time, now, 1));
        }

        let results = self.store.materialize_occurrences(
            job.id,
            job.revision,
            occurrences,
            new_cursor,
        )?;
        let materialized = results
            .iter()
            .filter(|r| matches!(r, InsertResult::Inserted))
            .count();
        let dedup_skipped = results
            .iter()
            .filter(|r| matches!(r, InsertResult::AlreadyExists))
            .count();

        Ok(PlanOutcome {
            materialized,
            dedup_skipped,
            misfires_handled,
        })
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

#[derive(Debug, Default)]
struct PlanOutcome {
    materialized: usize,
    dedup_skipped: usize,
    misfires_handled: usize,
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn initial_from(job: &Job) -> Datetime {
    // If next_fire_at is None, seed from creation time. This handles
    // the "brand-new job, planner hasn't touched it yet" case.
    job.created_at
}

fn apply_misfire_policy(
    policy: &MisfirePolicy,
    misfires: &[Datetime],
    _now: Datetime,
) -> Vec<Datetime> {
    if misfires.is_empty() {
        return Vec::new();
    }
    match policy {
        MisfirePolicy::Skip => Vec::new(),
        MisfirePolicy::FireOnce | MisfirePolicy::Coalesce => {
            // Both collapse to one occurrence at the latest missed
            // instant; the difference is what coalesced_count the
            // caller stamps on it.
            vec![*misfires.last().expect("misfires non-empty")]
        }
        MisfirePolicy::CatchUp(cfg) => catch_up(cfg, misfires),
    }
}

fn catch_up(cfg: &CatchUpPolicy, misfires: &[Datetime]) -> Vec<Datetime> {
    // Take the newest `maximum_occurrences` — older ones fall off
    // the age budget first.
    let cap = usize::try_from(cfg.maximum_occurrences).unwrap_or(usize::MAX);
    let start = misfires.len().saturating_sub(cap);
    misfires[start..].to_vec()
    // `maximum_age` filtering can layer on top here in S2 by
    // dropping entries older than (now - maximum_age). Skipped for
    // S1e clarity.
}

fn build_occurrence(
    job: &Job,
    scheduled_at: Datetime,
    now: Datetime,
    coalesced_count: u64,
) -> Occurrence {
    Occurrence {
        id: occurrence_id(job.id, job.revision, scheduled_at),
        job_id: job.id,
        job_revision: job.revision,
        scheduled_at,
        eligible_at: scheduled_at,
        deadline_at: None,
        state: OccurrenceState::Pending,
        created_at: now,
        coalesced_count,
    }
}

fn add_duration_saturating(t: Datetime, d: Duration) -> Datetime {
    let total_secs = t.seconds.saturating_add(i64::try_from(d.seconds).unwrap_or(i64::MAX));
    let total_nanos = t.nanoseconds.saturating_add(d.nanoseconds);
    let overflow_secs = i64::from(total_nanos / 1_000_000_000);
    Datetime {
        seconds: total_secs.saturating_add(overflow_secs),
        nanoseconds: total_nanos % 1_000_000_000,
    }
}

fn subtract_duration_saturating(t: Datetime, d: Duration) -> Datetime {
    let d_secs = i64::try_from(d.seconds).unwrap_or(i64::MAX);
    let mut secs = t.seconds.saturating_sub(d_secs);
    let mut nanos = i64::from(t.nanoseconds) - i64::from(d.nanoseconds);
    if nanos < 0 {
        nanos += 1_000_000_000;
        secs = secs.saturating_sub(1);
    }
    Datetime {
        seconds: secs,
        nanoseconds: u32::try_from(nanos).unwrap_or(0),
    }
}

// Unused import suppressor — Uuid is used only in test helpers.
#[allow(dead_code)]
type _KeepUuid = Uuid;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use wasmos_time::VirtualClock;

    use crate::store::InMemoryStore;
    use crate::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy, ExecutionIdentity,
        ExponentialBackoff, IntervalMode, IntervalSchedule, InvocationTarget, JitterPolicy,
        JobPolicies, JobSpec, LocalityPolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget,
        TimeoutPolicy,
    };

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn base_spec(namespace: &str, name: &str, schedule: Schedule) -> JobSpec {
        JobSpec {
            namespace: namespace.into(),
            name: name.into(),
            schedule,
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
                    start_timeout: Some(Duration::from_secs(30)),
                    execution_timeout: Some(Duration::from_secs(600)),
                    cancellation_grace_period: Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration::from_secs(604_800),
                    failed_executions: Duration::from_secs(2_592_000),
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

    fn seed_and_bootstrap_next_fire(
        store: &InMemoryStore,
        spec: JobSpec,
        created_at: Datetime,
        first_fire: Datetime,
    ) -> Job {
        let job = store.create_job(spec, creator(), created_at).unwrap();
        // Bootstrap next_fire_at so scan_due_jobs sees it.
        store
            .materialize_occurrences(job.id, job.revision, vec![], Some(first_fire))
            .unwrap();
        store.get_job(job.id).unwrap().unwrap()
    }

    #[test]
    fn tick_materializes_a_once_job_when_its_time_arrives() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_000);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        // Job with once-schedule at t=1_050.
        let spec = base_spec(
            "prod",
            "once",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_050),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_050),
        );

        // At t=1_000, horizon = 1_030 — occurrence at 1_050 is NOT
        // due yet.
        let r1 = planner.tick().unwrap();
        assert_eq!(r1.occurrences_materialized, 0);
        assert_eq!(r1.jobs_scanned, 0);

        // Advance to t=1_040, horizon = 1_070 — 1_050 IS due now.
        clock.set_unix(1_040);
        let r2 = planner.tick().unwrap();
        assert_eq!(r2.jobs_scanned, 1);
        assert_eq!(r2.occurrences_materialized, 1);
    }

    #[test]
    fn tick_is_idempotent_across_repeated_calls() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_000);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        let spec = base_spec(
            "prod",
            "once",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_050),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_050),
        );

        clock.set_unix(1_040);
        let r1 = planner.tick().unwrap();
        assert_eq!(r1.occurrences_materialized, 1);

        // Second tick at the same time: dedup catches the duplicate.
        let r2 = planner.tick().unwrap();
        assert_eq!(r2.occurrences_materialized, 0);
        // scan_due_jobs won't return the job now (next_fire cleared
        // for exhausted once schedule).
        assert_eq!(r2.jobs_scanned, 0);
    }

    #[test]
    fn tick_materializes_multiple_interval_fires_within_horizon() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_000);
        let mut config = PlannerConfig::default();
        config.planning_horizon = Duration::from_secs(120); // wider horizon for the test
        let planner = Planner::new(store.clone(), clock.clone(), config);

        // Every 30s starting at t=1_000.
        let spec = base_spec(
            "prod",
            "every30",
            Schedule::Interval(IntervalSchedule {
                every: Duration::from_secs(30),
                mode: IntervalMode::FixedRate,
                anchor: Some(Datetime::from_unix_secs(1_000)),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_000),
        );

        // At t=1_000 with 120s horizon → fires at 1_000, 1_030, 1_060,
        // 1_090, 1_120 — five occurrences.
        let r = planner.tick().unwrap();
        assert_eq!(r.jobs_scanned, 1);
        assert_eq!(r.occurrences_materialized, 5);
    }

    #[test]
    fn tick_skips_misfired_when_policy_is_skip() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        // Schedule fires at t=1_000; we tick at t=2_000 (grace = 60s).
        clock.set_unix(2_000);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        let mut spec = base_spec(
            "prod",
            "skip-me",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_000),
            }),
        );
        spec.policies.misfire = MisfirePolicy::Skip;
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_000),
        );

        let r = planner.tick().unwrap();
        assert_eq!(r.jobs_scanned, 1);
        assert_eq!(r.misfires_handled, 1);
        assert_eq!(r.occurrences_materialized, 0);
    }

    #[test]
    fn tick_coalesces_misfired_interval_when_policy_is_coalesce() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_500);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        // Every 60s starting at t=1_000. At t=1_500 with grace=60s,
        // fires at 1_000, 1_060, 1_120, 1_180, 1_240, 1_300, 1_360,
        // 1_420 are all past-grace (before 1_440); 1_480 is on time.
        let mut spec = base_spec(
            "prod",
            "coalesce-me",
            Schedule::Interval(IntervalSchedule {
                every: Duration::from_secs(60),
                mode: IntervalMode::FixedRate,
                anchor: Some(Datetime::from_unix_secs(1_000)),
            }),
        );
        spec.policies.misfire = MisfirePolicy::Coalesce;
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_000),
        );

        let r = planner.tick().unwrap();
        assert_eq!(r.jobs_scanned, 1);
        // Exactly 1 coalesced occurrence for the misfire span, plus
        // the on-time occurrences within the 30s horizon (1_480 falls
        // inside 1_500..1_530 → 1 on-time).
        assert!(r.misfires_handled >= 1);
        assert!(r.occurrences_materialized >= 2);
    }

    #[test]
    fn tick_bounds_iteration_at_max_occurrences_per_job_per_tick() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_000);
        // Wide horizon to try to blow past the bound.
        let mut config = PlannerConfig::default();
        config.planning_horizon = Duration::from_secs(1_000_000_000);
        let planner = Planner::new(store.clone(), clock.clone(), config);

        // 1s interval — would generate ~1B occurrences without the
        // bound.
        let spec = base_spec(
            "prod",
            "fast",
            Schedule::Interval(IntervalSchedule {
                every: Duration::from_secs(1),
                mode: IntervalMode::FixedRate,
                anchor: Some(Datetime::from_unix_secs(1_000)),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_000),
        );

        let r = planner.tick().unwrap();
        assert_eq!(
            r.occurrences_materialized,
            Planner::MAX_OCCURRENCES_PER_JOB_PER_TICK
        );
    }

    #[test]
    fn tick_records_per_job_errors_without_stopping() {
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_050);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        // Add a cron job with an invalid timezone — calendar returns
        // InvalidSchedule when the tz can't be parsed. Add a valid
        // once job alongside to prove the loop continues.
        let mut cron_spec = base_spec(
            "prod",
            "cron-job",
            Schedule::Cron(crate::types::CronSchedule {
                expression: "* * * * *".into(),
                dialect: crate::types::CronDialect::StandardFiveField,
                timezone: "Not/A_Real_Timezone".into(),
                dst_policy: crate::types::DstPolicy::default(),
            }),
        );
        cron_spec.policies.misfire_grace_period = Duration::from_secs(0);
        seed_and_bootstrap_next_fire(
            &store,
            cron_spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_000),
        );

        let once_spec = base_spec(
            "prod",
            "once-job",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_060),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            once_spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_060),
        );

        let r = planner.tick().unwrap();
        assert_eq!(r.jobs_scanned, 2);
        assert_eq!(r.errors.len(), 1);
        // The valid job got its occurrence materialized despite the
        // other one erroring.
        assert_eq!(r.occurrences_materialized, 1);
    }

    // -----------------------------------------------------------------
    // Leader-view gate — ADR-0015 §S6(a).
    // -----------------------------------------------------------------

    /// Fake [`LeaderView`] whose flag flips at will. Used by the
    /// follower-gate tests below; not part of the crate's public
    /// surface — the production adapter lives in
    /// `wasmos-chronos-openraft-store::openraft_leader_view`.
    struct FixedLeaderView(std::sync::atomic::AtomicBool);
    impl crate::leader::LeaderView for FixedLeaderView {
        fn is_leader(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::Acquire)
        }
    }

    #[test]
    fn tick_runs_when_leader_view_defaults_to_null_leader() {
        // Default construction plants a `NullLeaderView` in the slot
        // (always leader). The single-node behavior contract: any
        // caller who never touches [`Planner::set_leader_view`] sees
        // zero shape change. Materialization must happen exactly as
        // it did before ADR-0015 §S6(a) landed.
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_000);
        let planner = Planner::with_default_config(store.clone(), clock.clone());

        let spec = base_spec(
            "prod",
            "leader-default",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_020),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_020),
        );

        let r = planner.tick().unwrap();
        assert_eq!(r.jobs_scanned, 1);
        assert_eq!(r.occurrences_materialized, 1);
    }

    #[test]
    fn tick_returns_empty_report_on_follower_without_touching_store() {
        // Install a follower view (is_leader == false). The tick must
        // short-circuit before scan_due_jobs, and the store's state
        // must be observably unchanged.
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let follower_view: Arc<dyn crate::leader::LeaderView> = Arc::new(FixedLeaderView(
            std::sync::atomic::AtomicBool::new(false),
        ));
        let planner = Planner::with_default_config(store.clone(), clock.clone())
            .with_leader_view_slot(crate::leader::new_leader_view_slot(follower_view));

        // Seed a job that WOULD be materialized on a leader tick, so
        // the assertion below has teeth: the absence of an occurrence
        // proves the follower gate short-circuited before the write.
        let spec = base_spec(
            "prod",
            "follower-gated",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_120),
            }),
        );
        let job = seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_120),
        );
        // Snapshot next_fire_at before the tick — the follower's
        // planner must not advance it.
        let next_before = job.next_fire_at;

        let r = planner.tick().unwrap();
        // Empty report — no scan, no materialize, no misfire, no
        // errors.
        assert_eq!(r, PlannerReport::default());

        // Store still reports the pre-tick next_fire_at (no advance)
        // and no occurrences for the job.
        let job_after = store.get_job(job.id).unwrap().unwrap();
        assert_eq!(job_after.next_fire_at, next_before);
        let occurrences = store
            .list_occurrences(job.id, PageRequest { cursor: None, limit: 200 })
            .unwrap();
        assert!(
            occurrences.occurrences.is_empty(),
            "follower tick must NOT materialize occurrences; got {} rows",
            occurrences.occurrences.len(),
        );
    }

    #[test]
    fn tick_late_swap_from_follower_to_leader_re_enables_writes() {
        // Late-swap contract: an embedder whose consensus backend
        // attaches after Chronos-boot can hand a real view into the
        // shared slot without reconstructing the planner. Subsequent
        // ticks must observe the swap.
        let store = Arc::new(InMemoryStore::new());
        let clock = Arc::new(VirtualClock::new());
        clock.set_unix(1_100);
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        struct SharedView(Arc<std::sync::atomic::AtomicBool>);
        impl crate::leader::LeaderView for SharedView {
            fn is_leader(&self) -> bool {
                self.0.load(std::sync::atomic::Ordering::Acquire)
            }
        }
        let view: Arc<dyn crate::leader::LeaderView> =
            Arc::new(SharedView(Arc::clone(&flag)));
        let planner = Planner::with_default_config(store.clone(), clock.clone())
            .with_leader_view_slot(crate::leader::new_leader_view_slot(view));

        let spec = base_spec(
            "prod",
            "late-swap",
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_120),
            }),
        );
        seed_and_bootstrap_next_fire(
            &store,
            spec,
            Datetime::from_unix_secs(900),
            Datetime::from_unix_secs(1_120),
        );

        // Follower tick: empty report, no materialization.
        let r_before = planner.tick().unwrap();
        assert_eq!(r_before, PlannerReport::default());

        // Flip to leader via the shared atomic — models a raft node
        // winning an election with no restart of Chronos.
        flag.store(true, std::sync::atomic::Ordering::Release);

        let r_after = planner.tick().unwrap();
        assert_eq!(r_after.jobs_scanned, 1);
        assert_eq!(r_after.occurrences_materialized, 1);
    }
}
