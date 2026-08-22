//! Public dispatcher entry points and orchestration: `tick` (the
//! periodic per-tick sweep) and `resume_from_migration` (the
//! continuity-migration accept path), plus the concurrency-policy
//! helpers they delegate to (`dispatch_new_occurrence`,
//! `apply_replace_policy`, `apply_queue_policy`,
//! `dispatch_ready_execution`) and the shared `now_datetime` clock
//! read. Split from `dispatcher/mod.rs` for reviewability; declared as
//! `mod pipeline;` in the parent module.
//!
//! The per-execution flow (capability gate, invoke, terminal
//! transitions) lives one level deeper in `dispatcher::invoke`; the
//! two files share private state on `Dispatcher` and cross-call
//! `run_execution` (a `pub(super)` entry point).

use wasmos_audit::{AuditEvent, Outcome};

use crate::store::InsertResult;
use crate::types::{
    ConcurrencyPolicy, Datetime, Execution, ExecutionError, ExecutionResult, ExecutionState,
    Job, Occurrence, OccurrenceState, PageRequest, QueueOverflowPolicy, QueuePolicy,
    SchedulerError,
};

use super::helpers::principal_subject;
use super::{Dispatcher, DispatcherReport, ExecutionResumeRequest};

impl Dispatcher {
    /// Accept a migrated [`Execution`] on the destination side
    /// (ADR-0015 §Rollout S7 continuity-migration accept path).
    ///
    /// Reconciles the destination store with the migration payload:
    ///
    /// 1. If no execution with the payload's `execution_id` exists
    ///    locally, insert one carrying the migrated `attempt_number`,
    ///    `next_attempt_at`, and (Pending) state via
    ///    [`ChronosStore::insert_execution`]. The store MUST honour
    ///    the supplied `id` — that is the entire point of the
    ///    migration protocol.
    /// 2. If an execution with that id already exists and its
    ///    `attempt_count` matches the payload, treat this as a
    ///    duplicate delivery: emit the resume audit event with
    ///    `duplicate = true` and return without a second dispatch.
    ///    Mismatched attempts return [`SchedulerError::Conflict`]
    ///    rather than overwrite silently.
    /// 3. Seed the [`ChronosCancellationRegistry`] with
    ///    `cancel_requested` so an in-flight cancel is not lost across
    ///    the boundary. The dispatcher's usual `bind_token` fold-in
    ///    then propagates the flag onto the fresh token the run loop
    ///    mints.
    /// 4. Emit an evidentiary `wasmos.chronos.execution.resumed` audit
    ///    event distinguishing this from a fresh dispatch — operators
    ///    can pivot dashboards on the event kind to see cross-node
    ///    ownership movement without diffing store rows.
    /// 5. If `next_attempt_at` is in the future, stop here: the
    ///    execution is inserted in Pending state and the regular
    ///    dispatcher tick will pick it up via
    ///    [`ChronosStore::scan_ready_executions`] once the retry
    ///    backoff elapses. Otherwise fall through to the shared
    ///    [`Self::run_execution`] pipeline that fresh-first-attempts
    ///    also traverse: capability gate → pre-invoke cancel check →
    ///    `mark_execution_running` → invoke target → complete +
    ///    occurrence terminal.
    ///
    /// # Fresh-vs-resume distinction
    ///
    /// The fresh-first-attempt path
    /// ([`Self::dispatch_new_occurrence`]) calls
    /// [`ChronosStore::create_execution`] which mints a new UUID; the
    /// resume path here calls [`ChronosStore::insert_execution`] which
    /// honours the supplied UUID. That is the ONLY divergence up to
    /// the dispatch pipeline — from `mark_execution_running` onward
    /// both paths share [`Self::run_execution`]. The audit event kind
    /// (`.resumed` vs. silent — fresh dispatch emits none), the
    /// idempotency shield (dup-detection on `execution_id`), and the
    /// cancel-flag seeding are the accept-path-specific arms.
    ///
    /// # Errors
    ///
    /// - [`SchedulerError::InvalidPolicy`] if the migration carries a
    ///   terminal `state` (there is nothing to resume).
    /// - [`SchedulerError::Conflict`] if the destination already has a
    ///   row for `execution_id` at a different `attempt_number`.
    /// - [`SchedulerError::NotFound`] surfaced through the returned
    ///   [`DispatcherReport::errors`] slot if the parent occurrence or
    ///   job are missing on the destination (source + destination
    ///   stores out of sync).
    /// - Any [`SchedulerError`] the underlying store returns from
    ///   `insert_execution`, `mark_execution_running`, or terminal
    ///   transitions.
    pub fn resume_from_migration(
        &self,
        request: ExecutionResumeRequest,
    ) -> Result<DispatcherReport, SchedulerError> {
        let mut report = DispatcherReport::default();
        let now = self.now_datetime();

        // Reject terminal-state migrations up front — the source
        // should never freeze a terminal execution (there's nothing
        // to resume). Kept as InvalidPolicy so callers can distinguish
        // this from a store / network failure.
        if matches!(
            request.state,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "resume_from_migration: refusing terminal-state migration \
                 (execution {}, state {:?}) — the source should not have frozen this",
                request.execution_id, request.state,
            )));
        }

        // Look up parent occurrence + job on the destination. Missing
        // either means source + destination stores are out of sync;
        // record on report.errors and return without dispatching.
        let Some(occ) = self.store.get_occurrence(request.occurrence_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: occurrence {} missing on destination \
                     (source + destination stores out of sync for execution {})",
                    request.occurrence_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };
        let Some(job) = self.store.get_job(request.job_id)? else {
            report.errors.push((
                request.execution_id,
                SchedulerError::NotFound(format!(
                    "resume_from_migration: job {} missing on destination \
                     (needed to dispatch execution {})",
                    request.job_id, request.execution_id,
                )),
            ));
            return Ok(report);
        };

        // Idempotency shield — a duplicate delivery of the same
        // migration is not an error. Compare attempt_number on the
        // existing row; mismatch is a genuine conflict (something
        // else took ownership).
        let existing = self.store.get_execution(request.execution_id)?;
        let (exec, is_duplicate) = match existing {
            Some(existing) => {
                if existing.attempt_count != request.attempt_number {
                    return Err(SchedulerError::Conflict(format!(
                        "resume_from_migration: destination has execution {} at attempt {}, \
                         migration carries attempt {} — refusing to overwrite",
                        request.execution_id,
                        existing.attempt_count,
                        request.attempt_number,
                    )));
                }
                (existing, true)
            }
            None => {
                // Fresh insert — build the row from the request. Seed
                // state = Pending; `run_execution` transitions to
                // Running immediately if we dispatch below. Preserving
                // the source's Running state directly would leave the
                // destination believing it had already started when the
                // dispatch loop had not yet claimed it.
                let exec = Execution {
                    id: request.execution_id,
                    occurrence_id: request.occurrence_id,
                    job_id: request.job_id,
                    state: ExecutionState::Pending,
                    attempt_count: request.attempt_number,
                    assigned_worker: None,
                    claim_id: None,
                    started_at: None,
                    completed_at: None,
                    next_attempt_at: request.next_attempt_at,
                    result: None,
                };
                match self.store.insert_execution(exec.clone())? {
                    InsertResult::Inserted => (exec, false),
                    // Raced with a peer accept path — treat as
                    // duplicate. Re-fetch so we return the row the
                    // store actually holds.
                    InsertResult::AlreadyExists => {
                        let existing = self
                            .store
                            .get_execution(request.execution_id)?
                            .ok_or_else(|| {
                                SchedulerError::InternalError(format!(
                                    "resume_from_migration: insert reported AlreadyExists \
                                     but the row is now missing (execution {})",
                                    request.execution_id,
                                ))
                            })?;
                        (existing, true)
                    }
                }
            }
        };

        // Seed the cancellation registry BEFORE `run_execution` calls
        // `bind_token`. `mark_cancel` on a fresh id pre-inserts a
        // cancelled placeholder token; the subsequent `bind_token`
        // detects the placeholder and folds the cancelled state onto
        // the dispatcher's fresh token — so the callee's context reads
        // cancelled from its very first poll. Only bump on a first
        // resume; a duplicate delivery would double-cancel harmlessly
        // but the audit trail cleaner without the extra bump.
        if request.cancel_requested && !is_duplicate {
            self.cancellation.mark_cancel(request.execution_id);
        }

        // Emit the resume audit event. Kind is
        // `wasmos.chronos.execution.resumed`, distinct from the fresh
        // dispatch path which emits no lifecycle event today (fresh
        // dispatches surface via the execution row + occurrence state
        // transitions only). Operators grepping the audit chain for
        // `resumed` see exactly the cross-node ownership handoffs.
        self.audit.record(
            AuditEvent::new(
                "wasmos.chronos.execution.resumed",
                "resume-execution-from-migration",
                Outcome::Success,
            )
            .with_subject(principal_subject(&job.identity.principal))
            .with_resource(format!("job:{}/{}", job.namespace, job.name))
            .with_field("execution-id", exec.id.to_string())
            .with_field("occurrence-id", exec.occurrence_id.to_string())
            .with_field("attempt-number", exec.attempt_count.to_string())
            .with_field("duplicate", is_duplicate.to_string())
            .with_field("cancel-requested", request.cancel_requested.to_string()),
        );

        // Duplicate-delivery no-op: the earlier resume already
        // dispatched (or scheduled the retry). Return the report
        // showing zero fresh dispatches; the caller can still see the
        // audit event to confirm the duplicate was recognised.
        if is_duplicate {
            return Ok(report);
        }

        // Retry-waiting migration: leave the execution Pending and let
        // the normal dispatcher tick pick it up when `next_attempt_at`
        // elapses. The accept path is an ingestion path — it does not
        // force early-fire.
        if let Some(next_at) = request.next_attempt_at {
            let ready = next_at.seconds < now.seconds
                || (next_at.seconds == now.seconds && next_at.nanoseconds <= now.nanoseconds);
            if !ready {
                return Ok(report);
            }
        }

        // Ready-now migration → shared dispatch pipeline. Mirror the
        // occurrence-state transition the fresh-first-attempt path
        // does before invoking `run_execution`.
        self.store
            .set_occurrence_state(occ.id, OccurrenceState::Running)?;
        report.executions_started += 1;
        self.run_execution(&exec, &occ, &job, now, &mut report)?;
        Ok(report)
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
    /// - `Coalesce` — fold the incoming occurrence into the oldest
    ///   still-Pending occurrence in the queue by bumping that row's
    ///   `coalesced_count`, then mark the incoming occurrence
    ///   `Skipped` (it was absorbed — the queued row will fire on
    ///   schedule carrying the merged count). If no Pending peer
    ///   exists (e.g. the queue is full of already-Running executions
    ///   only), falls back to the RejectNewest shape and skips the
    ///   incoming occurrence. Spec §13 defines Coalesce as "create
    ///   one occurrence representing multiple missed firings".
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
                // Real Coalesce (spec §13): fold the incoming
                // occurrence into the oldest queued Pending occurrence
                // by bumping that row's `coalesced_count`, then mark
                // the incoming occurrence Skipped ("absorbed"). The
                // queued row will fire on its own schedule carrying
                // the merged count, and the caller sees exactly one
                // firing that represents both missed firings.
                //
                // `list_occurrences` sorts DESC by scheduled_at, so
                // re-sort ASC to hunt from the earliest scheduled row
                // forward. Excluding `occ.id` matters: the incoming
                // occurrence has already been materialized into the
                // store (that's how it reached this dispatcher path),
                // so it may itself appear in the list.
                let mut list = self
                    .store
                    .list_occurrences(
                        job.id,
                        PageRequest {
                            cursor: None,
                            limit: 100,
                        },
                    )?
                    .occurrences;
                list.sort_by(|a, b| a.scheduled_at.cmp(&b.scheduled_at));
                let target = list
                    .iter()
                    .find(|o| o.state == OccurrenceState::Pending && o.id != occ.id);
                if let Some(target) = target {
                    // `coalesced_count` from a freshly-materialized
                    // planner occurrence is usually 1; use max(1) so a
                    // pathological zero-count row still contributes at
                    // least one missed firing.
                    let delta = occ.coalesced_count.max(1);
                    let updated = self.store.coalesce_occurrence(target.id, delta)?;
                    log::info!(
                        "chronos dispatcher: coalesced occurrence {} into {} \
                         (queue overflow, coalesced_count now {})",
                        occ.id, target.id, updated.coalesced_count,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                } else {
                    // No Pending peer to absorb into — shouldn't
                    // happen in the normal "queue full of Pending
                    // waiters" shape, but the queue can be full of
                    // Running executions with no queued Pending
                    // sibling (all executions are already active).
                    // Fall back to the RejectNewest behaviour: drop
                    // the newest and let the running executions
                    // finish.
                    log::info!(
                        "chronos dispatcher: coalesce overflow found no Pending peer for job {}; \
                         skipping occurrence {}",
                        job.id, occ.id,
                    );
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Skipped)?;
                }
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

    pub(super) fn now_datetime(&self) -> Datetime {
        let ns = self.clock.now_ns();
        let secs = ns / 1_000_000_000;
        let nanos = ns % 1_000_000_000;
        Datetime {
            seconds: i64::try_from(secs).unwrap_or(i64::MAX),
            nanoseconds: u32::try_from(nanos).unwrap_or(0),
        }
    }
}
