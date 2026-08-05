//! Per-invocation `PlacementPolicy` contract for the routing
//! dispatcher wrappers — ADR-0015 §Rollout S5 follow-up.
//!
//! Sibling to `tests/discovery.rs`, which asserts that
//! `ZenohWorkerRegistry::select(&policy)` picks the right worker off a
//! set of Zenoh-published `WorkerRegistration`s. This file exercises
//! the dispatcher-wrapper layer above that: the trait signature now
//! carries a per-invocation `PlacementPolicy`, and the wrapper prefers
//! that per-call policy over the construction-time `default_policy`.
//!
//! The two sub-tests here are pure — no Zenoh session, no async
//! runtime. They build a `WorkerRegistry` in-memory (that's what the
//! Zenoh-side `from_session` maintains under the hood), wrap it with
//! `ZenohRoutingActorDispatcher` carrying a construction-time default,
//! and drive `.dispatch(&target, &ctx, &per_invocation_policy)`
//! directly to observe the effective policy.
//!
//! # Contract asserted
//!
//! - Per-invocation `PlacementPolicy` wins when it differs from
//!   `PlacementPolicy::default()` — even if the construction-time
//!   default is very restrictive.
//! - The "no preferences" sentinel `PlacementPolicy::default()` falls
//!   back to the construction-time default.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wasmos_chronos::dispatcher::ActorTargetDispatcher;
use wasmos_chronos::types::{
    ActorTarget, ArgumentEncoding, ExecutionError, KeyValue, LocalityPolicy,
    PlacementFallback, PlacementPolicy,
};
use wasmos_chronos_zenoh_workers::{
    WorkerRegistration, WorkerRegistry, ZenohRoutingActorDispatcher,
    CHRONOS_ACTOR_DOMAIN, CODE_NO_ELIGIBLE_WORKER,
};
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};
use wasmos_sql_types::CancelToken;

/// Test-only inner [`ActorTargetDispatcher`] that records every
/// received target/policy pair and always returns
/// `ProcedureResult::Void`. Kept minimal — the wrapper is the code
/// under test.
struct RecordingInner {
    calls: Mutex<Vec<(String, PlacementPolicy)>>,
}

impl RecordingInner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> Vec<(String, PlacementPolicy)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ActorTargetDispatcher for RecordingInner {
    fn dispatch(
        &self,
        target: &ActorTarget,
        _context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        self.calls
            .lock()
            .unwrap()
            .push((target.actor.clone(), policy.clone()));
        Ok(ProcedureResult::Void)
    }
}

fn ctx() -> InvocationContext {
    InvocationContext {
        principal: "test".into(),
        capabilities: vec![],
        correlation_id: "c".into(),
        operation_id: None,
        cancel: CancelToken::default(),
    }
}

fn actor_target(name: &str) -> ActorTarget {
    ActorTarget {
        actor: name.into(),
        message_type: "Ping".into(),
        payload: vec![],
        argument_encoding: ArgumentEncoding::Json,
    }
}

fn worker(node_id: &str, features: &[&str], zone: &str) -> WorkerRegistration {
    WorkerRegistration {
        node_id: node_id.into(),
        features: features.iter().copied().map(String::from).collect(),
        labels: BTreeMap::from_iter([("zone".to_owned(), zone.to_owned())]),
        endpoints: vec![],
        sequence: 1,
    }
}

/// The construction-time default requires `simd`, so on its own it
/// would only match the `simd`-capable worker. But the per-invocation
/// policy requires `gpu`, and only the GPU worker has that. The
/// dispatch must honor the per-invocation policy and route to the GPU
/// worker (or fail if no GPU worker existed).
#[test]
fn per_invocation_policy_overrides_construction_default() {
    let registry = WorkerRegistry::new();
    registry.insert(worker("simd-worker", &["core-wasm", "simd"], "us-east-1"));
    registry.insert(worker("gpu-worker", &["core-wasm", "gpu"], "us-west-2"));

    // Construction-time default: require `simd`.
    let construction_default = PlacementPolicy {
        required_features: vec!["simd".into()],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Fail,
    };

    let inner = RecordingInner::new();
    let wrapper = ZenohRoutingActorDispatcher::new(
        registry,
        Arc::clone(&inner) as Arc<dyn ActorTargetDispatcher>,
        construction_default,
    );

    // Per-invocation: require `gpu`. The wrapper must consult THIS
    // policy against the registry, not the construction default.
    let per_invocation = PlacementPolicy {
        required_features: vec!["gpu".into()],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Fail,
    };
    let target = actor_target("job-42");
    let out = wrapper.dispatch(&target, &ctx(), &per_invocation);

    assert!(
        out.is_ok(),
        "dispatch must succeed when a worker satisfies the per-invocation policy; got {out:?}"
    );
    let recorded = inner.calls();
    assert_eq!(recorded.len(), 1, "inner should have been called once");
    assert_eq!(
        recorded[0].1.required_features,
        vec!["gpu".to_string()],
        "inner must receive the per-invocation policy verbatim",
    );
}

/// When the per-invocation policy is the "no preferences" sentinel
/// (`PlacementPolicy::default()`), the wrapper falls back to the
/// construction-time default. This preserves the pre-follow-up
/// behavior for callers that don't opt into per-invocation control.
#[test]
fn default_per_invocation_policy_falls_back_to_construction_default() {
    let registry = WorkerRegistry::new();
    // Only a GPU worker is registered — the construction-time default
    // requires `gpu`, so if the fallback fires we route to it. If the
    // fallback did NOT fire (the wrapper ignored `default_policy`) the
    // sentinel-empty per-invocation policy would still pick the GPU
    // worker (no required features to filter on) — so to make the
    // test meaningful we register a NON-gpu worker too and verify the
    // fallback's `required_features = ["gpu"]` filtered it out.
    registry.insert(worker("plain-worker", &["core-wasm"], "us-east-1"));
    registry.insert(worker("gpu-worker", &["core-wasm", "gpu"], "us-west-2"));

    let construction_default = PlacementPolicy {
        required_features: vec!["gpu".into()],
        preferred_features: vec![],
        required_labels: vec![],
        preferred_labels: vec![],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Fail,
    };

    let inner = RecordingInner::new();
    let wrapper = ZenohRoutingActorDispatcher::new(
        registry,
        Arc::clone(&inner) as Arc<dyn ActorTargetDispatcher>,
        construction_default.clone(),
    );

    let target = actor_target("job-7");
    let out = wrapper.dispatch(&target, &ctx(), &PlacementPolicy::default());
    assert!(
        out.is_ok(),
        "dispatch with default per-invocation policy should fall back to \
         the construction default and route to gpu-worker; got {out:?}",
    );

    let recorded = inner.calls();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].1, construction_default,
        "inner must receive the construction-time default when the \
         per-invocation policy is PlacementPolicy::default()",
    );
}

/// The wrapper's error path (`no-eligible-worker`) must report the
/// effective policy — i.e. the per-invocation one when it's non-
/// default. Belt-and-suspenders assertion: a mis-implementation that
/// leaked the construction-time default into the error would still
/// pass the routing-success test above because that path never
/// touches the error branch.
#[test]
fn no_eligible_worker_error_carries_per_invocation_policy() {
    let registry = WorkerRegistry::new();
    registry.insert(worker("only-worker", &["core-wasm"], "us-east-1"));

    // Construction default accepts anyone.
    let construction_default = PlacementPolicy::default();

    let inner = RecordingInner::new();
    let wrapper = ZenohRoutingActorDispatcher::new(
        registry,
        inner as Arc<dyn ActorTargetDispatcher>,
        construction_default,
    );

    // Per-invocation requires a label no worker carries.
    let per_invocation = PlacementPolicy {
        required_features: vec![],
        preferred_features: vec![],
        required_labels: vec![KeyValue {
            key: "zone".into(),
            value: "eu-central-1".into(),
        }],
        preferred_labels: vec![],
        locality: LocalityPolicy::Any,
        fallback: PlacementFallback::Fail,
    };

    let err = wrapper
        .dispatch(&actor_target("job-99"), &ctx(), &per_invocation)
        .expect_err("no eligible worker → dispatch must fail");
    assert_eq!(err.domain, CHRONOS_ACTOR_DOMAIN);
    assert_eq!(err.code, CODE_NO_ELIGIBLE_WORKER);
    assert!(
        !err.retryable,
        "PlacementFallback::Fail → retryable must be false",
    );
    assert!(
        err.message.contains("eu-central-1"),
        "error must report the per-invocation required_labels for operator \
         triage, not the construction-time default; got: {}",
        err.message,
    );
}
