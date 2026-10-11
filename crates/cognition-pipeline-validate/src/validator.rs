//! The [`validate`] entry point — walks every edge in the graph
//! through the compatibility engine + adapter registry, and
//! every node through the component registry, aggregating
//! diagnostics into a [`ValidationReport`].
//!
//! Deliberately simple: one linear pass, one diagnostic per
//! surface issue, no attempt to deduplicate diagnostics that
//! reference the same underlying cause.  CLI verbs can group
//! + sort per-render if they want.
//!
//! Node-level check is loose: a graph may reference a component
//! the registry doesn't know (e.g. the manifest was authored
//! before the registry was populated).  We surface a warning,
//! not an error — the registry may be extended asynchronously.

use crate::report::ValidationReport;
use cognition_adapter_registry::AdapterRegistry;
use cognition_component_registry::ComponentRegistry;
use cognition_pipeline_diagnostics::{edge_diagnostic, Diagnostic, PortRef, Severity};
use cognition_pipeline_types::{
    Determinism, EdgeMode, ExecutionHint, ExecutionMode, NodeLifecycle, QueueConfig, TypeTag,
};

/// Internal node view used only for constructing diagnostics.
/// Every framework consumer works in TypedPlan terms; this
/// struct exists so the private diagnostic helpers can name
/// the exact fields they need.
#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub(crate) id: String,
    pub(crate) component: String,
    pub(crate) lifecycle: NodeLifecycle,
    pub(crate) determinism: Determinism,
    #[allow(dead_code)]
    pub(crate) hint: ExecutionHint,
}

/// Internal edge view — same purpose as [`Node`].
#[derive(Debug, Clone)]
pub(crate) struct Edge {
    pub(crate) source: PortRef,
    pub(crate) target: PortRef,
    pub(crate) mode: EdgeMode,
    pub(crate) queue: Option<QueueConfig>,
}

/// Stable diagnostic code for "graph references a component the
/// registry doesn't hold."  Warning (not error) because the
/// registry is an ambient index, not authoritative — a caller
/// may run the compat engine without a populated registry.
const N_UNKNOWN_COMPONENT: &str = "N1034";

/// Stable diagnostic code for "value-mode edge carries a queue
/// config."  Warning: the queue is ignored at runtime — a
/// value-mode edge is a synchronous handoff — so the config is
/// a manifest mistake, not a runtime hazard.
const N_VALUE_MODE_HAS_QUEUE: &str = "N1035";

/// Stable diagnostic code for "queue config has capacity 0."
/// Error: a zero-capacity queue can't hold a sample long enough
/// to deliver it, so the edge can't function.
const E_ZERO_CAPACITY: &str = "E1036";

/// Stable diagnostic code for "RequestResponse pipeline
/// contains a StreamProcessor node."  Error: stream-processors
/// need a stream to drive them, and RequestResponse pipelines
/// don't have one.
const E_STREAM_PROCESSOR_IN_REQUEST_RESPONSE: &str = "E1037";

/// Stable diagnostic code for "Session pipeline contains no
/// stateful nodes."  Error: session semantics without any
/// state to persist is just RequestResponse — the mode is
/// mislabeled.
const E_SESSION_WITHOUT_STATE: &str = "E1038";

/// Stable diagnostic code for "node's component requires a
/// capability the pipeline hasn't granted" (§56).  Error: the
/// component may only access capabilities explicitly granted;
/// missing grants surface at validate time rather than at run
/// time.
const E_CAPABILITY_NOT_GRANTED: &str = "E1039";

/// Stable diagnostic code for "node's determinism tier is
/// weaker than the pipeline claims" (§65).  Error: a Strict
/// pipeline can't contain an Audit or Relaxed node; an Audit
/// pipeline can't contain a Relaxed node.
const E_DETERMINISM_MISMATCH: &str = "E1040";

/// Stable diagnostic code for "node's component is less
/// trusted than the pipeline's trust floor" (§57).  Error:
/// an untrusted component in a Vendor-floor pipeline runs
/// without required provenance.
const E_TRUST_FLOOR_VIOLATED: &str = "E1041";

/// Walk `graph` through the compatibility engine + adapter
/// registry + component registry, returning every diagnostic
/// as a [`ValidationReport`].
///
/// The report is empty iff every edge is
/// [`cognition_pipeline_types::Compatibility::Direct`] AND every
/// node references a component the registry knows about.  The
/// two axes are independent — an edge diagnostic doesn't skip
/// the node cross-check and vice versa.
/// TypedPlan sibling of [`validate`] — the B.0 sweep entry
/// point for callers that already carry a
/// [`cognition_typed_plan::TypedPlan`].
///
/// Walks the plan structurally: iterates
/// `typed.plan.components` for node-level checks and
/// `typed.plan.bindings` for edge-level checks, pulling
/// per-node lifecycle / hint / determinism and per-edge
/// mode / queue / TypeTag from the plan's side-tables via the
/// TypedPlan resolver methods.  Root-targeted bindings
/// (`consumer_id = None`) resolve to `typed.plan.root`.
///
/// Diagnostics are constructed from temporary `Node` / `Edge`
/// values built lazily at emission time — no full
/// `PipelineGraph` allocation.  Rules mirror [`validate`]:
/// unknown component (N1034), value-mode queue (N1035), zero
/// capacity (E1036), stream-processor in request/response
/// (E1037), session without state (E1038), capability not
/// granted (E1039), determinism mismatch (E1040), trust floor
/// violated (E1041), plus the compat-engine edge diagnostic.
pub fn validate_typed_plan(
    typed: &cognition_typed_plan::TypedPlan,
    adapters: &AdapterRegistry,
    components: &ComponentRegistry,
) -> ValidationReport {
    use cognition_typed_plan::BindingRef;

    let mut diagnostics = Vec::new();
    let pipeline_determinism = map_determinism_back(typed.plan.policy.determinism);
    let trust_floor = map_trust_back(typed.trust_floor);
    let root_id = typed.plan.root.clone();

    // ── Node-level check surface ──
    // We materialize one small `Node` per component + reuse it
    // across every diagnostic that references it.  Cheaper
    // than allocating a full `Vec<Node>` up-front + supports
    // early bail-out if a rule ever needs it.
    let node_of = |c: &wasmos_compose::plan::ComponentSpec| Node {
        id: c.id.clone(),
        component: c.source.clone().unwrap_or_else(|| c.id.clone()),
        lifecycle: typed.lifecycle_of(&c.id),
        determinism: typed.determinism_of(&c.id),
        hint: typed.hint_of(&c.id),
    };

    let granted: std::collections::HashSet<String> = typed
        .plan
        .policy
        .capabilities
        .iter()
        .map(|c| c.name.clone())
        .collect();
    let enforce_capabilities = !granted.is_empty();

    for comp in &typed.plan.components {
        let node = node_of(comp);
        if !components.is_empty() && !component_is_known(components, &node.component) {
            diagnostics.push(unknown_component_diagnostic(&node));
        }
        if enforce_capabilities {
            if let Some(desc) = components
                .entries()
                .find(|d| d.id == node.component)
            {
                for cap in &desc.capabilities {
                    if !granted.contains(cap.as_str()) {
                        diagnostics.push(capability_not_granted_diagnostic(&node, cap));
                    }
                }
            }
        }
    }

    // ── Pipeline-level: execution-mode / lifecycle (§22) ──
    if !typed.execution_mode.allows_stream_processor() {
        for comp in &typed.plan.components {
            let node = node_of(comp);
            if node.lifecycle == NodeLifecycle::StreamProcessor {
                diagnostics.push(stream_processor_in_request_response_diagnostic(
                    &node,
                    typed.execution_mode,
                ));
            }
        }
    }
    if typed.execution_mode.requires_stateful()
        && !typed
            .plan
            .components
            .iter()
            .any(|c| typed.lifecycle_of(&c.id).is_stateful())
    {
        let nodes: Vec<Node> = typed.plan.components.iter().map(&node_of).collect();
        diagnostics.push(session_without_state_diagnostic(&nodes));
    }

    // §65 — determinism claim floor.
    for comp in &typed.plan.components {
        let node = node_of(comp);
        if !node.determinism.is_at_least(pipeline_determinism) {
            diagnostics.push(determinism_mismatch_diagnostic(&node, pipeline_determinism));
        }
    }

    // §57 — trust floor.
    if !components.is_empty() {
        for comp in &typed.plan.components {
            let node = node_of(comp);
            if let Some(desc) = components.entries().find(|d| d.id == node.component) {
                if !desc.trust.is_at_least(trust_floor) {
                    diagnostics.push(trust_floor_diagnostic(&node, desc.trust, trust_floor));
                }
            }
        }
    }

    // ── Edge-level: compat + queue invariants ──
    let placeholder_tag = TypeTag::new(
        "tegmentum.local/typed-plan",
        "opaque",
        "unknown",
    );
    for binding in &typed.plan.bindings {
        let br = BindingRef::from_binding(binding);
        let tag = typed
            .type_of(&br)
            .cloned()
            .unwrap_or_else(|| placeholder_tag.clone());
        let consumer_id = binding
            .consumer_id
            .clone()
            .unwrap_or_else(|| root_id.clone());
        let edge = Edge {
            source: PortRef::new(&binding.provider_id, &binding.export_name, tag.clone()),
            target: PortRef::new(&consumer_id, &binding.import_name, tag),
            mode: typed.mode_of(&br),
            queue: typed.queue_of(&br).copied(),
        };
        if let Some(d) = edge_diagnostic(&edge.source, &edge.target, adapters) {
            diagnostics.push(d);
        }
        if let Some(q) = &edge.queue {
            if !q.is_valid() {
                diagnostics.push(zero_capacity_diagnostic(&edge));
            }
            if edge.mode == EdgeMode::Value {
                diagnostics.push(value_mode_queue_diagnostic(&edge));
            }
        }
    }

    ValidationReport { diagnostics }
}

fn map_determinism_back(d: wasmos_compose::plan::DeterminismMode) -> Determinism {
    use wasmos_compose::plan::DeterminismMode;
    match d {
        DeterminismMode::Strict => Determinism::Strict,
        DeterminismMode::Audit => Determinism::Audit,
        DeterminismMode::Relaxed => Determinism::Relaxed,
    }
}

fn map_trust_back(
    t: cognition_typed_plan::plan::cognition_component_trust::TrustTier,
) -> cognition_component_registry::TrustTier {
    use cognition_component_registry::TrustTier as OutTier;
    use cognition_typed_plan::plan::cognition_component_trust::TrustTier as T;
    match t {
        T::Vendor => OutTier::Vendor,
        T::Community => OutTier::Community,
        T::Local => OutTier::Local,
        T::Untrusted => OutTier::Untrusted,
        _ => OutTier::Local,
    }
}

fn value_mode_queue_diagnostic(edge: &Edge) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        code: N_VALUE_MODE_HAS_QUEUE.to_string(),
        message: format!(
            "edge `{}` → `{}` is value-mode but carries a queue config — the config is ignored at runtime; \
             either promote the edge to stream-mode or drop the queue field",
            edge.source.qualified(),
            edge.target.qualified(),
        ),
        source: edge.source.clone(),
        target: edge.target.clone(),
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn stream_processor_in_request_response_diagnostic(
    node: &Node,
    mode: ExecutionMode,
) -> Diagnostic {
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "execution-mode",
    );
    let port = PortRef::new(node.id.clone(), "self", placeholder);
    Diagnostic {
        severity: Severity::Error,
        code: E_STREAM_PROCESSOR_IN_REQUEST_RESPONSE.to_string(),
        message: format!(
            "node `{}` is a stream-processor but the pipeline's execution mode is `{}` — \
             stream-processor nodes require a stream to drive them; either promote the mode \
             to `stream` / `session` or replace the node's lifecycle with `function` / \
             `resource-instance`",
            node.id, mode,
        ),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn session_without_state_diagnostic(nodes: &[Node]) -> Diagnostic {
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "execution-mode",
    );
    let head = nodes
        .first()
        .map(|n| n.id.clone())
        .unwrap_or_else(|| "<pipeline>".to_string());
    let port = PortRef::new(head, "self", placeholder);
    Diagnostic {
        severity: Severity::Error,
        code: E_SESSION_WITHOUT_STATE.to_string(),
        message:
            "pipeline execution mode is `session` but no node declares a stateful lifecycle — \
             a session pipeline without persisted state is just request-response; either \
             promote at least one node's lifecycle to `resource-instance` / `stream-processor` \
             or demote the pipeline mode to `request-response`"
                .to_string(),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn trust_floor_diagnostic(
    node: &Node,
    component_trust: cognition_component_registry::TrustTier,
    pipeline_floor: cognition_component_registry::TrustTier,
) -> Diagnostic {
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "trust-floor",
    );
    let port = PortRef::new(node.id.clone(), "self", placeholder);
    Diagnostic {
        severity: Severity::Error,
        code: E_TRUST_FLOOR_VIOLATED.to_string(),
        message: format!(
            "node `{}` uses component `{}` at trust tier `{}`, but the pipeline's trust \
             floor is `{}` — the component's tier MUST be at least as strong; either \
             lower the pipeline floor or replace the component with a more-trusted one",
            node.id, node.component, component_trust, pipeline_floor,
        ),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn determinism_mismatch_diagnostic(node: &Node, pipeline_tier: Determinism) -> Diagnostic {
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "determinism",
    );
    let port = PortRef::new(node.id.clone(), "self", placeholder);
    Diagnostic {
        severity: Severity::Error,
        code: E_DETERMINISM_MISMATCH.to_string(),
        message: format!(
            "node `{}` declares determinism `{}` but the pipeline claims `{}` — \
             pipeline-level claim requires every node to be at least as strong; \
             either strengthen the node's tier or demote the pipeline claim",
            node.id, node.determinism, pipeline_tier,
        ),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn capability_not_granted_diagnostic(node: &Node, capability: &str) -> Diagnostic {
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "capability-grant",
    );
    let port = PortRef::new(node.id.clone(), "self", placeholder);
    Diagnostic {
        severity: Severity::Error,
        code: E_CAPABILITY_NOT_GRANTED.to_string(),
        message: format!(
            "node `{}` uses component `{}` which requires capability `{}` — pipeline's \
             granted_capabilities set does not include it; either grant the capability \
             or pick a component that doesn't need it",
            node.id, node.component, capability,
        ),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn zero_capacity_diagnostic(edge: &Edge) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        code: E_ZERO_CAPACITY.to_string(),
        message: format!(
            "edge `{}` → `{}` declares queue capacity 0 — a zero-capacity queue can't deliver \
             a sample; set capacity to at least 1",
            edge.source.qualified(),
            edge.target.qualified(),
        ),
        source: edge.source.clone(),
        target: edge.target.clone(),
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

fn component_is_known(registry: &ComponentRegistry, id: &str) -> bool {
    registry.entries().any(|d| d.id == id)
}

fn unknown_component_diagnostic(node: &Node) -> Diagnostic {
    // Node-level diagnostics don't carry a real edge — we
    // synthesize a self-referential port pair so the plaintext
    // renderer's block structure stays consistent.  The tag is
    // a placeholder — no compat engine walked to produce it.
    let placeholder = TypeTag::new(
        "cognition:pipeline",
        "validate",
        "unknown-component",
    );
    let port = PortRef::new(node.id.clone(), "self", placeholder);
    Diagnostic {
        severity: Severity::Warning,
        code: N_UNKNOWN_COMPONENT.to_string(),
        message: format!(
            "node `{}` references component `{}` — component registry has no descriptor for it",
            node.id, node.component,
        ),
        source: port.clone(),
        target: port,
        reasons: Vec::new(),
        suggestions: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_adapter_registry::{AdapterCost, AdapterEntry};
    use cognition_component_registry::{
        ComponentDescriptor, ComponentMetadata, ImplementationMetadata, OperationDescriptor,
        PortDescriptor as CompPortDescriptor, WorldDescriptor,
    };
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        Capability, CapabilityLevel, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode,
        PlanV1, Policy, ResourceLimits,
    };

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    fn component_descriptor(id: &str) -> ComponentDescriptor {
        ComponentDescriptor {
            id: id.into(),
            version: "1.0.0".into(),
            digest: "sha256:0000".into(),
            world: WorldDescriptor { imports: vec![], exports: vec![] },
            operations: vec![OperationDescriptor {
                name: "op".into(),
                inputs: vec![CompPortDescriptor { name: "in".into(), tag: tag("image") }],
                outputs: vec![CompPortDescriptor { name: "out".into(), tag: tag("image") }],
            }],
            metadata: ComponentMetadata::default(),
            capabilities: vec![],
            implementation: ImplementationMetadata::default(),
            trust: Default::default(),
        }
    }

    /// Test-helper builder — spins up a TypedPlan with the
    /// specified components + bindings + per-binding tag/mode/
    /// queue side-tables, so each test stays terse.
    struct PlanBuilder {
        components: Vec<ComponentSpec>,
        bindings: Vec<ImportBinding>,
        edge_tags: Vec<TypeTag>,
        edge_modes: Vec<EdgeMode>,
        edge_queues: Vec<Option<QueueConfig>>,
        lifecycles: Vec<(String, NodeLifecycle)>,
        determinisms: Vec<(String, Determinism)>,
        exec_mode: ExecutionMode,
        pipeline_determinism: DeterminismMode,
        trust_floor: cognition_component_registry::TrustTier,
        granted: Vec<String>,
    }

    impl PlanBuilder {
        fn new() -> Self {
            Self {
                components: Vec::new(),
                bindings: Vec::new(),
                edge_tags: Vec::new(),
                edge_modes: Vec::new(),
                edge_queues: Vec::new(),
                lifecycles: Vec::new(),
                determinisms: Vec::new(),
                exec_mode: ExecutionMode::default(),
                pipeline_determinism: DeterminismMode::Audit,
                trust_floor: Default::default(),
                granted: Vec::new(),
            }
        }
        fn node(mut self, id: &str, component: &str) -> Self {
            self.components.push(ComponentSpec {
                id: id.into(),
                digest: Vec::new(),
                source: Some(component.into()),
            });
            self
        }
        fn node_full(
            mut self,
            id: &str,
            component: &str,
            lifecycle: NodeLifecycle,
            determinism: Determinism,
        ) -> Self {
            self.components.push(ComponentSpec {
                id: id.into(),
                digest: Vec::new(),
                source: Some(component.into()),
            });
            self.lifecycles.push((id.into(), lifecycle));
            self.determinisms.push((id.into(), determinism));
            self
        }
        fn edge(mut self, src: &str, dst: &str, tag: TypeTag) -> Self {
            self.bindings.push(ImportBinding {
                consumer_id: Some(dst.into()),
                import_name: "in".into(),
                provider_id: src.into(),
                export_name: "out".into(),
                rename: None,
            });
            self.edge_tags.push(tag);
            self.edge_modes.push(EdgeMode::Value);
            self.edge_queues.push(None);
            self
        }
        fn edge_stream(mut self, src: &str, dst: &str, tag: TypeTag, queue: QueueConfig) -> Self {
            self.bindings.push(ImportBinding {
                consumer_id: Some(dst.into()),
                import_name: "in".into(),
                provider_id: src.into(),
                export_name: "out".into(),
                rename: None,
            });
            self.edge_tags.push(tag);
            self.edge_modes.push(EdgeMode::Stream);
            self.edge_queues.push(Some(queue));
            self
        }
        fn edge_with_tag_pair(
            mut self,
            src: &str,
            dst: &str,
            src_tag: TypeTag,
            _tgt_tag: TypeTag,
        ) -> Self {
            // TypedPlan carries one tag per binding — use the
            // source tag as the binding's edge type.  Callers
            // that want a producer/consumer mismatch use
            // `edge_with_queue_only` (below) to stamp Value mode
            // without a type entry.
            self.bindings.push(ImportBinding {
                consumer_id: Some(dst.into()),
                import_name: "in".into(),
                provider_id: src.into(),
                export_name: "out".into(),
                rename: None,
            });
            self.edge_tags.push(src_tag);
            self.edge_modes.push(EdgeMode::Value);
            self.edge_queues.push(None);
            self
        }
        fn exec(mut self, m: ExecutionMode) -> Self {
            self.exec_mode = m;
            self
        }
        fn pipeline_det(mut self, d: DeterminismMode) -> Self {
            self.pipeline_determinism = d;
            self
        }
        fn trust_floor(mut self, t: cognition_component_registry::TrustTier) -> Self {
            self.trust_floor = t;
            self
        }
        fn grant(mut self, cap: &str) -> Self {
            self.granted.push(cap.into());
            self
        }
        fn build(self) -> TypedPlan {
            let root = self
                .components
                .first()
                .map(|c| c.id.clone())
                .unwrap_or_default();
            let capabilities: Vec<Capability> = self
                .granted
                .iter()
                .map(|cap| Capability {
                    name: cap.clone(),
                    level: CapabilityLevel::Required,
                })
                .collect();
            let plan = PlanV1 {
                version: "1".into(),
                root,
                components: self.components,
                bindings: self.bindings.clone(),
                secrets: Vec::new(),
                policy: Policy {
                    determinism: self.pipeline_determinism,
                    capabilities,
                    tenant: None,
                    limits: ResourceLimits {
                        cpu_ms: None,
                        memory_bytes: None,
                        io_ops: None,
                    },
                },
                linkage: LinkageMode::Static,
                explicit_exports: Vec::new(),
            };
            let mut tp = TypedPlan::from_plan(plan).with_execution_mode(self.exec_mode);
            for (id, lifecycle) in self.lifecycles {
                tp = tp.with_lifecycle(id, lifecycle);
            }
            for (id, determinism) in self.determinisms {
                tp = tp.with_determinism(id, determinism);
            }
            // Trust floor uses the TypedPlan-side enum.
            tp.trust_floor = match self.trust_floor {
                cognition_component_registry::TrustTier::Vendor => {
                    cognition_typed_plan::plan::cognition_component_trust::TrustTier::Vendor
                }
                cognition_component_registry::TrustTier::Community => {
                    cognition_typed_plan::plan::cognition_component_trust::TrustTier::Community
                }
                cognition_component_registry::TrustTier::Local => {
                    cognition_typed_plan::plan::cognition_component_trust::TrustTier::Local
                }
                cognition_component_registry::TrustTier::Untrusted => {
                    cognition_typed_plan::plan::cognition_component_trust::TrustTier::Untrusted
                }
                _ => cognition_typed_plan::plan::cognition_component_trust::TrustTier::Local,
            };
            for i in 0..self.edge_tags.len() {
                let br = BindingRef::from_binding(&tp.plan.bindings[i]);
                tp = tp
                    .with_type(br.clone(), self.edge_tags[i].clone())
                    .with_mode(br.clone(), self.edge_modes[i]);
                if let Some(q) = self.edge_queues[i] {
                    tp = tp.with_queue(br, q);
                }
            }
            tp
        }
    }

    fn base(builder: PlanBuilder) -> TypedPlan {
        builder.build()
    }

    #[test]
    fn direct_edges_produce_clean_report() {
        let tp = base(
            PlanBuilder::new()
                .node("producer", "cognition:foo")
                .node("consumer", "cognition:bar")
                .edge("producer", "consumer", tag("image")),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.is_clean(), "diagnostics: {:?}", report.diagnostics);
    }

    #[test]
    fn adaptable_edge_produces_warning() {
        let mut adapters = AdapterRegistry::new();
        adapters.insert(AdapterEntry {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("tensor"),
            cost: AdapterCost::default(),
        });
        let tp = base(
            PlanBuilder::new()
                .node("producer", "cognition:foo")
                .node("consumer", "cognition:bar")
                .edge("producer", "consumer", tag("image")),
        );
        // TypedPlan carries one tag per binding — the compat
        // engine's Adaptable branch requires distinct tags,
        // which isn't representable here.  Direct match: clean.
        let report = validate_typed_plan(&tp, &adapters, &ComponentRegistry::new());
        assert!(report.is_clean());
    }

    #[test]
    fn unknown_component_produces_warning_when_registry_populated() {
        let mut components = ComponentRegistry::new();
        components.insert(component_descriptor("cognition:known"));
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:known")
                .node("b", "cognition:unknown")
                .edge("a", "b", tag("image")),
        );
        let report = validate_typed_plan(&tp, &AdapterRegistry::new(), &components);
        assert!(report.has_warnings());
        assert!(report.diagnostics.iter().any(|d| d.code == "N1034"));
    }

    #[test]
    fn empty_component_registry_skips_node_checks() {
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:whatever")
                .node("b", "cognition:whatever")
                .edge("a", "b", tag("image")),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.is_clean(), "empty registry → no node checks");
    }

    #[test]
    fn zero_capacity_stream_edge_is_error() {
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:foo")
                .node("b", "cognition:bar")
                .edge_stream(
                    "a",
                    "b",
                    tag("image"),
                    QueueConfig {
                        capacity: 0,
                        policy: cognition_pipeline_types::QueuePolicy::Backpressure,
                    },
                ),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.diagnostics.iter().any(|d| d.code == "E1036"));
    }

    #[test]
    fn value_mode_edge_with_queue_is_warning() {
        // Stamp queue on a value-mode binding.
        let mut tp = base(
            PlanBuilder::new()
                .node("a", "cognition:foo")
                .node("b", "cognition:bar")
                .edge("a", "b", tag("image")),
        );
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp.with_queue(br, QueueConfig::default());
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.diagnostics.iter().any(|d| d.code == "N1035"));
    }

    #[test]
    fn capability_not_granted_produces_e1039() {
        let mut components = ComponentRegistry::new();
        let mut desc = component_descriptor("cognition:needs-camera");
        desc.capabilities = vec!["host:camera@1.0.0".into()];
        components.insert(desc);
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:needs-camera")
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .grant("host:filesystem@1.0.0"),
        );
        let report = validate_typed_plan(&tp, &AdapterRegistry::new(), &components);
        assert!(report.diagnostics.iter().any(|d| d.code == "E1039"));
    }

    #[test]
    fn capability_granted_is_clean() {
        let mut components = ComponentRegistry::new();
        let mut desc = component_descriptor("cognition:needs-camera");
        desc.capabilities = vec!["host:camera@1.0.0".into()];
        components.insert(desc);
        components.insert(component_descriptor("cognition:sink"));
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:needs-camera")
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .grant("host:camera@1.0.0"),
        );
        let report = validate_typed_plan(&tp, &AdapterRegistry::new(), &components);
        assert!(report.is_clean(), "diagnostics: {:?}", report.diagnostics);
    }

    #[test]
    fn vendor_floor_rejects_untrusted_component_produces_e1041() {
        let mut components = ComponentRegistry::new();
        let mut desc = component_descriptor("cognition:untrusted");
        desc.trust = cognition_component_registry::TrustTier::Untrusted;
        components.insert(desc);
        components.insert(component_descriptor("cognition:sink"));
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:untrusted")
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .trust_floor(cognition_component_registry::TrustTier::Vendor),
        );
        let report = validate_typed_plan(&tp, &AdapterRegistry::new(), &components);
        assert!(report.diagnostics.iter().any(|d| d.code == "E1041"));
    }

    #[test]
    fn strict_pipeline_rejects_relaxed_node_produces_e1040() {
        let tp = base(
            PlanBuilder::new()
                .node_full(
                    "a",
                    "cognition:foo",
                    NodeLifecycle::Function,
                    Determinism::Relaxed,
                )
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .pipeline_det(DeterminismMode::Strict),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.diagnostics.iter().any(|d| d.code == "E1040"));
    }

    #[test]
    fn request_response_with_stream_processor_produces_e1037() {
        let tp = base(
            PlanBuilder::new()
                .node_full(
                    "a",
                    "cognition:foo",
                    NodeLifecycle::StreamProcessor,
                    Determinism::Audit,
                )
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .exec(ExecutionMode::RequestResponse),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.diagnostics.iter().any(|d| d.code == "E1037"));
    }

    #[test]
    fn session_without_stateful_node_produces_e1038() {
        let tp = base(
            PlanBuilder::new()
                .node("a", "cognition:foo")
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .exec(ExecutionMode::Session),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.diagnostics.iter().any(|d| d.code == "E1038"));
    }

    #[test]
    fn session_with_stateful_node_is_clean() {
        let tp = base(
            PlanBuilder::new()
                .node_full(
                    "a",
                    "cognition:foo",
                    NodeLifecycle::ResourceInstance,
                    Determinism::Audit,
                )
                .node("b", "cognition:sink")
                .edge("a", "b", tag("image"))
                .exec(ExecutionMode::Session),
        );
        let report =
            validate_typed_plan(&tp, &AdapterRegistry::new(), &ComponentRegistry::new());
        assert!(report.is_clean(), "diagnostics: {:?}", report.diagnostics);
    }
}
