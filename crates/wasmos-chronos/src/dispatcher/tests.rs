//! Dispatcher tests. Split from `dispatcher/mod.rs` for reviewability;
//! declared as `#[cfg(test)] mod tests;` in the parent module.

use super::helpers::{build_context, derive_dispatch_capability};
use super::*;
use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, Outcome};
use wasmos_sql_types::procedures::{InvocationContext, ProcedureError};
use wasmos_sql_types::value::Value as SqlValue;
use wasmos_sql_types::CancelToken;
use wasmos_time::VirtualClock;

use crate::store::InMemoryStore;
use crate::types::{
    occurrence_id, ActorTarget, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
    ExecutionIdentity, ExecutionResult, InvocationTarget, JobPolicies, JobSpec, LocalityPolicy,
    MisfirePolicy, Occurrence, OccurrenceState, OnceSchedule, PlacementFallback, PlacementPolicy,
    PrincipalKind, PrincipalRef, QueueOverflowPolicy, RetentionPolicy, RetryPolicy, Schedule,
    ServiceTarget, TimeoutPolicy,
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
fn tick_component_target_default_null_dispatcher_yields_runtime_unavailable() {
    // ADR-0015 §Rollout S5 (this landing) replaced the pre-S5
    // "unsupported-target" hard-fail on the component arm with a
    // pluggable [`ComponentTargetDispatcher`] seam. The default
    // [`NullComponentTargetDispatcher`] returns a stable
    // `chronos.component / component-runtime-unavailable` error
    // — no retry, occurrence transitions to Failed, and the
    // mock service dispatcher is never reached.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    // Create a job whose target is a Component.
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

    // Verify the recorded error surfaced the new S5 shape.
    let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
    assert_eq!(execs.len(), 1);
    match &execs[0].result {
        Some(ExecutionResult::Failure(err)) => {
            assert_eq!(err.domain, "chronos.component");
            assert_eq!(err.code, COMPONENT_RUNTIME_UNAVAILABLE_CODE);
            assert!(!err.retryable);
            // Details carry interface + function for operator
            // triage — mirrors the actor path's actor+message-type
            // detail shape.
            let has_iface = err
                .details
                .iter()
                .any(|kv| kv.key == "interface" && kv.value == "wasmos:x/y");
            assert!(has_iface, "expected 'interface' detail present");
        }
        other => panic!("expected Failure result, got {other:?}"),
    }
}

#[test]
fn tick_actor_target_default_null_dispatcher_yields_runtime_unavailable() {
    // Symmetric to the component-target test above — asserts the
    // ADR-0015 §Rollout S5 landing for the actor arm: pre-S5
    // "unsupported-target" hard-fail is gone; the default
    // [`NullActorTargetDispatcher`] returns
    // `chronos.actor / actor-runtime-unavailable`.
    use crate::types::ActorTarget;

    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 3,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
        retryable_errors: vec!["*".into()],
        non_retryable_errors: vec![],
    });
    spec.name = "actor-null-default".into();
    spec.target = InvocationTarget::Actor(ActorTarget {
        actor: "printer-42".into(),
        message_type: "Print".into(),
        payload: vec![],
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
    assert_eq!(mock.call_count(), 0);

    let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
    assert_eq!(execs.len(), 1);
    match &execs[0].result {
        Some(ExecutionResult::Failure(err)) => {
            assert_eq!(err.domain, "chronos.actor");
            assert_eq!(err.code, ACTOR_RUNTIME_UNAVAILABLE_CODE);
            assert!(!err.retryable);
            let has_actor = err
                .details
                .iter()
                .any(|kv| kv.key == "actor" && kv.value == "printer-42");
            assert!(has_actor, "expected 'actor' detail present");
        }
        other => panic!("expected Failure result, got {other:?}"),
    }
}

/// Test-only [`ActorTargetDispatcher`] that records every call
/// and replays a scripted result queue. Mirrors the
/// `MockDispatcher` (procedure) pattern above.
struct StubActorDispatcher {
    calls: Mutex<Vec<(String, String)>>,
    script: Mutex<Vec<Result<ProcedureResult, ExecutionError>>>,
}
impl StubActorDispatcher {
    fn always_ok() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            script: Mutex::new(vec![Ok(ProcedureResult::Void); 8]),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    fn last_call(&self) -> Option<(String, String)> {
        self.calls.lock().unwrap().last().cloned()
    }
}
impl ActorTargetDispatcher for StubActorDispatcher {
    fn dispatch(
        &self,
        target: &ActorTarget,
        _context: &InvocationContext,
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        self.calls
            .lock()
            .unwrap()
            .push((target.actor.clone(), target.message_type.clone()));
        let mut script = self.script.lock().unwrap();
        if script.is_empty() {
            Ok(ProcedureResult::Void)
        } else {
            script.remove(0)
        }
    }
}

#[test]
fn tick_actor_target_routes_through_installed_dispatcher() {
    // Real S5 shape: an installed [`ActorTargetDispatcher`]
    // receives the target, returns a reply, occurrence goes
    // Succeeded — the same shape service-target dispatch has
    // today. Also verifies the procedure-dispatcher is NOT
    // reached: the two paths are independent.
    use crate::types::ActorTarget;

    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let stub_actor = StubActorDispatcher::always_ok();

    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_actor_dispatcher(stub_actor.clone() as Arc<dyn ActorTargetDispatcher>);

    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 3,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
        retryable_errors: vec!["*".into()],
        non_retryable_errors: vec![],
    });
    spec.name = "actor-stub-routed".into();
    spec.target = InvocationTarget::Actor(ActorTarget {
        actor: "worker-7".into(),
        message_type: "Backup".into(),
        payload: b"payload".to_vec(),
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
    assert_eq!(report.occurrences_dispatched, 1);
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(stub_actor.call_count(), 1);
    assert_eq!(
        stub_actor.last_call(),
        Some(("worker-7".into(), "Backup".into()))
    );
    assert_eq!(
        mock.call_count(),
        0,
        "service dispatcher must not be reached"
    );

    let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(fetched.state, OccurrenceState::Succeeded);
}

#[test]
fn actor_dispatcher_late_swap_via_set_actor_dispatcher() {
    // Boot code late-swaps the actor-target dispatcher after
    // Chronos is up (same pattern as `set_procedure_dispatcher`).
    // Verifies the swap is observed on the next tick.
    use crate::types::ActorTarget;

    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    // Construct with the default null actor dispatcher.
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    // Swap in a real stub.
    let stub_actor = StubActorDispatcher::always_ok();
    dis.set_actor_dispatcher(stub_actor.clone() as Arc<dyn ActorTargetDispatcher>);

    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 3,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
        retryable_errors: vec!["*".into()],
        non_retryable_errors: vec![],
    });
    spec.name = "actor-late-swap".into();
    spec.target = InvocationTarget::Actor(ActorTarget {
        actor: "a".into(),
        message_type: "M".into(),
        payload: vec![],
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
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(stub_actor.call_count(), 1);
}

#[test]
fn null_actor_dispatcher_reports_target_details() {
    // Direct-unit test of the null dispatcher — the operator-
    // grep contract (stable domain + code + populated details).
    use crate::types::ActorTarget;

    let null = NullActorTargetDispatcher;
    let target = ActorTarget {
        actor: "billing-9".into(),
        message_type: "Charge".into(),
        payload: vec![],
        argument_encoding: ArgumentEncoding::Json,
    };
    let ctx = build_context(
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        CancelToken::default(),
    );
    let policy = PlacementPolicy::default();
    let err = null
        .dispatch(&target, &ctx, &policy)
        .expect_err("null dispatcher must fail");
    assert_eq!(err.domain, "chronos.actor");
    assert_eq!(err.code, ACTOR_RUNTIME_UNAVAILABLE_CODE);
    assert!(!err.retryable);
    assert!(err.message.contains("billing-9"));
    assert!(err.message.contains("Charge"));
}

#[test]
fn null_component_dispatcher_reports_target_details() {
    use crate::types::{ComponentReference, ComponentTarget};

    let null = NullComponentTargetDispatcher;
    let target = ComponentTarget {
        component: ComponentReference::InstalledName("zerofs".into()),
        interface_name: "wasmos:zerofs/snapshots".into(),
        function_name: "create".into(),
        interface_hash: None,
        arguments: vec![],
        argument_encoding: ArgumentEncoding::Json,
    };
    let ctx = build_context(
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        CancelToken::default(),
    );
    let policy = PlacementPolicy::default();
    let err = null
        .dispatch(&target, &ctx, &policy)
        .expect_err("null dispatcher must fail");
    assert_eq!(err.domain, "chronos.component");
    assert_eq!(err.code, COMPONENT_RUNTIME_UNAVAILABLE_CODE);
    assert!(!err.retryable);
    assert!(err.message.contains("wasmos:zerofs/snapshots"));
    assert!(err.message.contains("create"));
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

// ---------------------------------------------------------------
// Queue concurrency — Coalesce overflow (spec §13)
// ---------------------------------------------------------------

#[test]
fn tick_queue_coalesces_when_full_and_overflow_is_coalesce() {
    // Setup: job with Queue(depth=1, Coalesce). A queued Pending
    // occurrence is waiting (eligible in the future, so
    // scan_eligible won't pick it up). One active execution
    // occupies the single slot. A new eligible-now occurrence
    // arrives → the dispatcher must fold it into the queued one
    // by bumping its coalesced_count to 2 and marking the new
    // one Skipped.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    let now = Datetime::from_unix_secs(1_000);
    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 1,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(1)),
        retryable_errors: vec![],
        non_retryable_errors: vec![],
    });
    spec.name = "queue-coalesce".into();
    spec.policies.concurrency = ConcurrencyPolicy::Queue(crate::types::QueuePolicy {
        maximum_depth: 1,
        overflow: QueueOverflowPolicy::Coalesce,
    });
    let job = inmem.create_job(spec, creator(), now).unwrap();

    // Queued occurrence: Pending, scheduled at t=1_050, eligible
    // far in the future so scan_eligible doesn't touch it. It's
    // the coalesce target.
    let queued_sched = Datetime::from_unix_secs(1_050);
    let queued = Occurrence {
        id: occurrence_id(job.id, 1, queued_sched),
        job_id: job.id,
        job_revision: 1,
        scheduled_at: queued_sched,
        eligible_at: Datetime::from_unix_secs(9_000),
        deadline_at: None,
        state: OccurrenceState::Pending,
        created_at: now,
        coalesced_count: 1,
    };
    inmem
        .materialize_occurrences(job.id, 1, vec![queued.clone()], None)
        .unwrap();

    // Fill the single-slot queue with an active execution attached
    // to a bystander occurrence id (models "an earlier occurrence
    // is currently running" — its identity is irrelevant to the
    // Coalesce branch).
    let bystander_occ_id = uuid::Uuid::now_v7();
    let filler_exec = inmem
        .create_execution(bystander_occ_id, job.id, 1, None, now)
        .unwrap();
    inmem.mark_execution_running(filler_exec.id, now).unwrap();
    assert_eq!(inmem.count_active_executions_for_job(job.id).unwrap(), 1);

    // Incoming occurrence: Pending, eligible NOW at t=1_100.
    // Scheduled after `queued` so `queued` sorts first ASC.
    let new_sched = Datetime::from_unix_secs(1_060);
    let incoming = Occurrence {
        id: occurrence_id(job.id, 1, new_sched),
        job_id: job.id,
        job_revision: 1,
        scheduled_at: new_sched,
        eligible_at: new_sched,
        deadline_at: None,
        state: OccurrenceState::Pending,
        created_at: now,
        coalesced_count: 1,
    };
    inmem
        .materialize_occurrences(job.id, 1, vec![incoming.clone()], None)
        .unwrap();

    let report = dis.tick().unwrap();

    // The incoming occurrence must not have been dispatched.
    assert_eq!(
        report.occurrences_dispatched, 0,
        "coalesced overflow must not dispatch the incoming occurrence",
    );
    assert_eq!(
        mock.call_count(),
        0,
        "target must not be invoked when the queue is full and Coalesce absorbs the new one",
    );

    // Incoming is Skipped ("was absorbed").
    let incoming_after = inmem.get_occurrence(incoming.id).unwrap().unwrap();
    assert_eq!(incoming_after.state, OccurrenceState::Skipped);

    // Queued row's coalesced_count went from 1 → 2 and stayed
    // Pending so it can still fire on schedule.
    let queued_after = inmem.get_occurrence(queued.id).unwrap().unwrap();
    assert_eq!(queued_after.state, OccurrenceState::Pending);
    assert_eq!(
        queued_after.coalesced_count, 2,
        "coalesce must bump the queued occurrence's coalesced_count",
    );
}

struct AllowingChecker;
impl CapabilityChecker for AllowingChecker {
    fn check_dispatch(&self, _principal: &PrincipalRef, _capability: &str) -> Result<(), String> {
        Ok(())
    }
}

struct DenyingChecker {
    reason: String,
}
impl CapabilityChecker for DenyingChecker {
    fn check_dispatch(&self, _principal: &PrincipalRef, _capability: &str) -> Result<(), String> {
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
    assert_eq!(
        mock.call_count(),
        0,
        "denied dispatch must not reach target"
    );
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
    use crate::types::{ActorTarget, ComponentReference, ComponentTarget, ServiceTarget};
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
    let mock = MockDispatcher::with_script(vec![Err(ProcedureError::Internal("transient".into()))]);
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
        .create_execution(
            prior_occ_id,
            job.id,
            1,
            None,
            Datetime::from_unix_secs(1_050),
        )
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

// ---------------------------------------------------------------
// Execution-timeout enforcement (spec §15)
//
// These tests exercise the tokio-bridged timeout path in
// `invoke_target`. They must run on a multi-thread runtime
// because `block_in_place` is only valid there. They also use
// real time (no `start_paused = true`) because `spawn_blocking`
// runs on a real OS thread with real `std::thread::sleep` — the
// tokio virtual clock does not advance while a blocking task
// holds a pool worker.
// ---------------------------------------------------------------

/// Dispatcher whose `dispatch` blocks for a fixed real-time
/// duration before returning. Used to force the
/// `execution_timeout` branch to elapse.
struct SleepyDispatcher {
    calls: Mutex<usize>,
    sleep: std::time::Duration,
}
impl SleepyDispatcher {
    fn new(sleep: std::time::Duration) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(0),
            sleep,
        })
    }
    fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}
impl ProcedureDispatcher for SleepyDispatcher {
    fn dispatch(
        &self,
        _schema: &str,
        _procedure: &str,
        _arguments: &[SqlValue],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        *self.calls.lock().unwrap() += 1;
        std::thread::sleep(self.sleep);
        Ok(ProcedureResult::Void)
    }
}

/// Seed a pending occurrence whose job carries a specific
/// `execution_timeout`. Otherwise identical to
/// `seed_pending_occurrence`.
fn seed_pending_occurrence_with_execution_timeout(
    store: &InMemoryStore,
    execution_timeout: Option<crate::types::Duration>,
) -> (crate::types::Job, Occurrence) {
    let now = Datetime::from_unix_secs(1_000);
    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 3,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
        retryable_errors: vec!["*".into()],
        non_retryable_errors: vec![],
    });
    spec.policies.timeout.execution_timeout = execution_timeout;
    let job = store.create_job(spec, creator(), now).unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn tick_dispatches_normally_when_no_execution_timeout() {
    // No timeout → the runtime-present path still uses the
    // direct-sync branch (no block_in_place). Verifies that
    // adding tokio to the picture doesn't regress the
    // pre-timeout behavior.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    let (_job, occ) = seed_pending_occurrence_with_execution_timeout(&inmem, None);
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(mock.call_count(), 1);
    let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(fetched.state, OccurrenceState::Succeeded);
}

#[tokio::test(flavor = "multi_thread")]
async fn tick_times_out_execution_when_target_exceeds_execution_timeout() {
    // Target sleeps 200ms; timeout is 50ms. Expect Expired
    // terminal on both execution and occurrence, no retry,
    // and the mock is observed to have been entered (started)
    // even though we timed out before it returned.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let sleeper = SleepyDispatcher::new(std::time::Duration::from_millis(200));
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        sleeper.clone() as Arc<dyn ProcedureDispatcher>,
    );

    let (_job, occ) = seed_pending_occurrence_with_execution_timeout(
        &inmem,
        Some(crate::types::Duration {
            seconds: 0,
            nanoseconds: 50_000_000,
        }),
    );

    // `tick` is sync; we're already on a multi-thread runtime,
    // so `block_in_place` inside `invoke_target` is valid.
    let report = dis.tick().unwrap();

    // The execution *started* — the target was invoked — but
    // the outer `tokio::time::timeout` fired first. Chronos
    // routes that to the Expired terminal, not Failed, and does
    // not schedule a retry.
    assert_eq!(report.executions_started, 1);
    assert_eq!(report.retries_scheduled, 0);
    assert_eq!(
        report.executions_failed, 1,
        "timeouts count toward executions_failed for reporting",
    );
    assert_eq!(sleeper.call_count(), 1, "target must have been entered");

    let occ_final = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(occ_final.state, OccurrenceState::Expired);

    let execs = inmem.list_executions_for_occurrence(occ.id).unwrap();
    assert_eq!(execs.len(), 1, "no retry created on timeout");
    assert_eq!(execs[0].state, ExecutionState::Expired);
    match &execs[0].result {
        Some(ExecutionResult::Failure(err)) => {
            assert_eq!(err.domain, "chronos.timeout");
            assert_eq!(err.code, "execution-timeout");
            assert!(!err.retryable);
        }
        other => panic!("expected timeout Failure result, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tick_completes_normally_when_target_finishes_within_execution_timeout() {
    // Target returns immediately; execution_timeout is 500ms
    // (comfortably larger than the near-instant mock). Verify
    // Success even though the runtime-present timeout branch
    // is exercised.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let dis = make_dispatcher(&inmem, &vclock, &mock);

    let (_job, occ) = seed_pending_occurrence_with_execution_timeout(
        &inmem,
        Some(crate::types::Duration {
            seconds: 0,
            nanoseconds: 500_000_000,
        }),
    );
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(report.executions_failed, 0);
    assert_eq!(mock.call_count(), 1);
    let fetched = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(fetched.state, OccurrenceState::Succeeded);
}

// ---------------------------------------------------------------
// Cooperative cancellation (spec §15.3)
// ---------------------------------------------------------------

/// Seed a job + Pending occurrence scheduled far enough in the
/// future that Phase-1 `scan_eligible_occurrences` will not touch
/// it, plus a ready-now Pending execution that Phase-2 picks up.
/// Returns `(job, occurrence, execution)`.
fn seed_ready_execution_for_new_job(
    store: &InMemoryStore,
) -> (crate::types::Job, Occurrence, crate::types::Execution) {
    let now = Datetime::from_unix_secs(1_000);
    let mut spec = spec_with_retry(RetryPolicy {
        maximum_attempts: 3,
        backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
        retryable_errors: vec!["*".into()],
        non_retryable_errors: vec![],
    });
    spec.name = "coop-cancel".into();
    let job = store.create_job(spec, creator(), now).unwrap();
    // Schedule the occurrence at t=9_000 so Phase-1 (which fires
    // at the vclock's t=1_100 in these tests) does not pick it up
    // and race with our Phase-2 exec.
    let sched = Datetime::from_unix_secs(9_000);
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
    // Ready-now execution: next_attempt_at = None → Phase-2 picks
    // it up immediately.
    let exec = store
        .create_execution(occ.id, job.id, 1, None, Datetime::from_unix_secs(1_050))
        .unwrap();
    (job, occ, exec)
}

#[test]
fn tick_skips_pre_invoke_when_execution_signalled_cancelled() {
    // Signal cancellation *before* the tick runs. The dispatcher
    // must observe the flag before invoking the target, record
    // Cancelled on both execution and occurrence, and never enter
    // the target's `dispatch`.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_cancellation_registry(Arc::clone(&registry));

    let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);

    // Pre-signal.
    assert!(registry.signal(exec.id), "first signal must return true");

    let report = dis.tick().unwrap();
    assert_eq!(
        mock.call_count(),
        0,
        "target must not be invoked when cancellation was signalled before tick",
    );
    assert_eq!(
        report.executions_failed, 1,
        "cancelled counts toward failed"
    );
    assert_eq!(report.executions_succeeded, 0);

    let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
    assert_eq!(after_exec.state, ExecutionState::Cancelled);
    let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(after_occ.state, OccurrenceState::Cancelled);
    // End-of-execution clears the signal so the HashSet stays bounded.
    assert!(
        !registry.is_cancelled(exec.id),
        "dispatcher must clear the flag after handling",
    );
}

/// Dispatcher that, on `dispatch`, raises a cancellation signal
/// against a pre-arranged execution-id and then returns Ok. This
/// models "the target itself (or a peer) raised the cancel flag
/// during the invocation" — exercises the post-invoke override.
struct CancellingMidInvokeDispatcher {
    calls: Mutex<usize>,
    registry: Arc<crate::cancel::ChronosCancellationRegistry>,
    target_exec_id: ExecutionId,
}
impl CancellingMidInvokeDispatcher {
    fn new(
        registry: Arc<crate::cancel::ChronosCancellationRegistry>,
        target_exec_id: ExecutionId,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(0),
            registry,
            target_exec_id,
        })
    }
    fn call_count(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}
impl ProcedureDispatcher for CancellingMidInvokeDispatcher {
    fn dispatch(
        &self,
        _schema: &str,
        _procedure: &str,
        _arguments: &[SqlValue],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        *self.calls.lock().unwrap() += 1;
        self.registry.signal(self.target_exec_id);
        Ok(ProcedureResult::Void)
    }
}

#[test]
fn tick_overrides_success_result_when_signalled_during_invocation() {
    // Target reports Success, but during the call the cancellation
    // flag was raised. The dispatcher's post-invoke check must
    // override the Success and record Cancelled instead. This is
    // the bookkeeping safety net for targets that don't cooperate
    // (or that raced their return past the flag).
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
    let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);
    let cancelling = CancellingMidInvokeDispatcher::new(Arc::clone(&registry), exec.id);
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        cancelling.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_cancellation_registry(Arc::clone(&registry));

    let report = dis.tick().unwrap();

    assert_eq!(
        cancelling.call_count(),
        1,
        "target must have been entered even though we signalled mid-flight",
    );
    assert_eq!(
        report.executions_succeeded, 0,
        "post-invoke override must prevent a Succeeded terminal",
    );
    assert_eq!(report.executions_failed, 1);

    let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
    assert_eq!(after_exec.state, ExecutionState::Cancelled);
    match &after_exec.result {
        Some(ExecutionResult::Failure(err)) => {
            assert_eq!(err.domain, "chronos.cancel");
            assert_eq!(err.code, "cancelled-cooperative");
            assert!(!err.retryable);
        }
        other => panic!("expected cooperative-cancel Failure, got {other:?}"),
    }
    let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(after_occ.state, OccurrenceState::Cancelled);
    // Clear happens end-of-execution, so the flag is not left set.
    assert!(!registry.is_cancelled(exec.id));
}

/// Dispatcher whose `dispatch` polls `context.cancel` in a tight
/// loop and returns Ok as soon as the flag flips. Records how
/// many polls it did so tests can assert the callee actually saw
/// the flag change (rather than merely returning Ok before it
/// was raised). Models a cooperative long-running callee.
struct PollingCooperativeDispatcher {
    polls: Mutex<usize>,
    saw_cancel: Mutex<bool>,
    max_iterations: usize,
}
impl PollingCooperativeDispatcher {
    fn new(max_iterations: usize) -> Arc<Self> {
        Arc::new(Self {
            polls: Mutex::new(0),
            saw_cancel: Mutex::new(false),
            max_iterations,
        })
    }
    fn poll_count(&self) -> usize {
        *self.polls.lock().unwrap()
    }
    fn observed_cancel(&self) -> bool {
        *self.saw_cancel.lock().unwrap()
    }
}
impl ProcedureDispatcher for PollingCooperativeDispatcher {
    fn dispatch(
        &self,
        _schema: &str,
        _procedure: &str,
        _arguments: &[SqlValue],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        for _ in 0..self.max_iterations {
            *self.polls.lock().unwrap() += 1;
            if context.cancel.is_cancelled() {
                *self.saw_cancel.lock().unwrap() = true;
                // Return Ok so the dispatcher's post-invoke
                // Success→Cancelled override fires — this is what
                // spec §15.3 documents as the safety net for
                // cooperative callees that opted in.
                return Ok(ProcedureResult::Void);
            }
            // Small sleep so a cancel-from-another-thread has a
            // chance to land between polls.
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Ok(ProcedureResult::Void)
    }
}

#[test]
fn callee_polling_context_cancel_observes_registry_signal_end_to_end() {
    // Integration: the dispatcher must actually thread the same
    // cancellation token into `InvocationContext.cancel` as it
    // binds into the registry. A callee that polls
    // `context.cancel` observes the flag as soon as the operator
    // raises it via the registry — no matter which side of the
    // token the raise happened on.
    //
    // Drive the cancel from a background thread so it lands
    // during the callee's poll loop rather than pre-invocation.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let registry = Arc::new(crate::cancel::ChronosCancellationRegistry::new());
    let (_job, occ, exec) = seed_ready_execution_for_new_job(&inmem);

    // Callee polls up to 500 times × ~2ms; the cancel arrives
    // after ~25ms so the callee has entered the poll loop.
    let poller = PollingCooperativeDispatcher::new(500);
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        poller.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_cancellation_registry(Arc::clone(&registry));

    let registry_bg = Arc::clone(&registry);
    let exec_id = exec.id;
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(25));
        registry_bg.mark_cancel(exec_id);
    });

    let report = dis.tick().unwrap();
    canceller.join().unwrap();

    // The callee observed the flag via `context.cancel` — this is
    // THE property this test defends. Without token-through-context
    // wiring, the callee would poll all 500 iterations and return
    // Ok on its own.
    assert!(
        poller.observed_cancel(),
        "callee must have observed cancel via context.cancel — the token \
         was not threaded through the InvocationContext",
    );
    let polls = poller.poll_count();
    assert!(
        polls > 0 && polls < 500,
        "callee should have polled some but not all iterations; got {polls}",
    );

    // Dispatcher's post-invoke override — the callee returned Ok
    // (a Success outcome), but the token was raised. Chronos must
    // record Cancelled, not Succeeded.
    assert_eq!(report.executions_started, 1);
    assert_eq!(
        report.executions_succeeded, 0,
        "post-invoke override must map the Success to Cancelled",
    );
    assert_eq!(report.executions_failed, 1);

    let after_exec = inmem.get_execution(exec.id).unwrap().unwrap();
    assert_eq!(after_exec.state, ExecutionState::Cancelled);
    let after_occ = inmem.get_occurrence(occ.id).unwrap().unwrap();
    assert_eq!(after_occ.state, OccurrenceState::Cancelled);
    // End-of-execution unbind keeps the registry map bounded.
    assert!(!registry.is_cancelled(exec.id));
}

// -----------------------------------------------------------------
// Audit emission — ADR-0015 §Consequences event 4:
// revocation-triggered-blocking. Fires when a required grant is
// missing/revoked at dispatch time and the checker denies.
// -----------------------------------------------------------------

/// In-memory [`AuditSink`] recorder mirroring the one in
/// `procedures.rs::tests` — kept per-module to avoid a test-only
/// public API on the crate.
#[derive(Debug, Default)]
struct RecorderSink(Mutex<Vec<AuditEvent>>);
impl AuditSink for RecorderSink {
    fn record(&self, event: AuditEvent) -> wasmos_audit::AuditId {
        self.0.lock().unwrap().push(event);
        vec![0u8; 32]
    }
}
impl RecorderSink {
    fn events(&self) -> Vec<AuditEvent> {
        self.0.lock().unwrap().clone()
    }
}

#[test]
fn tick_emits_execution_blocked_audit_event_when_checker_denies() {
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let sink = Arc::new(RecorderSink::default());
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_checker(Arc::new(DenyingChecker {
        reason: "grant revoked mid-execution".into(),
    }))
    .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
    let (job, _occ) = seed_pending_occurrence(&inmem);

    // Trigger the dispatch — the checker denies and we expect
    // exactly one execution.blocked audit event with the
    // ADR-0016 §Field conventions shape.
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_failed, 1);
    assert_eq!(
        mock.call_count(),
        0,
        "denied dispatch must not reach target"
    );

    let events = sink.events();
    assert_eq!(events.len(), 1, "one audit event per blocked execution");
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.chronos.execution.blocked");
    assert_eq!(e.action, "block-execution");
    assert_eq!(
        e.outcome,
        Outcome::Denied,
        "revocation-triggered blocking is Denied, not Failure — \
         policy said no, per ADR-0016 §Field conventions",
    );
    // Subject is the job's delegated principal (identity.principal),
    // not the SqlService caller — the job identity is what the
    // authority checked and denied.
    assert_eq!(
        e.subject.as_deref(),
        Some("service:wasmos-chronos"),
        "subject must be the job's delegated principal, not the invoker",
    );
    assert_eq!(e.resource.as_deref(), Some("job:prod/job"));
    // Required fields per the emission-site contract.
    let exec_id_field = e.fields.iter().find(|f| f.key == "execution-id");
    assert!(exec_id_field.is_some(), "execution-id field is required");
    let cap_field = e
        .fields
        .iter()
        .find(|f| f.key == "required-capability")
        .expect("required-capability field is required");
    // For a service target the derived capability follows ADR-0012
    // grammar: wasmos:chronos/dispatch@target=<schema>/<procedure>.
    assert!(
        cap_field
            .value
            .starts_with("wasmos:chronos/dispatch@target="),
        "required-capability must be the derived ADR-0012 string, got {}",
        cap_field.value,
    );
    let reason = e.fields.iter().find(|f| f.key == "reason").unwrap();
    assert_eq!(reason.value, "grant-revoked-or-missing");
    // And the checker's message is carried along for operator context.
    let checker_msg = e
        .fields
        .iter()
        .find(|f| f.key == "checker-message")
        .unwrap();
    assert!(checker_msg.value.contains("grant revoked"));

    // Sanity: the job identity in seed_pending_occurrence is
    // wasmos-chronos + kind=Service, and the store transitioned the
    // occurrence to Blocked (pre-existing dispatcher behavior).
    let _ = job;
}

#[test]
fn tick_does_not_emit_audit_when_checker_permits() {
    // Guardrail against over-emission (ADR-0016 §Field conventions
    // + task-brief §3 "Don't over-emit"): success-path dispatches
    // do NOT record an audit event. Audit is for evidentiary
    // deviation, not confirmation.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let sink = Arc::new(RecorderSink::default());
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_checker(Arc::new(AllowingChecker))
    .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
    let (_job, _occ) = seed_pending_occurrence(&inmem);
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_succeeded, 1);
    assert!(
        sink.events().is_empty(),
        "permit path must not emit audit events; got {:?}",
        sink.events(),
    );
}

// -----------------------------------------------------------------
// Metrics emission — ADR-0016 companion. Same denial site the
// audit event fires from; verifies the counter's key shape and
// that the permit path stays quiet (dashboards mirror audit).
// -----------------------------------------------------------------

/// In-memory [`DenialCounter`] recorder for the metrics tests.
/// Kept module-local (same pattern as `RecorderSink` above) so the
/// crate does not grow a test-only public API.
#[derive(Debug, Default)]
struct RecorderCounter(Mutex<Vec<wasmos_metrics::DenialKey>>);

impl wasmos_metrics::DenialCounter for RecorderCounter {
    fn bump(&self, key: wasmos_metrics::DenialKey) {
        self.0.lock().unwrap().push(key);
    }
}

impl RecorderCounter {
    fn keys(&self) -> Vec<wasmos_metrics::DenialKey> {
        self.0.lock().unwrap().clone()
    }
}

#[test]
fn tick_bumps_execution_blocked_metric_when_checker_denies() {
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let counter = Arc::new(RecorderCounter::default());
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_checker(Arc::new(DenyingChecker {
        reason: "grant expired".into(),
    }))
    .with_metrics(
        Arc::clone(&counter) as Arc<dyn wasmos_metrics::DenialCounter>,
        "acme-prod",
    );
    let (_job, _occ) = seed_pending_occurrence(&inmem);
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_failed, 1);
    assert_eq!(mock.call_count(), 0);

    // Exactly one bump per blocked execution — matching the audit
    // event's one-per-blocked-execution shape. Key carries the
    // ADR-0016-aligned identity: kind + runtime-owned tenant +
    // derived dispatch capability + principal-kind of the job's
    // delegated identity (service:wasmos-chronos in the fixture).
    let keys = counter.keys();
    assert_eq!(keys.len(), 1, "one bump per blocked execution");
    assert_eq!(keys[0].kind, "wasmos.chronos.execution.blocked");
    assert_eq!(keys[0].tenant, "acme-prod");
    assert!(
        keys[0]
            .capability
            .starts_with("wasmos:chronos/dispatch@target="),
        "capability must be the derived ADR-0012 string, got {}",
        keys[0].capability,
    );
    assert_eq!(keys[0].subject_kind.as_deref(), Some("service"));
}

#[test]
fn tick_does_not_bump_metric_when_checker_permits() {
    // Regression guard: success-path dispatch must NOT bump the
    // counter. Same "err on NOT emitting" rule the audit tests use
    // — metrics track deviations, not confirmations.
    let inmem = Arc::new(InMemoryStore::new());
    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let counter = Arc::new(RecorderCounter::default());
    let dis = Dispatcher::with_default_config(
        inmem.clone() as Arc<dyn ChronosStore>,
        vclock.clone() as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_checker(Arc::new(AllowingChecker))
    .with_metrics(
        Arc::clone(&counter) as Arc<dyn wasmos_metrics::DenialCounter>,
        "default",
    );
    let (_job, _occ) = seed_pending_occurrence(&inmem);
    let report = dis.tick().unwrap();
    assert_eq!(report.executions_succeeded, 1);
    assert!(
        counter.keys().is_empty(),
        "permit path must not bump the denial counter; got {:?}",
        counter.keys(),
    );
}

// -----------------------------------------------------------------
// ADR-0015 §Rollout S7 continuity-migration accept path
// (`Dispatcher::resume_from_migration`).
//
// These tests cover the destination-side hand-off:
//   * A ready-now migration inserts the SAME execution_id +
//     attempt_number the source froze at, dispatches ONCE (not
//     twice — the fresh-first-attempt code path with its
//     `create_execution` call must not fire), and emits a
//     `wasmos.chronos.execution.resumed` audit event.
//   * A duplicate-delivered migration is a no-op on state (no
//     second execution row, no second dispatch) but still emits an
//     audit event with `duplicate = true` so operators can spot
//     the redelivery.
//   * A migration whose payload state is terminal is rejected up
//     front — nothing to resume.
// -----------------------------------------------------------------

/// Build a `Dispatcher` + `InMemoryStore` + `MockDispatcher` triple
/// with a pre-seeded job + occurrence, then simulate the source-
/// side freeze: create an [`Execution`] on the source store,
/// capture its (id, attempt_count), and drop the source store —
/// the destination sees only the migration payload we hand back.
///
/// Returns everything the resume tests need: the destination
/// dispatcher, the destination store, the destination mock
/// dispatcher (for call-count assertions), the recorder sink (for
/// audit event assertions), and the migrated-execution snapshot.
fn build_destination_and_migration_payload(
    cancel_requested: bool,
) -> (
    Dispatcher,
    Arc<InMemoryStore>,
    Arc<MockDispatcher>,
    Arc<RecorderSink>,
    ExecutionResumeRequest,
) {
    // Source side: build a store, seed the job + occurrence, and
    // create an execution "mid-flight".
    let source_store = Arc::new(InMemoryStore::new());
    let source_now = Datetime::from_unix_secs(1_000);
    let job = source_store
        .create_job(
            spec_with_retry(RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            }),
            creator(),
            source_now,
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
        state: OccurrenceState::Running, // source considered it dispatched
        created_at: source_now,
        coalesced_count: 1,
    };
    source_store
        .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
        .unwrap();
    // Third attempt in flight — the SAME number must survive the
    // migration boundary.
    let source_exec = source_store
        .create_execution(
            occ.id, job.id, /* attempt_count = */ 3, None, source_now,
        )
        .unwrap();
    // Simulate the freeze: build the resume payload from the
    // source execution.
    let migration = ExecutionResumeRequest {
        execution_id: source_exec.id,
        occurrence_id: source_exec.occurrence_id,
        job_id: source_exec.job_id,
        attempt_number: source_exec.attempt_count,
        state: ExecutionState::Running,
        next_attempt_at: None,
        cancel_requested,
    };

    // Destination side: fresh store, but the same job + occurrence
    // must exist (the migration protocol assumes both replicas
    // materialised the parent rows through the leader/replication
    // path — the destination lookup mirrors that).
    let dest_store = Arc::new(InMemoryStore::new());
    dest_store
        .create_job(
            spec_with_retry(RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            }),
            creator(),
            source_now,
        )
        .unwrap();
    // The above create_job assigns a fresh JobId — but the
    // migration references the SOURCE job_id. Overwrite the
    // destination store to carry the source's job under the
    // source's id. Cheapest path: insert a job with the same
    // spec via a helper. InMemoryStore has no direct "insert with
    // id"; instead we build the destination store from scratch and
    // then splice the migrated ids into a matched occurrence /
    // job pair the destination looks up.
    //
    // Simpler: rebuild the destination pair with the SOURCE ids by
    // hand — no store surgery needed. We take the migration ids as
    // authoritative and materialise them directly on the
    // destination store's internal state via the public trait
    // methods (which we augment with a matching occurrence).
    let dest_store = Arc::new(InMemoryStore::new());
    // Rebuild job on destination with the SAME id by cheating
    // through a direct spec re-create then override id — the store
    // trait offers no `create_job_with_id`, so we settle for
    // matching the ids the migration carries via a fresh
    // materialise cycle keyed on the source ids.
    //
    // Concretely: re-materialise the occurrence under the
    // source's job_id + occurrence_id. `materialize_occurrences`
    // takes (job_id, revision, Vec<Occurrence>) and inserts each
    // occurrence with the id the caller supplies — so passing the
    // migrated ids preserves them. The store does not require the
    // parent job row to exist for `get_occurrence` to succeed;
    // `get_job` needs it, which is why we create a job first and
    // let the destination-side `get_job` on the migration's
    // `job_id` fall through to the InMemoryStore's create-then-
    // rewrite trick.
    //
    // Pragmatic fix: mint a fresh job on the destination and
    // rewrite the migration's job_id to that fresh id. That keeps
    // the accept-path invariants exercised (matching occurrence,
    // matching job) without requiring an insert-with-id extension
    // to the store trait.
    let dest_job = dest_store
        .create_job(
            spec_with_retry(RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Fixed(crate::types::Duration::from_secs(10)),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            }),
            creator(),
            source_now,
        )
        .unwrap();
    let dest_occ_sched = sched;
    let dest_occ = Occurrence {
        id: occurrence_id(dest_job.id, 1, dest_occ_sched),
        job_id: dest_job.id,
        job_revision: 1,
        scheduled_at: dest_occ_sched,
        eligible_at: dest_occ_sched,
        deadline_at: None,
        state: OccurrenceState::Running,
        created_at: source_now,
        coalesced_count: 1,
    };
    dest_store
        .materialize_occurrences(dest_job.id, 1, vec![dest_occ.clone()], None)
        .unwrap();
    // Rewrite the migration to reference the destination's ids —
    // preserves execution_id + attempt_number verbatim (the
    // load-bearing S7 invariants) while side-stepping the
    // "insert-with-id" store gap.
    let migration = ExecutionResumeRequest {
        execution_id: migration.execution_id,
        occurrence_id: dest_occ.id,
        job_id: dest_job.id,
        attempt_number: migration.attempt_number,
        state: migration.state,
        next_attempt_at: migration.next_attempt_at,
        cancel_requested: migration.cancel_requested,
    };

    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let mock = MockDispatcher::always_ok();
    let sink = Arc::new(RecorderSink::default());
    let dis = Dispatcher::with_default_config(
        dest_store.clone() as Arc<dyn ChronosStore>,
        vclock as Arc<dyn Clock>,
        mock.clone() as Arc<dyn ProcedureDispatcher>,
    )
    .with_audit_sink(Arc::clone(&sink) as Arc<dyn AuditSink>);
    (dis, dest_store, mock, sink, migration)
}

#[test]
fn resume_from_migration_preserves_execution_id_and_attempt_and_dispatches_once() {
    // Load-bearing S7 invariant: the destination dispatch uses the
    // SAME execution_id + attempt_number the source froze at, and
    // fires the target EXACTLY ONCE (not twice — the fresh
    // dispatch path with its create_execution UUID mint must not
    // race the resume path).
    let (dis, store, mock, sink, migration) =
        build_destination_and_migration_payload(/* cancel_requested = */ false);
    let migrated_exec_id = migration.execution_id;
    let migrated_attempt = migration.attempt_number;

    let report = dis
        .resume_from_migration(migration)
        .expect("resume_from_migration must succeed");

    // Report shape: one execution started, one succeeded, no
    // fresh occurrences dispatched (the accept path does not
    // walk `scan_eligible_occurrences`).
    assert_eq!(report.executions_started, 1);
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(report.occurrences_dispatched, 0);
    assert_eq!(report.errors.len(), 0);

    // Target invoked exactly ONCE — dedup key held.
    assert_eq!(mock.call_count(), 1);

    // Destination store carries the SAME execution_id + attempt.
    let resumed = store
        .get_execution(migrated_exec_id)
        .unwrap()
        .expect("resumed execution must exist under the migrated id");
    assert_eq!(resumed.id, migrated_exec_id);
    assert_eq!(resumed.attempt_count, migrated_attempt);
    assert_eq!(resumed.state, ExecutionState::Succeeded);

    // The audit chain marks this as a resume, not a fresh
    // dispatch. Kind is stable — operator tooling greps for it.
    let resumed_events: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|e| e.kind == "wasmos.chronos.execution.resumed")
        .collect();
    assert_eq!(resumed_events.len(), 1);
    let event = &resumed_events[0];
    assert!(
        event
            .fields
            .iter()
            .any(|kv| kv.key == "execution-id" && kv.value == migrated_exec_id.to_string()),
        "resume audit event must carry the migrated execution-id",
    );
    assert!(
        event
            .fields
            .iter()
            .any(|kv| kv.key == "attempt-number" && kv.value == migrated_attempt.to_string()),
        "resume audit event must carry the migrated attempt-number",
    );
    assert!(
        event
            .fields
            .iter()
            .any(|kv| kv.key == "duplicate" && kv.value == "false"),
        "first resume must set duplicate=false",
    );
}

#[test]
fn resume_from_migration_is_idempotent_across_duplicate_delivery() {
    // Duplicate delivery of the same migration payload must NOT
    // insert a second execution row or dispatch a second time. It
    // MUST still audit the redelivery with duplicate=true so
    // operators can see it.
    let (dis, store, mock, sink, migration) =
        build_destination_and_migration_payload(/* cancel_requested = */ false);
    let migrated_exec_id = migration.execution_id;

    // First resume — normal dispatch.
    dis.resume_from_migration(migration.clone())
        .expect("first resume must succeed");
    assert_eq!(mock.call_count(), 1);

    // Second resume with the exact same payload — should no-op on
    // dispatch (the target is not called a second time).
    let report = dis
        .resume_from_migration(migration)
        .expect("duplicate resume must succeed (idempotent)");
    assert_eq!(
        report.executions_started, 0,
        "duplicate delivery must not count as a fresh dispatch",
    );
    assert_eq!(
        mock.call_count(),
        1,
        "duplicate delivery must NOT re-fire the target",
    );

    // Still exactly one execution row.
    let execs = store
        .list_executions_for_occurrence(
            store
                .get_execution(migrated_exec_id)
                .unwrap()
                .unwrap()
                .occurrence_id,
        )
        .unwrap();
    assert_eq!(
        execs.len(),
        1,
        "duplicate delivery must not create a second execution row",
    );

    // Audit chain: two resume events, first duplicate=false, second
    // duplicate=true. Operators see the redelivery without having
    // to diff store rows.
    let resumed: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|e| e.kind == "wasmos.chronos.execution.resumed")
        .collect();
    assert_eq!(resumed.len(), 2, "each resume must emit one audit event");
    let dup_flags: Vec<&str> = resumed
        .iter()
        .flat_map(|e| e.fields.iter())
        .filter(|kv| kv.key == "duplicate")
        .map(|kv| kv.value.as_str())
        .collect();
    assert_eq!(dup_flags, vec!["false", "true"]);
}

#[test]
fn resume_from_migration_rejects_terminal_state() {
    // A migration whose state is terminal is a bug on the source —
    // there is nothing to resume. Reject up front with
    // `InvalidPolicy` so callers can distinguish this from a
    // transient store / network failure.
    let (dis, _store, _mock, _sink, mut migration) = build_destination_and_migration_payload(false);
    migration.state = ExecutionState::Succeeded;
    let err = dis
        .resume_from_migration(migration)
        .expect_err("terminal-state migration must be refused");
    assert!(
        matches!(err, SchedulerError::InvalidPolicy(_)),
        "expected InvalidPolicy, got {err:?}",
    );
}
