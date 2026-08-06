//! On-disk log storage integration test — ADR-0015 §S6 follow-up (d).
//!
//! Same 3-node in-process cluster shape as
//! [`tests/replication.rs`](./replication.rs), but every node's raft
//! log lives in an [`openraft_wasm_storage_disk::DiskLogStorage`]
//! backed by a fresh `tempfile::TempDir`. Proves:
//!
//! 1. `DiskLogStorage` slots into `Raft::new` under `ChronosRaftConfig`
//!    unchanged — no trait bound surprises.
//! 2. A killed leader's replacement can rejoin under the SAME disk
//!    path with a fresh `Raft::new(...)` handle and pick up the
//!    persisted log. Every mutation committed before the crash is
//!    still visible after re-open.
//! 3. `create_job` mutations replicate over the disk-backed log the
//!    same way they do over `MemLogStorage` — same
//!    `ChronosMutation::CreateJob` shape.
//!
//! # Runtime shape
//!
//! One `tokio::task::LocalSet` hosts all three nodes (workspace
//! `single-threaded` openraft — `Raft<C>` handles are `!Send`, and
//! `NodeRegistry` uses `Rc`). Same discipline as `tests/replication.rs`.

#![allow(clippy::arc_with_non_send_sync)]
#![allow(clippy::manual_assert)]
#![allow(clippy::cast_possible_truncation)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use openraft::async_runtime::watch::WatchReceiver;
use openraft::{BasicNode, Config, Raft, ServerState, SnapshotPolicy};

use wasmos_chronos::store::{ChronosStore, JobsFilter};
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration as CDur,
    ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobSpec, LocalityPolicy,
    MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef,
    RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
};

use wasmos_chronos_openraft_store::{
    ChronosMutation, ChronosRaftConfig, ChronosStateMachine, ChronosStateReader, DiskLogStorage,
    InProcessNetwork, NodeRegistry,
};

// ---------------------------------------------------------------------
// Fixture helpers — cloned from tests/replication.rs so the two tests
// evolve independently. Kept small.
// ---------------------------------------------------------------------

fn sample_spec(name: &str) -> JobSpec {
    JobSpec {
        namespace: "disk-smoke".into(),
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
        id: "disk-smoke".into(),
    }
}

/// Per-node bookkeeping — same shape as `tests/replication.rs`
/// `SpawnedNode`, plus the disk path so a restart can re-open at the
/// same location. Note: the [`tempfile::TempDir`] guard lives OUTSIDE
/// this struct (owned by the test scope) — dropping a `DiskNode`
/// when its owner retains-out (e.g. after the leader is killed) must
/// NOT delete the underlying disk data, or the restart-at-same-path
/// assertion has nothing to re-open.
struct DiskNode {
    id: u64,
    raft: Arc<Raft<ChronosRaftConfig>>,
    reader: ChronosStateReader,
    /// The redb file backing this node's raft log.
    log_path: PathBuf,
}

fn cluster_config() -> Arc<Config> {
    let config = Config {
        cluster_name: "chronos-openraft-disk-smoke".into(),
        heartbeat_interval: 50,
        election_timeout_min: 200,
        election_timeout_max: 500,
        snapshot_policy: SnapshotPolicy::Never,
        ..Default::default()
    };
    Arc::new(config.validate().expect("valid raft config"))
}

async fn build_cluster(
    n: u64,
    dirs: &[tempfile::TempDir],
) -> (Vec<DiskNode>, Rc<NodeRegistry<ChronosRaftConfig>>) {
    assert_eq!(dirs.len(), n as usize, "one TempDir per node");
    let config = cluster_config();
    let registry: Rc<NodeRegistry<ChronosRaftConfig>> = NodeRegistry::new();
    let mut nodes: Vec<DiskNode> = Vec::with_capacity(n as usize);
    let mut members: BTreeMap<u64, BasicNode> = BTreeMap::new();

    for i in 1..=n {
        let log_path = dirs[(i - 1) as usize]
            .path()
            .join(format!("node-{i}-raft.redb"));

        let sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
        let reader = sm.reader();
        let log = DiskLogStorage::open(&log_path).expect("open disk log");
        let network = InProcessNetwork::<ChronosRaftConfig>::new(Rc::clone(&registry));

        let raft = Raft::new(i, Arc::clone(&config), network, log, sm)
            .await
            .expect("Raft::new");
        let raft = Arc::new(raft);
        registry.register(i, Arc::clone(&raft));
        members.insert(i, BasicNode::default());
        nodes.push(DiskNode {
            id: i,
            raft,
            reader,
            log_path,
        });
    }

    nodes[0]
        .raft
        .initialize(members)
        .await
        .expect("cluster initialize");

    nodes[0]
        .raft
        .wait(Some(Duration::from_secs(5)))
        .metrics(
            |m| m.current_leader.is_some(),
            "disk-smoke: wait for initial leader",
        )
        .await
        .expect("initial leader elected");

    (nodes, registry)
}

fn current_leader(nodes: &[DiskNode]) -> Option<&DiskNode> {
    for n in nodes {
        let metrics = n.raft.metrics().borrow_watched().clone();
        if let Some(lid) = metrics.current_leader {
            return nodes.iter().find(|c| c.id == lid);
        }
    }
    None
}

async fn wait_replicated_job_count(reader: &ChronosStateReader, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let page = reader
            .lock()
            .unwrap()
            .list_jobs(JobsFilter::default())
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
fn three_node_cluster_with_disk_log_survives_leader_bounce() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current_thread runtime");
    let local = tokio::task::LocalSet::new();

    // Owned by the test scope so the underlying disk files outlive
    // every `DiskNode` handle — including the leader we kill and
    // restart. TempDir::drop happens when this binding drops at test
    // end.
    let dirs: Vec<tempfile::TempDir> = (0..3)
        .map(|_| tempfile::tempdir().expect("tempdir per node"))
        .collect();

    local.block_on(&rt, async {
        // -------- bringup --------
        let (mut nodes, registry) = build_cluster(3, &dirs).await;
        let leader_id_1 = current_leader(&nodes).expect("initial leader").id;
        eprintln!("disk-smoke: initial leader = node {leader_id_1}");

        // -------- write alpha through the disk-backed log --------
        let mutation1 = ChronosMutation::CreateJob {
            spec: sample_spec("alpha"),
            created_by: creator(),
            now: now(),
        };
        let leader = nodes.iter().find(|n| n.id == leader_id_1).unwrap();
        leader
            .raft
            .client_write(mutation1)
            .await
            .expect("client_write alpha");

        for n in &nodes {
            wait_replicated_job_count(&n.reader, 1).await;
        }
        eprintln!("disk-smoke: alpha replicated to all 3 disk-backed nodes");

        // -------- kill leader --------
        let dead_id = leader_id_1;
        let dead_log_path = nodes
            .iter()
            .find(|n| n.id == dead_id)
            .expect("leader still in nodes")
            .log_path
            .clone();
        {
            let dead = nodes.iter().find(|n| n.id == dead_id).unwrap();
            dead.raft.shutdown().await.expect("shutdown old leader");
        }
        registry.remove(&dead_id);
        eprintln!("disk-smoke: killed leader node {dead_id}");

        // Drop the dead node's handle so its Arc<Raft> reference count
        // hits zero — releases the actor + log-storage clones inside
        // openraft. Without this the underlying redb file stays
        // opened by the dropped raft's log-reader clones and the
        // re-open below can't take an exclusive lock.
        nodes.retain(|n| n.id != dead_id);

        // -------- new leader among survivors --------
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let new_leader_id = loop {
            let live_leader = nodes.iter().find(|n| {
                let m = n.raft.metrics().borrow_watched().clone();
                matches!(m.state, ServerState::Leader)
            });
            if let Some(l) = live_leader {
                break l.id;
            }
            if std::time::Instant::now() > deadline {
                panic!("no new leader elected within 10s after killing node {dead_id}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_ne!(new_leader_id, dead_id);
        eprintln!("disk-smoke: new leader = node {new_leader_id}");

        // -------- write beta on new leader --------
        let mutation2 = ChronosMutation::CreateJob {
            spec: sample_spec("beta"),
            created_by: creator(),
            now: now(),
        };
        let new_leader = nodes.iter().find(|n| n.id == new_leader_id).unwrap();
        new_leader
            .raft
            .client_write(mutation2)
            .await
            .expect("client_write beta");

        for n in &nodes {
            wait_replicated_job_count(&n.reader, 2).await;
        }
        eprintln!("disk-smoke: beta replicated to survivors — durability across failover confirmed");

        // -------- restart the killed node with a fresh Raft handle
        //          over the SAME disk path --------
        //
        // This is the load-bearing assertion for follow-up (d): the
        // disk log actually persists. If the re-opened DiskLogStorage
        // shows no entries, the crash-restart story is broken.
        //
        // Under `single-threaded` openraft + workspace-shared
        // `NodeRegistry`, the returning node's Raft handle can
        // rejoin the same registry and receive AppendEntries from
        // the new leader — the log entries it MISSED while dead
        // ("beta") will catch up via replication; the entries it
        // OWNED before crash ("alpha") are read from its own disk.
        //
        // We assert the disk survived by opening a raw
        // `DiskLogStorage` handle at the same path (bypassing raft)
        // and verifying at least one log entry is present. That
        // decouples the assertion from openraft's own recovery
        // behaviour — the point of this test is that the DISK
        // survived, and the raft re-join is a bonus.
        {
            use openraft::storage::RaftLogReader;
            use std::ops::RangeFull;

            // Read-only re-open just to inspect the persisted log.
            // Uses the same DiskLogStorage type — one Rc handle over
            // its own redb Database.
            let mut inspect: DiskLogStorage =
                DiskLogStorage::open(&dead_log_path).expect("re-open dead node's disk log");
            let entries = inspect
                .try_get_log_entries::<RangeFull>(..)
                .await
                .expect("read persisted entries");
            assert!(
                !entries.is_empty(),
                "dead node's disk log must have persisted entries; got {} entries",
                entries.len(),
            );
            eprintln!(
                "disk-smoke: dead node's disk log survived — {} entries readable via re-open",
                entries.len(),
            );
            // Drop the inspection handle so the actual raft re-open
            // below can take the file cleanly.
            drop(inspect);
        }

        // -------- rejoin the dead node under a fresh Raft handle --------
        //
        // Now the real re-join: create a new state machine, open the
        // persisted DiskLogStorage, register the fresh raft handle
        // with the registry. Openraft's replication from the leader
        // catches the node up.
        let restart_sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
        let restart_reader = restart_sm.reader();
        let restart_log = DiskLogStorage::open(&dead_log_path)
            .expect("re-open persisted log for rejoined raft");
        let restart_network = InProcessNetwork::<ChronosRaftConfig>::new(Rc::clone(&registry));
        let restart_raft = Raft::new(
            dead_id,
            cluster_config(),
            restart_network,
            restart_log,
            restart_sm,
        )
        .await
        .expect("Raft::new for rejoined node");
        let restart_raft = Arc::new(restart_raft);
        registry.register(dead_id, Arc::clone(&restart_raft));

        // Wait for the rejoined node's state machine to reach the
        // cluster's applied index — both alpha AND beta must appear
        // (alpha from its own disk log replay, beta from post-crash
        // replication).
        let rejoin_deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let page = restart_reader
                .lock()
                .unwrap()
                .list_jobs(JobsFilter::default())
                .expect("list_jobs on restarted node");
            if page.jobs.len() >= 2 {
                let names: Vec<&str> = page.jobs.iter().map(|j| j.name.as_str()).collect();
                assert!(names.contains(&"alpha"), "restarted node has alpha");
                assert!(names.contains(&"beta"), "restarted node caught up on beta");
                eprintln!(
                    "disk-smoke: restarted node {dead_id} converged to full cluster state \
                     (jobs: {names:?})"
                );
                break;
            }
            if std::time::Instant::now() > rejoin_deadline {
                let page = restart_reader
                    .lock()
                    .unwrap()
                    .list_jobs(JobsFilter::default())
                    .expect("list_jobs");
                panic!(
                    "restarted node {dead_id} did not converge within 10s; \
                     saw {} jobs: {:?}",
                    page.jobs.len(),
                    page.jobs.iter().map(|j| j.name.as_str()).collect::<Vec<_>>()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Clean shutdown.
        let _ = restart_raft.shutdown().await;
        for n in &nodes {
            let _ = n.raft.shutdown().await;
        }
    });
}
