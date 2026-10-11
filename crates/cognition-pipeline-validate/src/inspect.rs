//! Inspection helpers over a [`cognition_typed_plan::TypedPlan`].
//!
//! Cheap read-only summaries useful for CLI banners, tests,
//! and downstream tools.

use cognition_pipeline_types::NodeLifecycle;
use cognition_typed_plan::TypedPlan;
use std::collections::HashSet;
use wasmos_compose::plan::ComponentSpec;

/// Aggregate shape stats returned by [`shape_summary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapeSummary {
    /// Total component count.
    pub nodes: usize,
    /// Total binding count.
    pub edges: usize,
    /// Components whose lifecycle is stateful
    /// (`ResourceInstance` or `StreamProcessor`).
    pub stateful_nodes: usize,
    /// Components with no incoming bindings.
    pub sources: usize,
    /// Components with no outgoing bindings.
    pub sinks: usize,
}

/// Cheap aggregate summary of a `TypedPlan`.
pub fn shape_summary(plan: &TypedPlan) -> ShapeSummary {
    let root_id = plan.plan.root.clone();

    let mut consumers: HashSet<String> = HashSet::new();
    let mut producers: HashSet<String> = HashSet::new();
    for binding in &plan.plan.bindings {
        producers.insert(binding.provider_id.clone());
        let consumer = binding
            .consumer_id
            .clone()
            .unwrap_or_else(|| root_id.clone());
        consumers.insert(consumer);
    }

    let sources = plan
        .plan
        .components
        .iter()
        .filter(|c| !consumers.contains(&c.id))
        .count();
    let sinks = plan
        .plan
        .components
        .iter()
        .filter(|c| !producers.contains(&c.id))
        .count();

    let stateful = plan
        .plan
        .components
        .iter()
        .filter(|c| plan.lifecycle_of(&c.id).is_stateful())
        .count();

    ShapeSummary {
        nodes: plan.plan.components.len(),
        edges: plan.plan.bindings.len(),
        stateful_nodes: stateful,
        sources,
        sinks,
    }
}

/// Components whose lifecycle is stateful (§21).
pub fn stateful_nodes(plan: &TypedPlan) -> Vec<&ComponentSpec> {
    plan.plan
        .components
        .iter()
        .filter(|c| plan.lifecycle_of(&c.id).is_stateful())
        .collect()
}

/// Components with no incoming bindings — the pipeline's
/// source(s).
pub fn source_nodes(plan: &TypedPlan) -> Vec<&ComponentSpec> {
    let root_id = plan.plan.root.clone();
    let consumers: HashSet<String> = plan
        .plan
        .bindings
        .iter()
        .map(|b| b.consumer_id.clone().unwrap_or_else(|| root_id.clone()))
        .collect();
    plan.plan
        .components
        .iter()
        .filter(|c| !consumers.contains(&c.id))
        .collect()
}

/// Components with no outgoing bindings — the pipeline's
/// sink(s).
pub fn sink_nodes(plan: &TypedPlan) -> Vec<&ComponentSpec> {
    let producers: HashSet<&str> = plan
        .plan
        .bindings
        .iter()
        .map(|b| b.provider_id.as_str())
        .collect();
    plan.plan
        .components
        .iter()
        .filter(|c| !producers.contains(c.id.as_str()))
        .collect()
}

/// Component IDs referencing a specific capability by textual
/// substring match in the component `source`.  Used to detect
/// over-granted capability sets (a capability granted but not
/// actually referenced by any component).
pub fn unused_capabilities(plan: &TypedPlan) -> Vec<&str> {
    let mut used: HashSet<&str> = HashSet::new();
    for c in &plan.plan.components {
        if let Some(source) = c.source.as_deref() {
            for cap in &plan.plan.policy.capabilities {
                if source.contains(cap.name.as_str()) {
                    used.insert(cap.name.as_str());
                }
            }
        }
    }
    plan.plan
        .policy
        .capabilities
        .iter()
        .map(|c| c.name.as_str())
        .filter(|name| !used.contains(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_pipeline_types::EdgeMode;
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        Capability, CapabilityLevel, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode,
        PlanV1, Policy, ResourceLimits,
    };

    fn plan_with_lifecycles(
        components: &[(&str, NodeLifecycle)],
        edges: &[(&str, &str)],
    ) -> TypedPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: components
                .first()
                .map(|(id, _)| (*id).into())
                .unwrap_or_default(),
            components: components
                .iter()
                .map(|(id, _)| ComponentSpec {
                    id: (*id).into(),
                    digest: Vec::new(),
                    source: Some(format!("cognition:{id}")),
                })
                .collect(),
            bindings: edges
                .iter()
                .map(|(src, dst)| ImportBinding {
                    consumer_id: Some((*dst).into()),
                    import_name: "in".into(),
                    provider_id: (*src).into(),
                    export_name: "out".into(),
                    rename: None,
                })
                .collect(),
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::new(),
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
        let mut tp = TypedPlan::from_plan(plan);
        for (id, lifecycle) in components {
            if !matches!(lifecycle, NodeLifecycle::Function) {
                tp = tp.with_lifecycle(*id, *lifecycle);
            }
        }
        tp
    }

    #[test]
    fn shape_summary_aggregates() {
        let plan = plan_with_lifecycles(
            &[
                ("a", NodeLifecycle::Function),
                ("b", NodeLifecycle::ResourceInstance),
                ("c", NodeLifecycle::StreamProcessor),
                ("d", NodeLifecycle::Function),
            ],
            &[("a", "b"), ("b", "c"), ("c", "d")],
        );
        let s = shape_summary(&plan);
        assert_eq!(s.nodes, 4);
        assert_eq!(s.edges, 3);
        assert_eq!(s.stateful_nodes, 2);
        assert_eq!(s.sources, 1);
        assert_eq!(s.sinks, 1);
    }

    #[test]
    fn stateful_nodes_returns_stateful_only() {
        let plan = plan_with_lifecycles(
            &[
                ("a", NodeLifecycle::Function),
                ("b", NodeLifecycle::ResourceInstance),
                ("c", NodeLifecycle::StreamProcessor),
            ],
            &[],
        );
        let ids: Vec<&str> = stateful_nodes(&plan)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ids, vec!["b", "c"]);
    }

    #[test]
    fn source_and_sink_detection() {
        let plan = plan_with_lifecycles(
            &[
                ("a", NodeLifecycle::Function),
                ("b", NodeLifecycle::Function),
                ("c", NodeLifecycle::Function),
            ],
            &[("a", "b"), ("b", "c")],
        );
        let sources: Vec<&str> = source_nodes(&plan)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        let sinks: Vec<&str> = sink_nodes(&plan)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(sources, vec!["a"]);
        assert_eq!(sinks, vec!["c"]);
    }

    #[test]
    fn unused_capabilities_flags_over_grant() {
        let mut plan = plan_with_lifecycles(
            &[("a", NodeLifecycle::Function), ("b", NodeLifecycle::Function)],
            &[("a", "b")],
        );
        plan.plan.policy.capabilities.push(Capability {
            name: "host:camera@1.0.0".into(),
            level: CapabilityLevel::Required,
        });
        plan.plan.policy.capabilities.push(Capability {
            name: "host:filesystem@1.0.0".into(),
            level: CapabilityLevel::Required,
        });
        // No component references either capability in its
        // `source` string.
        let unused = unused_capabilities(&plan);
        assert_eq!(unused.len(), 2);
    }

    #[test]
    fn unused_capabilities_recognizes_textual_reference() {
        let mut plan = plan_with_lifecycles(
            &[("a", NodeLifecycle::Function), ("b", NodeLifecycle::Function)],
            &[("a", "b")],
        );
        plan.plan.components[0].source =
            Some("cognition:host:camera@1.0.0/webcam".into());
        plan.plan.policy.capabilities.push(Capability {
            name: "host:camera@1.0.0".into(),
            level: CapabilityLevel::Required,
        });
        let unused = unused_capabilities(&plan);
        assert!(unused.is_empty(), "capability referenced in the component source");
    }

    #[test]
    fn edge_mode_default_is_value_when_no_side_table_entry() {
        let plan = plan_with_lifecycles(
            &[("a", NodeLifecycle::Function), ("b", NodeLifecycle::Function)],
            &[("a", "b")],
        );
        let br = BindingRef::from_binding(&plan.plan.bindings[0]);
        assert_eq!(plan.mode_of(&br), EdgeMode::Value);
    }
}
