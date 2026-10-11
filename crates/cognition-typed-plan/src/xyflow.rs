//! Emit a [`TypedPlan`] as `cognitionc-graph/xyflow/1.0` JSON —
//! the same schema `xet-wasm/crates/cognitionc::emit_xyflow_json_from_plan`
//! produces from a `wasmos_compose::PlanV1`.  Roadmap Track B.4
//! spike deliverable: the JS `PipelineGraphPanel` viewer in
//! `web/src/PipelineGraphPanel.jsx` renders the resulting JSON
//! unchanged.
//!
//! The schema shape at a glance:
//!
//! ```json
//! {
//!   "schema": "cognitionc-graph/xyflow/1.0",
//!   "nodes": [
//!     { "id": "comp-a", "type": "default",
//!       "position": { "x": 0, "y": 0 },
//!       "data": { "kind": "component", "label": "comp-a" } },
//!     ...
//!   ],
//!   "edges": [
//!     { "id": "b0", "source": "comp-a", "target": "comp-b",
//!       "sourceHandle": "out", "targetHandle": "in",
//!       "label": "out → in" },
//!     ...
//!   ]
//! }
//! ```
//!
//! Positions are zeroed — the JS viewer runs a dagre auto-
//! layout pass before rendering.  A binding with `consumer_id`
//! `None` renders as an edge from the provider to the plan's
//! root component (consistent with wasmos-compose semantics).

use crate::binding_ref::BindingRef;
use crate::plan::TypedPlan;
use serde_json::{json, Value};

/// The schema tag every emit carries.
pub const XYFLOW_SCHEMA: &str = "cognitionc-graph/xyflow/1.0";

impl TypedPlan {
    /// Emit a `cognitionc-graph/xyflow/1.0` JSON string.
    pub fn to_xyflow_json(&self) -> String {
        serde_json::to_string_pretty(&self.to_xyflow_value())
            .expect("xyflow JSON serialization is total for a well-formed TypedPlan")
    }

    /// Emit a `cognitionc-graph/xyflow/1.0` JSON value (for
    /// callers that want the parsed form or want to embed it in
    /// a larger response envelope).
    pub fn to_xyflow_value(&self) -> Value {
        let root = self.plan.root.clone();

        // Nodes.
        let nodes: Vec<Value> = self
            .plan
            .components
            .iter()
            .map(|c| {
                let is_root = c.id == root;
                let label = c.source.clone().unwrap_or_else(|| c.id.clone());
                json!({
                    "id": c.id,
                    "type": "default",
                    "position": { "x": 0, "y": 0 },
                    "data": {
                        "kind": "component",
                        "label": label,
                        "is_root": is_root,
                    }
                })
            })
            .collect();

        // Edges.
        let edges: Vec<Value> = self
            .plan
            .bindings
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let consumer = b.consumer_id.clone().unwrap_or_else(|| root.clone());
                let br = BindingRef::from_binding(b);
                let mode = self.mode_of(&br);
                let queue = self.queue_of(&br).map(|q| {
                    json!({
                        "capacity": q.capacity,
                        "policy": format!("{:?}", q.policy),
                    })
                });
                let type_tag = self.type_of(&br).map(|t| {
                    json!({
                        "package": t.package,
                        "interface": t.interface,
                        "name": t.name,
                    })
                });
                let mut value = json!({
                    "id": format!("b{i}"),
                    "source": b.provider_id,
                    "target": consumer,
                    "sourceHandle": b.export_name,
                    "targetHandle": b.import_name,
                    "label": format!("{} → {}", b.export_name, b.import_name),
                    "data": {
                        "mode": format!("{:?}", mode),
                    }
                });
                if let Some(q) = queue {
                    value["data"]["queue"] = q;
                }
                if let Some(t) = type_tag {
                    value["data"]["type_tag"] = t;
                }
                value
            })
            .collect();

        json!({
            "schema": XYFLOW_SCHEMA,
            "nodes": nodes,
            "edges": edges,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::TypedPlan;
    use wasmos_compose::plan::{
        Capability, ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn plan_with_two_components() -> PlanV1 {
        PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: Vec::new(),
                    source: Some("cognition:root-comp".into()),
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: Vec::new(),
                    source: Some("cognition:leaf-comp".into()),
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("root".into()),
                import_name: "in".into(),
                provider_id: "leaf".into(),
                export_name: "out".into(),
                rename: None,
            }],
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: Vec::<Capability>::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        }
    }

    #[test]
    fn schema_tag_matches_frontend_expectation() {
        let plan = plan_with_two_components();
        let tp = TypedPlan::from_plan(plan);
        let value = tp.to_xyflow_value();
        assert_eq!(value["schema"], XYFLOW_SCHEMA);
    }

    #[test]
    fn nodes_carry_component_ids_and_source_labels() {
        let tp = TypedPlan::from_plan(plan_with_two_components());
        let value = tp.to_xyflow_value();
        let nodes = value["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["id"], "root");
        assert_eq!(nodes[0]["data"]["label"], "cognition:root-comp");
        assert_eq!(nodes[0]["data"]["is_root"], true);
        assert_eq!(nodes[1]["id"], "leaf");
        assert_eq!(nodes[1]["data"]["is_root"], false);
    }

    #[test]
    fn edges_carry_binding_ports_and_computed_label() {
        let tp = TypedPlan::from_plan(plan_with_two_components());
        let value = tp.to_xyflow_value();
        let edges = value["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["source"], "leaf");
        assert_eq!(edges[0]["target"], "root");
        assert_eq!(edges[0]["sourceHandle"], "out");
        assert_eq!(edges[0]["targetHandle"], "in");
        assert_eq!(edges[0]["label"], "out → in");
    }

    #[test]
    fn round_trip_json_parses_back() {
        let tp = TypedPlan::from_plan(plan_with_two_components());
        let s = tp.to_xyflow_json();
        let parsed: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(parsed["schema"], XYFLOW_SCHEMA);
        assert_eq!(parsed["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["edges"].as_array().unwrap().len(), 1);
    }
}
