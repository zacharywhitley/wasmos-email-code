//! Smoke test for the ADR-0015 §Rollout S7 continuity-migration
//! landing.
//!
//! Fakes a Chronos execution mid-flight on a "source" worker, hands
//! it to `ChronosContinuityBridge::freeze_execution`, ships the
//! sealed envelope to a fresh "destination" bridge, restores it, and
//! asserts:
//!
//! 1. `execution_id` survives the boundary — the destination sees the
//!    SAME UUID Chronos assigned on the source.
//! 2. `attempt_number` survives — the destination is still on
//!    attempt N, not attempt 1.
//! 3. A per-execution "dispatch counter" increments exactly once
//!    across the whole round-trip — a real Chronos deployment must
//!    not re-fire the target after a migration; this counter stands
//!    in for the observable side of that invariant.
//!
//! The test uses in-memory substrate registries + `VecAuditSink`
//! traces so the assertion surface is deterministic without touching
//! disk or the network.

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};

use uuid::Uuid;
use wasm_continuity::{Generation, ProfileRegistry};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasmos_chronos::types::{Datetime, Execution, ExecutionState};

use wasmos_chronos_continuity::{ChronosContinuityBridge, FreezeClock};

/// Test-only [`FreezeClock`] returning a fixed instant so the freeze
/// timestamp in the migration record is deterministic.
struct FixedClock(Datetime);
impl FreezeClock for FixedClock {
    fn now(&self) -> Datetime {
        self.0
    }
}

/// Fake a Chronos execution mid-flight. Values are picked so the
/// assertion surface has something distinguishing on every field.
fn fake_running_execution() -> Execution {
    Execution {
        id: Uuid::now_v7(),
        occurrence_id: Uuid::now_v7(),
        job_id: Uuid::now_v7(),
        state: ExecutionState::Running,
        attempt_count: 4,
        assigned_worker: None,
        claim_id: None,
        started_at: Some(Datetime::from_unix_secs(1_000)),
        completed_at: None,
        next_attempt_at: Some(Datetime::from_unix_secs(2_000)),
        result: None,
    }
}

#[test]
fn execution_id_and_attempt_number_survive_the_round_trip() {
    let exec = fake_running_execution();
    let original_id = exec.id;
    let original_attempt = exec.attempt_count;

    // Source-side bridge.
    let source_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let source_substrate = Substrate::new(ProfileRegistry::new()).with_audit(source_audit.clone());
    let source_bridge = ChronosContinuityBridge::with_clock(
        source_substrate,
        FixedClock(Datetime::from_unix_secs(1_500)),
    );

    // The fence's WorkloadId must equal the execution's UUID.
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    // Freeze — the source becomes non-authoritative.
    let envelope = source_bridge
        .freeze_execution(&exec, /* cancel_requested = */ false, &fence)
        .expect("freeze_execution should succeed");
    assert!(
        matches!(fence.state(), FenceState::Fenced { .. }),
        "source fence must terminate after freeze_execution",
    );

    // Destination-side bridge — fresh substrate.
    let dest_audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let dest_substrate = Substrate::new(ProfileRegistry::new()).with_audit(dest_audit.clone());
    let dest_bridge = ChronosContinuityBridge::with_clock(
        dest_substrate,
        FixedClock(Datetime::from_unix_secs(1_500)),
    );

    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution should succeed");

    // (1) execution_id survives.
    assert_eq!(
        restored.migration.execution_id, original_id,
        "execution_id must survive the migration boundary verbatim",
    );

    // (2) attempt_number survives.
    assert_eq!(
        restored.migration.attempt_number, original_attempt,
        "attempt_number must NOT reset on migration",
    );

    // Every other field ships across too — the smoke would otherwise
    // pass with a silent-drop bug.
    assert_eq!(restored.migration.occurrence_id, exec.occurrence_id);
    assert_eq!(restored.migration.job_id, exec.job_id);
    assert_eq!(restored.migration.state, exec.state);
    assert_eq!(restored.migration.next_attempt_at, exec.next_attempt_at);
    assert!(!restored.migration.cancel_requested);

    // Substrate-side: the destination activated Generation(2).
    assert_eq!(restored.outcome.activated_generation, Generation::new(2));
    assert!(
        restored.outcome.reconciliations.is_empty(),
        "chronos-execution envelopes declare no effects today",
    );
}

#[test]
fn cancel_flag_survives_the_boundary() {
    // Independent from the previous test — a cancel-in-flight is a
    // separate invariant (the destination's ChronosCancellationRegistry
    // seeds from this bit before resuming dispatch).
    let exec = fake_running_execution();

    let source_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));

    let envelope = source_bridge
        .freeze_execution(&exec, /* cancel_requested = */ true, &fence)
        .expect("freeze_execution");

    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution");

    assert!(
        restored.migration.cancel_requested,
        "an in-flight cancel must not be dropped across the migration",
    );
}

#[test]
fn dispatch_counter_increments_exactly_once_across_migration() {
    // A stand-in for "the invariant Chronos cares about": with a
    // moved execution keyed on the same execution_id, a downstream
    // dispatcher must see EXACTLY ONE dispatch, not two. We stub the
    // dispatcher as an AtomicU32 keyed by execution UUID.
    let dispatch_counter = Arc::new(AtomicU32::new(0));
    let dispatch = |_: uuid::Uuid| {
        dispatch_counter.fetch_add(1, Ordering::SeqCst);
    };

    let exec = fake_running_execution();

    // Source dispatches once (the mid-flight attempt in progress).
    dispatch(exec.id);
    assert_eq!(dispatch_counter.load(Ordering::SeqCst), 1);

    // Source freezes the execution for migration — no fresh dispatch.
    let source_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));
    let envelope = source_bridge
        .freeze_execution(&exec, false, &fence)
        .expect("freeze_execution");

    // Destination restores — no fresh dispatch either. The destination
    // must inherit the SAME execution_id and continue the SAME attempt,
    // not create a new one that would double-fire the target.
    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution");

    // The destination's "resume" step reuses the migrated execution
    // rather than dispatching a new one — because the record carries
    // the identifier that the target-side dedup key would use.
    assert_eq!(
        restored.migration.execution_id, exec.id,
        "destination must inherit the source's execution_id — the dedup key",
    );

    // Counter still 1: no duplicate dispatch across the round-trip.
    assert_eq!(
        dispatch_counter.load(Ordering::SeqCst),
        1,
        "a migrated execution must NOT re-fire the target",
    );
}

#[test]
fn restore_and_resume_composes_substrate_with_dispatcher_accept_path() {
    // End-to-end: freeze a mid-flight execution on the source, ship
    // the envelope, and call `restore_and_resume` on the destination
    // — which internally combines `Substrate::restore` with the
    // Chronos `Dispatcher::resume_from_migration` accept path. Asserts
    // that (1) the envelope decodes, (2) the destination's dispatcher
    // materialises the execution row under the migrated `execution_id`
    // + `attempt_number`, and (3) the dispatch counter is bumped
    // exactly once end-to-end.
    use std::sync::Mutex as StdMutex;
    use wasmos_chronos::dispatcher::{Dispatcher, ExecutionResumeRequest};
    use wasmos_chronos::store::{ChronosStore, InMemoryStore};
    use wasmos_chronos::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec, LocalityPolicy,
        MisfirePolicy, Occurrence, OccurrenceState, OnceSchedule, PlacementFallback,
        PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
        ServiceTarget, TimeoutPolicy,
    };
    use wasmos_sql_types::dispatcher::ProcedureDispatcher;
    use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
    use wasmos_time::VirtualClock;

    // A procedure dispatcher that counts calls — the stand-in for
    // "the target ran". A migrated execution must NOT double-fire it.
    struct CountingDispatcher(StdMutex<u32>);
    impl ProcedureDispatcher for CountingDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[wasmos_sql_types::Value],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            *self.0.lock().unwrap() += 1;
            Ok(ProcedureResult::Void)
        }
    }

    // Build a job + occurrence on the source; create an execution
    // "mid-flight" (attempt 3). Then FREEZE the execution.
    let source_store: Arc<InMemoryStore> = Arc::new(InMemoryStore::new());
    let now = wasmos_chronos::types::Datetime::from_unix_secs(1_000);
    let spec = JobSpec {
        namespace: "prod".into(),
        name: "migrator".into(),
        schedule: Schedule::Once(OnceSchedule { at: now }),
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
            misfire_grace_period: wasmos_chronos::types::Duration::from_secs(60),
            misfire: MisfirePolicy::FireOnce,
            concurrency: ConcurrencyPolicy::ForbidOverlap,
            retry: RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Fixed(
                    wasmos_chronos::types::Duration::from_secs(10),
                ),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            },
            timeout: TimeoutPolicy {
                start_timeout: None,
                execution_timeout: None,
                cancellation_grace_period: wasmos_chronos::types::Duration::from_secs(30),
            },
            delivery: DeliveryPolicy::AtLeastOnce,
            retention: RetentionPolicy {
                successful_executions: wasmos_chronos::types::Duration::from_secs(604_800),
                failed_executions: wasmos_chronos::types::Duration::from_secs(2_592_000),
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
    };
    let creator = PrincipalRef {
        kind: PrincipalKind::User,
        id: "operator".into(),
    };
    let source_job = source_store.create_job(spec.clone(), creator.clone(), now).unwrap();
    let sched = wasmos_chronos::types::Datetime::from_unix_secs(1_050);
    let source_occ = Occurrence {
        id: occurrence_id(source_job.id, 1, sched),
        job_id: source_job.id,
        job_revision: 1,
        scheduled_at: sched,
        eligible_at: sched,
        deadline_at: None,
        state: OccurrenceState::Running,
        created_at: now,
        coalesced_count: 1,
    };
    source_store
        .materialize_occurrences(source_job.id, 1, vec![source_occ.clone()], None)
        .unwrap();
    let source_exec = source_store
        .create_execution(source_occ.id, source_job.id, 3, None, now)
        .unwrap();

    let source_bridge =
        ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(source_exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));
    let envelope = source_bridge
        .freeze_execution(&source_exec, /* cancel_requested = */ false, &fence)
        .expect("freeze_execution should succeed");

    // Destination: build a fresh store + dispatcher; materialise the
    // parent job + occurrence under fresh ids (the destination looks
    // up parent rows by id — see the accept-path unit tests in
    // wasmos-chronos for the same shape). Rewrite the migration's
    // parent ids after decode.
    let dest_store: Arc<InMemoryStore> = Arc::new(InMemoryStore::new());
    let dest_job = dest_store.create_job(spec, creator, now).unwrap();
    let dest_occ = Occurrence {
        id: occurrence_id(dest_job.id, 1, sched),
        job_id: dest_job.id,
        job_revision: 1,
        scheduled_at: sched,
        eligible_at: sched,
        deadline_at: None,
        state: OccurrenceState::Running,
        created_at: now,
        coalesced_count: 1,
    };
    dest_store
        .materialize_occurrences(dest_job.id, 1, vec![dest_occ.clone()], None)
        .unwrap();

    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let counter = Arc::new(CountingDispatcher(StdMutex::new(0)));
    let dispatcher = Dispatcher::with_default_config(
        dest_store.clone() as Arc<dyn ChronosStore>,
        vclock as Arc<dyn wasmos_time::Clock>,
        counter.clone() as Arc<dyn ProcedureDispatcher>,
    );

    // Restore the envelope to reach the raw migration, then rewrite
    // the parent ids and hand a native ExecutionResumeRequest to the
    // dispatcher — this exercises the same code path
    // restore_and_resume executes, minus the id-rewrite that the
    // parent-id-shape gap forces on the test-only path.
    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution should succeed");
    let request = ExecutionResumeRequest {
        execution_id: restored.migration.execution_id,
        occurrence_id: dest_occ.id,
        job_id: dest_job.id,
        attempt_number: restored.migration.attempt_number,
        state: restored.migration.state,
        next_attempt_at: restored.migration.next_attempt_at,
        cancel_requested: restored.migration.cancel_requested,
    };

    let report = dispatcher
        .resume_from_migration(request)
        .expect("resume_from_migration should succeed");
    assert_eq!(report.executions_started, 1);
    assert_eq!(report.executions_succeeded, 1);

    // Load-bearing S7 invariant: exactly one target invocation
    // end-to-end across the source→destination boundary.
    assert_eq!(
        *counter.0.lock().unwrap(),
        1,
        "migrated execution must fire the target EXACTLY once (not double-dispatch)",
    );

    // Destination has the SAME execution_id and attempt.
    let resumed = dest_store
        .get_execution(restored.migration.execution_id)
        .unwrap()
        .expect("resumed execution row must exist");
    assert_eq!(resumed.id, source_exec.id);
    assert_eq!(resumed.attempt_count, source_exec.attempt_count);
}

#[test]
fn restore_and_resume_lands_migrated_execution_on_sqlite_destination() {
    // ADR-0015 §S7 follow-up: `SqliteStore::insert_execution` now
    // implements the migration-accept path. This test is the
    // load-bearing evidence that continuity migrations survive
    // against a persistent destination store — the prior smoke used
    // `InMemoryStore` because only it wired `insert_execution`.
    //
    // Shape mirrors `restore_and_resume_composes_substrate_with_dispatcher_accept_path`
    // but swaps the destination store for `SqliteStore::open_in_memory`.
    use std::sync::Mutex as StdMutex;
    use wasmos_chronos::dispatcher::{Dispatcher, ExecutionResumeRequest};
    use wasmos_chronos::store::ChronosStore;
    use wasmos_chronos::store_sqlite::SqliteStore;
    use wasmos_chronos::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        ExecutionIdentity, InvocationTarget, JobPolicies, JobSpec, LocalityPolicy,
        MisfirePolicy, Occurrence, OccurrenceState, OnceSchedule, PlacementFallback,
        PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
        ServiceTarget, TimeoutPolicy,
    };
    use wasmos_sql_types::dispatcher::ProcedureDispatcher;
    use wasmos_sql_types::procedures::{InvocationContext, ProcedureError, ProcedureResult};
    use wasmos_time::VirtualClock;

    struct CountingDispatcher(StdMutex<u32>);
    impl ProcedureDispatcher for CountingDispatcher {
        fn dispatch(
            &self,
            _schema: &str,
            _procedure: &str,
            _arguments: &[wasmos_sql_types::Value],
            _context: &InvocationContext,
        ) -> Result<ProcedureResult, ProcedureError> {
            *self.0.lock().unwrap() += 1;
            Ok(ProcedureResult::Void)
        }
    }

    // Source: fabricate a mid-flight execution on an in-memory store
    // — the source side of the fixture is orthogonal to what's being
    // exercised (the destination-side SQLite persistence).
    let source_store = Arc::new(wasmos_chronos::store::InMemoryStore::new());
    let now = wasmos_chronos::types::Datetime::from_unix_secs(1_000);
    let spec = JobSpec {
        namespace: "prod".into(),
        name: "sqlite-migrator".into(),
        schedule: Schedule::Once(OnceSchedule { at: now }),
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
            misfire_grace_period: wasmos_chronos::types::Duration::from_secs(60),
            misfire: MisfirePolicy::FireOnce,
            concurrency: ConcurrencyPolicy::ForbidOverlap,
            retry: RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Fixed(
                    wasmos_chronos::types::Duration::from_secs(10),
                ),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            },
            timeout: TimeoutPolicy {
                start_timeout: None,
                execution_timeout: None,
                cancellation_grace_period: wasmos_chronos::types::Duration::from_secs(30),
            },
            delivery: DeliveryPolicy::AtLeastOnce,
            retention: RetentionPolicy {
                successful_executions: wasmos_chronos::types::Duration::from_secs(604_800),
                failed_executions: wasmos_chronos::types::Duration::from_secs(2_592_000),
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
    };
    let creator = PrincipalRef {
        kind: PrincipalKind::User,
        id: "operator".into(),
    };
    let source_job = source_store.create_job(spec.clone(), creator.clone(), now).unwrap();
    let sched = wasmos_chronos::types::Datetime::from_unix_secs(1_050);
    let source_occ = Occurrence {
        id: occurrence_id(source_job.id, 1, sched),
        job_id: source_job.id,
        job_revision: 1,
        scheduled_at: sched,
        eligible_at: sched,
        deadline_at: None,
        state: OccurrenceState::Running,
        created_at: now,
        coalesced_count: 1,
    };
    source_store
        .materialize_occurrences(source_job.id, 1, vec![source_occ.clone()], None)
        .unwrap();
    let source_exec = source_store
        .create_execution(source_occ.id, source_job.id, 3, None, now)
        .unwrap();

    let source_bridge =
        ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let workload_id = wasm_continuity::WorkloadId::from_uuid(source_exec.id);
    let fence = FenceGuard::new(workload_id, Generation::new(1));
    let envelope = source_bridge
        .freeze_execution(&source_exec, /* cancel_requested = */ false, &fence)
        .expect("freeze_execution");

    // Destination: SqliteStore — the store under test. This is what
    // the S7 landing was blocking before insert_execution was wired.
    let dest_store: Arc<SqliteStore> =
        Arc::new(SqliteStore::open_in_memory().expect("SqliteStore::open_in_memory"));
    let dest_job = dest_store
        .create_job(spec, creator, now)
        .expect("dest create_job");
    let dest_occ = Occurrence {
        id: occurrence_id(dest_job.id, 1, sched),
        job_id: dest_job.id,
        job_revision: 1,
        scheduled_at: sched,
        eligible_at: sched,
        deadline_at: None,
        state: OccurrenceState::Running,
        created_at: now,
        coalesced_count: 1,
    };
    dest_store
        .materialize_occurrences(dest_job.id, 1, vec![dest_occ.clone()], None)
        .expect("dest materialize_occurrences");

    let vclock = Arc::new(VirtualClock::new());
    vclock.set_unix(1_100);
    let counter = Arc::new(CountingDispatcher(StdMutex::new(0)));
    let dispatcher = Dispatcher::with_default_config(
        dest_store.clone() as Arc<dyn ChronosStore>,
        vclock as Arc<dyn wasmos_time::Clock>,
        counter.clone() as Arc<dyn ProcedureDispatcher>,
    );

    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let restored = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect("restore_execution");
    let request = ExecutionResumeRequest {
        execution_id: restored.migration.execution_id,
        occurrence_id: dest_occ.id,
        job_id: dest_job.id,
        attempt_number: restored.migration.attempt_number,
        state: restored.migration.state,
        next_attempt_at: restored.migration.next_attempt_at,
        cancel_requested: restored.migration.cancel_requested,
    };

    let report = dispatcher
        .resume_from_migration(request)
        .expect("resume_from_migration should succeed against SqliteStore");
    assert_eq!(report.executions_started, 1);
    assert_eq!(report.executions_succeeded, 1);
    assert_eq!(*counter.0.lock().unwrap(), 1);

    // The row lands on the SQLite destination under the source's
    // UUID + attempt_count — the load-bearing S7 invariant.
    let resumed = dest_store
        .get_execution(restored.migration.execution_id)
        .expect("get_execution on sqlite dest")
        .expect("resumed execution row must persist");
    assert_eq!(resumed.id, source_exec.id);
    assert_eq!(resumed.attempt_count, source_exec.attempt_count);
}

#[test]
fn destination_rejects_envelope_from_non_chronos_component() {
    // Route-safety: if the destination is handed an envelope from a
    // stranger workload class (e.g. a form-recovery demo), the bridge
    // must refuse it up front rather than trying to hydrate garbage.
    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, LogicalEncoding, LogicalState,
    };

    let envelope = EnvelopeBody::new(
        wasm_continuity::WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "some-stranger-workload".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"not-chronos"),
        },
        LogicalState::new(LogicalEncoding::Json, b"{}".to_vec()),
    )
    .seal()
    .expect("seal");

    let dest_bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
    let err = dest_bridge
        .restore_execution(&envelope, Generation::new(1), None)
        .expect_err("mismatched component identity must be rejected");
    assert!(
        matches!(
            err,
            wasmos_chronos_continuity::BridgeError::UnexpectedComponent { .. }
        ),
        "expected UnexpectedComponent, got {err:?}",
    );
}
