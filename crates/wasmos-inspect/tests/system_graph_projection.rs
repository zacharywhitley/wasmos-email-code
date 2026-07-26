//! Phase-10.N regression tests — the Inspect projection of the
//! Phase-6.10 arbitrary-system-graph companion (`system_nodes` /
//! `system_edges`) mirrors what the populators wrote.
//!
//! Before these landed the Phase-6.10 exerciser
//! (`crates/wasmos-control-plane-ref/tests/lifecycle.rs`) had to reach
//! past `wasmos_inspect::Inspect` and read directly off
//! `GraphSet::running.system_nodes()`. This file closes that gap: every
//! projected field/variant/attribute here comes back through the same
//! WIT-shape surface operator UX will consume.
//!
//! Scope is deliberately narrow — the populators themselves have unit
//! tests in `wasmos-graph`; here we only verify the projection is
//! lossless. One test per populator (four total).

use std::collections::BTreeMap;

use wasmos_capability::{CapabilityId, ProviderRegistry};
use wasmos_graph::{
    DesiredGraph, GraphSet, NodeId, RunningGraph, SystemEdgeKind, SystemNode, SystemNodeKind,
};
use wasmos_inspect::{Inspect, WitGraphEdgeKind, WitGraphNodeKind};
use wasmos_machine::{BootstrapCapabilities, MachineGraph, WasmFeature};

// ---------------------------------------------------------------------
// Helpers — build the smallest possible GraphSet with an empty resolved
// graph so we can focus on the Phase-6.10 companion writes.
// ---------------------------------------------------------------------

fn nid(id: &str) -> NodeId {
    NodeId::new(id).expect("node id")
}

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).expect("capability id")
}

fn machine() -> MachineGraph {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.push(WasmFeature::CoreWasm);
    MachineGraph::from_capabilities("wasmtime", None, &caps)
}

/// Build a `GraphSet` whose only interesting content is what the caller
/// writes onto `running` via the Phase-6.10 populators.
fn graph_set_with(running: RunningGraph) -> GraphSet {
    GraphSet::new(
        DesiredGraph::new(),
        machine(),
        wasmos_graph::ResolvedGraph::new(),
        running,
    )
}

// ---------------------------------------------------------------------
// record_component_loaded → system_nodes projection
// ---------------------------------------------------------------------

#[test]
fn record_component_loaded_surfaces_on_projected_system_nodes() {
    let mut running = RunningGraph::new();
    let node = SystemNode::new(
        nid("cmp-alpha"),
        SystemNodeKind::Component,
        "component alpha",
    )
    .with_attribute("url", "wasm://cmp-alpha")
    .with_attribute("shape", "v1");
    running.record_component_loaded(node);

    let set = graph_set_with(running);
    let registry = ProviderRegistry::new();
    let insp = Inspect::new(&set, &registry);

    let projection = insp.running_graph();

    // System edges: none written yet.
    assert!(
        projection.system_edges.is_empty(),
        "record_component_loaded writes no edges"
    );

    // System nodes: one entry, faithful to what we wrote.
    assert_eq!(projection.system_nodes.len(), 1, "one loaded component");
    let n = &projection.system_nodes[0];
    assert_eq!(n.id, "cmp-alpha");
    assert_eq!(n.kind, WitGraphNodeKind::Component);
    assert_eq!(n.label, "component alpha");
    // Attribute order matches the recorder's `.with_attribute` call
    // order (insertion order preserved through projection).
    assert_eq!(
        n.attributes,
        vec![
            (String::from("url"), String::from("wasm://cmp-alpha")),
            (String::from("shape"), String::from("v1")),
        ]
    );

    // Non-running views stay empty (populators only run post-handoff).
    assert!(insp.desired_graph().system_nodes.is_empty());
    assert!(insp.desired_graph().system_edges.is_empty());
    assert!(insp.resolved_graph().system_nodes.is_empty());
    assert!(insp.resolved_graph().system_edges.is_empty());
}

// ---------------------------------------------------------------------
// record_component_replaced → Replaces edge (from=new, to=old)
// ---------------------------------------------------------------------

#[test]
fn record_component_replaced_surfaces_replaces_edge_with_successor_direction() {
    let mut running = RunningGraph::new();
    let old_id = nid("cmp-old");
    let old = SystemNode::new(old_id.clone(), SystemNodeKind::Component, "predecessor");
    let successor = SystemNode::new(
        nid("cmp-new"),
        SystemNodeKind::ReplacedInstance,
        "successor",
    )
    .with_attribute("rationale", "hot-patch");
    running.record_component_loaded(old);
    running.record_component_replaced(&old_id, successor);

    let set = graph_set_with(running);
    let registry = ProviderRegistry::new();
    let insp = Inspect::new(&set, &registry);
    let projection = insp.running_graph();

    // Predecessor was retracted; successor remains under system_nodes.
    assert_eq!(projection.system_nodes.len(), 1);
    let n = &projection.system_nodes[0];
    assert_eq!(n.id, "cmp-new");
    assert_eq!(n.kind, WitGraphNodeKind::ReplacedInstance);
    assert_eq!(
        n.attributes,
        vec![(String::from("rationale"), String::from("hot-patch"))]
    );

    // Exactly one Replaces edge, direction is successor → predecessor
    // per the Phase-6.10 semantics (`from = new`, `to = old`).
    assert_eq!(projection.system_edges.len(), 1);
    let e = &projection.system_edges[0];
    assert_eq!(e.kind, WitGraphEdgeKind::Replaces);
    assert_eq!(e.from, "cmp-new", "Replaces edge: from = successor");
    assert_eq!(e.to, "cmp-old", "Replaces edge: to = predecessor");
    // Populator emits an empty attribute bag on Replaces edges.
    assert!(e.attributes.is_empty());
}

// ---------------------------------------------------------------------
// record_component_failed → RunningInstance node with failure.reason
// ---------------------------------------------------------------------

#[test]
fn record_component_failed_surfaces_failure_reason_attribute() {
    let mut running = RunningGraph::new();
    let id = nid("cmp-crash");
    // No matching RunningNode is required — the populator still
    // upserts on the system-node side, which is what we're projecting.
    running.record_component_failed(&id, "disk full");

    let set = graph_set_with(running);
    let registry = ProviderRegistry::new();
    let insp = Inspect::new(&set, &registry);
    let projection = insp.running_graph();

    assert_eq!(projection.system_nodes.len(), 1);
    let n = &projection.system_nodes[0];
    assert_eq!(n.id, "cmp-crash");
    assert_eq!(n.kind, WitGraphNodeKind::RunningInstance);
    assert!(n.label.contains("disk full"));
    // Attribute-bag key/value the populator writes.
    let attrs: BTreeMap<&str, &str> = n
        .attributes
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(attrs.get("failure.reason"), Some(&"disk full"));

    // Failures don't record edges.
    assert!(projection.system_edges.is_empty());
}

// ---------------------------------------------------------------------
// record_capability_grant → CapabilityGrant edge + capability attr
// ---------------------------------------------------------------------

#[test]
fn record_capability_grant_surfaces_capability_grant_edge_with_attribute() {
    let mut running = RunningGraph::new();
    let from = nid("cmp-granter");
    let to = nid("cmp-grantee");
    let capability = cap("wasi.filesystem");
    running.record_capability_grant(&from, &to, &capability);
    // Duplicate grant deduped by the populator — projection reflects that.
    running.record_capability_grant(&from, &to, &capability);

    let set = graph_set_with(running);
    let registry = ProviderRegistry::new();
    let insp = Inspect::new(&set, &registry);
    let projection = insp.running_graph();

    // Grants don't upsert system-node entries.
    assert!(projection.system_nodes.is_empty());

    // Exactly one edge (dedupe survived projection).
    assert_eq!(projection.system_edges.len(), 1);
    let e = &projection.system_edges[0];
    assert_eq!(e.kind, WitGraphEdgeKind::CapabilityGrant);
    assert_eq!(e.from, "cmp-granter", "grant edge: from = granter");
    assert_eq!(e.to, "cmp-grantee", "grant edge: to = grantee");
    // Populator stashes the capability id under `attributes["capability"]`.
    assert_eq!(
        e.attributes,
        vec![(String::from("capability"), String::from("wasi.filesystem"))]
    );
}

// ---------------------------------------------------------------------
// Cross-cutting sanity — all four populators, one graph, one projection
// pass. Covers the case where the exerciser mixes populators and needs
// projected node + edge counts to add up.
// ---------------------------------------------------------------------

#[test]
fn all_four_populators_project_together_without_loss() {
    let mut running = RunningGraph::new();

    // 1) load two components
    for id in ["cmp-a", "cmp-b"] {
        running.record_component_loaded(SystemNode::new(
            nid(id),
            SystemNodeKind::Component,
            id,
        ));
    }
    // 2) replace cmp-a with cmp-a-v2
    running.record_component_replaced(
        &nid("cmp-a"),
        SystemNode::new(nid("cmp-a-v2"), SystemNodeKind::ReplacedInstance, "successor"),
    );
    // 3) fail cmp-b
    running.record_component_failed(&nid("cmp-b"), "panic");
    // 4) grant a capability from cmp-a-v2 → cmp-b
    running.record_capability_grant(
        &nid("cmp-a-v2"),
        &nid("cmp-b"),
        &cap("wasi.filesystem"),
    );

    let set = graph_set_with(running);
    let registry = ProviderRegistry::new();
    let insp = Inspect::new(&set, &registry);
    let projection = insp.running_graph();

    // Nodes surviving: cmp-a-v2 (successor), cmp-b (with failure).
    let ids: Vec<&str> = projection
        .system_nodes
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert!(ids.contains(&"cmp-a-v2"), "successor present");
    assert!(ids.contains(&"cmp-b"), "failed node present (upserted)");
    assert!(!ids.contains(&"cmp-a"), "old predecessor retracted");

    // Edges: one Replaces + one CapabilityGrant.
    let kinds: Vec<WitGraphEdgeKind> = projection
        .system_edges
        .iter()
        .map(|e| e.kind)
        .collect();
    assert!(kinds.contains(&WitGraphEdgeKind::Replaces));
    assert!(kinds.contains(&WitGraphEdgeKind::CapabilityGrant));
    assert_eq!(projection.system_edges.len(), 2);

    // Sanity: the underlying wasmos-graph counts match what Inspect
    // projected — no drift between the two surfaces.
    assert_eq!(
        projection.system_nodes.len(),
        set.running.system_nodes().len()
    );
    assert_eq!(
        projection.system_edges.len(),
        set.running.system_edges().len()
    );

    // Verify variant round-trip: every SystemNodeKind we wrote reads
    // back as the paired WitGraphNodeKind.
    for src in set.running.system_nodes() {
        let projected = projection
            .system_nodes
            .iter()
            .find(|n| n.id == src.id.as_str())
            .expect("every source node projected");
        let expected: WitGraphNodeKind = src.kind.into();
        assert_eq!(projected.kind, expected);
    }
    // Same for edges.
    for src in set.running.system_edges() {
        let projected = projection
            .system_edges
            .iter()
            .find(|e| e.from == src.from.as_str() && e.to == src.to.as_str())
            .expect("every source edge projected");
        let expected: WitGraphEdgeKind = src.kind.into();
        assert_eq!(projected.kind, expected);
    }

    // SystemEdgeKind is Copy — silence an "unused import" if the loops
    // ever get pruned.
    let _ = SystemEdgeKind::Provides;
}
