//! [`ExecutionPlan`] + [`to_execution_plan`] — the §55 derivation
//! entry point.
//!
//! Given a [`PipelineGraph`], produces:
//!
//! - A topologically-sorted `Vec<ResolvedNode>` (upstream first,
//!   downstream last).
//! - A `Vec<ResolvedChannel>` — one per edge, with resolved
//!   producer + consumer indices into the sorted node list plus
//!   mode/queue metadata.
//! - Optional [`PipelineIdentity`] pin from the source graph so
//!   downstream observability can trace running plans back to
//!   their content-addressed pipeline id.
//!
//! Cycle detection surfaces as [`PlanError::CycleDetected`] with
//! the un-drained node ids; the resolver-side caller renders
//! this as a §32 diagnostic (E-code-space assignment is out of
//! this crate's scope — diagnostics naming happens at the CLI
//! layer that consumes both).

use cognition_pipeline_canonical::PipelineIdentity;
use cognition_pipeline_types::{EdgeMode, ExecutionHint, QueueConfig};

/// Failure modes for plan derivation.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PlanError {
    /// The graph contained a cycle.  The un-drained node ids
    /// are surfaced so a downstream diagnostic renderer can
    /// point at them.
    CycleDetected { unreachable: Vec<String> },
    /// An edge referenced an undeclared node.
    UnknownNode {
        /// The undeclared id.
        node_id: String,
        /// Which edge referenced it, by insertion-order index.
        edge_index: usize,
    },
}


impl core::fmt::Display for PlanError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PlanError::CycleDetected { unreachable } => write!(
                f,
                "pipeline graph contains a cycle: {} un-drained node(s): {}",
                unreachable.len(),
                unreachable.join(", "),
            ),
            PlanError::UnknownNode { node_id, edge_index } => write!(
                f,
                "edge {edge_index} references undeclared node `{node_id}`",
            ),
        }
    }
}

impl std::error::Error for PlanError {}

/// One node in the execution plan — resolved from the source
/// graph's [`Node`] plus its position in the topological
/// ordering.
///
/// [`Node`]: cognition_pipeline_validate::Node
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedNode {
    /// The node identifier from the source graph, verbatim.
    pub id: String,
    /// The component reference from the source graph.
    pub component: String,
    /// Position in the topologically-sorted execution order —
    /// `0` = the earliest-drainable node.  Equal to the index
    /// of this ResolvedNode in [`ExecutionPlan::nodes`].
    pub topo_index: usize,
    /// Channel indices whose consumer is this node — the
    /// scheduler wires these before invoking.
    pub input_channels: Vec<usize>,
    /// Channel indices whose producer is this node — the
    /// scheduler wires these after invocation.
    pub output_channels: Vec<usize>,
    /// Execution hint from the source graph, verbatim (§26/§27).
    /// Advisory to a scheduler.
    pub hint: ExecutionHint,
}

/// One resolved channel — the runtime-ready form of a graph
/// [`Edge`].
///
/// [`Edge`]: cognition_pipeline_validate::Edge
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedChannel {
    /// Producer node's index in [`ExecutionPlan::nodes`].
    pub producer: usize,
    /// Producer port name.
    pub producer_port: String,
    /// Consumer node's index in [`ExecutionPlan::nodes`].
    pub consumer: usize,
    /// Consumer port name.
    pub consumer_port: String,
    /// How data flows across this channel (§6).
    pub mode: EdgeMode,
    /// Queue config, if the edge declared one.
    pub queue: Option<QueueConfig>,
}

/// The runtime-ready execution plan.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionPlan {
    /// Content-addressed identity of the source graph.  Present
    /// when the plan was derived from a graph that could
    /// canonicalize; `None` when derived from a graph that
    /// couldn't (e.g. a synthetic in-memory test graph).
    pub identity: Option<PipelineIdentity>,
    /// Nodes in topological execution order — index `0` runs
    /// first.
    pub nodes: Vec<ResolvedNode>,
    /// Channels, indexed by insertion order of the source
    /// graph's edges.
    pub channels: Vec<ResolvedChannel>,
}

impl ExecutionPlan {
    /// How many nodes in the plan.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// How many channels in the plan.
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// Look up a node by its declared id.  O(n) — plans are
    /// typically small.
    pub fn find_node(&self, id: &str) -> Option<&ResolvedNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

/// Derive an [`ExecutionPlan`] from a
/// [`cognition_typed_plan::TypedPlan`] — the plan-derivation
/// entry point at the composition layer.
///
/// Consumes a [`cognition_typed_plan::TypedPlan`], produces an
/// [`ExecutionPlan`] the runtime scheduler drives.  Topological
/// order derives from the plan's bindings (provider →
/// consumer); component ids become node ids + component refs
/// verbatim.  Per-edge mode / queue / node hint pull from the
/// TypedPlan side-tables (defaults apply when the side-table
/// has no entry, matching the [`cognition_typed_plan::TypedPlan`]
/// resolver semantics).
///
/// The returned plan's `identity` is `None` — TypedPlan does
/// not yet carry a pipeline-identity pin.  A follow-on slice
/// wires this through
/// `cognition_typed_plan::TypedPlan::hex_id()`.
pub fn to_execution_plan_from_typed_plan(
    typed: &cognition_typed_plan::TypedPlan,
) -> Result<ExecutionPlan, PlanError> {
    use cognition_typed_plan::BindingRef;
    use std::collections::HashMap;

    // Every plan component becomes one node.  ComponentId is
    // the (String) id + the wasmos_compose::plan::ComponentSpec's
    // digest-carrying record — for the ExecutionPlan we only
    // need the id + a component reference string.
    let component_ids: Vec<String> =
        typed.plan.components.iter().map(|c| c.id.clone()).collect();

    // Adjacency: provider → set of consumers, keyed by
    // ComponentId.  Bindings whose consumer_id is None target
    // the plan root — treat those the same as producer edges
    // whose consumer is the root component.
    let root_id = typed.plan.root.clone();
    let mut adjacency: HashMap<String, Vec<String>> = HashMap::new();
    for c in &component_ids {
        adjacency.entry(c.clone()).or_default();
    }
    for binding in &typed.plan.bindings {
        let consumer = binding.consumer_id.clone().unwrap_or_else(|| root_id.clone());
        adjacency
            .entry(binding.provider_id.clone())
            .or_default()
            .push(consumer);
    }

    // Kahn's algorithm — count incoming edges + iteratively
    // peel components with zero in-degree.
    let mut in_degree: HashMap<String, usize> = component_ids
        .iter()
        .map(|c| (c.clone(), 0usize))
        .collect();
    for (_, consumers) in &adjacency {
        for consumer in consumers {
            *in_degree.entry(consumer.clone()).or_insert(0) += 1;
        }
    }
    let mut ready: Vec<String> = in_degree
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(id, _)| id.clone())
        .collect();
    ready.sort();

    let mut order: Vec<String> = Vec::new();
    while let Some(id) = ready.pop() {
        order.push(id.clone());
        let mut next_ready: Vec<String> = Vec::new();
        if let Some(consumers) = adjacency.get(&id) {
            for consumer in consumers {
                let entry = in_degree
                    .get_mut(consumer)
                    .expect("in_degree populated for every component");
                *entry = entry.saturating_sub(1);
                if *entry == 0 {
                    next_ready.push(consumer.clone());
                }
            }
        }
        next_ready.sort();
        ready.extend(next_ready);
    }

    if order.len() != component_ids.len() {
        let unreachable: Vec<String> = component_ids
            .into_iter()
            .filter(|c| !order.contains(c))
            .collect();
        return Err(PlanError::CycleDetected { unreachable });
    }

    // Map component id → position in topo order.
    let id_to_topo: HashMap<String, usize> = order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i))
        .collect();

    // Build nodes in topological order.
    let mut nodes: Vec<ResolvedNode> = order
        .iter()
        .enumerate()
        .map(|(topo_i, id)| {
            let source = typed.plan.components.iter().find(|c| &c.id == id);
            let component_ref = source
                .and_then(|c| c.source.clone())
                .unwrap_or_else(|| id.clone());
            ResolvedNode {
                id: id.clone(),
                component: component_ref,
                topo_index: topo_i,
                input_channels: Vec::new(),
                output_channels: Vec::new(),
                hint: typed.hint_of(id),
            }
        })
        .collect();

    // Bindings → channels.  Skip root-target bindings that
    // resolve to a component not in `id_to_topo` (defensive —
    // Kahn's guarantees every referenced id is present when
    // we got past the cycle check).
    let mut channels: Vec<ResolvedChannel> = Vec::with_capacity(typed.plan.bindings.len());
    for binding in typed.plan.bindings.iter() {
        let br = BindingRef::from_binding(binding);
        let consumer_id = binding
            .consumer_id
            .clone()
            .unwrap_or_else(|| root_id.clone());
        let producer_idx = *id_to_topo
            .get(&binding.provider_id)
            .expect("topo covers every binding provider");
        let consumer_idx = *id_to_topo
            .get(&consumer_id)
            .expect("topo covers every binding consumer");
        let mode = typed.mode_of(&br);
        let queue = typed.queue_of(&br).cloned();
        let ch_i = channels.len();
        channels.push(ResolvedChannel {
            producer: producer_idx,
            producer_port: binding.export_name.clone(),
            consumer: consumer_idx,
            consumer_port: binding.import_name.clone(),
            mode,
            queue,
        });
        nodes[producer_idx].output_channels.push(ch_i);
        nodes[consumer_idx].input_channels.push(ch_i);
    }

    // Populate identity if the TypedPlan canonicalizes cleanly.
    // Failure here is non-fatal: an in-memory / synthetic plan
    // may not canonicalize (missing digests, non-serializable
    // side-table entry), but the derived ExecutionPlan is still
    // usable — the identity pin is optional metadata.
    let identity = PipelineIdentity::from_typed_plan(typed).ok();

    Ok(ExecutionPlan {
        identity,
        nodes,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_pipeline_types::{EdgeMode, QueueConfig, QueuePolicy, TypeTag};
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn tag() -> TypeTag {
        TypeTag::new("t", "types", "x")
    }

    fn base_plan(node_ids: &[&str]) -> PlanV1 {
        PlanV1 {
            version: "1".into(),
            root: node_ids.first().copied().unwrap_or_default().into(),
            components: node_ids
                .iter()
                .map(|id| ComponentSpec {
                    id: (*id).into(),
                    digest: Vec::new(),
                    source: Some(format!("cognition:{id}")),
                })
                .collect(),
            bindings: Vec::new(),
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
        }
    }

    fn with_edge(mut plan: PlanV1, src: &str, dst: &str) -> PlanV1 {
        plan.bindings.push(ImportBinding {
            consumer_id: Some(dst.into()),
            import_name: "in".into(),
            provider_id: src.into(),
            export_name: "out".into(),
            rename: None,
        });
        plan
    }

    fn stamp_tags(mut tp: TypedPlan) -> TypedPlan {
        let bindings = tp.plan.bindings.clone();
        for b in &bindings {
            let br = BindingRef::from_binding(b);
            tp = tp.with_type(br, tag());
        }
        tp
    }

    #[test]
    fn linear_chain_produces_plan_in_order() {
        let mut p = base_plan(&["a", "b", "c"]);
        p = with_edge(p, "a", "b");
        p = with_edge(p, "b", "c");
        let plan = to_execution_plan_from_typed_plan(&stamp_tags(TypedPlan::from_plan(p))).unwrap();
        assert_eq!(plan.node_count(), 3);
        assert_eq!(plan.channel_count(), 2);
        let ids: Vec<&str> = plan.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
    }

    #[test]
    fn channels_link_producer_and_consumer_by_id() {
        let mut p = base_plan(&["a", "b"]);
        p = with_edge(p, "a", "b");
        let plan = to_execution_plan_from_typed_plan(&stamp_tags(TypedPlan::from_plan(p))).unwrap();
        let ch = &plan.channels[0];
        assert_eq!(plan.nodes[ch.producer].id, "a");
        assert_eq!(plan.nodes[ch.consumer].id, "b");
        assert_eq!(ch.producer_port, "out");
        assert_eq!(ch.consumer_port, "in");
    }

    #[test]
    fn mode_and_queue_side_tables_flow_through() {
        let qc = QueueConfig {
            capacity: 4,
            policy: QueuePolicy::LatestOnly,
        };
        let mut p = base_plan(&["a", "b"]);
        p = with_edge(p, "a", "b");
        let mut tp = TypedPlan::from_plan(p);
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp
            .with_type(br.clone(), tag())
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(br, qc);
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        assert_eq!(plan.channels[0].mode, EdgeMode::Stream);
        assert_eq!(plan.channels[0].queue, Some(qc));
    }

    #[test]
    fn identity_populates_when_canonicalization_succeeds() {
        let mut p = base_plan(&["a", "b"]);
        p = with_edge(p, "a", "b");
        let tp = stamp_tags(TypedPlan::from_plan(p));
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        let identity = plan.identity.expect(
            "typed-plan derived plan must carry an identity when canonicalization succeeds",
        );
        assert_eq!(identity.hex_id().len(), 64);
        assert!(identity.size() > 0);
    }

    #[test]
    fn cycle_produces_error() {
        let mut p = base_plan(&["a", "b"]);
        p = with_edge(p, "a", "b");
        p = with_edge(p, "b", "a");
        let tp = stamp_tags(TypedPlan::from_plan(p));
        match to_execution_plan_from_typed_plan(&tp) {
            Err(PlanError::CycleDetected { unreachable }) => {
                assert_eq!(unreachable.len(), 2);
            }
            other => panic!("expected CycleDetected, got {other:?}"),
        }
    }

    #[test]
    fn find_node_locates_by_id() {
        let p = base_plan(&["a", "b"]);
        let tp = TypedPlan::from_plan(p);
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        assert_eq!(plan.find_node("a").unwrap().id, "a");
        assert!(plan.find_node("nonexistent").is_none());
    }
}
