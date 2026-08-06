//! HTTP transport integration test — ADR-0015 §S6 follow-up (c).
//!
//! Same 3-node cluster shape as [`tests/replication.rs`] and
//! [`tests/replication_disk.rs`], but every node's `RaftNetworkFactory`
//! is [`openraft_wasm_continuity_network_http::HttpNetwork`] rather
//! than the in-process registry. Each node binds a hyper server on a
//! distinct 127.0.0.1 loopback port; RPCs (AppendEntries, Vote) really
//! cross the reqwest + hyper stack.
//!
//! Proves:
//!
//! 1. `HttpNetwork` + `serve_node` build cleanly against
//!    `ChronosRaftConfig` — the same trait bounds the network-http
//!    crate imposes are satisfied by our
//!    `ChronosMutation`/`ChronosResponse`/`ChronosSnapshotData`.
//! 2. A leader-side `client_write(CreateJob { .. })` commits across
//!    the HTTP quorum and every replica's `InMemoryStore` converges
//!    on the same job.
//!
//! # Runtime shape
//!
//! One `tokio::task::LocalSet` hosts all three raft nodes AND all
//! three hyper servers — the workspace's `single-threaded` openraft
//! build makes `Raft<C>` `!Send`, so the RPC-response futures the
//! server hands back can't cross threads. Each node's server is
//! `tokio::task::spawn_local`ed onto the same LocalSet the raft
//! actors run on.

#![allow(clippy::arc_with_non_send_sync)]
#![allow(clippy::manual_assert)]
#![allow(clippy::cast_possible_truncation)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use openraft::async_runtime::watch::WatchReceiver;
use openraft::{BasicNode, Config, Raft, SnapshotPolicy};

use wasmos_chronos::store::{ChronosStore, JobsFilter};
use wasmos_chronos::types::{
    ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, Datetime, DeliveryPolicy, Duration as CDur,
    ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobSpec, LocalityPolicy,
    MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy, PrincipalKind, PrincipalRef,
    RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
};

use wasmos_chronos_openraft_store::{
    bind, serve_node, ChronosMutation, ChronosRaftConfig, ChronosStateMachine, ChronosStateReader,
    HttpNetwork, MemLogStorage,
};

// ---------------------------------------------------------------------
// Fixtures — same shape as `tests/replication_disk.rs`. Kept in-file so
// the two tests evolve independently.
// ---------------------------------------------------------------------

fn sample_spec(name: &str) -> JobSpec {
    JobSpec {
        namespace: "http-smoke".into(),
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
        id: "http-smoke".into(),
    }
}

struct HttpNode {
    id: u64,
    raft: Arc<Raft<ChronosRaftConfig>>,
    reader: ChronosStateReader,
    /// The `http://127.0.0.1:{port}` string peers use to reach this
    /// node — retained for debug output.
    #[allow(dead_code)]
    base_url: String,
}

/// Tuned for a loopback HTTP cluster. Slightly wider election window
/// than the in-process test (`50ms/150-300ms`) because loopback HTTP
/// has real reqwest + hyper overhead compared to a direct method
/// call on the shared registry — a hot CI runner can occasionally
/// stall long enough to spuriously trigger an election with the
/// tighter numbers.
fn cluster_config() -> Arc<Config> {
    let config = Config {
        cluster_name: "chronos-openraft-http-smoke".into(),
        heartbeat_interval: 50,
        election_timeout_min: 200,
        election_timeout_max: 500,
        snapshot_policy: SnapshotPolicy::Never,
        ..Default::default()
    };
    Arc::new(config.validate().expect("valid raft config"))
}

/// Spawn `n` raft nodes, each with its own `MemLogStorage`, state
/// machine, `HttpNetwork` client, and hyper server bound on
/// `127.0.0.1:0`. Populates the membership map with each node's
/// advertised URL and initializes the cluster from node 1.
async fn build_cluster(n: u64) -> Vec<HttpNode> {
    let config = cluster_config();
    let mut nodes: Vec<HttpNode> = Vec::with_capacity(n as usize);

    // Two passes: bind all sockets FIRST so we know every port
    // before wiring the membership map (peers need each other's URLs
    // at initialize-time, not just their own). Same order the sibling
    // openraft-wasm three_node_http_cluster.rs uses.
    for i in 1..=n {
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (bound, listener) = bind(addr).expect("bind loopback 0-port");
        let base_url = format!("http://127.0.0.1:{}", bound.port());

        let sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
        let reader = sm.reader();
        let log = MemLogStorage::<ChronosRaftConfig>::new();
        let network: HttpNetwork = HttpNetwork::new();

        let raft = Raft::new(i, Arc::clone(&config), network, log, sm)
            .await
            .expect("Raft::new");
        let raft = Arc::new(raft);

        // Spawn the per-node hyper server on the LocalSet — !Send,
        // must live on the same task-local runtime as the raft.
        let raft_for_server = Arc::clone(&raft);
        tokio::task::spawn_local(async move {
            serve_node(listener, raft_for_server).await;
        });

        nodes.push(HttpNode {
            id: i,
            raft,
            reader,
            base_url,
        });
    }

    // Membership map — every node contributes its own base URL under
    // its NodeId.
    let mut members: BTreeMap<u64, BasicNode> = BTreeMap::new();
    for node in &nodes {
        members.insert(
            node.id,
            BasicNode {
                addr: node.base_url.clone(),
            },
        );
    }

    nodes[0]
        .raft
        .initialize(members)
        .await
        .expect("cluster initialize");

    // Wait for node 1 to observe a leader. 5s is generous; loopback
    // HTTP election is normally sub-second even under CI load.
    let elect_start = Instant::now();
    nodes[0]
        .raft
        .wait(Some(Duration::from_secs(5)))
        .metrics(
            |m| m.current_leader.is_some(),
            "http-smoke: wait for initial leader",
        )
        .await
        .expect("initial leader elected over HTTP");
    eprintln!(
        "http-smoke: initial election took {:?}",
        elect_start.elapsed()
    );

    nodes
}

fn current_leader(nodes: &[HttpNode]) -> Option<&HttpNode> {
    for n in nodes {
        let metrics = n.raft.metrics().borrow_watched().clone();
        if let Some(lid) = metrics.current_leader {
            return nodes.iter().find(|c| c.id == lid);
        }
    }
    None
}

async fn wait_replicated_job_count(reader: &ChronosStateReader, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let step = Duration::from_millis(20);
    loop {
        let page = reader
            .lock()
            .unwrap()
            .list_jobs(JobsFilter::default())
            .expect("list_jobs");
        if page.jobs.len() >= count {
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timeout waiting for follower to observe {count} jobs over HTTP; saw {}",
                page.jobs.len()
            );
        }
        tokio::time::sleep(step).await;
    }
}

// ---------------------------------------------------------------------
// The test — 3-node HTTP cluster elects a leader, commits a mutation,
// every follower's state machine converges.
// ---------------------------------------------------------------------

#[test]
fn three_node_http_cluster_replicates_create_job() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current_thread runtime");
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let nodes = build_cluster(3).await;
        let leader = current_leader(&nodes).expect("initial leader");
        eprintln!(
            "http-smoke: initial leader = node {} ({})",
            leader.id, leader.base_url
        );

        // ---- Write alpha through the HTTP-transported log ----
        let mutation = ChronosMutation::CreateJob {
            spec: sample_spec("alpha"),
            created_by: creator(),
            now: now(),
        };
        let write_start = Instant::now();
        let resp = leader
            .raft
            .client_write(mutation)
            .await
            .expect("client_write alpha over HTTP");
        let write_elapsed = write_start.elapsed();
        assert!(
            write_elapsed < Duration::from_secs(3),
            "leader-side write commits in <3s over HTTP (took {write_elapsed:?})"
        );
        eprintln!(
            "http-smoke: alpha committed on node {} in {write_elapsed:?} (data = {:?})",
            leader.id, resp.data
        );

        // ---- Every replica converges ----
        let converge_start = Instant::now();
        for n in &nodes {
            wait_replicated_job_count(&n.reader, 1).await;
            let page = n
                .reader
                .lock()
                .unwrap()
                .list_jobs(JobsFilter::default())
                .unwrap();
            assert_eq!(page.jobs.len(), 1, "node {} sees alpha", n.id);
            assert_eq!(page.jobs[0].name, "alpha", "node {} correct payload", n.id);
        }
        let converge_elapsed = converge_start.elapsed();
        assert!(
            converge_elapsed < Duration::from_secs(5),
            "all 3 nodes converged over HTTP within 5s (took {converge_elapsed:?})"
        );
        eprintln!("http-smoke: alpha replicated to all 3 nodes over HTTP in {converge_elapsed:?}");

        // ---- Write beta to prove a second RPC round-trip commits ----
        let mutation2 = ChronosMutation::CreateJob {
            spec: sample_spec("beta"),
            created_by: creator(),
            now: now(),
        };
        leader
            .raft
            .client_write(mutation2)
            .await
            .expect("client_write beta over HTTP");
        for n in &nodes {
            wait_replicated_job_count(&n.reader, 2).await;
        }
        eprintln!("http-smoke: beta replicated to all 3 nodes over HTTP");

        // Clean shutdown — the server tasks die with the runtime, but
        // draining the raft loops first surfaces any panic in shutdown.
        for n in &nodes {
            let _ = n.raft.shutdown().await;
        }
    });
}
