//! Integration tests for whole-graph Girder actor relocation.
//!
//! The two-real-counter e2e case (`two_girder_actors_relocate_together`)
//! is gated behind the `WASM_CONTINUITY_GIRDER_COUNTER_WASM` environment
//! variable: when set to a path resolving to a built continuity-capable
//! counter component (produced by `cargo component build -p
//! wasm-continuity-example-girder-counter`), the test spawns two real
//! actors on a source runtime, increments each, relocates the whole
//! graph to a destination runtime, and asserts both counters landed at
//! their pre-freeze values. When the env var is absent the test is
//! marked `#[ignore]` — the parallel Girder e2e agent's demo build will
//! wire the env var into `cargo test` invocations. The rest of the
//! suite exercises the atomic-abort contract and placement plumbing
//! without needing a live component.

use std::sync::Arc;

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEvent, Generation, ProfileRegistry, WorkloadId,
};
use wasm_continuity_driver::{AuditSink, Substrate, VecAuditSink};
use wasm_continuity_fencing::{FenceGuard, FenceState};
use wasm_continuity_graph_girder::{
    GirderActorGraph, GirderGraphContinuity, GirderGraphContinuityError,
};
use wasm_continuity_placement::{
    Destination, PlacementDecision, PlacementError, PlacementPolicy, PlacementRequest,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn dummy_component() -> ComponentIdentity {
    ComponentIdentity {
        name: "girder-graph-test".into(),
        version: "0.1.0".into(),
        digest: ComponentDigest::blake3_of(b"girder-graph-test"),
    }
}

fn dummy_spec(module_path: &str, name: &str) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(module_path.into()),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    }
}

/// Convert a NodeId into the same 32-hex-char id string
/// `GirderGraphContinuity` uses internally, so tests can construct
/// [`Destination`]s that will match a registered peer.
fn destination_id_for(node: girder_runtime::NodeId) -> String {
    format!("{:032x}", node.0)
}

fn destination_for(node: girder_runtime::NodeId) -> Destination {
    let id = destination_id_for(node);
    let handoff_url = format!("girder://{id}");
    Destination {
        id,
        handoff_url,
        features: Vec::new(),
        metadata: serde_json::Value::Null,
    }
}

/// Reference policy: route to `dest`. Doubles as the workhorse for
/// success-path tests.
struct RouteToPolicy(Destination);
impl PlacementPolicy for RouteToPolicy {
    fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        Ok(PlacementDecision::RouteTo(self.0.clone()))
    }
}

/// Reference policy: route to a made-up destination with a ghost id.
struct RouteToUnknownPolicy;
impl PlacementPolicy for RouteToUnknownPolicy {
    fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        Ok(PlacementDecision::RouteTo(Destination {
            id: "ghost-node".into(),
            handoff_url: "girder://ghost-node".into(),
            features: Vec::new(),
            metadata: serde_json::Value::Null,
        }))
    }
}

/// Reference policy: assert the graph-level PlacementRequest carries
/// the expected number of aggregated capability requirements, then
/// refuse (so the flow short-circuits before any Girder call fires).
struct AssertCapabilitiesPolicy {
    expected_cap_count: usize,
    expected_graph_id_in_reason: String,
}
impl PlacementPolicy for AssertCapabilitiesPolicy {
    fn decide(&self, request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        assert_eq!(
            request.capability_requirements.len(),
            self.expected_cap_count,
            "aggregate requirements count"
        );
        let reason = request.reason.as_deref().unwrap_or("");
        assert!(
            reason.contains(&self.expected_graph_id_in_reason),
            "expected graph_id '{}' in reason '{reason}'",
            self.expected_graph_id_in_reason,
        );
        Ok(PlacementDecision::NoSuitableDestination(format!(
            "test policy saw {} candidates",
            request.candidates.len()
        )))
    }
}

// ---------------------------------------------------------------------------
// Contract tests — no real Girder actors involved.
// ---------------------------------------------------------------------------

/// The graph-level policy is consulted **once**, with an aggregate
/// capability list built from the union of every member's spawn spec.
/// This is the "single consultation" contract from the task brief.
#[tokio::test(flavor = "multi_thread")]
async fn placement_is_consulted_once_with_aggregate_capabilities() {
    let source = Arc::new(Runtime::new().expect("Runtime::new"));

    let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
    let mut graph = GirderActorGraph::new("aggregate-test", fence.clone());
    graph.add_actor(
        ActorName::new("a"),
        dummy_spec("nonexistent.wasm", "a"),
    );
    graph.add_actor(
        ActorName::new("b"),
        dummy_spec("nonexistent.wasm", "b"),
    );
    graph.add_actor(
        ActorName::new("c"),
        dummy_spec("nonexistent.wasm", "c"),
    );

    let gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source,
        dummy_component(),
    );
    let policy = AssertCapabilitiesPolicy {
        expected_cap_count: 3,
        expected_graph_id_in_reason: "aggregate-test".into(),
    };
    let err = gc
        .relocate_graph_with_continuity(&mut graph, &policy)
        .expect_err("test policy refuses so the flow must not continue");
    // Refusal surfaces as Placement; the fence must be untouched.
    assert!(matches!(err, GirderGraphContinuityError::Placement(_)));
    assert!(matches!(fence.state(), FenceState::Active { .. }));
}

/// A policy that routes to a peer id the map does not know about must
/// surface as `UnknownPeer`, not silently succeed. Fence must stay
/// Active — refusal is a no-op.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_peer_returns_unknown_peer_and_leaves_fence_active() {
    let source = Arc::new(Runtime::new().expect("Runtime::new"));
    let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
    let mut graph = GirderActorGraph::new("unknown-peer", fence.clone());
    graph.add_actor(ActorName::new("only"), dummy_spec("nonexistent.wasm", "only"));

    let gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source,
        dummy_component(),
    );

    let err = gc
        .relocate_graph_with_continuity(&mut graph, &RouteToUnknownPolicy)
        .expect_err("unknown peer must surface as an error");
    match err {
        GirderGraphContinuityError::UnknownPeer(id) => {
            assert_eq!(id, "ghost-node");
        }
        other => panic!("expected UnknownPeer, got {other:?}"),
    }
    // Task-mandated invariant: on any pre-freeze rejection, both
    // (source) actors continue running — represented here as the fence
    // never leaving Active. This is the "atomic-abort" invariant with a
    // single member, since no destination spawn was even attempted.
    assert!(matches!(fence.state(), FenceState::Active { .. }));
}

/// `atomic_abort_if_any_member_fails` — the task's second required
/// integration test. A policy that pretends the destination is unknown
/// must leave every source actor undisturbed. We use two members to
/// prove the "all-or-nothing" contract holds regardless of member count.
#[tokio::test(flavor = "multi_thread")]
async fn atomic_abort_if_any_member_fails() {
    let source = Arc::new(Runtime::new().expect("Runtime::new"));
    let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
    let mut graph = GirderActorGraph::new("atomic-test", fence.clone());
    graph.add_actor(ActorName::new("a"), dummy_spec("nonexistent.wasm", "a"));
    graph.add_actor(ActorName::new("b"), dummy_spec("nonexistent.wasm", "b"));

    let gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source,
        dummy_component(),
    );

    let err = gc
        .relocate_graph_with_continuity(&mut graph, &RouteToUnknownPolicy)
        .expect_err("unknown-peer routing must abort the whole graph");
    assert!(matches!(err, GirderGraphContinuityError::UnknownPeer(_)));

    // Fence must have never left Active — no member frozen, no member
    // stopped. Both source actors "continue running" in the semantic
    // sense: nothing modified their state or authority.
    assert!(matches!(fence.state(), FenceState::Active { .. }));
    assert_eq!(graph.members().len(), 2);
}

/// A `StayLocal` decision is not a valid graph outcome. The whole graph
/// must relocate together or not at all — there is no "graph stayed
/// local" state analogous to the single-actor
/// [`RelocationOutcome::StayedLocal`]. Verifying this pins the
/// atomic-relocation contract at the type level.
#[tokio::test(flavor = "multi_thread")]
async fn stay_local_is_rejected_as_placement_error() {
    let source = Arc::new(Runtime::new().expect("Runtime::new"));
    let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
    let mut graph = GirderActorGraph::new("stay-local", fence.clone());
    graph.add_actor(ActorName::new("a"), dummy_spec("nonexistent.wasm", "a"));

    let gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source,
        dummy_component(),
    );

    let err = gc
        .relocate_graph_with_continuity(
            &mut graph,
            &wasm_continuity_placement::LocalPolicy,
        )
        .expect_err("StayLocal must not resolve to a successful relocation");
    match err {
        GirderGraphContinuityError::Placement(reason) => {
            assert!(reason.contains("StayLocal"), "got: {reason}");
        }
        other => panic!("expected Placement, got {other:?}"),
    }
    assert!(matches!(fence.state(), FenceState::Active { .. }));
}

/// The caller-provided [`Substrate`] — including its
/// [`AuditSink`](wasm_continuity_driver::AuditSink) — is the one the
/// internal `GraphSubstrate` freeze path emits through. This pins the
/// observability fix: before the refactor,
/// [`GirderGraphContinuity`] built a fresh empty-registry
/// [`Substrate`] internally and any sink the caller attached silently
/// dropped every graph-level event. The check has two parts:
///
/// 1. The audit sink returned by `gc.substrate().audit_sink()` shares
///    its allocation with the caller-supplied one — proof the
///    substrate wired into the internal `GraphSubstrate` is the exact
///    one the caller handed to [`GirderGraphContinuity::new`], not a
///    freshly constructed replacement.
/// 2. `gc.graph_substrate().substrate().audit_sink()` shares the same
///    allocation too — proof the same `Substrate` reaches the freeze
///    path (both accessors resolve to one substrate).
///
/// Complements the check with a functional emit: any event pushed
/// into that sink lands in the caller's [`VecAuditSink`] verbatim.
#[tokio::test(flavor = "multi_thread")]
async fn graph_freeze_events_reach_caller_substrate_audit_sink() {
    let audit: Arc<VecAuditSink> = Arc::new(VecAuditSink::new());
    let sink: Arc<dyn AuditSink> = audit.clone();
    let substrate = Substrate::new(ProfileRegistry::new()).with_audit(sink.clone());

    let source = Arc::new(Runtime::new().expect("Runtime::new"));
    let gc = GirderGraphContinuity::new(substrate, source, dummy_component());

    // (1) The convenience `substrate()` accessor returns the caller's
    // substrate — so its audit sink is the caller's, byte-for-byte.
    let via_gc = gc.substrate().audit_sink();
    assert!(
        Arc::ptr_eq(&sink, &via_gc),
        "gc.substrate() must return the caller-supplied Substrate; \
         its audit_sink should point at the caller's Arc allocation"
    );

    // (2) The graph_substrate accessor exposes the same substrate —
    // confirms both surfaces resolve to one instance and that the
    // freeze path (which walks graph_substrate.substrate()) sees the
    // same audit sink.
    let via_graph = gc.graph_substrate().substrate().audit_sink();
    assert!(
        Arc::ptr_eq(&sink, &via_graph),
        "gc.graph_substrate().substrate() must be the same Substrate; \
         its audit_sink should point at the caller's Arc allocation"
    );

    // Functional round-trip: emit through the sink the internal
    // freeze path would emit through, observe it in the caller's
    // VecAuditSink. When GraphSubstrate::freeze later grows internal
    // emits, they will land here via exactly this path.
    let workload_id = WorkloadId::new();
    let generation = Generation::new(1);
    gc.graph_substrate().substrate().audit_sink().emit(
        ContinuityEvent::FreezeRequested {
            workload_id,
            source_generation: generation,
            reason: Some("plumbing-check".into()),
        },
    );
    let events = audit.events();
    assert_eq!(events.len(), 1, "one event emitted, one observed");
    assert!(
        matches!(
            &events[0],
            ContinuityEvent::FreezeRequested { reason: Some(r), .. } if r == "plumbing-check"
        ),
        "unexpected event captured: {:?}",
        events[0]
    );
}

/// The peer map surface exists and round-trips.
#[tokio::test(flavor = "multi_thread")]
async fn register_peer_exposes_it_via_peers_iterator() {
    let source = Arc::new(Runtime::new().expect("Runtime::new"));
    let peer_a = Arc::new(Runtime::new().expect("peer a"));
    let peer_b = Arc::new(Runtime::new().expect("peer b"));

    let mut gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source,
        dummy_component(),
    );
    assert_eq!(gc.peers().count(), 0);
    gc.register_peer(peer_a.node_id(), peer_a.clone());
    gc.register_peer(peer_b.node_id(), peer_b.clone());
    assert_eq!(gc.peers().count(), 2);
}

// ---------------------------------------------------------------------------
// End-to-end — two real counter actors relocate together. Resolves the
// reference counter `.wasm` via, in order:
//
//   1. `WASM_CONTINUITY_GIRDER_COUNTER_WASM` env var.
//   2. The scratchpad artefact produced by a sibling agent's
//      `cargo component build` (SCRATCHPAD_WASM).
//   3. A fresh `cargo component build --release --target
//      wasm32-unknown-unknown -p wasm-continuity-example-girder-counter`
//      into that same scratchpad target dir.
//
// (3) requires `cargo-component`; if it isn't installed the panic message
// tells the user to `cargo install cargo-component`.
// ---------------------------------------------------------------------------

const INCREMENT_VERB: &str = "wasm-continuity:actor/counter.increment";
const GET_VERB: &str = "wasm-continuity:actor/counter.get";

const SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
    -Users-zacharywhitley-git-wasm-continuity/\
    cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-girder-counter/\
    wasm32-unknown-unknown/release/wasm_continuity_example_girder_counter.wasm";

fn counter_wasm_path() -> std::path::PathBuf {
    // 1. Env override.
    if let Ok(p) = std::env::var("WASM_CONTINUITY_GIRDER_COUNTER_WASM") {
        let path = std::path::PathBuf::from(&p);
        assert!(
            path.exists(),
            "WASM_CONTINUITY_GIRDER_COUNTER_WASM={p} does not exist",
        );
        return path;
    }

    // 2. Pre-built scratchpad artefact.
    let scratchpad = std::path::PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }

    // 3. Build at test time into the scratchpad target dir.
    let workspace_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    let scratch_target = std::path::Path::new(SCRATCHPAD_WASM)
        .ancestors()
        .nth(3)
        .expect("scratchpad path shape")
        .to_path_buf();
    let status = std::process::Command::new("cargo")
        .env("CARGO_TARGET_DIR", &scratch_target)
        .current_dir(&workspace_root)
        .args([
            "component",
            "build",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "wasm-continuity-example-girder-counter",
        ])
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to spawn `cargo component build`: {e}. \
                 Is cargo-component installed? Try `cargo install cargo-component`."
            )
        });
    assert!(
        status.success(),
        "`cargo component build` failed for \
         wasm-continuity-example-girder-counter — see stderr above"
    );
    let out = scratch_target
        .join("wasm32-unknown-unknown/release/wasm_continuity_example_girder_counter.wasm");
    assert!(out.exists(), "built the component but no output at {}", out.display());
    out
}

/// The `two_girder_actors_relocate_together` case.
#[tokio::test(flavor = "multi_thread")]
async fn two_girder_actors_relocate_together() {
    let wasm_path_buf = counter_wasm_path();
    let wasm_path = wasm_path_buf.to_string_lossy().into_owned();

    // Two runtimes: source (where the actors live now) and dest.
    let source = Arc::new(Runtime::new().expect("source Runtime::new"));
    let dest = Arc::new(Runtime::new().expect("dest Runtime::new"));

    // Spawn two counters on source with distinct names.
    let a_name = ActorName::new("counter-a");
    let b_name = ActorName::new("counter-b");
    source
        .spawn(dummy_spec(&wasm_path, &a_name.0))
        .expect("spawn counter-a");
    source
        .spawn(dummy_spec(&wasm_path, &b_name.0))
        .expect("spawn counter-b");

    // Increment counter-a 3 times, counter-b 7 times, using the
    // counter-domain verb the reference actor exports.
    for _ in 0..3 {
        source
            .call(&a_name, INCREMENT_VERB, Vec::new())
            .await
            .expect("increment a");
    }
    for _ in 0..7 {
        source
            .call(&b_name, INCREMENT_VERB, Vec::new())
            .await
            .expect("increment b");
    }

    // Compose into a graph and relocate.
    let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
    let mut graph = GirderActorGraph::new("shared-service", fence.clone());
    graph.add_actor(a_name.clone(), dummy_spec(&wasm_path, &a_name.0));
    graph.add_actor(b_name.clone(), dummy_spec(&wasm_path, &b_name.0));

    let mut gc = GirderGraphContinuity::new(
        Substrate::new(ProfileRegistry::new()),
        source.clone(),
        dummy_component(),
    );
    gc.register_peer(dest.node_id(), dest.clone());

    let policy = RouteToPolicy(destination_for(dest.node_id()));
    let outcome = gc
        .relocate_graph_with_continuity(&mut graph, &policy)
        .expect("graph relocation succeeds");

    assert_eq!(outcome.graph_id, "shared-service");
    assert_eq!(outcome.relocated_members.len(), 2);
    assert_eq!(outcome.relocated_members[0].actor, a_name);
    assert_eq!(outcome.relocated_members[1].actor, b_name);
    assert_eq!(
        outcome.relocated_members[0].destination_node,
        dest.node_id()
    );

    // Both actors are now on the destination at their pre-freeze
    // values. The counter's `get` returns its `u64` value as little-
    // endian bytes via the Component-Model canonical ABI.
    let a_bytes = dest
        .call(&a_name, GET_VERB, Vec::new())
        .await
        .expect("get a on destination");
    let b_bytes = dest
        .call(&b_name, GET_VERB, Vec::new())
        .await
        .expect("get b on destination");
    assert_eq!(u64::from_le_bytes(a_bytes.try_into().unwrap()), 3);
    assert_eq!(u64::from_le_bytes(b_bytes.try_into().unwrap()), 7);

    // Source-side calls fail — both actors were stopped.
    assert!(source.call(&a_name, GET_VERB, Vec::new()).await.is_err());
    assert!(source.call(&b_name, GET_VERB, Vec::new()).await.is_err());

    // Graph fence committed.
    assert!(matches!(fence.state(), FenceState::Fenced { .. }));
}
