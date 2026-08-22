//! Per-execution dispatch pipeline: `run_execution` and the terminal
//! helpers it delegates to (`record_cancelled`, `handle_failure`,
//! `invoke_target`). Split from `dispatcher/mod.rs` for reviewability;
//! declared as `mod invoke;` in the parent module.
//!
//! Callers stay in `dispatcher::pipeline` (fresh dispatches via `tick`
//! and the migration-accept path via `resume_from_migration`); this
//! file owns the flow that runs from the capability gate through the
//! target invocation to the terminal store transitions. The two files
//! share private state on `Dispatcher` — cross-file entry points are
//! marked `pub(super)`.

use std::sync::Arc;

use wasmos_audit::{AuditEvent, Outcome};
use wasmos_metrics::DenialKey;
use wasmos_sql_types::CancelToken;

use crate::core::{retry_delay, RetryDecision};
use crate::types::{
    Datetime, ExecutionError, ExecutionResult, ExecutionState, InvocationTarget, Job,
    Occurrence, OccurrenceState, SchedulerError,
};

use super::helpers::{
    add_duration, build_context, derive_dispatch_capability, principal_kind_str,
    principal_subject, procedure_err_to_execution_err, UnbindOnDrop,
};
use super::{DispatchOutcome, Dispatcher, DispatcherReport};

impl Dispatcher {
    pub(super) fn run_execution(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        job: &Job,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        // Mint a fresh cancellation token and bind it into the
        // registry BEFORE any pre-invoke check. Binding folds in any
        // pre-cancelled placeholder the operator inserted (cancel-
        // then-register race), so the local `token` accurately
        // reflects intent from the very first read below. An RAII
        // guard unbinds the entry on drop, so panics inside dispatch
        // (or any early-return path) do not leak entries.
        let token = CancelToken::new();
        self.cancellation.bind_token(exec.id, token.clone());
        let _unbind_guard = UnbindOnDrop {
            registry: Arc::clone(&self.cancellation),
            id: exec.id,
        };

        // Capability gate — dispatch-time check per ADR-0015
        // §Capability enforcement step 5. Deny transitions the
        // occurrence to Blocked and terminates the execution.
        if let Err(reason) = self.check_capability(job) {
            // ADR-0015 §Consequences event 4:
            // revocation-triggered-blocking. Emit BEFORE the store
            // writes so a fail-closed audit backend (ADR-0016
            // §Load-bearing invariants) traps the invocation and
            // Chronos does not silently proceed to write terminal
            // state with no evidentiary record of why. Kind is
            // `wasmos.chronos.execution.blocked` per ADR-0015 event
            // catalogue; outcome is `Denied` per ADR-0016 §Field
            // conventions ("policy said no" — distinct from a
            // system Failure).
            let required_cap = derive_dispatch_capability(&job.target);
            self.audit.record(
                AuditEvent::new(
                    "wasmos.chronos.execution.blocked",
                    "block-execution",
                    Outcome::Denied,
                )
                .with_subject(principal_subject(&job.identity.principal))
                .with_resource(format!("job:{}/{}", job.namespace, job.name))
                .with_field("execution-id", exec.id.to_string())
                .with_field("required-capability", required_cap.clone())
                .with_field("reason", "grant-revoked-or-missing")
                .with_field("checker-message", reason.clone()),
            );
            // ADR-0016 companion — bump the aggregate denial counter
            // with the same identity the audit event carries. Keyed by
            // (kind, tenant, capability, subject_kind) so operators can
            // pivot dashboards without walking the audit chain.
            // Fail-open per the metrics contract: a poisoned counter
            // logs and continues; the store transitions + audit record
            // above are the load-bearing arms.
            self.metrics.bump(DenialKey {
                kind: "wasmos.chronos.execution.blocked".to_string(),
                tenant: self.tenant.clone(),
                capability: required_cap,
                subject_kind: Some(
                    principal_kind_str(&job.identity.principal.kind).to_string(),
                ),
            });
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
            // Unbind handled by `_unbind_guard` on scope exit.
            return Ok(());
        }
        // Cooperative cancellation — pre-invoke check. If
        // cancel-execution raced ahead of us (flag set + state
        // possibly already Cancelled), skip the invocation entirely
        // and record the Cancelled terminal ourselves. Reading the
        // locally-held token beats a registry round-trip: we know the
        // token reflects any pre-cancel because `bind_token` folded
        // the placeholder state in above.
        if token.is_cancelled() {
            self.record_cancelled(exec, occ, now, report)?;
            return Ok(());
        }
        // Transition to Running + stamp started_at. Note: this is
        // effectively synchronous with dispatch, which is why
        // `start_timeout` is a documented no-op in S1 (see module
        // docs). A real claim → run pipeline would surface a
        // meaningful gap here for start-timeout to police.
        let exec = self.store.mark_execution_running(exec.id, now)?;
        // Invoke the target — bounded by `execution_timeout` when set.
        // Hand the cancel token in so the callee's
        // `InvocationContext.cancel` observes the same flag the
        // registry raises on `cancel-execution`.
        let dispatch_outcome =
            self.invoke_target(&job.target, job, &exec, occ, token.clone());
        let attempt = exec.attempt_count;

        // Post-invoke cancellation check. If the flag was raised
        // during the invocation, override a Success with Cancelled
        // (bookkeeping-only — side effects may have committed). A
        // failure outcome still routes to its normal terminal so the
        // recorded reason reflects the actual target error rather
        // than obscuring it behind Cancelled.
        let cancelled_during_invoke =
            matches!(dispatch_outcome, DispatchOutcome::Success(_)) && token.is_cancelled();
        if cancelled_during_invoke {
            self.record_cancelled(&exec, occ, now, report)
        } else {
            match dispatch_outcome {
                DispatchOutcome::Success(_procedure_result) => {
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
                DispatchOutcome::TimedOut(err) => {
                    // Execution-timeout hit. Terminal — no retry: the
                    // target could still be running server-side and a
                    // racing retry would multiply side effects. Spec §15
                    // routes timeouts to `Expired`, not `Failed`.
                    self.store.complete_execution(
                        exec.id,
                        ExecutionState::Expired,
                        ExecutionResult::Failure(err),
                        now,
                    )?;
                    self.store
                        .set_occurrence_state(occ.id, OccurrenceState::Expired)?;
                    report.executions_failed += 1;
                    Ok(())
                }
                DispatchOutcome::Failed(err) => {
                    self.handle_failure(&exec, occ, job, attempt, err, now, report)
                }
            }
        }
        // `_unbind_guard` drops here → registry.unbind(exec.id).
    }

    /// Record a `Cancelled` terminal on both execution and
    /// occurrence. Idempotent-ish: the store's terminal-transition
    /// guard rejects a second complete_execution against an
    /// already-terminal row (cancel-execution may have already set it),
    /// which we swallow — the row is already in the state we wanted.
    fn record_cancelled(
        &self,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        now: Datetime,
        report: &mut DispatcherReport,
    ) -> Result<(), SchedulerError> {
        let err = ExecutionError {
            domain: "chronos.cancel".into(),
            code: "cancelled-cooperative".into(),
            message: "execution cancelled cooperatively via cancellation registry".into(),
            retryable: false,
            retry_after: None,
            details: vec![],
        };
        // The store may have already stamped this terminal (from
        // cancel-execution setting it synchronously before we ran);
        // NotFound / InvalidPolicy on the write are absorbed for that
        // reason. Any other error is surfaced.
        match self.store.complete_execution(
            exec.id,
            ExecutionState::Cancelled,
            ExecutionResult::Failure(err),
            now,
        ) {
            Ok(_)
            | Err(SchedulerError::InvalidPolicy(_) | SchedulerError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        match self
            .store
            .set_occurrence_state(occ.id, OccurrenceState::Cancelled)
        {
            Ok(()) | Err(SchedulerError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        // Count in executions_failed so the tick-report caller sees
        // a non-Succeeded terminal reflected in the summary numbers.
        report.executions_failed += 1;
        Ok(())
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
        job: &Job,
        exec: &crate::types::Execution,
        occ: &Occurrence,
        cancel: CancelToken,
    ) -> DispatchOutcome {
        // Actor + component targets route through their own dispatch
        // slots (ADR-0015 §Rollout S5). Chronos's timeout / retry /
        // audit accounting wraps every target the same way; the slot
        // trait owns just the "reach the runtime and return a
        // reply" call. Absent an installed backend the default
        // `Null*TargetDispatcher` returns a stable
        // `<domain>-runtime-unavailable` `ExecutionError` — no
        // retry, no misclassification as `unsupported-target` (the
        // target IS supported; the runtime just isn't attached).
        //
        // Timeout enforcement for these two paths is intentionally
        // not wired here — the service-target path's `block_in_place`
        // + `spawn_blocking` bridge is service-specific (it exists
        // because `ProcedureDispatcher::dispatch` is sync-only inside
        // a Tokio world). Actor + component backends own their own
        // timeout discipline; when a girder-backed actor dispatcher
        // lands it will honor `job.policies.timeout.execution_timeout`
        // internally via girder's `Actor::call_with_timeout`. Filed
        // as a follow-up in `docs/design/chronos-actor-targets.md`.
        let service = match target {
            InvocationTarget::Service(s) => s,
            InvocationTarget::Actor(a) => {
                let context = build_context(exec.id, occ.id, cancel);
                let dispatcher = self
                    .actor_dispatcher
                    .lock()
                    .expect("actor-target dispatcher slot poisoned")
                    .clone();
                // ADR-0015 §S5 follow-up: per-invocation
                // `PlacementPolicy` threads through the trait
                // signature. Backends that don't route (e.g. the
                // in-process girder bridge) ignore it; routing
                // backends (Zenoh worker selection) consult it.
                return match dispatcher.dispatch(a, &context, &job.placement) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(e),
                };
            }
            InvocationTarget::Component(c) => {
                let context = build_context(exec.id, occ.id, cancel);
                let dispatcher = self
                    .component_dispatcher
                    .lock()
                    .expect("component-target dispatcher slot poisoned")
                    .clone();
                return match dispatcher.dispatch(c, &context, &job.placement) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(e),
                };
            }
        };
        // S1: pass empty arguments. Argument decoding lands in S2.
        // The dispatched procedure sees no args regardless of the
        // target's argument_encoding.
        let context = build_context(exec.id, occ.id, cancel);
        let schema = service.service.clone();
        let procedure = service.operation.clone();
        let dispatcher = self
            .procedure_dispatcher
            .lock()
            .expect("procedure dispatcher slot poisoned")
            .clone();

        let Some(execution_timeout) = job.policies.timeout.execution_timeout else {
            // No timeout configured — direct sync call, preserving
            // the pre-timeout behavior for callers that don't want
            // (or can't schedule) enforcement.
            return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                Ok(r) => DispatchOutcome::Success(r),
                Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
            };
        };

        let std_timeout = execution_timeout.to_std();

        // wasm32-wasip2 has no OS threads: `block_in_place` and
        // `spawn_blocking` are absent (and `rt-multi-thread` cannot
        // even compile there — see the tokio feature split in this
        // crate's Cargo.toml). There is no way to bound a synchronous
        // dispatch on a single-threaded guest world regardless, so
        // wasm32 always falls through to a direct sync call and logs
        // that the timeout is observed but unenforced — the same
        // shape as the native "no runtime present" branch below.
        // See `docs/design/chronos-wasm32-status.md`.
        #[cfg(target_arch = "wasm32")]
        {
            log::warn!(
                "chronos dispatcher: execution_timeout={std_timeout:?} configured but \
                 wasm32 has no OS threads to bound a sync dispatch; invoking without \
                 timeout enforcement",
            );
            return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                Ok(r) => DispatchOutcome::Success(r),
                Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
            };
        }

        // Native path: async runtime required to enforce the timeout
        // — bridge the sync call through `block_in_place` +
        // `spawn_blocking` + `tokio::time::timeout`. Sync-only test
        // paths without a runtime fall back to a direct call
        // (best-effort — the timeout is not enforced, and we log a
        // warning so any prod path missing its runtime is visible).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                log::warn!(
                    "chronos dispatcher: execution_timeout={std_timeout:?} configured but no \
                     tokio runtime present; invoking without timeout enforcement",
                );
                return match dispatcher.dispatch(&schema, &procedure, &[], &context) {
                    Ok(r) => DispatchOutcome::Success(r),
                    Err(e) => DispatchOutcome::Failed(procedure_err_to_execution_err(e)),
                };
            };

            // Clone what the blocking closure captures — `InvocationContext`
            // is `Clone`, `Arc<dyn ProcedureDispatcher>` is `Send + Sync`,
            // strings are owned above.
            let ctx = context.clone();
            let schema_for_task = schema.clone();
            let procedure_for_task = procedure.clone();
            let dispatcher_for_task = Arc::clone(&dispatcher);

            // `block_in_place` lets the multi-thread runtime migrate
            // other tasks off this worker while we park;
            // `spawn_blocking` hands the sync `dispatch` call to the
            // blocking pool so the `tokio::time::timeout` future has
            // something to race against.
            let result = tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    tokio::time::timeout(
                        std_timeout,
                        tokio::task::spawn_blocking(move || {
                            dispatcher_for_task.dispatch(
                                &schema_for_task,
                                &procedure_for_task,
                                &[],
                                &ctx,
                            )
                        }),
                    )
                    .await
                })
            });

            match result {
                Ok(Ok(Ok(r))) => DispatchOutcome::Success(r),
                Ok(Ok(Err(pe))) => DispatchOutcome::Failed(procedure_err_to_execution_err(pe)),
                Ok(Err(join_err)) => DispatchOutcome::Failed(ExecutionError {
                    domain: "chronos.dispatch".into(),
                    code: "join-panic".into(),
                    message: format!("dispatch task join error: {join_err}"),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
                Err(_elapsed) => DispatchOutcome::TimedOut(ExecutionError {
                    domain: "chronos.timeout".into(),
                    code: "execution-timeout".into(),
                    message: format!("execution timed out after {std_timeout:?}"),
                    retryable: false,
                    retry_after: None,
                    details: vec![],
                }),
            }
        }
    }

    fn check_capability(&self, job: &Job) -> Result<(), String> {
        let Some(checker) = &self.checker else {
            return Ok(());
        };
        let cap = derive_dispatch_capability(&job.target);
        checker.check_dispatch(&job.identity.principal, &cap)
    }

    fn next_jitter_roll(&self) -> f64 {
        let mut prng = self.jitter.lock().expect("jitter mutex poisoned");
        prng.next_f64()
    }
}
