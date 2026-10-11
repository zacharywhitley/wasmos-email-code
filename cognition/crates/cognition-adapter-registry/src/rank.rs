//! §54 optimization — cost-based ranking of adapter paths.
//!
//! [`AdapterRegistry::search`] returns every shortest-hop chain
//! between two [`TypeTag`]s in insertion order.  When more than
//! one shortest chain exists, callers need to pick — the
//! resolver picks by cost, [`AdapterSuggestions`] palette
//! filtering picks by trust + latency, VelaFlow's palette picks
//! by lossless-preferred.
//!
//! This module ships one small scoring function that reduces
//! each candidate's per-step [`AdapterCost`] entries into a
//! single scalar under a caller-configurable [`Weights`] vector,
//! then sorts ascending — lowest-cost first.
//!
//! Deliberately simple: no marginal-cost graph search, no
//! deferred-cost heuristics — the ranking is over already-
//! discovered paths.  A future §54 slice can layer a cost-aware
//! BFS on top of the current shortest-path search.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag

use crate::cost::{AdapterCost, Loss};
use crate::registry::{AdapterEntry, AdapterRegistry};
use cognition_pipeline_types::AdapterPath;

/// Weight vector for the [`rank_paths`] scoring function.  Zero
/// on every field means "ignore this axis"; larger positive
/// values penalize the axis more heavily.  Negative weights are
/// legal (a caller that PREFERS device-crossing paths would set
/// `crosses_device_penalty` to a negative value) but unusual —
/// the default [`Weights::default`] uses non-negative values
/// tuned for a low-latency pipeline resolver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    /// Score added per adapter hop.  Higher = "prefer shorter
    /// chains."  Note: the search already returns shortest-hop
    /// chains, so this only tie-breaks between equal-length
    /// candidates.  Default: 0.0 (no additional hop penalty
    /// beyond what shortest-path already imposed).
    pub hop_penalty: f32,
    /// Score added per allocating hop.  Default: 1.0.
    pub allocation_penalty: f32,
    /// Score added per lossy hop.  Default: 5.0 — lossy
    /// conversions are heavier than allocating ones because
    /// they can't be reversed downstream.
    pub loss_penalty: f32,
    /// Score added per Configurable-loss hop.  Configurable
    /// adapters are less-lossy-than-Lossy on average (the
    /// caller may set a lossless config), so default 2.5 — half
    /// the Lossy penalty.
    pub configurable_loss_penalty: f32,
    /// Score added per CPU/GPU device crossing.  Default: 10.0
    /// — device crossings are the single most expensive axis
    /// in ML pipelines.
    pub crosses_device_penalty: f32,
    /// Multiplier on estimated latency (ms).  Default: 1.0 —
    /// direct ms-to-score conversion.
    pub latency_weight: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            hop_penalty: 0.0,
            allocation_penalty: 1.0,
            loss_penalty: 5.0,
            configurable_loss_penalty: 2.5,
            crosses_device_penalty: 10.0,
            latency_weight: 1.0,
        }
    }
}

impl Weights {
    /// A weight vector that penalizes lossy conversions heavily
    /// but is otherwise permissive — useful for the palette
    /// filter where users can accept a slower / more allocating
    /// path but want to see a lossless-preferring order.
    pub fn lossless_preferred() -> Self {
        Self {
            hop_penalty: 0.0,
            allocation_penalty: 0.1,
            loss_penalty: 100.0,
            configurable_loss_penalty: 50.0,
            crosses_device_penalty: 1.0,
            latency_weight: 0.0,
        }
    }

    /// A weight vector for real-time video: latency dominates.
    pub fn low_latency() -> Self {
        Self {
            hop_penalty: 5.0,
            allocation_penalty: 2.0,
            loss_penalty: 1.0,
            configurable_loss_penalty: 0.5,
            crosses_device_penalty: 20.0,
            latency_weight: 10.0,
        }
    }
}

/// Rank a set of adapter paths by scored cost (ascending —
/// lowest cost first).
///
/// The registry is consulted to look up the per-step
/// [`AdapterCost`] for every hop in every path.  Steps whose
/// entry isn't in the registry (a path constructed by hand,
/// say) score at zero cost per axis — the ranking still
/// returns a total order.
///
/// Ties break by original insertion order (stable sort).
pub fn rank_paths(
    registry: &AdapterRegistry,
    paths: &[AdapterPath],
    weights: &Weights,
) -> Vec<AdapterPath> {
    let mut scored: Vec<(f32, AdapterPath)> = paths
        .iter()
        .map(|p| (score_path(registry, p, weights), p.clone()))
        .collect();
    scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().map(|(_, p)| p).collect()
}

/// Score one path — public so callers wanting the raw cost
/// (for a summary table, say) can consult it directly.
pub fn score_path(
    registry: &AdapterRegistry,
    path: &AdapterPath,
    weights: &Weights,
) -> f32 {
    let mut total = weights.hop_penalty * (path.hops() as f32);
    for step in &path.steps {
        let cost = registry_cost_for_step(registry, step);
        if cost.allocates {
            total += weights.allocation_penalty;
        }
        match cost.loss {
            Loss::None => {}
            Loss::Lossy => total += weights.loss_penalty,
            Loss::Configurable => total += weights.configurable_loss_penalty,
        }
        if cost.crosses_device {
            total += weights.crosses_device_penalty;
        }
        total += weights.latency_weight * cost.estimated_ms;
    }
    total
}

/// Look up the [`AdapterCost`] for a single [`AdapterStep`] by
/// matching the step's component + (from, to) structural keys
/// against the registry's entries.  Returns
/// [`AdapterCost::default`] on no match — the step scored at
/// zero across every axis rather than panicking.
fn registry_cost_for_step(
    registry: &AdapterRegistry,
    step: &cognition_pipeline_types::AdapterStep,
) -> AdapterCost {
    for entry in registry.entries() {
        if matches_step(entry, step) {
            return entry.cost.clone();
        }
    }
    AdapterCost::default()
}

fn matches_step(entry: &AdapterEntry, step: &cognition_pipeline_types::AdapterStep) -> bool {
    entry.component == step.component
        && entry.from.structural_key() == step.from.structural_key()
        && entry.to.structural_key() == step.to.structural_key()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::AdapterEntry;
    use crate::search::SearchOptions;
    use cognition_pipeline_types::TypeTag;

    fn tag(name: &str) -> TypeTag {
        TypeTag::new("t", "types", name)
    }

    fn registry_with_two_paths() -> AdapterRegistry {
        // Two disjoint one-hop routes from A to B — one lossless
        // cheap, one lossy expensive.
        let mut r = AdapterRegistry::new();
        r.insert(AdapterEntry {
            component: "lossless".into(),
            from: tag("a"),
            to: tag("b"),
            cost: AdapterCost::default(), // lossless, cheap
        });
        r.insert(AdapterEntry {
            component: "lossy".into(),
            from: tag("a"),
            to: tag("b"),
            cost: AdapterCost {
                allocates: true,
                loss: Loss::Lossy,
                crosses_device: true,
                estimated_ms: 5.0,
            },
        });
        r
    }

    #[test]
    fn lossless_path_ranks_first_under_defaults() {
        let r = registry_with_two_paths();
        let paths = r.search(&tag("a"), &tag("b"), SearchOptions::default());
        assert_eq!(paths.len(), 2);
        let ranked = rank_paths(&r, &paths, &Weights::default());
        assert_eq!(ranked[0].steps[0].component, "lossless");
        assert_eq!(ranked[1].steps[0].component, "lossy");
    }

    #[test]
    fn score_of_empty_path_is_zero() {
        let r = registry_with_two_paths();
        let empty = AdapterPath::default();
        assert_eq!(score_path(&r, &empty, &Weights::default()), 0.0);
    }

    #[test]
    fn lossless_preferred_weights_amplify_loss_gap() {
        let r = registry_with_two_paths();
        let paths = r.search(&tag("a"), &tag("b"), SearchOptions::default());
        let default_ranked = rank_paths(&r, &paths, &Weights::default());
        let lossless_ranked = rank_paths(&r, &paths, &Weights::lossless_preferred());
        // Both put lossless first, but the score gap is larger
        // under lossless_preferred weights.
        let default_gap = score_path(&r, &default_ranked[1], &Weights::default())
            - score_path(&r, &default_ranked[0], &Weights::default());
        let lossless_gap = score_path(&r, &lossless_ranked[1], &Weights::lossless_preferred())
            - score_path(&r, &lossless_ranked[0], &Weights::lossless_preferred());
        assert!(lossless_gap > default_gap);
    }

    #[test]
    fn zero_weights_flatten_the_ranking() {
        let r = registry_with_two_paths();
        let paths = r.search(&tag("a"), &tag("b"), SearchOptions::default());
        let zero = Weights {
            hop_penalty: 0.0,
            allocation_penalty: 0.0,
            loss_penalty: 0.0,
            configurable_loss_penalty: 0.0,
            crosses_device_penalty: 0.0,
            latency_weight: 0.0,
        };
        let ranked = rank_paths(&r, &paths, &zero);
        // Zero weights → every path scores 0.0.  Stable sort
        // preserves whatever order the search returned; the
        // ranking is total but flat.  Assert both paths present.
        let names: Vec<&str> = ranked
            .iter()
            .map(|p| p.steps[0].component.as_str())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"lossless"));
        assert!(names.contains(&"lossy"));
        assert_eq!(score_path(&r, &ranked[0], &zero), 0.0);
        assert_eq!(score_path(&r, &ranked[1], &zero), 0.0);
    }

    #[test]
    fn low_latency_weights_penalize_slow_paths() {
        let mut r = AdapterRegistry::new();
        r.insert(AdapterEntry {
            component: "fast".into(),
            from: tag("a"),
            to: tag("b"),
            cost: AdapterCost {
                allocates: true,
                loss: Loss::Lossy,
                crosses_device: false,
                estimated_ms: 0.1,
            },
        });
        r.insert(AdapterEntry {
            component: "slow-clean".into(),
            from: tag("a"),
            to: tag("b"),
            cost: AdapterCost {
                allocates: false,
                loss: Loss::None,
                crosses_device: false,
                estimated_ms: 50.0,
            },
        });
        let paths = r.search(&tag("a"), &tag("b"), SearchOptions::default());
        let ranked = rank_paths(&r, &paths, &Weights::low_latency());
        // 50 ms * 10 latency weight = 500 vs 0.1 ms * 10 = 1;
        // fast wins under low-latency weights.
        assert_eq!(ranked[0].steps[0].component, "fast");
    }
}
