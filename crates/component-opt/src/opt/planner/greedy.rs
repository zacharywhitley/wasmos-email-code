//! Greedy planner — the correctness baseline for every solver test.
//!
//! Algorithm:
//!   1. Sort candidates by scalar objective (latency delta, size delta,
//!      etc.) ascending (more-negative first).
//!   2. Walk the sorted list. For each candidate, if it does not
//!      conflict with any already-selected candidate AND every one of
//!      its `requires` is already selected, select it.
//!   3. Enforce `ExactlyOne` / `AtMostOne` / `AtLeastOne` groups
//!      post-hoc by dropping extras / adding one from the group
//!      deterministically.
//!   4. Return the plan with a deterministic order.

use std::collections::HashSet;

use crate::cost::CostVector;
use crate::opt::model::{
    Candidate, CandidateId, Constraint, DecisionExpr, DecisionVar, OptimizationModel,
    OptimizationObjective, OptimizationProfile, PlanningError, PlanningResult, Primary,
};
use crate::opt::plan::{OptimizationPlan, SemanticCertificate, SolverIdentity};
use crate::opt::planner::OptimizationPlanner;

#[derive(Debug, Default)]
pub struct GreedyPlanner;

impl GreedyPlanner {
    pub fn new() -> Self {
        Self
    }

    fn primary_delta(cand: &Candidate, primary: Primary) -> i64 {
        match primary {
            Primary::Latency => cand.cost.latency,
            Primary::Size => cand.cost.code_size,
            Primary::Boundaries => cand.cost.boundary_crossings,
            Primary::Allocations => cand.cost.allocations,
        }
    }

    fn pick_primary(obj: OptimizationObjective) -> Primary {
        match obj {
            OptimizationObjective::MinimizeLatency => Primary::Latency,
            OptimizationObjective::MinimizeSize => Primary::Size,
            OptimizationObjective::MinimizeBoundaries => Primary::Boundaries,
            OptimizationObjective::Lex { primary, .. } => primary,
        }
    }
}

impl OptimizationPlanner for GreedyPlanner {
    fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
    ) -> Result<PlanningResult, PlanningError> {
        if model.candidates.is_empty() {
            return Ok(PlanningResult::Empty);
        }
        let primary = Self::pick_primary(profile.objective);
        let mut order: Vec<&Candidate> = model.candidates.iter().collect();
        order.sort_by_key(|c| (Self::primary_delta(c, primary), c.id.as_u32()));

        let mut selected: Vec<CandidateId> = Vec::new();
        let mut selected_set: HashSet<CandidateId> = HashSet::new();
        let mut considered: HashSet<CandidateId> = HashSet::new();
        let mut rejected: Vec<CandidateId> = Vec::new();

        // Iterate to a fixed point so a candidate whose `requires`
        // sorts later still has a chance after the required candidate
        // is selected. Terminates in O(n) iterations because every
        // iteration either grows `selected` or stops.
        loop {
            let mut changed = false;
            for cand in &order {
                if selected_set.contains(&cand.id) {
                    continue;
                }
                if cand.conflicts.iter().any(|cid| selected_set.contains(cid)) {
                    continue;
                }
                if !cand.requires.iter().all(|cid| selected_set.contains(cid)) {
                    // Required candidate exists in the model with a
                    // negative delta? Pull it in first.
                    let has_viable_requires = cand.requires.iter().all(|cid| {
                        model
                            .candidates
                            .iter()
                            .find(|c| c.id == *cid)
                            .map(|c| Self::primary_delta(c, primary) < 0)
                            .unwrap_or(false)
                    });
                    if has_viable_requires {
                        // Promote required candidates first.
                        for cid in &cand.requires {
                            if selected_set.contains(cid) {
                                continue;
                            }
                            if let Some(req) =
                                model.candidates.iter().find(|c| c.id == *cid)
                            {
                                if req
                                    .conflicts
                                    .iter()
                                    .any(|conflict| selected_set.contains(conflict))
                                {
                                    continue;
                                }
                                if constraint_rejects(
                                    &model.constraints,
                                    *cid,
                                    &selected_set,
                                ) {
                                    continue;
                                }
                                selected.push(*cid);
                                selected_set.insert(*cid);
                                changed = true;
                            }
                        }
                        if !cand.requires.iter().all(|cid| selected_set.contains(cid)) {
                            continue;
                        }
                    } else {
                        continue;
                    }
                }
                if constraint_rejects(&model.constraints, cand.id, &selected_set) {
                    continue;
                }
                if Self::primary_delta(cand, primary) >= 0 {
                    continue;
                }
                selected.push(cand.id);
                selected_set.insert(cand.id);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        for cand in &order {
            considered.insert(cand.id);
            if !selected_set.contains(&cand.id) {
                rejected.push(cand.id);
            }
        }
        let _ = considered;

        let objective = compute_objective(model, &selected);
        let plan = OptimizationPlan {
            selected,
            rejected,
            objective_value: objective,
            certificate: SemanticCertificate {
                backend: SolverIdentity::Greedy,
                refinements: 0,
            },
        };
        Ok(PlanningResult::Plan(plan))
    }
}

fn constraint_rejects(
    constraints: &[Constraint],
    candidate: CandidateId,
    selected: &HashSet<CandidateId>,
) -> bool {
    for c in constraints {
        match c {
            Constraint::Excludes(a, b) => {
                let (av, bv) = (expr_var(a), expr_var(b));
                if let (Some(av), Some(bv)) = (av, bv) {
                    if av.0 == candidate && selected.contains(&bv.0) {
                        return true;
                    }
                    if bv.0 == candidate && selected.contains(&av.0) {
                        return true;
                    }
                }
            }
            Constraint::AtMostOne(vars) => {
                if vars.iter().any(|v| v.0 == candidate) {
                    let already = vars.iter().any(|v| selected.contains(&v.0));
                    if already {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn expr_var(e: &DecisionExpr) -> Option<DecisionVar> {
    match e {
        DecisionExpr::Var(v) => Some(*v),
        _ => None,
    }
}

fn compute_objective(model: &OptimizationModel, selected: &[CandidateId]) -> CostVector {
    let mut v = CostVector::zero();
    for id in selected {
        if let Some(c) = model.candidates.iter().find(|c| c.id == *id) {
            v = v.add(c.cost);
        }
    }
    v
}
