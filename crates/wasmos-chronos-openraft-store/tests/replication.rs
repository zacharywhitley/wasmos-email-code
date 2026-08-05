//! Smoke test — a 3-node in-process Chronos raft cluster.
//!
//! Scenarios:
//!
//! 1. Boot 3 nodes wired by [`InProcessNetwork`]. Wait for a leader.
//! 2. Land a `CreateJob` mutation via `raft.client_write` on the leader.
//!    Assert the job appears on all 3 replicas' local state machines.
//! 3. Shut the leader's raft node down. Wait for the remaining two
//!    nodes to elect a new leader.
//! 4. Land a second `CreateJob` on the new leader. Assert the first
//!    job is still visible on both surviving replicas AND the second
//!    job appears too — i.e. the second leader did not re-dispatch
//!    the first leader's already-committed occurrences (that would
//!    manifest as duplicate execution rows keyed off the deterministic
//!    occurrence-id; we assert the invariant at the job-count level
//!    which is sufficient for this smoke).
//!
//! # Why the clippy allow-list?
//!
//! - `arc_with_non_send_sync`: `NodeRegistry` demands `Arc<Raft<C>>`
//!   at its API boundary. Under single-threaded openraft the `Raft`
//!   is `!Send`; the `Arc` still gives us shared ownership within
//!   the LocalSet, which is what we want. Rewriting the registry to
//!   take `Rc` is a follow-up in the sibling openraft-wasm repo.
//! - `manual_assert`, `cast_possible_truncation`: cosmetic pedantic
//!   nits inside a smoke test.
#![allow(clippy::arc_with_non_send_sync)]
#![allow(clippy::manual_assert)]
#![allow(clippy::cast_possible_truncation)]
//!
//! Why one LocalSet with 3 raft nodes: the workspace `single-threaded`
//! openraft build makes `Raft<C>` handles `!Send` (they hold
//! `Rc<RefCell<..>>` internally), and [`NodeRegistry`] uses `Rc` so
//! all 3 nodes must live on the same task-local runtime. The
//! actor-thread wrapper `OpenRaftChronosStore` is what closes this
//! into a `Send + Sync` `ChronosStore` for production Chronos wiring;
//! this smoke exercises the raft-side layer directly.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use openraft::async_runtime::watch::WatchReceiver;
use openraft::{BasicNode, Config, Raft, ServerState, SnapshotPolicy};

use wasmos_chronos::leader::LeaderView;
use wasmos_chronos::planner::{Planner, PlannerReport};
use wasmos_chronos::store::{ChronosStore, InMemoryStore};
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration as CDur,
    ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobSpec, LocalityPolicy,
    MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef,
    RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
};

use wasmos_chronos_openraft_store::{
    ChronosMutation, ChronosRaftConfig, ChronosStateMachine, ChronosStateReader, InProcessNetwork,
    MemLogStorage, NodeRegistry,
};

// ---------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------

fn sample_spec(name: &str) -> JobSpec {
    JobSpec {
        namespace: "smoke".into(),
        name: name.into(),
        schedule: Schedule::Once(OnceSchedule {
            at: Datetime::from_unix_secs(1_900_000_000),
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
        policies: wasmos_chronos::types::JobPolicies {
            misfire_grace_period: CDur::from_secs(60),
            misfire: MisfirePolicy::FireOnce,
            concurrency: ConcurrencyPolicy::ForbidOverlap,
            retry: RetryPolicy {
                maximum_attempts: 3,
                backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                    initial_delay: CDur::from_secs(1),
                    multiplier: 2.0,
                    maximum_delay: CDur::from_secs(300),
                    jitter: JitterPolicy::Full,
                }),
                retryable_errors: vec!["*".into()],
                non_retryable_errors: vec![],
            },
            timeout: TimeoutPolicy {
                start_timeout: Some(CDur::from_secs(30)),
                execution_timeout: Some(CDur::from_secs(600)),
                cancellation_grace_period: CDur::from_secs(30),
            },
            delivery: DeliveryPolicy::AtLeastOnce,
            retention: RetentionPolicy {
                successful_executions: CDur::from_secs(604_800),
                failed_executions: CDur::from_secs(2_592_000),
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

fn now() -> Datetime {
    Datetime::from_unix_secs(1_900_000_000)
}

fn creator() -> PrincipalRef {
    PrincipalRef {
        kind: PrincipalKind::User,
        id: "smoke".into(),
    }
}

struct SpawnedNode {
    id: u64,
    raft: Arc<Raft<ChronosRaftConfig>>,
    reader: ChronosStateReader,
    /// Mirror of this node's raft `ServerState == Leader` bit,
    /// updated by [`refresh_leader_flags`] between phases. Wrapped
    /// in a [`SyncedLeaderView`] to satisfy
    /// [`wasmos_chronos::leader::LeaderView`] — the raft handle
    /// itself is `!Send` under the workspace's single-threaded
    /// openraft build, so the trait-object handoff has to go through
    /// an atomic. In production the equivalent atomic lives inside
    /// `OpenRaftChronosStore` and is updated from a `WatchReceiver`
    /// on the actor thread; the test mirrors that shape
    /// out-of-band because the smoke drives raft directly (see the
    /// module docstring on why one LocalSet hosts all 3 nodes).
    leader_flag: Arc<AtomicBool>,
}

/// [`LeaderView`] backed by a shared atomic bit. Mirrors
/// `OpenRaftChronosStore`'s internal `OpenRaftLeaderView` — a real
/// deployment gets one for free from
/// [`wasmos_chronos_openraft_store::openraft_leader_view`], but this
/// smoke drives raft directly (no actor-thread wrapper) so we assemble
/// one out-of-band. The behavioral contract (planner tick gates on
/// `is_leader()`) is identical.
struct SyncedLeaderView(Arc<AtomicBool>);

impl LeaderView for SyncedLeaderView {
    fn is_leader(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Refresh every node's `leader_flag` from its current raft metrics
/// snapshot. The smoke calls this between phases (initial election,
/// post-failover) rather than watching metrics continuously —
/// simpler assertion shape, and the phase boundaries are the only
/// points where correctness depends on the flag.
fn refresh_leader_flags(nodes: &[SpawnedNode]) {
    for n in nodes {
        let leader = matches!(
            n.raft.metrics().borrow_watched().state,
            ServerState::Leader,
        );
        n.leader_flag.store(leader, Ordering::Release);
    }
}

async fn build_cluster(n: u64) -> (Vec<SpawnedNode>, Rc<NodeRegistry<ChronosRaftConfig>>) {
    let config = Config {
        cluster_name: "chronos-openraft-smoke".into(),
        heartbeat_interval: 50,
        election_timeout_min: 150,
        election_timeout_max: 300,
        snapshot_policy: SnapshotPolicy::Never,
        ..Default::default()
    };
    let config = Arc::new(config.validate().expect("valid raft config"));

    let registry: Rc<NodeRegistry<ChronosRaftConfig>> = NodeRegistry::new();
    let mut nodes: Vec<SpawnedNode> = Vec::with_capacity(n as usize);
    let mut members: BTreeMap<u64, BasicNode> = BTreeMap::new();

    for i in 1..=n {
        let sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
        let reader = sm.reader();
        let log = MemLogStorage::<ChronosRaftConfig>::new();
        let network = InProcessNetwork::<ChronosRaftConfig>::new(Rc::clone(&registry));

        let raft = Raft::new(i, Arc::clone(&config), network, log, sm)
            .await
            .expect("Raft::new");
        let raft = Arc::new(raft);
        registry.register(i, Arc::clone(&raft));
        members.insert(i, BasicNode::default());
        nodes.push(SpawnedNode {
            id: i,
            raft,
            reader,
            leader_flag: Arc::new(AtomicBool::new(false)),
        });
    }

    nodes[0]
        .raft
        .initialize(members)
        .await
        .expect("cluster initialize");

    // Wait for node 1's metrics to observe a leader.
    nodes[0]
        .raft
        .wait(Some(Duration::from_secs(5)))
        .metrics(
            |m| m.current_leader.is_some(),
            "smoke: wait for initial leader",
        )
        .await
        .expect("initial leader elected");

    (nodes, registry)
}

fn current_leader(nodes: &[SpawnedNode]) -> Option<&SpawnedNode> {
    for n in nodes {
        let metrics = n.raft.metrics().borrow_watched().clone();
        if let Some(lid) = metrics.current_leader {
            return nodes.iter().find(|c| c.id == lid);
        }
    }
    None
}

async fn wait_replicated_job_count(reader: &ChronosStateReader, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let page = reader
            .lock()
            .unwrap()
            .list_jobs(wasmos_chronos::store::JobsFilter::default())
            .expect("list_jobs");
        if page.jobs.len() >= count {
            return;
        }
        if std::time::Instant::now() > deadline {
            panic!(
                "timeout waiting for follower to observe {count} jobs; saw {}",
                page.jobs.len()
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ---------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------

#[test]
fn three_node_cluster_replicates_and_survives_leader_failover() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current_thread runtime");
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        // ------------------------------------------------------
        // Scenario 1: 3-node bringup, elect a leader.
        // ------------------------------------------------------
        let (nodes, registry) = build_cluster(3).await;
        let leader = current_leader(&nodes).expect("initial leader");
        eprintln!("smoke: initial leader = node {}", leader.id);

        // ------------------------------------------------------
        // Scenario 2: create-job on the leader replicates to all 3.
        // ------------------------------------------------------
        let mutation1 = wasmos_chronos_openraft_store::ChronosMutation::CreateJob {
            spec: sample_spec("alpha"),
            created_by: creator(),
            now: now(),
        };
        let resp = leader
            .raft
            .client_write(mutation1)
            .await
            .expect("client_write alpha");
        eprintln!("smoke: alpha committed, data = {:?}", resp.data);

        for n in &nodes {
            wait_replicated_job_count(&n.reader, 1).await;
            let page = n
                .reader
                .lock()
                .unwrap()
                .list_jobs(wasmos_chronos::store::JobsFilter::default())
                .unwrap();
            assert_eq!(page.jobs.len(), 1, "node {} sees alpha", n.id);
            assert_eq!(page.jobs[0].name, "alpha");
        }
        eprintln!("smoke: alpha replicated to all 3 nodes");

        // ------------------------------------------------------
        // Scenario 3: kill the leader, wait for a new leader.
        // ------------------------------------------------------
        let dead_id = leader.id;
        leader
            .raft
            .shutdown()
            .await
            .expect("shutdown old leader");
        registry.remove(&dead_id);
        eprintln!("smoke: killed leader node {dead_id}");

        // Poll the surviving nodes' metrics for a fresh leader
        // whose id != dead_id.
        let survivors: Vec<&SpawnedNode> =
            nodes.iter().filter(|n| n.id != dead_id).collect();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let new_leader = loop {
            if let Some(l) = survivors
                .iter()
                .find(|n| {
                    let m = n.raft.metrics().borrow_watched().clone();
                    matches!(m.state, ServerState::Leader)
                })
                .copied()
            {
                break l;
            }
            if std::time::Instant::now() > deadline {
                panic!(
                    "no new leader elected within 10s after killing node {dead_id}"
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_ne!(new_leader.id, dead_id, "new leader differs from dead one");
        eprintln!("smoke: new leader = node {}", new_leader.id);

        // ------------------------------------------------------
        // Scenario 4: second create-job on the new leader — no
        // duplicate-dispatch invariant.
        //
        // The invariant we're checking: after failover, the new
        // leader does NOT re-emit the first leader's already-
        // committed mutation. If it did, alpha would appear twice
        // (or the store would reject a duplicate `(namespace,
        // name)` with Conflict). We assert the survivors end up
        // with exactly 2 jobs — alpha (from before failover) + beta
        // (from after failover) — proving both invariants.
        // ------------------------------------------------------
        let mutation2 = wasmos_chronos_openraft_store::ChronosMutation::CreateJob {
            spec: sample_spec("beta"),
            created_by: creator(),
            now: now(),
        };
        let resp2 = new_leader
            .raft
            .client_write(mutation2)
            .await
            .expect("client_write beta");
        eprintln!("smoke: beta committed, data = {:?}", resp2.data);

        for n in &survivors {
            wait_replicated_job_count(&n.reader, 2).await;
            let page = n
                .reader
                .lock()
                .unwrap()
                .list_jobs(wasmos_chronos::store::JobsFilter::default())
                .unwrap();
            let names: Vec<&str> = page.jobs.iter().map(|j| j.name.as_str()).collect();
            assert_eq!(names.len(), 2, "node {} sees exactly 2 jobs", n.id);
            assert!(names.contains(&"alpha"), "node {} still has alpha", n.id);
            assert!(names.contains(&"beta"), "node {} sees beta", n.id);
        }
        eprintln!("smoke: no duplicate dispatch after failover");

        // ------------------------------------------------------
        // Scenario 5 — ADR-0015 §S6(a): leader-view-gated planner
        // ticks.
        //
        // Behavioral contract: a follower's `Planner::tick` reads
        // `LeaderView::is_leader()`, sees `false`, and short-circuits
        // with a default `PlannerReport` before touching the store —
        // eliminating the wasted `Conflict("not leader")` write the
        // raft actor would otherwise reject on every planner period.
        //
        // Test shape (matches the smoke's raft-direct discipline
        // rather than spinning up an `OpenRaftChronosStore`
        // actor-thread — that path is exercised by the crate's unit
        // tests around `openraft_leader_view` and by
        // `wasmos-chronos`'s own planner tests):
        //   - Refresh each node's `leader_flag` from its current
        //     raft metrics.
        //   - For each surviving node, build a Planner backed by a
        //     fresh in-memory store + a `SyncedLeaderView` over the
        //     node's flag, seed one job that WOULD materialize on a
        //     leader tick, and drive one tick.
        //   - Assert: the new leader's planner returns a non-default
        //     report (job scanned + occurrence materialized); the
        //     follower's planner returns exactly the default report
        //     (no scan, no materialize, no writes).
        // ------------------------------------------------------
        refresh_leader_flags(&nodes);
        // The killed node's flag stays `false` — refresh_leader_flags
        // simply doesn't touch it because we already shut it down and
        // its raft never observes another metric. This models the
        // "killed-then-replaced-node no-ops until it becomes leader
        // again" half of the acceptance criterion: the flag is
        // authoritative, and a returning node whose flag hasn't been
        // flipped back cannot materialize.

        let leader_view_clock: Arc<dyn wasmos_time::Clock> = Arc::new(wasmos_time::SystemClock);

        // Fixture: a job whose `next_fire_at` is in the immediate
        // past so any leader planner tick materializes at least one
        // occurrence.
        let seed_job_spec = sample_spec("gate-fixture");
        let seed_created = Datetime::from_unix_secs(1);
        let seed_next_fire = Datetime::from_unix_secs(2);

        for n in &survivors {
            let is_new_leader = n.id == new_leader.id;
            let flag_snapshot = n.leader_flag.load(Ordering::Acquire);
            assert_eq!(
                flag_snapshot, is_new_leader,
                "node {} leader_flag mismatch: flag={} is_new_leader={}",
                n.id, flag_snapshot, is_new_leader,
            );

            // Fresh per-node store — we're gating on the *view*, so
            // pointing every planner at a private store isolates the
            // assertion to the gate itself (writes route locally,
            // no raft path).
            let local_store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
            let created = local_store
                .create_job(seed_job_spec.clone(), creator(), seed_created)
                .expect("create_job on local store");
            // Bootstrap next_fire_at so scan_due_jobs sees it.
            local_store
                .materialize_occurrences(
                    created.id,
                    created.revision,
                    vec![],
                    Some(seed_next_fire),
                )
                .expect("bootstrap next_fire_at");

            let view: Arc<dyn LeaderView> =
                Arc::new(SyncedLeaderView(Arc::clone(&n.leader_flag)));
            let planner = Planner::with_default_config(
                Arc::clone(&local_store),
                Arc::clone(&leader_view_clock),
            )
            .with_leader_view_slot(wasmos_chronos::leader::new_leader_view_slot(view));

            let report = planner.tick().expect("planner tick");

            if is_new_leader {
                assert!(
                    report.jobs_scanned >= 1,
                    "new leader node {} planner tick must scan due jobs; report = {:?}",
                    n.id,
                    report,
                );
                assert!(
                    report.occurrences_materialized >= 1,
                    "new leader node {} planner tick must materialize occurrences; report = {:?}",
                    n.id,
                    report,
                );
                eprintln!(
                    "smoke: new leader node {} planner tick materialized {} occurrence(s)",
                    n.id, report.occurrences_materialized,
                );
            } else {
                assert_eq!(
                    report,
                    PlannerReport::default(),
                    "follower node {} planner tick must return default report (no writes); got {:?}",
                    n.id,
                    report,
                );
                // Additionally: the follower's store must be
                // observably unchanged — the seed job's
                // next_fire_at was set to `seed_next_fire` and must
                // still be there after the gated tick.
                let job_after = local_store
                    .get_job(created.id)
                    .expect("get_job")
                    .expect("job present");
                assert_eq!(
                    job_after.next_fire_at,
                    Some(seed_next_fire),
                    "follower node {} planner must not advance next_fire_at",
                    n.id,
                );
                eprintln!("smoke: follower node {} planner tick no-op'd as expected", n.id);
            }
        }
        eprintln!("smoke: leader-view gate correctly steered planner ticks post-failover");

        // Clean shutdown of remaining nodes.
        for n in &survivors {
            let _ = n.raft.shutdown().await;
        }
    });
}

// ---------------------------------------------------------------------
// ADR-0015 §S7 insert_execution replication smoke
// ---------------------------------------------------------------------

/// Wait until every node's local state machine has hydrated the given
/// execution id. Times out after 3s.
async fn wait_execution_replicated(reader: &ChronosStateReader, id: uuid::Uuid) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let seen = reader
            .lock()
            .unwrap()
            .get_execution(id)
            .expect("get_execution")
            .is_some();
        if seen {
            return;
        }
        if std::time::Instant::now() > deadline {
            panic!("timeout waiting for execution {id} to replicate to follower");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn insert_execution_replicates_to_all_nodes_with_same_uuid() {
    // Load-bearing invariant for the ADR-0015 §S7 continuity-migration
    // accept path: `insert_execution` must (a) commit through Raft
    // like every other write and (b) preserve the SUPPLIED
    // `execution_id` verbatim on every replica. If the mutation
    // minted a fresh UUID at apply time (or landed on the leader
    // only), a migrated execution would either double-dispatch or
    // silently regress to a fresh row after failover — exactly the
    // shape the S7 invariant forbids.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current_thread runtime");
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let (nodes, _registry) = build_cluster(3).await;
        let leader = current_leader(&nodes).expect("initial leader");
        eprintln!("insert_execution smoke: initial leader = node {}", leader.id);

        // Craft a migration-shaped Execution with a distinctive UUID
        // + attempt_count so the assertions can't be satisfied by a
        // freshly-minted row.
        let migrated_id = uuid::Uuid::now_v7();
        let occ_id = uuid::Uuid::now_v7();
        let job_id = uuid::Uuid::now_v7();
        let exec = wasmos_chronos::types::Execution {
            id: migrated_id,
            occurrence_id: occ_id,
            job_id,
            state: wasmos_chronos::types::ExecutionState::Pending,
            attempt_count: 7,
            assigned_worker: None,
            claim_id: None,
            started_at: None,
            completed_at: None,
            next_attempt_at: Some(Datetime::from_unix_secs(1_800_000_500)),
            result: None,
        };

        let mutation = ChronosMutation::InsertExecution { exec: exec.clone() };
        let resp = leader
            .raft
            .client_write(mutation)
            .await
            .expect("client_write InsertExecution");
        eprintln!(
            "insert_execution smoke: committed via node {}, data = {:?}",
            leader.id, resp.data,
        );

        // Every replica hydrates the row under the SAME UUID.
        for n in &nodes {
            wait_execution_replicated(&n.reader, migrated_id).await;
            let fetched = n
                .reader
                .lock()
                .unwrap()
                .get_execution(migrated_id)
                .expect("get_execution")
                .expect("execution row must exist on replica");
            assert_eq!(fetched.id, migrated_id, "node {}: id must be verbatim", n.id);
            assert_eq!(
                fetched.attempt_count, exec.attempt_count,
                "node {}: attempt_count must be preserved", n.id,
            );
            assert_eq!(fetched.occurrence_id, occ_id);
            assert_eq!(fetched.job_id, job_id);
            assert_eq!(fetched.state, exec.state);
            assert_eq!(fetched.next_attempt_at, exec.next_attempt_at);
        }
        eprintln!("insert_execution smoke: execution replicated to all 3 nodes");

        // Duplicate delivery: a second InsertExecution with the SAME
        // Execution must return AlreadyExists rather than fail with a
        // PK violation surfacing to the caller. This is the shape
        // `Dispatcher::resume_from_migration` relies on for
        // idempotent re-delivery.
        let dup_mutation = ChronosMutation::InsertExecution { exec: exec.clone() };
        let dup_resp = leader
            .raft
            .client_write(dup_mutation)
            .await
            .expect("client_write dup InsertExecution");
        match dup_resp.data {
            wasmos_chronos_openraft_store::ChronosResponse::Insert(Ok(
                wasmos_chronos::store::InsertResult::AlreadyExists,
            )) => {}
            other => panic!(
                "duplicate InsertExecution should return AlreadyExists; got {other:?}",
            ),
        }
        eprintln!("insert_execution smoke: duplicate delivery is idempotent");

        for n in &nodes {
            let _ = n.raft.shutdown().await;
        }
    });
}
