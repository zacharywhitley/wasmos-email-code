//! Smoke tests for `wasmos-chronos-zenoh-workers`.
//!
//! Two sub-tests, both required by the ADR-0015 §Rollout S5 (b)+(c)
//! landing:
//!
//! - [`discovers_and_selects_matching_worker`] spins two mock workers
//!   with different feature sets, publishes their registrations on a
//!   local Zenoh session, queries with a policy that filters for one,
//!   asserts the correct worker is picked.
//! - [`policy_with_unsatisfiable_required_returns_none`] queries with
//!   a required feature no advertised worker has, asserts `select`
//!   returns `None`.
//!
//! Both live on the same Zenoh session — a peer-mode session with
//! scouting disabled and no connect / listen endpoints. Zenoh
//! delivers samples locally between subscribers and publishers on the
//! same session without needing a peer or a router, which keeps the
//! test self-contained (no external `zenohd` process required, matches
//! the CPU-sensitive `cargo test` discipline).

#![cfg(feature = "zenoh-integration")]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wasmos_chronos::types::{
    LocalityPolicy, PlacementFallback, PlacementPolicy, WeightedLabel,
};
use wasmos_chronos_zenoh_workers::{
    publish_worker, WorkerRegistration, ZenohWorkerRegistry, REGISTRY_KEY_WILDCARD,
};
use zenoh::Config;

/// How long we allow the subscriber to observe every published
/// registration. Zenoh's local-loopback path is ms-scale; two seconds
/// is generous.
const PROPAGATION_TIMEOUT: Duration = Duration::from_secs(2);

/// Poll interval for the "wait until N workers registered" gate.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Build a peer-mode Zenoh session with all scouting off. The session
/// has no peers and no listeners — the only samples it will see are
/// the ones we publish through it ourselves. That is exactly what the
/// test needs.
async fn open_local_session() -> Arc<zenoh::Session> {
    let mut config = Config::default();
    config
        .insert_json5("mode", "\"peer\"")
        .expect("set mode");
    config
        .insert_json5("scouting/multicast/enabled", "false")
        .expect("disable multicast scouting");
    config
        .insert_json5("scouting/gossip/enabled", "false")
        .expect("disable gossip scouting");
    // No connect / listen endpoints — nothing to dial.
    let session = zenoh::open(config)
        .await
        .expect("open local zenoh session");
    Arc::new(session)
}

/// Wait up to [`PROPAGATION_TIMEOUT`] for the registry to observe
/// `expected` distinct workers. Returns once the count matches or the
/// deadline expires (which will fail the assertion in the caller).
async fn wait_for_registrations(
    registry: &ZenohWorkerRegistry,
    expected: usize,
) {
    let deadline = tokio::time::Instant::now() + PROPAGATION_TIMEOUT;
    loop {
        if registry.snapshot().len() >= expected {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discovers_and_selects_matching_worker() {
    let session = open_local_session().await;
    let registry = ZenohWorkerRegistry::from_session(session.clone(), None)
        .await
        .expect("bind registry to session");

    // Worker A — has `gc` but not `simd`. Labeled `zone=us-east-1`.
    let worker_a = WorkerRegistration {
        node_id: "worker-a".into(),
        features: ["core-wasm", "gc"].into_iter().map(String::from).collect(),
        labels: BTreeMap::from_iter([("zone".to_owned(), "us-east-1".to_owned())]),
        endpoints: vec!["girder://worker-a:5555".into()],
        sequence: 1,
    };
    // Worker B — has both `gc` and `simd`. Labeled `zone=us-west-2`.
    let worker_b = WorkerRegistration {
        node_id: "worker-b".into(),
        features: ["core-wasm", "gc", "simd"]
            .into_iter()
            .map(String::from)
            .collect(),
        labels: BTreeMap::from_iter([("zone".to_owned(), "us-west-2".to_owned())]),
        endpoints: vec!["girder://worker-b:5555".into()],
        sequence: 1,
    };

    publish_worker(&session, &worker_a)
        .await
        .expect("publish worker a");
    publish_worker(&session, &worker_b)
        .await
        .expect("publish worker b");

    wait_for_registrations(&registry, 2).await;
    assert_eq!(
        registry.snapshot().len(),
        2,
        "expected two workers registered on `{REGISTRY_KEY_WILDCARD}`, got {:#?}",
        registry.snapshot()
    );

    // Policy: require `simd`; also prefer `zone=us-west-2` with a
    // positive weight. Only worker B satisfies the `simd` requirement.
    let policy = PlacementPolicy {
        required_features: vec!["simd".into()],
        preferred_features: vec!["gc".into()],
        required_labels: vec![],
        preferred_labels: vec![WeightedLabel {
            key: "zone".into(),
            value: "us-west-2".into(),
            weight: 5,
        }],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Fail,
    };

    let pick = registry
        .select(&policy)
        .expect("expected an eligible worker");
    assert_eq!(pick.node_id, "worker-b", "policy should pick worker-b");
    assert_eq!(pick.endpoints, vec!["girder://worker-b:5555".to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_with_unsatisfiable_required_returns_none() {
    let session = open_local_session().await;
    let registry = ZenohWorkerRegistry::from_session(session.clone(), None)
        .await
        .expect("bind registry to session");

    let worker = WorkerRegistration {
        node_id: "only-worker".into(),
        features: ["core-wasm"].into_iter().map(String::from).collect(),
        labels: BTreeMap::new(),
        endpoints: vec![],
        sequence: 1,
    };
    publish_worker(&session, &worker)
        .await
        .expect("publish worker");
    wait_for_registrations(&registry, 1).await;

    let policy = PlacementPolicy {
        required_features: vec!["cuda-12".into()],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Wait,
    };
    let pick = registry.select(&policy);
    assert!(
        pick.is_none(),
        "policy demanding an unsupported feature should return None, got {pick:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locality_local_only_filters_out_remote() {
    let session = open_local_session().await;
    let registry =
        ZenohWorkerRegistry::from_session(session.clone(), Some("worker-local".into()))
            .await
            .expect("bind registry with local hint");

    let local_reg = WorkerRegistration {
        node_id: "worker-local".into(),
        features: ["core-wasm"].into_iter().map(String::from).collect(),
        labels: BTreeMap::new(),
        endpoints: vec![],
        sequence: 1,
    };
    let remote_reg = WorkerRegistration {
        node_id: "worker-remote".into(),
        features: ["core-wasm"].into_iter().map(String::from).collect(),
        labels: BTreeMap::new(),
        endpoints: vec![],
        sequence: 1,
    };
    publish_worker(&session, &local_reg).await.unwrap();
    publish_worker(&session, &remote_reg).await.unwrap();
    wait_for_registrations(&registry, 2).await;

    let policy = PlacementPolicy {
        required_features: vec!["core-wasm".into()],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::LocalOnly,
        fallback: PlacementFallback::Fail,
    };
    let pick = registry
        .select(&policy)
        .expect("local-only should still pick the local worker");
    assert_eq!(pick.node_id, "worker-local");
}
