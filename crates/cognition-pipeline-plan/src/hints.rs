//! Hint-aware ordering helper — §26/§27.
//!
//! [`hint_aware_ordering`] takes an [`ExecutionPlan`] and
//! returns a reordering of the node indices that clusters
//! Colocate-hinted nodes together WHILE preserving topological
//! validity (upstream nodes still appear before their
//! downstream consumers).
//!
//! Deliberately conservative: the reordering only swaps nodes
//! that are already independent in the topological sense.  If
//! two Colocate-mates are on a dependency chain, they can't be
//! moved next to each other without violating ordering, so the
//! reordering leaves them where they are — the scheduler still
//! sees the hint via [`ResolvedNode::hint`] and can honor it at
//! a lower layer (e.g. by pinning them to the same worker
//! regardless of when they run).
//!
//! [`ExecutionPlan`]: crate::ExecutionPlan
//! [`ResolvedNode::hint`]: crate::ResolvedNode::hint

use crate::plan::ExecutionPlan;
use cognition_pipeline_types::ExecutionHint;
use std::collections::HashMap;

/// Reorder the plan's nodes so that Colocate-hinted mates
/// appear as contiguously as topological ordering allows.
///
/// Returns a `Vec<usize>` mapping "output position" → "index
/// into `plan.nodes`."  The scheduler consumes this rather
/// than iterating `plan.nodes` directly when it wants to honor
/// colocation locality.
///
/// Algorithm: build a per-group list of node indices; then walk
/// the plan in topological order, and when a node is
/// encountered, emit every not-yet-emitted node in its group
/// that's already valid to emit (all predecessors emitted).
/// A node in no group emits immediately in topological order.
pub fn hint_aware_ordering(plan: &ExecutionPlan) -> Vec<usize> {
    // Compute predecessor counts (in-degree) from channels.
    let n = plan.nodes.len();
    let mut in_degree = vec![0usize; n];
    for ch in &plan.channels {
        in_degree[ch.consumer] += 1;
    }

    // Successors index.
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); n];
    for ch in &plan.channels {
        successors[ch.producer].push(ch.consumer);
    }

    // Group → list of node indices in that group.
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, node) in plan.nodes.iter().enumerate() {
        if let Some(group) = node.hint.colocate_group() {
            groups.entry(group.to_string()).or_default().push(idx);
        }
    }

    let mut emitted = vec![false; n];
    let mut out = Vec::with_capacity(n);

    // Standard Kahn's on the topo already-sorted nodes; when
    // emitting a node that participates in a Colocate group,
    // also emit every other now-ready group member.
    let mut ready: Vec<usize> = (0..n).filter(|&i| in_degree[i] == 0).collect();
    while !ready.is_empty() {
        // Pop the earliest-topo-index node from the ready set.
        ready.sort_by_key(|&i| plan.nodes[i].topo_index);
        let head = ready.remove(0);
        if emitted[head] {
            continue;
        }
        emit_group_cluster(head, plan, &groups, &mut emitted, &mut out, &in_degree);

        // Decrement successors' in-degrees for every emitted
        // node this iteration.  We do this by scanning the out
        // vec's tail — everything appended in this iteration
        // needs its successors decremented once.
        // Simpler: iterate every emitted node's successors and
        // re-check ready status.  Correctness first, efficiency
        // later.
        let mut updated_indegree = in_degree.clone();
        for &i in &out {
            for &s in &successors[i] {
                if updated_indegree[s] > 0 {
                    updated_indegree[s] -= 1;
                }
            }
        }
        for i in 0..n {
            if !emitted[i] && updated_indegree[i] == 0 && !ready.contains(&i) {
                ready.push(i);
            }
        }
    }

    // Any nodes left (a cycle-broken plan can't reach here
    // because to_execution_plan already rejected the graph;
    // but be defensive).
    for i in 0..n {
        if !emitted[i] {
            out.push(i);
            emitted[i] = true;
        }
    }

    out
}

fn emit_group_cluster(
    head: usize,
    plan: &ExecutionPlan,
    groups: &HashMap<String, Vec<usize>>,
    emitted: &mut [bool],
    out: &mut Vec<usize>,
    in_degree: &[usize],
) {
    if emitted[head] {
        return;
    }
    // Emit head first.
    emitted[head] = true;
    out.push(head);

    // If head is in a group, greedily emit every other
    // member whose current unmet predecessors count is zero
    // (from the current emission state).
    if let Some(group) = plan.nodes[head].hint.colocate_group() {
        if let Some(members) = groups.get(group) {
            for &m in members {
                if m == head || emitted[m] {
                    continue;
                }
                // Count remaining unmet predecessors after
                // current emissions.
                let mut unmet = in_degree[m];
                for ch in &plan.channels {
                    if ch.consumer == m && emitted[ch.producer] {
                        unmet = unmet.saturating_sub(1);
                    }
                }
                if unmet == 0 {
                    emitted[m] = true;
                    out.push(m);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::to_execution_plan_from_typed_plan;
    use cognition_typed_plan::TypedPlan;
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn build_plan(nodes: &[(&str, ExecutionHint)], edges: &[(&str, &str)]) -> TypedPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: nodes.first().map(|(id, _)| (*id).into()).unwrap_or_default(),
            components: nodes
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
        for (id, hint) in nodes.iter() {
            if !matches!(hint, ExecutionHint::None) {
                tp = tp.with_hint(*id, hint.clone());
            }
        }
        tp
    }

    #[test]
    fn plan_without_hints_returns_topological_order() {
        let tp = build_plan(
            &[
                ("a", ExecutionHint::None),
                ("b", ExecutionHint::None),
                ("c", ExecutionHint::None),
            ],
            &[("a", "b"), ("b", "c")],
        );
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        let order = hint_aware_ordering(&plan);
        assert_eq!(order, vec![0, 1, 2]);
    }

    #[test]
    fn colocate_group_clusters_independent_mates() {
        let tp = build_plan(
            &[
                ("a", ExecutionHint::None),
                ("b", ExecutionHint::Colocate { group: "gpu".into() }),
                ("c", ExecutionHint::Colocate { group: "gpu".into() }),
            ],
            &[("a", "b"), ("a", "c")],
        );
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        let order = hint_aware_ordering(&plan);
        assert_eq!(order[0], 0);
        let b_pos = order.iter().position(|&i| i == 1).unwrap();
        let c_pos = order.iter().position(|&i| i == 2).unwrap();
        assert_eq!(
            b_pos.abs_diff(c_pos),
            1,
            "b + c must be contiguous (positions {b_pos} vs {c_pos})",
        );
    }

    #[test]
    fn colocation_respects_topology() {
        let tp = build_plan(
            &[
                ("a", ExecutionHint::Colocate { group: "gpu".into() }),
                ("b", ExecutionHint::Colocate { group: "gpu".into() }),
            ],
            &[("a", "b")],
        );
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        let order = hint_aware_ordering(&plan);
        assert_eq!(order[0], 0, "a must precede b regardless of colocation");
        assert_eq!(order[1], 1);
    }

    #[test]
    fn every_node_appears_exactly_once() {
        let tp = build_plan(
            &[
                ("a", ExecutionHint::PreferCpu),
                ("b", ExecutionHint::Colocate { group: "g1".into() }),
                ("c", ExecutionHint::Colocate { group: "g2".into() }),
                ("d", ExecutionHint::Colocate { group: "g1".into() }),
            ],
            &[("a", "b"), ("a", "c"), ("b", "d")],
        );
        let plan = to_execution_plan_from_typed_plan(&tp).unwrap();
        let order = hint_aware_ordering(&plan);
        assert_eq!(order.len(), 4);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3]);
    }
}
