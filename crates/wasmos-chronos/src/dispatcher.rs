//! Dispatcher — invokes targets for eligible occurrences and
//! retry-ready executions.
//!
//! S1 keeps the dispatcher **synchronous**. `ProcedureDispatcher`
//! from `wasmos-sql-types` is itself sync (its own sync↔async
//! bridge lives inside the SqlService impl, mirroring
//! wasmos-scheduler §Sync-invoke → async-tokio). The async driver
//! that periodically calls [`Dispatcher::tick`] lands in S1g
//! alongside the `ProcedureProvider` wiring.
//!
//! # Per-tick flow
//!
//! 1. Scan eligible occurrences (`state = Pending`, `eligible_at <=
//!    now`). For each: fetch the owning job, create the first
//!    [`Execution`], transition the occurrence to `Running`, invoke
//!    the target, record the terminal state.
//! 2. Scan ready executions (`state = Pending`, `next_attempt_at
//!    <= now`) — these are retries created in a prior tick. Same
//!    invoke path; the occurrence is already in `RetryWait` and
//!    transitions back through `Running` here.
//!
//! # Retry classification
//!
//! Structured errors returned by targets carry `retryable: bool`.
//! Chronos honors that flag, then consults
//! [`crate::types::RetryPolicy::maximum_attempts`] via
//! [`crate::core::retry_delay`]. Retryable failures within budget
//! create a fresh [`Execution`] with `next_attempt_at = now +
//! delay`; retryable-but-exhausted or non-retryable failures
//! terminate the occurrence.
//!
//! # Argument encoding (S1)
//!
//! Service-target invocation is stub-simple: Chronos passes an
//! **empty** argument list to `ProcedureDispatcher::dispatch`
//! regardless of the target's `argument_encoding`. S2 wires proper
//! argument decoding (JSON → `Vec<Value>` conversion, WIT value
//! marshalling, etc.). S1 tests exercise no-arg service targets,
//! which are sufficient for the S1 exit criterion.
//!
//! # Capability enforcement
//!
//! S2b wires the dispatch-time check via a [`CapabilityChecker`]
//! trait. Dispatcher accepts an optional
//! `Arc<dyn CapabilityChecker>` on construction; when set, the
//! dispatcher calls `check_dispatch(&principal, &capability)` before
//! invoking each target. Deny transitions the Occurrence to
//! `Blocked` (spec §18); Permit proceeds.
//!
//! The trait is deliberately local to Chronos rather than depending
//! on `wasmos-capability-authority` directly — keeps this crate's
//! dep tree light. A production adapter that wraps
//! `wasmos_capability_authority::CapabilityAuthority` lives outside
//! this crate (e.g. in `wasmos-chronos-e2e` or wherever the boot
//! wiring assembles the dispatcher).
//!
//! Per-attempt re-checking (spec §Capability enforcement D7) is
//! implicit: each retry creates a new Execution and flows through
//! `run_execution` again, which re-invokes the checker. A running
//! execution cannot detect a mid-flight revocation without push
//! notifications from the authority (a filed follow-up).
//!
//! # Jitter
//!
//! Retry backoff jitter uses a per-dispatcher SplitMix64 PRNG
//! seeded once at construction. Deterministic per-dispatcher-instance
//! (good for tests), non-deterministic across instances (adequate
//! avoidance of retry-storm thundering herd — real system-random is
//! a follow-up when the workspace picks a `rand` dep).

use std::sync::{Arc, Mutex};

use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};

use wasmos_time::Clock;

use crate::core::{retry_delay, RetryDecision};
use crate::store::ChronosStore;
use crate::types::{
    ConcurrencyPolicy, Datetime, ExecutionError, ExecutionId, ExecutionResult, ExecutionState,
    InvocationTarget, Job, JobId, KeyValue, Occurrence, OccurrenceId, OccurrenceState, PageRequest,
    PrincipalRef, QueueOverflowPolicy, QueuePolicy, SchedulerError,
};

/// Capability-authority gate consulted before each dispatch.
///
/// Chronos supplies the delegated principal from `execution-identity`
/// and a capability derived from the job's target (typically
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`). The
/// implementor returns `Ok(())` on permit or `Err(reason)` on deny.
///
/// The trait is intentionally minimal — Chronos owns everything
/// above `check_dispatch` (deriving the capability string, mapping
/// PrincipalRef, transitioning state on deny). Production wraps
/// `wasmos_capability_authority::CapabilityAuthority` in an adapter
/// that lives outside this crate to keep the dep tree light.
pub trait CapabilityChecker: Send + Sync {
    /// Check whether `principal` may dispatch `capability`. On deny
    /// the returned reason is stapled onto the Occurrence's
    /// `blocked_reason` and logged.
    fn check_dispatch(
        &self,
        principal: &PrincipalRef,
        capability: &str,
    ) -> Result<(), String>;
}

/// Dispatcher configuration.
#[derive(Debug, Clone, Copy)]
pub struct DispatcherConfig {
    /// Max eligible occurrences to process per tick.
    pub occurrence_batch: u32,
    /// Max ready executions (retries) to process per tick.
    pub execution_batch: u32,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            occurrence_batch: 100,
            execution_batch: 100,
        }
    }
}

/// Summary of one dispatcher tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DispatcherReport {
    /// Occurrences transitioned from Pending → dispatch.
    pub occurrences_dispatched: usize,
    /// New executions started (first attempts + retries).
    pub executions_started: usize,
    /// Executions completed successfully.
    pub executions_succeeded: usize,
    /// Executions completed with a non-retryable or budget-exhausted
    /// failure.
    pub executions_failed: usize,
    /// New retry executions created because a prior attempt failed
    /// retryably within budget.
    pub retries_scheduled: usize,
    /// Per-item errors captured without stopping the tick.
    pub errors: Vec<(uuid::Uuid, SchedulerError)>,
}

/// The dispatcher.
pub struct Dispatcher {
    store: Arc<dyn ChronosStore>,
    clock: Arc<dyn Clock>,
    procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
    config: DispatcherConfig,
    jitter: Mutex<SplitMix64>,
    checker: Option<Arc<dyn CapabilityChecker>>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// Construct a dispatcher.
    pub fn new(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
        config: DispatcherConfig,
    ) -> Self {
        // Seed from monotonic clock — deterministic-per-instance but
        // varied across instances / restarts.
        let seed = clock.monotonic_ns() ^ 0xDEADBEEFCAFEBABE_u64;
        Self {
            store,
            clock,
            procedure_dispatcher,
            config,
            jitter: Mutex::new(SplitMix64::new(seed)),
            checker: None,
        }
    }

    /// Construct with [`DispatcherConfig::default`].
    pub fn with_default_config(
        store: Arc<dyn ChronosStore>,
        clock: Arc<dyn Clock>,
        procedure_dispatcher: Arc<dyn ProcedureDispatcher>,
    ) -> Self {
        Self::new(store, clock, procedure_dispatcher, DispatcherConfig::default())
    }

    /// Enable dispatch-time capability enforcement. Without this
    /// call the dispatcher runs without a checker — every dispatch
    /// succeeds the (missing) gate.
    #[must_use]
    pub fn with_checker(mut self, checker: Arc<dyn CapabilityChecker>) -> Self {
        self.checker = Some(checker);
        self
    }

    /// Run one dispatcher tick.
    pub fn tick(&self) -> Result<DispatcherReport, SchedulerError> {
        let now = self.now_datetime();
        let mut report = DispatcherReport::default();

        // Phase 1: eligible occurrences — first-attempt path.
        let eligible = self
            .store
            .scan_eligible_occurrences(now, self.config.occurrence_batch)?;
        for occ in eligible {
            match self.dispatch_new_occurrence(&occ, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((occ.id, e)),
            }
        }

        // Phase 2: retry-ready executions.
        let ready = self
            .store
            .scan_ready_executions(now, self.config.execution_batch)?;
        for exec in ready {
            match self.dispatch_ready_execution(&exec, now, &mut report) {
                Ok(()) => {}
                Err(e) => report.errors.push((exec.id, e)),
            }
        }

        Ok(report)
    }

    fn dispatch_new_occurrence(
        &self,
        occ: &Occurrence,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        let Some(job) = self.store.get_job(occ.job_id)? else {
            // Job deleted between planner and dispatcher — skip the
            // occurrence rather than pretending to run.
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
            return Ok(());
        };
        // Concurrency policy gate — spec §13.
        //
        // - `AllowOverlap` proceeds unconditionally.
        // - `ForbidOverlap` skips when the job has an active execution.
        // - `Replace` cancels the current active execution(s) and then
        //   dispatches the new occurrence.
        // - `Queue` compares active-execution count against
        //   `maximum_depth`, dispatching if there's room and applying
        //   the overflow policy (RejectNewest / DropOldest / Coalesce)
        //   if not.
        match &job.policies.concurrency {
            ConcurrencyPolicy::AllowOverlap => {}
            ConcurrencyPolicy::ForbidOverlap => {
                if self.store.has_active_execution_for_job(job.id)? {
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                    return Ok(());
                }
            }
            ConcurrencyPolicy::Replace => {
                self.apply_replace_policy(&job, now)?;
            }
            ConcurrencyPolicy::Queue(qp) => {
                let dispatched =
                    self.apply_queue_policy(&job, occ, qp, now)?;
                if !dispatched {
                    // Overflow policy handled the occurrence (marked
                    // Skipped or otherwise); nothing more to do here.
                    return Ok(());
                }
            }
        }
        // Create the first execution.
        let exec = self
            .store
            .create_execution(occ.id, job.id, 1, None, now)?;
        report.executions_started += 1;
        report.occurrences_dispatched += 1;
        self.store.set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(&exec, occ, &job, now, report)
    }

    /// Implement the `Replace` concurrency policy: cancel every
    /// currently active execution for this job (Pending / Claimed /
    /// Running) and set the corresponding occurrence to `Cancelled`,
    /// so the caller can then dispatch the incoming occurrence
    /// normally.
    ///
    /// Cancellation is **best-effort**, matching the rest of
    /// Chronos's cancellation semantics: a synchronously-invoked
    /// Running execution finishes its current in-flight invocation
    /// regardless — only future retries are prevented (the terminal
    /// transition to `Cancelled` here inhibits `dispatch_ready_execution`
    /// from picking that execution up on a later tick, and the
    /// synchronous invocation itself has already committed any target
    /// side-effects it was going to). Real cooperative cancellation
    /// waits for push-based revocation notifications from the
    /// capability authority — a filed follow-up.
    fn apply_replace_policy(
        &self,
        job: &Job,
        now: Datetime,
    ) -> Result<(), SchedulerError> {
        let active = self.store.list_active_executions_for_job(job.id)?;
        for exec in active {
            // Best-effort: an execution that raced to terminal state
            // between the list scan and the complete call returns a
            // NotFound or InvalidPolicy; swallow those and continue —
            // the newer state is already what Replace wants.
            let cancel_result = self.store.complete_execution(
                exec.id,
                ExecutionState::Cancelled,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.concurrency".into(),
                    code: "replaced".into(),
                    message: "execution cancelled by Replace concurrency policy".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                now,
            );
            match cancel_result {
                Ok(_) => {
                    // Also transition the underlying occurrence to
                    // Cancelled so status views reflect the replacement.
                    // Ignore NotFound in case retention has already
                    // pruned it.
                    if let Err(SchedulerError::NotFound(_)) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        // fall through
                    } else if let Err(e) = self
                        .store
                        .set_occurrence_state(exec.occurrence_id, OccurrenceState::Cancelled)
                    {
                        return Err(e);
                    }
                }
                Err(SchedulerError::NotFound(_))
                | Err(SchedulerError::InvalidPolicy(_)) => {
                    // Raced to terminal — nothing to do.
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Implement the `Queue` concurrency policy: check the active
    /// execution count against `maximum_depth`. Returns `Ok(true)` if
    /// the caller should proceed with dispatch, `Ok(false)` if the
    /// overflow branch handled the occurrence (skipping / coalescing).
    ///
    /// Overflow handling:
    /// - `RejectNewest` — mark the new occurrence `Skipped`.
    /// - `DropOldest` — cancel the earliest still-pending occurrence
    ///   (walking `list_occurrences` — sorted DESC — from the tail
    ///   back to the oldest Pending row), then dispatch the new one.
    /// - `Coalesce` — mark the new occurrence `Skipped`. True merging
    ///   into the queued occurrence would bump the queued
    ///   occurrence's `coalesced_count`; that deeper semantics is a
    ///   follow-up. For now the coalesced count on the tail is left
    ///   as-is and the skip is logged via the returned Skipped state.
    fn apply_queue_policy(
        &self,
        job: &Job,
        occ: &Occurrence,
        qp: &QueuePolicy,
        _now: Datetime,
    ) -> Result<bool, SchedulerError> {
        let active = self.store.count_active_executions_for_job(job.id)?;
        let max = usize::try_from(qp.maximum_depth).unwrap_or(usize::MAX);
        if active < max {
            return Ok(true);
        }
        match qp.overflow {
            QueueOverflowPolicy::RejectNewest => {
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                Ok(false)
            }
            QueueOverflowPolicy::DropOldest => {
                // list_occurrences returns rows sorted by scheduled_at
                // DESC — walk back through the page to find the
                // earliest Pending occurrence (other than the incoming
                // one). We fetch a generous page — Queue depths are
                // small in practice, and any occurrence beyond the
                // active window is stale enough to skip cleanly.
                let page = self.store.list_occurrences(
                    job.id,
                    PageRequest {
                        cursor: None,
                        limit: 256,
                    },
                )?;
                let oldest_pending = page
                    .occurrences
                    .iter()
                    .rev()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = oldest_pending {
                    self.store
                        .set_occurrence_state(target.id, OccurrenceState::Cancelled)?;
                }
                // Regardless of whether we found something to drop,
                // proceed with the new dispatch — DropOldest's intent
                // is "make room for the newest".
                Ok(true)
            }
            QueueOverflowPolicy::Coalesce => {
                // Best-effort Coalesce: skip the new occurrence and
                // rely on the queued occurrence to fire on schedule.
                // Real coalescing would bump the queued occurrence's
                // coalesced_count; that requires a store-side
                // increment API and is deferred with the rest of
                // spec §13 Queue semantics.
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                Ok(false)
            }
        }
    }

    fn dispatch_ready_execution(
        &self,
        exec: &crate::types::Execution,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Re-fetch the execution — it may have been cancelled between
        // scan and dispatch. cancel-execution transitions state
        // synchronously, so seeing anything but Pending here means
        // the pickup is stale and we skip.
        let current = self.store.get_execution(exec.id)?;
        if !matches!(current, Some(ref e) if e.state == ExecutionState::Pending) {
            return Ok(());
        }
        let Some(job) = self.store.get_job(exec.job_id)? else {
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "job-missing".into(),
                        message: "job deleted while execution was pending".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        let Some(occ) = self.store.get_occurrence(exec.occurrence_id)? else {
            // Should not happen — occurrences are retained until
            // retention compaction. Log and give up.
            self.store
                .complete_execution(
                    exec.id,
                    ExecutionState::Cancelled,
                    ExecutionResult::Failure(ExecutionError {
                        domain: "chronos.dispatch".into(),
                        code: "occurrence-missing".into(),
                        message: "occurrence missing for pending execution".into(),
                        retryable: false,
                        retry_after: None,
                        details: vec![],
                    }),
                    now,
                )?;
            return Ok(());
        };
        report.executions_started += 1;
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        self.run_execution(exec, &occ, &job, now, report)
    }

    fn run_execution(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        job: &Job,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Capability gate — dispatch-time check per ADR-0015
        // §Capability enforcement step 5. Deny transitions the
        // occurrence to Blocked and terminates the execution.
        if let Err(reason) = self.check_capability(job) {
            self.store.complete_execution(
                exec.id,
                ExecutionState::Failed,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.capability".into(),
                    code: "denied".into(),
                    message: reason,
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                now,
            )?;
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Blocked)?;
            report.executions_failed += 1;
            return Ok(());
        }
        // Transition to Running + stamp started_at.
        let exec = self.store.mark_execution_running(exec.id, now)?;
        // Invoke the target.
        let dispatch_result = self.invoke_target(&job.target, &exec, occ);
        let attempt = exec.attempt_count;
        match dispatch_result {
            Ok(_procedure_result) => {
                self.store.complete_execution(
                    exec.id,
                    ExecutionState::Succeeded,
                    ExecutionResult::Success(vec![]),
                    now,
                )?;
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Succeeded)?;
                report.executions_succeeded += 1;
                Ok(())
            }
            Err(err) => self.handle_failure(&exec, occ, job, attempt, err, now, report),
        }
    }

    fn handle_failure(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        job: &Job,
        attempt: u32,
        err: ExecutionError,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Record the failure on this execution.
        self.store.complete_execution(
            exec.id,
            ExecutionState::Failed,
            ExecutionResult::Failure(err.clone()),
            now,
        )?;
        if !err.retryable {
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
            report.executions_failed += 1;
            return Ok(());
        }
        // At-most-once delivery does not retry — the failure may
        // have committed the target's side effect ambiguously, and
        // AtMostOnce callers preferred losing execution to
        // duplicating side effects (spec §16.1).
        if matches!(
            job.policies.delivery,
            crate::types::DeliveryPolicy::AtMostOnce
        ) {
            self.store
                .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
            report.executions_failed += 1;
            return Ok(());
        }
        let roll = self.next_jitter_roll();
        match retry_delay(&job.policies.retry, attempt, roll) {
            RetryDecision::GiveUp => {
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::Failed)?;
                report.executions_failed += 1;
                Ok(())
            }
            RetryDecision::RetryAfter(delay) => {
                let next_at = add_duration(now, delay);
                self.store
                    .create_execution(occ.id, job.id, attempt + 1, Some(next_at), now)?;
                self.store
                    .set_occurrence_state(occ.id, OccurrenceState::RetryWait)?;
                report.retries_scheduled += 1;
                Ok(())
            }
        }
    }

    fn invoke_target(
        &self,
        target: &InvocationTarget,
        exec: &crate::types::Execution,
        occ: &Occurrence,
    ) -> Result<ProcedureResult, ExecutionError> {
        let service = match target {
            InvocationTarget::Service(s) => s,
            InvocationTarget::Component(_) => {
                return Err(ExecutionError {
                    domain: "chronos.dispatch".into(),
                    code: "unsupported-target".into(),
                    message: "component targets are not supported in S1".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                });
            }
            InvocationTarget::Actor(_) => {
                return Err(ExecutionError {
                    domain: "chronos.dispatch".into(),
                    code: "unsupported-target".into(),
                    message: "actor targets are not supported in S1".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                });
            }
        };
        // S1: pass empty arguments. Argument decoding lands in S2.
        // The dispatched procedure sees no args regardless of the
        // target's argument_encoding.
        let context = build_context(exec.id, occ.id);
        self.procedure_dispatcher
            .dispatch(&service.service, &service.operation, &[], &context)
            .map_err(procedure_err_to_execution_err)
    }

    fn check_capability(&self, job: &Job) -> Result<(), String> {
        let Some(checker) = &self.checker else {
            return Ok(());
        };
        let cap = derive_dispatch_capability(&job.target);
        checker.check_dispatch(&job.identity.principal, &cap)
    }

    fn now_datetime(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }

    fn next_jitter_roll(&self) -> f64 {
        let mut prng = self.jitter.lock().expect("jitter mutex poisoned");
        prng.next_f64()
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// Derive the ADR-0012-grammar capability string for dispatching
/// this target. `service` targets produce
/// `wasmos:chronos/dispatch@target=<schema>/<procedure>`. Other
/// target kinds return a shape parallel enough for the check trait
/// to reject them cleanly.
fn derive_dispatch_capability(target: &InvocationTarget) -> String {
    match target {
        InvocationTarget::Service(s) => {
            format!("wasmos:chronos/dispatch@target={}/{}", s.service, s.operation)
        }
        InvocationTarget::Component(c) => format!(
            "wasmos:chronos/dispatch@target=component:{}/{}",
            c.interface_name, c.function_name
        ),
        InvocationTarget::Actor(a) => format!(
            "wasmos:chronos/dispatch@target=actor:{}/{}",
            a.actor, a.message_type
        ),
    }
}

fn build_context(exec_id: ExecutionId, occ_id: OccurrenceId) -> InvocationContext {
    // S1: no capability enforcement, so principal and capabilities
    // carry placeholder shapes. S2 populates them from the job's
    // execution-identity.
    InvocationContext {
        principal: "service:wasmos-chronos".into(),
        capabilities: vec![],
        correlation_id: format!("chronos:{exec_id}"),
        operation_id: Some(format!("chronos:{occ_id}")),
    }
}

fn procedure_err_to_execution_err(err: ProcedureError) -> ExecutionError {
    let (code, retryable, message) = match &err {
        ProcedureError::NotFound => ("not-found", false, "procedure not found".into()),
        ProcedureError::Unauthorized => ("unauthorized", false, "unauthorized".into()),
        ProcedureError::InvalidArgument(s) => ("invalid-argument", false, s.clone()),
        ProcedureError::Conflict(s) => ("conflict", true, s.clone()),
        ProcedureError::Internal(s) => ("internal", true, s.clone()),
    };
    ExecutionError {
        domain: "target".into(),
        code: code.into(),
        message,
        retryable,
        retry_after: None,
        details: vec![KeyValue {
            key: "procedure-error".into(),
            value: format!("{err:?}"),
        }],
    }
}

fn add_duration(t: Datetime, d: crate::types::Duration) -> Datetime {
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
// SplitMix64 PRNG (dep-free)
// ---------------------------------------------------------------------

#[derive(Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[allow(clippy::cast_precision_loss)]
    fn next_f64(&mut self) -> f64 {
        (self.next_u64() as f64) / (u64::MAX as f64)
    }
}

// Suppress unused import warnings on JobId — used only in tests.
#[allow(dead_code)]
type _KeepJobId = JobId;

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use wasmos_sql_types::value::Value as SqlValue;
    use wasmos_time::VirtualClock;

    use crate::store::InMemoryStore;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule,
        PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy,
        RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    struct MockDispatcher {
        calls: Mutex<Vec<(String, String)>>,
        script: Mutex<Vec<Result<ProcedureResult, ProcedureError>>>,
    }
    impl MockDispatcher {
        fn always_ok() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                script: Mutex::new(vec![Ok(ProcedureResult::Void); 8]),
            })
        }
        fn with_script(script: Vec<Result<ProcedureResult, ProcedureError>>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                script: Mutex::new(script),
            })
        }
        fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }
    impl ProcedureDispatcher for MockDispatcher {
        fn dispatch(
            &self,
            schema: &str,
            procedure: &str,
            _arguments: &[SqlValue],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            self.calls
                .lock()
                .unwrap()
                .push((schema.into(), procedure.into()));
            let mut script = self.script.lock().unwrap();
            if script.is_empty() {
                Ok(ProcedureResult::Void)
            } else {
                script.remove(0)
            }
        }
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn spec_with_retry(retry: RetryPolicy) -> JobSpec {
        JobSpec {
            namespace: "prod".into(),
            name: "job".into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_000),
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
                misfire_grace_period: crate::types::Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry,
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: crate::types::Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: crate::types::Duration::from_secs(604_800),
                    failed_executions: crate::types::Duration::from_secs(2_592_000),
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

    fn seed_pending_occurrence(store: &InMemoryStore) -> (crate::types::Job, Occurrence) {
        let now = Datetime::from_unix_secs(1_000);
        let job = store
            .create_job(
                spec_with_retry(RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                }),
                creator(),
                now,
            )
            .unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        (job, occ)
    }

    fn make_dispatcher(
        inmem: &Arc<InMemoryStore>,
        vclock: &Arc<VirtualClock>,
        mock: &Arc<MockDispatcher>,
    ) -> Dispatcher {
        Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
    }

    #[test]
    fn tick_dispatches_eligible_occurrence_and_marks_succeeded() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.occurrences_dispatched, 1);
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_rejects_component_target_as_unsupported_non_retryable() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        // Create a job whose target is a Component (unsupported in S1).
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.target = InvocationTarget::Component(crate::types::ComponentTarget {
            component: crate::types::ComponentReference::InstalledName("x".into()),
            interface_name: "wasmos:x/y".into(),
            function_name: "z".into(),
            interface_hash: None,
            arguments: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        let now = Datetime::from_unix_secs(1_000);
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0); // never reached the mock
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Failed);
    }

    #[test]
    fn tick_schedules_retry_on_retryable_failure_within_budget() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // First attempt: retryable failure. Retry attempt: success.
        let mock = MockDispatcher::with_script(vec![
            Err(ProcedureError::Internal("transient".into())),
            Ok(ProcedureResult::Void),
        ]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (_job, occ) = seed_pending_occurrence(&inmem);
        // Tick 1: attempt 1 fails retryably → retry scheduled.
        let r1 = dis.tick().unwrap();
        assert_eq!(r1.executions_started, 1);
        assert_eq!(r1.executions_failed, 0);
        assert_eq!(r1.retries_scheduled, 1);
        let occ_now = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_now.state, OccurrenceState::RetryWait);
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 2);
        assert_eq!(execs[1].attempt_count, 2);
        assert!(execs[1].next_attempt_at.is_some());

        // Advance past retry delay and tick again.
        vclock.set_unix(1_200);
        let r2 = dis.tick().unwrap();
        assert_eq!(r2.executions_started, 1);
        assert_eq!(r2.executions_succeeded, 1);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_gives_up_when_retry_budget_exhausted() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // Two failures (max_attempts=2): first fails, second is a retry
        // that also fails — should give up on the second failure.
        let mock = MockDispatcher::with_script(vec![
            Err(ProcedureError::Internal("still transient".into())),
            Err(ProcedureError::Internal("still transient".into())),
        ]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 2,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "give-up".into();
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        // Tick 1: attempt 1 fails → retry.
        dis.tick().unwrap();
        vclock.set_unix(1_200);
        // Tick 2: attempt 2 fails → give up.
        let r2 = dis.tick().unwrap();
        assert_eq!(r2.executions_failed, 1);
        assert_eq!(r2.retries_scheduled, 0);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Failed);
    }

    struct AllowingChecker;
    impl CapabilityChecker for AllowingChecker {
        fn check_dispatch(
            &self,
            _principal: &PrincipalRef,
            _capability: &str,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    struct DenyingChecker {
        reason: String,
    }
    impl CapabilityChecker for DenyingChecker {
        fn check_dispatch(
            &self,
            _principal: &PrincipalRef,
            _capability: &str,
        ) -> Result<(), String> {
            Err(self.reason.clone())
        }
    }

    #[test]
    fn tick_invokes_target_when_checker_permits() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(AllowingChecker));
        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_succeeded, 1);
        assert_eq!(mock.call_count(), 1);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn tick_blocks_occurrence_when_checker_denies_and_skips_invocation() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = Dispatcher::with_default_config(
            inmem.clone() as Arc<dyn ChronosStore>,
            vclock.clone() as Arc<dyn Clock>,
            mock.clone() as Arc<dyn ProcedureDispatcher>,
        )
        .with_checker(Arc::new(DenyingChecker {
            reason: "grant expired".into(),
        }));
        let (_job, occ) = seed_pending_occurrence(&inmem);
        let report = dis.tick().unwrap();
        assert_eq!(report.executions_failed, 1);
        assert_eq!(mock.call_count(), 0, "denied dispatch must not reach target");
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Blocked);
        // Verify the execution recorded the capability failure.
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
        assert_eq!(execs[0].state, ExecutionState::Failed);
        match &execs[0].result {
            Some(ExecutionResult::Failure(err)) => {
                assert_eq!(err.domain, "chronos.capability");
                assert_eq!(err.code, "denied");
                assert!(err.message.contains("grant expired"));
                assert!(!err.retryable);
            }
            other => panic!("expected Failure result, got {other:?}"),
        }
    }

    #[test]
    fn derive_dispatch_capability_produces_adr_0012_grammar() {
        use crate::types::{
            ActorTarget, ComponentReference, ComponentTarget, ServiceTarget,
        };
        let s = InvocationTarget::Service(ServiceTarget {
            service: "wasmos.components".into(),
            operation: "start".into(),
            request: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert_eq!(
            derive_dispatch_capability(&s),
            "wasmos:chronos/dispatch@target=wasmos.components/start"
        );
        let c = InvocationTarget::Component(ComponentTarget {
            component: ComponentReference::InstalledName("zerofs".into()),
            interface_name: "wasmos:zerofs/snapshots".into(),
            function_name: "create".into(),
            interface_hash: None,
            arguments: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert!(derive_dispatch_capability(&c).contains("component:"));
        let a = InvocationTarget::Actor(ActorTarget {
            actor: "printer-42".into(),
            message_type: "Print".into(),
            payload: vec![],
            argument_encoding: ArgumentEncoding::Json,
        });
        assert!(derive_dispatch_capability(&a).contains("actor:"));
    }

    #[test]
    fn tick_does_not_retry_when_delivery_is_at_most_once() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        // Retryable failure — with at-least-once this would create a
        // retry; at-most-once it should terminate.
        let mock = MockDispatcher::with_script(vec![Err(ProcedureError::Internal(
            "transient".into(),
        ))]);
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let now = Datetime::from_unix_secs(1_000);
        let mut spec = spec_with_retry(RetryPolicy {
            maximum_attempts: 3,
            backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        });
        spec.name = "no-retry".into();
        spec.policies.delivery = DeliveryPolicy::AtMostOnce;
        let job = inmem.create_job(spec, creator(), now).unwrap();
        let sched = Datetime::from_unix_secs(1_050);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now,
            coalesced_count: 1,
        };
        inmem
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 1);
        assert_eq!(report.retries_scheduled, 0);
        assert_eq!(report.executions_failed, 1);
        let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(occ_final.state, OccurrenceState::Failed);
        // Only one execution exists — no retry created.
        let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
        assert_eq!(execs.len(), 1);
    }

    #[test]
    fn tick_skips_execution_that_was_cancelled_between_scan_and_dispatch() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let job_id = uuid::Uuid::now_v7();
        let occ_id = uuid::Uuid::now_v7();
        let exec = inmem
            .create_execution(occ_id, job_id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();
        // Cancel the execution before the dispatcher runs.
        inmem
            .complete_execution(
                exec.id,
                ExecutionState::Cancelled,
                ExecutionResult::Failure(ExecutionError {
                    domain: "chronos.cancel".into(),
                    code: "cancelled".into(),
                    message: "cancelled".into(),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                Datetime::from_unix_secs(1_090),
            )
            .unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 0);
        assert_eq!(mock.call_count(), 0);
    }

    #[test]
    fn tick_skips_new_occurrence_when_forbid_overlap_and_active_execution_exists() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        // ForbidOverlap policy (default in spec_with_retry helper).
        let (job, occ) = seed_pending_occurrence(&inmem);
        // Simulate a prior execution still in Pending state (as if
        // a previous tick is still awaiting dispatch or the last
        // attempt is mid-retry). Different occurrence-id than `occ`.
        let prior_occ_id = uuid::Uuid::now_v7();
        inmem
            .create_execution(prior_occ_id, job.id, 1, None, Datetime::from_unix_secs(1_050))
            .unwrap();

        let report = dis.tick().unwrap();
        // The eligible occurrence should be Skipped, not dispatched.
        assert_eq!(report.occurrences_dispatched, 0);
        assert_eq!(mock.call_count(), 0);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Skipped);
    }

    #[test]
    fn tick_skips_occurrence_whose_job_is_deleted() {
        let inmem = Arc::new(InMemoryStore::new());
        let vclock = Arc::new(VirtualClock::new());
        vclock.set_unix(1_100);
        let mock = MockDispatcher::always_ok();
        let dis = make_dispatcher(&inmem, &vclock, &mock);

        let (job, occ) = seed_pending_occurrence(&inmem);
        // Delete the job — occurrence remains (retention would clean
        // it up eventually).
        inmem.delete_job(job.id, 1).unwrap();

        let report = dis.tick().unwrap();
        assert_eq!(report.executions_started, 0);
        let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Skipped);
    }
}
