//! Bounded shortest-path BFS across the adapter graph (§13).
//!
//! Algorithm:
//!
//! 1. Layer-by-layer BFS from `from` toward `to`.
//! 2. At each frontier vertex, expand outgoing edges by consulting
//!    the registry's `by_from_key` index (structural-key match).
//!    An adapter's `from` must accept the frontier tag via
//!    [`TypeTag::accepts`] returning [`Compatibility::Direct`] —
//!    which is a structural + semantic wildcard match.  This lets
//!    a generic `image → tensor` adapter (semantic wildcard on
//!    both sides) chain through even when the caller's start tag
//!    has concrete layout / colorspace.
//! 3. Track predecessors per-vertex so the target's ancestry can
//!    be walked backward at the end to enumerate every shortest
//!    path.
//! 4. Stop expanding once the target's structural key appears in
//!    the current layer — everything found in *that* layer is a
//!    shortest path; skip deeper layers.
//! 5. Cap the returned list at `options.max_candidates` to bound
//!    fan-out on ambiguous graphs.
//!
//! Vertex identity: `TypeTag`'s structural-key form is used as the
//! dedupe key.  Two adapters producing the same structural key but
//! different semantic riders collapse to one vertex — the search
//! carries the first-seen tag forward, and downstream cost ranking
//! (§54) handles the choice between equally-shaped variants.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag
//! [`Compatibility::Direct`]: cognition_pipeline_types::Compatibility::Direct

use crate::registry::AdapterRegistry;
use cognition_pipeline_types::{AdapterPath, AdapterStep, Compatibility, TypeTag};
use std::collections::{HashMap, VecDeque};

/// Caller-configurable bounds on the BFS search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// Maximum path length in adapter hops.  A chain of exactly
    /// this length is admitted; a chain longer is not.  Default: 4
    /// — enough for the §11 example (`resize → normalize →
    /// image-to-tensor → transpose`).
    pub max_hops: usize,
    /// Maximum candidate paths returned.  The search stops
    /// backtracking once this many chains have been enumerated,
    /// even if more shortest paths exist.  Default: 8 — enough for
    /// interactive VelaFlow suggestions without a runaway.
    pub max_candidates: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            max_hops: 4,
            max_candidates: 8,
        }
    }
}

/// Bounded-shortest-path BFS entry point.  Implementation detail of
/// [`AdapterRegistry::search`](crate::AdapterRegistry::search).
pub(crate) fn search_paths(
    registry: &AdapterRegistry,
    from: &TypeTag,
    to: &TypeTag,
    options: SearchOptions,
) -> Vec<AdapterPath> {
    // The trivial "already at target" case — no hops needed.  The
    // caller should have detected this via TypeTag::accepts already,
    // but returning an empty result here keeps this fn total.
    if from.accepts(to).is_direct() {
        return Vec::new();
    }

    // Vertex identity: structural key.
    let start_key = from.structural_key();
    let target_key = to.structural_key();

    // Predecessor map: vertex_key → list of (predecessor_vertex_key,
    // adapter_entry_index).  A vertex reachable from multiple
    // parents accumulates them all so backtracking enumerates every
    // shortest chain.
    let mut predecessors: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    // First-seen tag per vertex — used to preserve the semantic
    // rider that carried us to that vertex.  Empty for the start.
    let mut vertex_tag: HashMap<String, TypeTag> = HashMap::new();
    vertex_tag.insert(start_key.clone(), from.clone());

    let mut visited: HashMap<String, usize> = HashMap::new();
    visited.insert(start_key.clone(), 0);
    let mut frontier: VecDeque<(String, usize)> = VecDeque::new();
    frontier.push_back((start_key.clone(), 0));

    let mut target_depth: Option<usize> = None;

    while let Some((current_key, depth)) = frontier.pop_front() {
        if let Some(td) = target_depth {
            if depth >= td {
                // We've drained every predecessor at the target's
                // depth — no need to expand deeper layers.
                continue;
            }
        }
        if depth >= options.max_hops {
            continue;
        }

        let current_tag = vertex_tag[&current_key].clone();
        for (entry_idx, entry) in registry.outgoing(&current_tag) {
            // The adapter must accept the current tag.
            let compat = current_tag.accepts(&entry.from);
            if !matches!(compat, Compatibility::Direct) {
                continue;
            }

            let next_key = entry.to.structural_key();
            let next_depth = depth + 1;
            let was_visited = visited.get(&next_key).copied();

            match was_visited {
                None => {
                    visited.insert(next_key.clone(), next_depth);
                    vertex_tag
                        .entry(next_key.clone())
                        .or_insert_with(|| entry.to.clone());
                    predecessors
                        .entry(next_key.clone())
                        .or_default()
                        .push((current_key.clone(), entry_idx));
                    if next_key == target_key {
                        target_depth = Some(next_depth);
                    }
                    frontier.push_back((next_key, next_depth));
                }
                Some(prior_depth) if prior_depth == next_depth => {
                    // Multiple parents at the same shortest depth —
                    // accumulate so backtracking enumerates them.
                    predecessors
                        .entry(next_key)
                        .or_default()
                        .push((current_key.clone(), entry_idx));
                }
                Some(_) => {
                    // Reached at a shorter depth already — ignore.
                }
            }
        }
    }

    let target_depth = match target_depth {
        Some(d) => d,
        None => return Vec::new(),
    };

    // Backtrack from target collecting paths (predecessor chains
    // are stored in *reverse* insertion order; the search treats
    // insertion order as equivalent for shortest-path enumeration).
    let mut out: Vec<AdapterPath> = Vec::new();
    let mut stack: Vec<(String, Vec<AdapterStep>)> = vec![(target_key.clone(), Vec::new())];
    while let Some((vertex, tail_steps)) = stack.pop() {
        if out.len() >= options.max_candidates {
            break;
        }
        if vertex == start_key {
            // The steps were collected consumer-to-producer during
            // backtracking; reverse for producer-to-consumer order.
            let mut steps = tail_steps;
            steps.reverse();
            out.push(AdapterPath::from_steps(steps));
            continue;
        }
        let Some(preds) = predecessors.get(&vertex) else {
            continue;
        };
        // Only follow predecessors that keep us on the shortest
        // path — reached at exactly `remaining - 1` depth.
        let remaining = target_depth - tail_steps.len();
        let want_pred_depth = remaining.saturating_sub(1);
        for (pred_key, entry_idx) in preds {
            let pred_depth = visited.get(pred_key).copied().unwrap_or(usize::MAX);
            if pred_depth != want_pred_depth {
                continue;
            }
            let entry = registry
                .get(*entry_idx)
                .expect("predecessor index came from registry outgoing()");
            let mut next_tail = tail_steps.clone();
            next_tail.push(AdapterStep {
                component: entry.component.clone(),
                from: entry.from.clone(),
                to: entry.to.clone(),
            });
            stack.push((pred_key.clone(), next_tail));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::AdapterCost;
    use crate::registry::{AdapterEntry, AdapterRegistry};

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", name)
    }

    fn make_registry_with_chain() -> AdapterRegistry {
        // image -> tensor -> feature-map -> detection
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "cognition:image-to-tensor".into(),
            from: tag("image"),
            to: tag("tensor"),
            cost: AdapterCost::allocating(0.4),
        });
        reg.insert(AdapterEntry {
            component: "cognition:tensor-to-feature-map".into(),
            from: tag("tensor"),
            to: tag("feature-map"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "cognition:feature-map-to-detection".into(),
            from: tag("feature-map"),
            to: tag("detection"),
            cost: AdapterCost::default(),
        });
        reg
    }

    #[test]
    fn direct_endpoint_returns_empty() {
        let reg = AdapterRegistry::new();
        let paths = reg.search(&tag("image"), &tag("image"), SearchOptions::default());
        assert!(paths.is_empty());
    }

    #[test]
    fn single_hop_chain_is_found() {
        let reg = make_registry_with_chain();
        let paths = reg.search(&tag("image"), &tag("tensor"), SearchOptions::default());
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].hops(), 1);
        assert_eq!(paths[0].steps[0].component, "cognition:image-to-tensor");
    }

    #[test]
    fn three_hop_chain_is_found() {
        let reg = make_registry_with_chain();
        let paths = reg.search(&tag("image"), &tag("detection"), SearchOptions::default());
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].hops(), 3);
        assert_eq!(paths[0].steps[0].component, "cognition:image-to-tensor");
        assert_eq!(paths[0].steps[1].component, "cognition:tensor-to-feature-map");
        assert_eq!(paths[0].steps[2].component, "cognition:feature-map-to-detection");
        assert!(paths[0].is_well_formed());
    }

    #[test]
    fn depth_bound_rejects_over_length_chains() {
        let reg = make_registry_with_chain();
        let options = SearchOptions {
            max_hops: 2,
            max_candidates: 8,
        };
        let paths = reg.search(&tag("image"), &tag("detection"), options);
        assert!(paths.is_empty(), "3-hop chain should be blocked by max_hops=2");
    }

    #[test]
    fn multiple_shortest_paths_are_enumerated() {
        // Two disjoint one-hop routes from A to B.
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "path-a".into(),
            from: tag("start"),
            to: tag("mid1"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "path-b".into(),
            from: tag("start"),
            to: tag("mid2"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "path-a-finish".into(),
            from: tag("mid1"),
            to: tag("end"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "path-b-finish".into(),
            from: tag("mid2"),
            to: tag("end"),
            cost: AdapterCost::default(),
        });
        let paths = reg.search(&tag("start"), &tag("end"), SearchOptions::default());
        assert_eq!(paths.len(), 2, "expected both 2-hop paths to be enumerated");
        for p in &paths {
            assert_eq!(p.hops(), 2);
            assert!(p.is_well_formed());
        }
    }

    #[test]
    fn no_path_returns_empty() {
        let reg = make_registry_with_chain();
        let paths = reg.search(&tag("image"), &tag("orphan"), SearchOptions::default());
        assert!(paths.is_empty());
    }

    #[test]
    fn cycle_is_broken_by_visited_dedupe() {
        // A -> B -> A cycle plus a straight A -> target route.
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "a-to-b".into(),
            from: tag("a"),
            to: tag("b"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "b-to-a".into(),
            from: tag("b"),
            to: tag("a"),
            cost: AdapterCost::default(),
        });
        reg.insert(AdapterEntry {
            component: "a-to-target".into(),
            from: tag("a"),
            to: tag("target"),
            cost: AdapterCost::default(),
        });
        let paths = reg.search(&tag("a"), &tag("target"), SearchOptions::default());
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].hops(), 1);
    }

    #[test]
    fn adapter_lookup_trait_routes_through_default_options() {
        use cognition_pipeline_types::AdapterLookup;
        let reg = make_registry_with_chain();
        let paths = reg.paths(&tag("image"), &tag("tensor"));
        assert_eq!(paths.len(), 1);
    }

    #[test]
    fn accepts_with_adapters_escalates_to_adaptable() {
        let reg = make_registry_with_chain();
        let compat = tag("image").accepts_with_adapters(&tag("tensor"), &reg);
        assert!(compat.is_adaptable());
    }

    #[test]
    fn accepts_with_adapters_preserves_incompatible_when_no_path() {
        let reg = AdapterRegistry::new();
        let compat = tag("image").accepts_with_adapters(&tag("tensor"), &reg);
        assert!(compat.is_incompatible());
    }

    #[test]
    fn max_candidates_caps_returned_paths() {
        // Fan-out: three disjoint one-hop routes.
        let mut reg = AdapterRegistry::new();
        for i in 0..5 {
            let mid = format!("m{i}");
            reg.insert(AdapterEntry {
                component: format!("s-{i}"),
                from: tag("s"),
                to: tag(&mid),
                cost: AdapterCost::default(),
            });
            reg.insert(AdapterEntry {
                component: format!("t-{i}"),
                from: tag(&mid),
                to: tag("t"),
                cost: AdapterCost::default(),
            });
        }
        let options = SearchOptions {
            max_hops: 4,
            max_candidates: 2,
        };
        let paths = reg.search(&tag("s"), &tag("t"), options);
        assert!(paths.len() <= 2);
    }
}
