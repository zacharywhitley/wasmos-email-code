//! Whole-graph continuity end-to-end.
//!
//! Two independent [`Counter`] workloads composed into one
//! [`GraphContinuity`]; a single graph freeze produces one envelope
//! carrying both workloads' state; a single graph restore on a fresh
//! substrate rehydrates both.

use std::sync::Arc;

use wasm_continuity::{
    CapabilityRequirement, ContinuityEnvelope, Disposition, EffectState, EffectStatus, Generation,
    LogicalEncoding, LogicalState, ProfileError, ProfileRegistry, ReconciliationOutcome,
    ReplayPolicy, ResourceProfile, ResourceState, RestoreContext, WorkloadId,
};
use wasm_continuity_driver::{FreezeRequest, Substrate};
use wasm_continuity_example_counter::{
    component_identity, Counter, CounterState, IncrementOutcome, SharedKvProfile, NAMESPACE,
};
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasm_continuity_graph::{
    GraphAwareReconciler, GraphAwareRegistry, GraphContinuity, GraphError, GraphMember,
    GraphRebindContext, GraphSubstrate,
};
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME as KV_PROFILE};

fn transport(envelope: &ContinuityEnvelope) -> ContinuityEnvelope {
    let bytes = serde_json::to_vec(envelope).expect("envelope serializes");
    serde_json::from_slice(&bytes).expect("envelope deserializes")
}

/// The whole-graph move: two counters at values 5 and 3 travel across a
/// single freeze/restore boundary and re-emerge on a fresh substrate at
/// values 5 and 3.
#[test]
fn freeze_and_restore_a_two_counter_graph() {
    // --- Source: one KV profile shared by two counters ---
    let source_kv = Arc::new(KvResourceProfile::new());

    let workload_a = WorkloadId::new();
    let workload_b = WorkloadId::new();
    let fence_a = FenceGuard::new(workload_a, Generation::zero());
    let fence_b = FenceGuard::new(workload_b, Generation::zero());

    let mut counter_a =
        Counter::bootstrap(source_kv.clone(), fence_a.clone()).expect("bootstrap A");
    let mut counter_b =
        Counter::bootstrap(source_kv.clone(), fence_b.clone()).expect("bootstrap B");

    for _ in 0..5 {
        assert!(matches!(
            counter_a.increment().unwrap(),
            IncrementOutcome::Committed
        ));
    }
    for _ in 0..3 {
        assert!(matches!(
            counter_b.increment().unwrap(),
            IncrementOutcome::Committed
        ));
    }
    assert_eq!(counter_a.value(), 5);
    assert_eq!(counter_b.value(), 3);

    // --- Compose into a graph ---
    let graph_owner_id = WorkloadId::new();
    let graph_fence = FenceGuard::new(graph_owner_id, Generation::zero());
    let mut graph = GraphContinuity::new("my-graph", graph_fence);

    let (a_logical, a_effects) = counter_a.snapshot_for_freeze();
    graph.add_member(GraphMember {
        workload_id: workload_a,
        logical_state: a_logical,
        resource_handles: vec![(KV_PROFILE.to_owned(), NAMESPACE.to_owned())],
        effects: a_effects,
    });

    let (b_logical, b_effects) = counter_b.snapshot_for_freeze();
    graph.add_member(GraphMember {
        workload_id: workload_b,
        logical_state: b_logical,
        resource_handles: vec![(KV_PROFILE.to_owned(), NAMESPACE.to_owned())],
        effects: b_effects,
    });

    // --- Graph freeze ---
    let mut source_registry = ProfileRegistry::new();
    source_registry.register(Box::new(SharedKvProfile::new(source_kv.clone())));
    let source_substrate = Substrate::new(source_registry);
    let source_graph = GraphSubstrate::new(source_substrate, component_identity());

    let (envelope, handle) = source_graph
        .freeze(&mut graph)
        .expect("graph freeze succeeds");

    assert_eq!(envelope.body.graph_id.as_deref(), Some("my-graph"));
    // Two members with one KV handle each → two ResourceState entries.
    assert_eq!(envelope.body.resource_state.len(), 2);
    // Neither counter has an in-flight op.
    assert!(envelope.body.effect_state.is_empty());
    // Graph freeze must have quiesced the graph fence.
    assert!(matches!(
        graph.fence().state(),
        FenceState::Quiescing { .. }
    ));

    // --- Simulate transport ---
    let received = transport(&envelope);
    received
        .verify_integrity()
        .expect("integrity survives JSON round-trip");
    assert_eq!(received.body.graph_id.as_deref(), Some("my-graph"));

    // --- Destination substrate + graph restore ---
    let dest_kv = Arc::new(KvResourceProfile::new());
    let mut dest_registry = ProfileRegistry::new();
    dest_registry.register(Box::new(SharedKvProfile::new(dest_kv.clone())));
    let dest_substrate = Substrate::new(dest_registry);
    let dest_graph = GraphSubstrate::new(dest_substrate, component_identity());

    let outcome = dest_graph
        .restore(&received, Generation::zero())
        .expect("graph restore succeeds");
    assert_eq!(outcome.graph_id, "my-graph");
    assert_eq!(outcome.members.len(), 2);

    // --- Source releases authority ---
    source_graph
        .commit_fence(handle, &graph)
        .expect("commit_fence on ack");
    assert!(matches!(
        graph.fence().state(),
        FenceState::Fenced { .. }
    ));

    // --- Reconstruct both counters on the destination ---
    let member_a = &outcome.members[0];
    assert_eq!(member_a.workload_id, workload_a);
    assert_eq!(member_a.activated_generation, Generation::new(1));
    assert!(member_a.reconciliations.is_empty());
    let state_a: CounterState = serde_json::from_slice(&member_a.logical_state.bytes)
        .expect("counter A logical state deserializes");
    let dest_fence_a = FenceGuard::new(workload_a, member_a.activated_generation);
    let restored_a = Counter::hydrate(state_a, dest_kv.clone(), dest_fence_a);
    assert_eq!(restored_a.value(), 5);
    assert!(restored_a.pending().is_none());

    let member_b = &outcome.members[1];
    assert_eq!(member_b.workload_id, workload_b);
    assert_eq!(member_b.activated_generation, Generation::new(1));
    assert!(member_b.reconciliations.is_empty());
    let state_b: CounterState = serde_json::from_slice(&member_b.logical_state.bytes)
        .expect("counter B logical state deserializes");
    let dest_fence_b = FenceGuard::new(workload_b, member_b.activated_generation);
    let restored_b = Counter::hydrate(state_b, dest_kv, dest_fence_b);
    assert_eq!(restored_b.value(), 3);
    assert!(restored_b.pending().is_none());
}

/// A single-workload envelope (no `graph_id`) must not be accepted by
/// [`GraphSubstrate::restore`] — [`GraphError::NotAGraph`] is the
/// well-typed refusal.
#[test]
fn restore_rejects_non_graph_envelope() {
    // Build a plain single-workload envelope with the normal Counter
    // + single-workload Substrate driver.
    let source_kv = Arc::new(KvResourceProfile::new());
    let workload_id = WorkloadId::new();
    let source_fence = FenceGuard::new(workload_id, Generation::zero());
    let mut counter =
        Counter::bootstrap(source_kv.clone(), source_fence.clone()).expect("bootstrap");
    assert!(matches!(
        counter.increment().unwrap(),
        IncrementOutcome::Committed
    ));

    let (logical, effects) = counter.snapshot_for_freeze();

    let mut source_registry = ProfileRegistry::new();
    source_registry.register(Box::new(SharedKvProfile::new(source_kv)));
    let source_substrate = Substrate::new(source_registry);

    let envelope = source_substrate
        .freeze_and_commit(
            FreezeRequest {
                workload_id,
                source_generation: Generation::zero(),
                component: component_identity(),
                logical_state: logical,
                resource_handles: vec![(KV_PROFILE.to_owned(), NAMESPACE.to_owned())],
                effects,
                reason: None,
            },
            &source_fence,
        )
        .expect("single-workload freeze");

    // Sanity: the plain envelope carries no graph identity.
    assert!(envelope.body.graph_id.is_none());

    let dest_kv = Arc::new(KvResourceProfile::new());
    let mut dest_registry = ProfileRegistry::new();
    dest_registry.register(Box::new(SharedKvProfile::new(dest_kv)));
    let dest_substrate = Substrate::new(dest_registry);
    let dest_graph = GraphSubstrate::new(dest_substrate, component_identity());

    let err = dest_graph
        .restore(&envelope, Generation::zero())
        .expect_err("non-graph envelope must be refused");
    assert!(matches!(err, GraphError::NotAGraph));
}

// -------------------------------------------------------------------
// Graph-aware effect reconciliation (§19 follow-up).
// -------------------------------------------------------------------

/// Test-local profile whose graph-aware `reconcile_effect_graph_aware`
/// scans siblings' just-rebound `logical_state` for a magic byte
/// pattern — proving that earlier members have completed Phase 1
/// (resource rebinding) by the time this profile's Phase 2
/// reconciliation fires. `reconcile_effect` (the plain fallback)
/// returns `Ignored` so we can distinguish which path was taken.
struct GraphAwareTestProfile {
    name: String,
    magic: &'static [u8],
}

impl GraphAwareTestProfile {
    const NAME: &'static str = "graph-aware-test";
    const MAGIC: &'static [u8] = b"contains-magic-XYZ";

    fn new() -> Self {
        Self {
            name: Self::NAME.to_owned(),
            magic: Self::MAGIC,
        }
    }
}

impl ResourceProfile for GraphAwareTestProfile {
    fn name(&self) -> &str {
        &self.name
    }

    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        Ok(ResourceState {
            profile: self.name.clone(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Reconnect,
            profile_state: vec![],
        })
    }

    fn restore_resource(
        &self,
        _state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        Ok(())
    }

    fn reconcile_effect(
        &self,
        _effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        // Distinct signature from the graph-aware path: plain fallback
        // always returns Ignored so tests can prove which path fired.
        Ok(ReconciliationOutcome::Ignored)
    }

    fn capability_requirements(&self, _logical_id: &str) -> Vec<CapabilityRequirement> {
        Vec::new()
    }
}

impl GraphAwareReconciler for GraphAwareTestProfile {
    fn reconcile_effect_graph_aware(
        &self,
        _effect: &EffectState,
        ctx: &GraphRebindContext<'_>,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        let saw_magic = ctx
            .already_rebound
            .iter()
            .any(|m| bytes_contain(&m.logical_state.bytes, self.magic));
        if saw_magic {
            Ok(ReconciliationOutcome::Succeeded)
        } else {
            Ok(ReconciliationOutcome::Failed)
        }
    }
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w == needle)
}

fn indeterminate_effect(operation_id: &str) -> EffectState {
    EffectState {
        operation_id: operation_id.to_owned(),
        profile: GraphAwareTestProfile::NAME.to_owned(),
        resource: "test-resource".to_owned(),
        status: EffectStatus::Indeterminate,
        idempotency_key: None,
        replay_policy: ReplayPolicy::Never,
        payload: vec![],
    }
}

/// Two-member graph where member B's graph-aware effect
/// reconciliation only succeeds if member A's logical state has been
/// rebound and made visible first. Exercises the phase split
/// (rebind-then-reconcile) end to end.
#[test]
fn graph_aware_reconciler_sees_earlier_members() {
    let workload_a = WorkloadId::new();
    let workload_b = WorkloadId::new();

    let graph_owner_id = WorkloadId::new();
    let graph_fence = FenceGuard::new(graph_owner_id, Generation::zero());
    let mut graph = GraphContinuity::new("magic-graph", graph_fence);

    // Member A publishes the magic pattern in its logical_state;
    // holds no resources and has no effects.
    graph.add_member(GraphMember {
        workload_id: workload_a,
        logical_state: LogicalState::new(
            LogicalEncoding::Opaque,
            GraphAwareTestProfile::MAGIC.to_vec(),
        ),
        resource_handles: vec![],
        effects: vec![],
    });

    // Member B carries an unrelated logical state and one indeterminate
    // effect belonging to the graph-aware profile — that effect only
    // reconciles to Succeeded if A's magic bytes were visible.
    graph.add_member(GraphMember {
        workload_id: workload_b,
        logical_state: LogicalState::new(LogicalEncoding::Opaque, b"other".to_vec()),
        resource_handles: vec![],
        effects: vec![indeterminate_effect("op-b1")],
    });

    // Source substrate: no profile registration needed — neither
    // member holds a resource, so freeze does not touch any profile.
    let source_substrate = Substrate::new(ProfileRegistry::new());
    let source_graph = GraphSubstrate::new(source_substrate, component_identity());
    let (envelope, handle) = source_graph
        .freeze(&mut graph)
        .expect("graph freeze succeeds");
    assert_eq!(envelope.body.graph_id.as_deref(), Some("magic-graph"));
    source_graph.commit_fence(handle, &graph).unwrap();

    // Destination substrate: register the graph-aware profile in the
    // GraphAwareRegistry. It is intentionally NOT registered in the
    // plain ProfileRegistry — the graph-aware lookup is the only
    // reason B's effect gets a reconciler.
    let dest_substrate = Substrate::new(ProfileRegistry::new());
    let mut aware = GraphAwareRegistry::new();
    aware.register(Box::new(GraphAwareTestProfile::new()));
    let dest_graph =
        GraphSubstrate::new(dest_substrate, component_identity()).with_graph_aware(aware);

    let outcome = dest_graph
        .restore(&envelope, Generation::zero())
        .expect("graph restore succeeds");
    assert_eq!(outcome.graph_id, "magic-graph");
    assert_eq!(outcome.members.len(), 2);

    // Member A had no effects.
    let member_a = &outcome.members[0];
    assert_eq!(member_a.workload_id, workload_a);
    assert!(member_a.reconciliations.is_empty());

    // Member B: one effect, must have reconciled to Succeeded because
    // the magic pattern was visible in A's logical_state during B's
    // reconcile — the split-phase design guarantees A finished Phase 1
    // (rebind) before B's Phase 2 (reconcile) fired.
    let member_b = &outcome.members[1];
    assert_eq!(member_b.workload_id, workload_b);
    assert_eq!(member_b.reconciliations.len(), 1);
    assert_eq!(member_b.reconciliations[0].0, "op-b1");
    assert!(matches!(
        member_b.reconciliations[0].1,
        ReconciliationOutcome::Succeeded
    ));
}

/// A [`GraphSubstrate`] without an attached [`GraphAwareRegistry`]
/// must reconcile every effect through the plain
/// [`ResourceProfile::reconcile_effect`] path — even when the profile
/// *would* have returned a different answer via its graph-aware
/// method. Verified with a profile whose two methods have distinct
/// signatures.
#[test]
fn graph_without_aware_registry_falls_back_to_plain_reconcile() {
    let workload_id = WorkloadId::new();

    let graph_owner_id = WorkloadId::new();
    let graph_fence = FenceGuard::new(graph_owner_id, Generation::zero());
    let mut graph = GraphContinuity::new("fallback-graph", graph_fence);
    graph.add_member(GraphMember {
        workload_id,
        logical_state: LogicalState::new(
            LogicalEncoding::Opaque,
            GraphAwareTestProfile::MAGIC.to_vec(),
        ),
        resource_handles: vec![],
        effects: vec![indeterminate_effect("op-only")],
    });

    // Freeze needs no profile registration (no resource handles).
    let source_substrate = Substrate::new(ProfileRegistry::new());
    let source_graph = GraphSubstrate::new(source_substrate, component_identity());
    let (envelope, handle) = source_graph
        .freeze(&mut graph)
        .expect("graph freeze succeeds");
    source_graph.commit_fence(handle, &graph).unwrap();

    // Destination: profile lives in the PLAIN registry only, and NO
    // GraphAwareRegistry is attached. The plain fallback must fire.
    let mut dest_registry = ProfileRegistry::new();
    dest_registry.register(Box::new(GraphAwareTestProfile::new()));
    let dest_substrate = Substrate::new(dest_registry);
    let dest_graph = GraphSubstrate::new(dest_substrate, component_identity());
    // Note: no .with_graph_aware(...) call.

    let outcome = dest_graph
        .restore(&envelope, Generation::zero())
        .expect("graph restore succeeds");
    assert_eq!(outcome.members.len(), 1);

    // The plain reconcile_effect returns Ignored. If the graph-aware
    // method had been consulted, it would have returned Succeeded
    // (the magic pattern is right there in the sole member's
    // logical_state) — Ignored proves the plain path fired.
    let m = &outcome.members[0];
    assert_eq!(m.reconciliations.len(), 1);
    assert_eq!(m.reconciliations[0].0, "op-only");
    assert!(matches!(
        m.reconciliations[0].1,
        ReconciliationOutcome::Ignored
    ));
}
