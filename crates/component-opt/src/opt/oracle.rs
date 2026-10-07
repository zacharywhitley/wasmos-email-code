//! Brute-force oracle for solver testing (solver-planning §34).
//!
//! Enumerate every subset of candidates, filter out infeasible subsets
//! (conflicts / unmet requires / constraint violations), and compute
//! the objective. Return the subset that minimizes the objective.
//!
//! Only usable for `candidates.len() <= 20` — enforced at runtime.

use std::collections::HashSet;

use crate::opt::model::{
    Candidate, CandidateId, Constraint, DecisionExpr, DecisionVar, OptimizationModel,
    OptimizationObjective, Primary,
};
use crate::opt::plan::OptimizationPlan;

pub const MAX_BRUTE_FORCE_CANDIDATES: usize = 20;

#[derive(Debug, thiserror::Error)]
pub enum OracleError {
    #[error("model too large for brute force: {size} > {}", MAX_BRUTE_FORCE_CANDIDATES)]
    TooLarge { size: usize },
}

pub fn brute_force_optimum(
    model: &OptimizationModel,
    objective: OptimizationObjective,
) -> Result<Option<OptimizationPlan>, OracleError> {
    if model.candidates.len() > MAX_BRUTE_FORCE_CANDIDATES {
        return Err(OracleError::TooLarge {
            size: model.candidates.len(),
        });
    }
    let n = model.candidates.len();
    let total: u64 = 1 << n;
    let primary = pick_primary(objective);
    let mut best: Option<OptimizationPlan> = None;
    for mask in 0..total {
        let mut selected: Vec<CandidateId> = Vec::new();
        for i in 0..n {
            if mask & (1 << i) != 0 {
                selected.push(model.candidates[i].id);
            }
        }
        if !is_feasible(model, &selected) {
            continue;
        }
        let obj = compute_delta(model, &selected, primary);
        let candidate_plan = OptimizationPlan {
            selected: selected.clone(),
            rejected: model
                .candidates
                .iter()
                .filter(|c| !selected.contains(&c.id))
                .map(|c| c.id)
                .collect(),
            objective_value: compute_full_cost(model, &selected),
            certificate: crate::opt::plan::SemanticCertificate {
                backend: crate::opt::plan::SolverIdentity::None,
                refinements: 0,
            },
        };
        match &best {
            None => best = Some(candidate_plan),
            Some(prev)
                if obj < prev.objective_value.by_primary(primary)
                    || (obj == prev.objective_value.by_primary(primary)
                        && selected
                            .iter()
                            .map(|c| c.as_u32())
                            .collect::<Vec<_>>()
                            .cmp(
                                &prev
                                    .selected
                                    .iter()
                                    .map(|c| c.as_u32())
                                    .collect::<Vec<_>>(),
                            )
                            == std::cmp::Ordering::Less) =>
            {
                best = Some(candidate_plan);
            }
            _ => {}
        }
    }
    Ok(best)
}

fn is_feasible(model: &OptimizationModel, selected: &[CandidateId]) -> bool {
    let set: HashSet<CandidateId> = selected.iter().copied().collect();
    for cand in &model.candidates {
        let is_in = set.contains(&cand.id);
        if is_in && cand.conflicts.iter().any(|cid| set.contains(cid)) {
            return false;
        }
        if is_in && !cand.requires.iter().all(|cid| set.contains(cid)) {
            return false;
        }
    }
    for c in &model.constraints {
        if !constraint_satisfied(c, &set) {
            return false;
        }
    }
    true
}

fn constraint_satisfied(c: &Constraint, set: &HashSet<CandidateId>) -> bool {
    match c {
        Constraint::Implies(a, b) => !expr_true(a, set) || expr_true(b, set),
        Constraint::Excludes(a, b) => !(expr_true(a, set) && expr_true(b, set)),
        Constraint::ExactlyOne(vars) => vars.iter().filter(|v| set.contains(&v.0)).count() == 1,
        Constraint::AtMostOne(vars) => vars.iter().filter(|v| set.contains(&v.0)).count() <= 1,
        Constraint::AtLeastOne(vars) => vars.iter().any(|v| set.contains(&v.0)),
        Constraint::LinearLe { terms, cap } => {
            let sum: i64 = terms
                .iter()
                .map(|(v, k)| if set.contains(&v.0) { *k } else { 0 })
                .sum();
            sum <= *cap
        }
    }
}

fn expr_true(expr: &DecisionExpr, set: &HashSet<CandidateId>) -> bool {
    match expr {
        DecisionExpr::Var(DecisionVar(id)) => set.contains(id),
        DecisionExpr::Not(e) => !expr_true(e, set),
        DecisionExpr::And(es) => es.iter().all(|e| expr_true(e, set)),
        DecisionExpr::Or(es) => es.iter().any(|e| expr_true(e, set)),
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

fn compute_delta(model: &OptimizationModel, selected: &[CandidateId], primary: Primary) -> i64 {
    selected
        .iter()
        .filter_map(|id| model.candidates.iter().find(|c| c.id == *id))
        .map(|c| primary_of(c, primary))
        .sum()
}

fn primary_of(cand: &Candidate, primary: Primary) -> i64 {
    match primary {
        Primary::Latency => cand.cost.latency,
        Primary::Size => cand.cost.code_size,
        Primary::Boundaries => cand.cost.boundary_crossings,
        Primary::Allocations => cand.cost.allocations,
    }
}

fn compute_full_cost(model: &OptimizationModel, selected: &[CandidateId]) -> crate::cost::CostVector {
    let mut v = crate::cost::CostVector::zero();
    for id in selected {
        if let Some(c) = model.candidates.iter().find(|c| c.id == *id) {
            v = v.add(c.cost);
        }
    }
    v
}

impl crate::cost::CostVector {
    pub fn by_primary(&self, primary: Primary) -> i64 {
        match primary {
            Primary::Latency => self.latency,
            Primary::Size => self.code_size,
            Primary::Boundaries => self.boundary_crossings,
            Primary::Allocations => self.allocations,
        }
    }
}
