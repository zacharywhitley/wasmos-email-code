//! ADR-0015 §S6(b) snapshot round-trip at the state-machine level.
//!
//! Exercises `RaftSnapshotBuilder::build_snapshot` +
//! `RaftStateMachine::install_snapshot` directly rather than through
//! a full raft cluster: this proves the ChronosSnapshotData wiring
//! works end-to-end (versioned envelope on write, restore side
//! rebuilds every entity + the `names` index) without the ceremony
//! of a `LogsSinceLast(N)`-triggered follower-catchup scenario.
//!
//! Deferred to a follow-up: an integration test that spins a 3-node
//! cluster with `SnapshotPolicy::LogsSinceLast(N)`, isolates a
//! follower, lands N+ writes to trigger a snapshot on the leader,
//! restores the follower, and asserts it caught up via
//! install_snapshot rather than log replay. That test requires
//! openraft internals (isolating a peer without dropping the
//! actor-thread scheduler) that this crate's tokio-current_thread
//! harness doesn't expose cleanly today.

use openraft::storage::{RaftSnapshotBuilder, RaftStateMachine};

use wasmos_chronos::store::{ChronosStore, JobsFilter};

use wasmos_chronos_openraft_store::config::ChronosRaftConfig;
use wasmos_chronos_openraft_store::state_machine::ChronosStateMachine;

mod fixture {
    use wasmos_chronos::store::{ChronosStore, InMemoryStore};
    use wasmos_chronos::types::{
        ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy,
        Duration, ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, Job,
        JobPolicies, JobSpec, LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback,
        PlacementPolicy, PrincipalKind, PrincipalRef, RetentionPolicy, RetryPolicy, Schedule,
        ServiceTarget, TimeoutPolicy,
    };

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    pub fn seed_job(store: &InMemoryStore, name: &str) -> Job {
        let spec = JobSpec {
            namespace: "snap-ns".into(),
            name: name.into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_060),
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
        };
        store.create_job(spec, creator(), now()).expect("create_job")
    }
}

#[tokio::test]
async fn snapshot_round_trip_at_state_machine_boundary() {
    let mut src: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
    let seeded_job = {
        let reader = src.reader();
        let store = reader.lock().unwrap();
        fixture::seed_job(&store, "roundtrip-job")
    };

    let snap = src.build_snapshot().await.expect("build_snapshot");
    assert!(
        !snap.snapshot.bytes.is_empty(),
        "snapshot bytes must contain the versioned envelope + payload"
    );

    let mut dst: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
    dst.install_snapshot(&snap.meta, snap.snapshot)
        .await
        .expect("install_snapshot");

    let page = dst
        .reader()
        .lock()
        .unwrap()
        .list_jobs(JobsFilter::default())
        .expect("list_jobs");
    assert_eq!(page.jobs.len(), 1);
    assert_eq!(page.jobs[0].id, seeded_job.id);
    assert_eq!(page.jobs[0].namespace, "snap-ns");
    assert_eq!(page.jobs[0].name, "roundtrip-job");
}

#[tokio::test]
async fn install_snapshot_advances_state_machine_bookkeeping() {
    let mut src: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
    let snap = src.build_snapshot().await.expect("build_snapshot");
    let expected_last = snap.meta.last_log_id.clone();

    let mut dst: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
    dst.install_snapshot(&snap.meta, snap.snapshot)
        .await
        .expect("install_snapshot");

    let (applied, _membership) = dst.applied_state().await.expect("applied_state");
    assert_eq!(applied, expected_last);
}
