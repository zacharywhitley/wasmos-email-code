//! Integration tests for [`wasmos_control_plane_ref::ReferenceOrchestrator`]
//! against the design §5-§10 flow.
//!
//! Each `#[test]` walks a full scenario:
//!
//!   `wasmos-init::run_bootstrap` (Phase 1) → construct `GraphSet` from
//!   the boot result → `ReferenceOrchestrator::attach_graphs` →
//!   `perform_handoff_populating` → post-handoff calls that exercise the
//!   Phase-6.10 populators → `wasmos-inspect` projections that read the
//!   populated graph back.
//!
//! Comparison against `StubOrchestrator` is included to make the
//! "populator writes are what makes the graph diverge from the
//! baseline" argument concretely — the stub touches nothing after
//! handoff, so the running graph reads as pure baseline; the reference
//! orchestrator produces the same baseline plus recorded events.

use std::collections::BTreeMap;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry, Requirement,
    RequirementClass,
};
use wasmos_control_plane_ref::{
    ControlPlaneErrorCause, GraphSetBridge, ReferenceOrchestrator,
    DEFAULT_REQUIRED_CAPABILITIES,
};
use wasmos_graph::{
    DesiredGraph, DivergenceKind, GraphSet, NodeId, NodeState, ResolutionExplanation,
    ResolvedGraph, ResolvedNode, RunningGraph, SystemEdgeKind, SystemNode, SystemNodeKind,
};
use wasmos_handoff::{
    perform_handoff_populating, HandoffContext, StubGraphs, StubOrchestrator,
};
use wasmos_init::{run_bootstrap, InitConfig, InitState, RuntimeIntent};
use wasmos_inspect::{render, Inspect, WitDivergenceKind, WitNodeState};
use wasmos_machine::{BootstrapCapabilities, StaticProbeSource, WasmFeature};

// ---------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).unwrap()
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id).unwrap()
}

/// Build a fixed InitConfig for the boot-then-handoff scenarios. Every
/// scenario uses the same config so the resolver plan is identical; the
/// scenarios differ in what the orchestrator does *after* handoff.
fn stub_init_config() -> InitConfig {
    InitConfig {
        runtime: Some(RuntimeIntent {
            provider: Some("wasmtime-test".into()),
            features_wanted: vec!["simd".into()],
            allow_provisioning: false,
        }),
        desired_system: DEFAULT_REQUIRED_CAPABILITIES
            .iter()
            .map(|id| Requirement {
                capability: cap(id),
                class: RequirementClass::Required,
                policy: BTreeMap::new(),
            })
            .collect(),
        security_policy: Vec::new(),
        module_policy: Vec::new(),
        logging: Vec::new(),
        audit: Vec::new(),
        storage: Vec::new(),
        networking: Vec::new(),
        control_plane: Some("wasmos-control-plane-ref".into()),
    }
}

/// Seed a provider registry with one HostNative row per default
/// required capability. Real boots go through Phase 5's resolver; here
/// the scenario is host-side and we don't wire the full resolver.
fn seed_registry() -> ProviderRegistry {
    let mut reg = ProviderRegistry::new();
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        reg.register(
            Provider::new(pid(&format!("prov-{c}")), cap(c), ProviderProvenance::HostNative),
        );
    }
    reg
}

/// Build a resolved graph mirroring `seed_registry` — one bound node
/// per default required capability, first-hit provider, minimal
/// explanation.
fn resolved_graph_matching_seed() -> ResolvedGraph {
    let mut g = ResolvedGraph::new();
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        let provider = Provider::new(
            pid(&format!("prov-{c}")),
            cap(c),
            ProviderProvenance::HostNative,
        );
        let explanation = ResolutionExplanation::new(
            cap(c),
            RequirementClass::Required,
            Some(pid(&format!("prov-{c}"))),
            format!("test pick prov-{c} for {c}"),
            Vec::new(),
        );
        g.nodes.push(ResolvedNode {
            capability: cap(c),
            provider: provider.clone(),
            selection_reason: explanation.reason.clone(),
            provenance: provider.provenance,
            trust_properties: provider.trust,
            explanation,
        });
    }
    g
}

/// Boot wasmos-init and assemble a GraphSet + registry pair suitable
/// for handoff. Phase 5 isn't wired end-to-end into `run_bootstrap`
/// yet, so we synthesize the resolver output that a real Phase 5 pass
/// would produce for `stub_init_config`.
fn boot_and_build_graphs() -> (GraphSet, ProviderRegistry, BootstrapLog) {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.push(WasmFeature::CoreWasm);
    caps.core_wasm_features.push(WasmFeature::Simd);
    let probe = StaticProbeSource::new(caps);
    let boot = run_bootstrap(stub_init_config(), &probe, "wasmtime-test")
        .expect("bootstrap should reach RUNNING");
    assert_eq!(boot.state, InitState::Running);

    let desired = DesiredGraph::from_init(stub_init_config().desired_system, &[]);
    let resolved = resolved_graph_matching_seed();
    let graphs = GraphSet::new(
        desired,
        boot.machine,
        resolved,
        RunningGraph::new(),
    );
    (graphs, seed_registry(), boot.log)
}

fn make_ctx(
    bridge: GraphSetBridge,
    registry: ProviderRegistry,
    log: BootstrapLog,
) -> HandoffContext<GraphSetBridge> {
    HandoffContext::new(BootstrapCapabilities::empty(), registry, bridge, log)
}

// ---------------------------------------------------------------------
// Scenario 1 — Load-and-inspect
// ---------------------------------------------------------------------

#[test]
fn scenario_load_and_inspect_three_components() {
    let (graphs, registry, log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let ctx = make_ctx(orch.bridge(), registry, log);
    perform_handoff_populating(&mut orch, ctx).expect("handoff should succeed");

    // Load three components.
    for i in 0..3 {
        let node = SystemNode::new(
            NodeId::new(format!("cmp-{i}")).unwrap(),
            SystemNodeKind::Component,
            format!("component-{i}"),
        )
        .with_attribute("url", format!("wasm://cmp-{i}"));
        orch.load_component(node).unwrap_or_else(|e| {
            panic!("load_component #{i} failed: {e}");
        });
    }

    // wasmos-inspect projection: all three under system_nodes.
    let shared = orch.graphs();
    let g = shared.borrow();
    let dummy_registry = ProviderRegistry::new();
    let insp = Inspect::new(&g, &dummy_registry);
    let running = insp.running_graph();
    // The `running_graph` projection covers the *capability-oriented*
    // running nodes (started Healthy at handoff). The dynamic
    // components live on `system_nodes` — check both.
    for i in 0..3 {
        let id_str = format!("cmp-{i}");
        assert!(
            g.running.system_nodes().iter().any(|n| n.id.as_str() == id_str),
            "system_nodes should include {id_str}"
        );
        assert!(
            orch.component_registry().keys().any(|k| k.as_str() == id_str),
            "registry should include {id_str}"
        );
    }
    // Baseline: every default required capability shows up Healthy.
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        let n = running
            .nodes
            .iter()
            .find(|n| n.capability == *c)
            .unwrap_or_else(|| panic!("running graph missing capability {c}"));
        assert_eq!(n.state, WitNodeState::Healthy);
    }
}

// ---------------------------------------------------------------------
// Scenario 2 — Replace-with-edge
// ---------------------------------------------------------------------

#[test]
fn scenario_replace_with_edge_preserves_resolved_and_records_successor() {
    let (graphs, registry, log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let ctx = make_ctx(orch.bridge(), registry, log);
    perform_handoff_populating(&mut orch, ctx).unwrap();

    // Load A.
    let a_id = orch
        .load_component(SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "a",
        ))
        .unwrap();
    // Replace A with B.
    orch.replace_component(
        &a_id,
        SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::ReplacedInstance,
            "b",
        ),
    )
    .unwrap();

    let shared = orch.graphs();
    let g = shared.borrow();

    // Resolved graph untouched — every default capability still resolves
    // to `prov-<cap>` per the seed.
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        let cap_id = cap(c);
        let node = g
            .resolved
            .nodes
            .iter()
            .find(|n| n.capability == cap_id)
            .unwrap_or_else(|| panic!("resolved graph lost {c}"));
        assert_eq!(node.provider.id.as_str(), format!("prov-{c}"));
    }

    // system_nodes shows B, not A.
    let sys_ids: Vec<&str> = g
        .running
        .system_nodes()
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert!(sys_ids.contains(&"cmp-b"), "system_nodes must include cmp-b");
    assert!(!sys_ids.contains(&"cmp-a"), "system_nodes must have dropped cmp-a");

    // system_edges includes a Replaces edge — new(cmp-b) → old(cmp-a).
    let edge = g
        .running
        .system_edges()
        .iter()
        .find(|e| matches!(e.kind, SystemEdgeKind::Replaces))
        .expect("expected Replaces edge");
    assert_eq!(edge.from.as_str(), "cmp-b");
    assert_eq!(edge.to.as_str(), "cmp-a");

    // Registry mirror: A dropped, B present.
    assert!(!orch.component_registry().contains_key(&a_id));
    assert!(orch
        .component_registry()
        .contains_key(&NodeId::new("cmp-b").unwrap()));
}

// ---------------------------------------------------------------------
// Scenario 3 — Failure-with-divergence
// ---------------------------------------------------------------------

#[test]
fn scenario_failure_flags_divergence_unhealthy() {
    let (graphs, registry, log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let ctx = make_ctx(orch.bridge(), registry, log);
    perform_handoff_populating(&mut orch, ctx).unwrap();

    // Fail one of the default running nodes. `component-model` is the
    // most operator-visible so use that.
    let target = NodeId::new("component-model").unwrap();
    orch.fail_component(&target, "test failure").unwrap();

    let shared = orch.graphs();
    let g = shared.borrow();

    // RunningGraph state transitioned to Failed.
    let rn = g.running.get(&target).unwrap();
    assert_eq!(rn.state, NodeState::Failed);

    // GraphSet::divergence flags this as Unhealthy — the divergence
    // API is what operator UX consumes.
    let div = g.divergence();
    let hits: Vec<DivergenceKind> = div
        .iter()
        .filter(|d| d.capability == cap("component-model"))
        .map(|d| d.kind)
        .collect();
    assert!(
        hits.contains(&DivergenceKind::Unhealthy),
        "component-model divergence should include Unhealthy, got {hits:?}"
    );

    // Inspect projection carries the same story through the WIT-shape
    // divergence list.
    let dummy_registry = ProviderRegistry::new();
    let insp = Inspect::new(&g, &dummy_registry);
    let running = insp.running_graph();
    assert!(running
        .divergence
        .iter()
        .any(|d| d.capability == "component-model"
            && d.kind == WitDivergenceKind::Unhealthy));

    // Reason recorded on the system-node annotation.
    let sys = g
        .running
        .system_nodes()
        .iter()
        .find(|n| n.id == target)
        .expect("system-node annotation present");
    assert!(sys
        .attributes
        .iter()
        .any(|(k, v)| k == "failure.reason" && v == "test failure"));
}

// ---------------------------------------------------------------------
// Scenario 4 — Capability grant-inspection
// ---------------------------------------------------------------------

#[test]
fn scenario_capability_grant_records_edge_with_kind_and_attributes() {
    let (graphs, registry, log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let ctx = make_ctx(orch.bridge(), registry, log);
    perform_handoff_populating(&mut orch, ctx).unwrap();

    // Load A + B, then grant `wasi.filesystem` from A to B.
    let a_id = orch
        .load_component(SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "a",
        ))
        .unwrap();
    let b_id = orch
        .load_component(SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::Component,
            "b",
        ))
        .unwrap();
    let granted = cap("wasi.filesystem");
    orch.grant_capability(&a_id, &b_id, &granted).unwrap();

    let shared = orch.graphs();
    let g = shared.borrow();
    let edge = g
        .running
        .system_edges()
        .iter()
        .find(|e| matches!(e.kind, SystemEdgeKind::CapabilityGrant))
        .expect("grant edge recorded");
    assert_eq!(edge.from, a_id);
    assert_eq!(edge.to, b_id);
    assert!(edge
        .attributes
        .iter()
        .any(|(k, v)| k == "capability" && v == "wasi.filesystem"));

    // Idempotent — a second grant with the same triple is deduped.
    drop(g);
    orch.grant_capability(&a_id, &b_id, &granted).unwrap();
    let g = shared.borrow();
    let grant_edges: Vec<_> = g
        .running
        .system_edges()
        .iter()
        .filter(|e| matches!(e.kind, SystemEdgeKind::CapabilityGrant))
        .collect();
    assert_eq!(grant_edges.len(), 1, "duplicate grant must be deduped");
}

// ---------------------------------------------------------------------
// Stub-vs-reference comparison — proves the divergence is caused by the
// reference orchestrator's populator use, not by the handoff plumbing.
// ---------------------------------------------------------------------

#[test]
fn stub_orchestrator_leaves_baseline_untouched() {
    // The stub orchestrator on top of `StubGraphs` walks the same
    // handoff pipeline but never records anything. The baseline
    // observable is: no system_nodes, no system_edges. The reference
    // orchestrator scenarios above all mutate at least one of those.
    let mut orch = StubOrchestrator::new("stub");
    let mut reg = ProviderRegistry::new();
    // StubOrchestrator has empty required_capabilities so this
    // registry only needs to be non-empty to pass the ContextIncomplete
    // check.
    reg.register(Provider::new(
        pid("prov-x"),
        cap("x"),
        ProviderProvenance::HostNative,
    ));
    let mut graphs = StubGraphs::new();
    graphs.push(
        cap("x"),
        Provider::new(pid("prov-x"), cap("x"), ProviderProvenance::HostNative),
    );
    let log = BootstrapLog::new();
    let ctx = HandoffContext::new(
        BootstrapCapabilities::empty(),
        reg,
        graphs,
        log,
    );
    perform_handoff_populating(&mut orch, ctx).unwrap();
    assert!(orch.accepted());
    // Nothing else observable — StubGraphs discards populate_running_at_handoff
    // and StubOrchestrator drops the context. The stub is deliberately
    // the "does nothing" baseline the reference orchestrator improves
    // on by wiring the Phase-6.10 populators.
}

// ---------------------------------------------------------------------
// Part C — end-to-end flow-through-wasmos-init check
// ---------------------------------------------------------------------

/// A short helper that ties everything together and returns the
/// rendered running-graph. The point is to prove the design §5-§10 flow
/// runs end-to-end:
///
///   `wasmos-init::run_bootstrap`
///     → assemble PopulatableGraphs (`GraphSetBridge`)
///     → `perform_handoff_populating(orchestrator, ctx)`
///     → orchestrator loads N components
///     → `wasmos-inspect::Inspect` reads the populated graph
///     → `render_system_graph` renders it for operator UX.
#[test]
fn part_c_end_to_end_flow_renders_populated_graph() {
    let (graphs, registry, log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let ctx = make_ctx(orch.bridge(), registry, log);
    perform_handoff_populating(&mut orch, ctx).unwrap();

    // Two components + one grant — a minimal but non-trivial scenario.
    let a_id = orch
        .load_component(SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "a",
        ))
        .unwrap();
    let b_id = orch
        .load_component(SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::Component,
            "b",
        ))
        .unwrap();
    orch.grant_capability(&a_id, &b_id, &cap("wasi.http")).unwrap();

    // Read back via wasmos-inspect + render helpers.
    let shared = orch.graphs();
    let g = shared.borrow();
    let dummy_registry = ProviderRegistry::new();
    let insp = Inspect::new(&g, &dummy_registry);
    let rendered = render::render_system_graph("running-graph", &insp.running_graph());
    // Baseline is on the WIT running graph.
    assert!(rendered.contains("running-graph"));
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        assert!(
            rendered.contains(c),
            "rendered running graph should mention {c}, got:\n{rendered}"
        );
    }
    // Grant + component annotations live on system_nodes / system_edges
    // — inspect's WIT projection doesn't yet cover those (Phase 10.N
    // territory), so verify them directly on the graph shape.
    assert!(g
        .running
        .system_nodes()
        .iter()
        .any(|n| n.id.as_str() == "cmp-a"));
    assert!(g
        .running
        .system_nodes()
        .iter()
        .any(|n| n.id.as_str() == "cmp-b"));
    assert!(g
        .running
        .system_edges()
        .iter()
        .any(|e| matches!(e.kind, SystemEdgeKind::CapabilityGrant)));
}

// ---------------------------------------------------------------------
// Guardrail — post-handoff methods refuse to run before accept_handoff.
// ---------------------------------------------------------------------

#[test]
fn every_post_handoff_method_refuses_before_accept() {
    let orch_ref = || {
        let mut o = ReferenceOrchestrator::with_defaults("ops-ctrl");
        let (g, _, _) = boot_and_build_graphs();
        o.attach_graphs(g);
        o
    };
    let mut orch = orch_ref();
    let node = SystemNode::new(
        NodeId::new("dyn").unwrap(),
        SystemNodeKind::Component,
        "dyn",
    );
    let e = orch.load_component(node.clone()).unwrap_err();
    assert_eq!(e.cause, ControlPlaneErrorCause::Internal);

    let mut orch = orch_ref();
    let e = orch
        .replace_component(&NodeId::new("dyn").unwrap(), node.clone())
        .unwrap_err();
    assert_eq!(e.cause, ControlPlaneErrorCause::Internal);

    let mut orch = orch_ref();
    let e = orch
        .fail_component(&NodeId::new("dyn").unwrap(), "x")
        .unwrap_err();
    assert_eq!(e.cause, ControlPlaneErrorCause::Internal);

    let mut orch = orch_ref();
    let e = orch
        .grant_capability(
            &NodeId::new("a").unwrap(),
            &NodeId::new("b").unwrap(),
            &cap("wasi.filesystem"),
        )
        .unwrap_err();
    assert_eq!(e.cause, ControlPlaneErrorCause::Internal);
}

// ---------------------------------------------------------------------
// GraphSetBridge — BootstrapGraphs::provider_for lending signature
// ---------------------------------------------------------------------

/// After the Phase-9 signature widening
/// (`BootstrapGraphs::provider_for -> Option<Provider>`), the bridge
/// can honor the call by cloning the resolved-node's provider row —
/// it is no longer forced to return `None` because of the
/// `Rc<RefCell<_>>` borrow-lifetime mismatch.
#[test]
fn bridge_provider_for_returns_resolved_provider_after_widening() {
    let (graphs, _registry, _log) = boot_and_build_graphs();
    let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
    orch.attach_graphs(graphs);
    let bridge = orch.bridge();

    // Every default required capability was seeded via
    // `resolved_graph_matching_seed` — each one resolves to a
    // `prov-{cap}` HostNative provider.
    for c in DEFAULT_REQUIRED_CAPABILITIES {
        let got = <GraphSetBridge as wasmos_handoff::BootstrapGraphs>::provider_for(
            &bridge,
            &cap(c),
        );
        let got = got.unwrap_or_else(|| panic!("bridge should surface provider for {c}"));
        assert_eq!(got.id.as_str(), &format!("prov-{c}"));
        assert_eq!(got.capability, cap(c));
        assert_eq!(got.provenance, ProviderProvenance::HostNative);
    }

    // Unregistered capability still reads as None.
    assert!(
        <GraphSetBridge as wasmos_handoff::BootstrapGraphs>::provider_for(
            &bridge,
            &cap("does.not.exist"),
        )
        .is_none()
    );
}
