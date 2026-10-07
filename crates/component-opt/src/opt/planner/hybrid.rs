//! Item II-3 — Hybrid refinement loop (solver-planning §19–§20).
//!
//! Composes an `OptimizationPlanner` (CP-SAT) with a `SemanticChecker`
//! (Z3) through learned blocking clauses:
//!
//! ```text
//! plan ← planner.plan(model)
//! while refinements < budget:
//!     result ← checker.check(model, plan)
//!     match result:
//!         Valid       → return plan
//!         Invalid     → extend model with AtMostOne over unsat core;
//!                        plan ← planner.plan(model')
//!                        refinements += 1
//!         Unknown     → fallback
//! return RefinementLimit if budget exhausted
//! ```

use crate::opt::model::{
    Constraint, DecisionVar, OptimizationModel, OptimizationProfile, PlanningError,
    PlanningResult,
};
use crate::opt::plan::OptimizationPlan;
use crate::opt::planner::semantic::{SemanticChecker, SemanticResult};
use crate::opt::planner::OptimizationPlanner;

pub struct HybridPlanner<P: OptimizationPlanner, C: SemanticChecker> {
    pub planner: P,
    pub checker: C,
    pub max_refinements: usize,
}

impl<P: OptimizationPlanner, C: SemanticChecker> HybridPlanner<P, C> {
    pub fn new(planner: P, checker: C) -> Self {
        Self {
            planner,
            checker,
            max_refinements: 8,
        }
    }

    pub fn with_max_refinements(mut self, n: usize) -> Self {
        self.max_refinements = n;
        self
    }

    pub fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
    ) -> Result<PlanningResult, PlanningError> {
        let mut working_model = model.clone();
        for refinement in 0..self.max_refinements {
            let result = self.planner.plan(&working_model, profile)?;
            let plan = match &result {
                PlanningResult::Plan(p) => p.clone(),
                PlanningResult::Fallback { plan, .. } => plan.clone(),
                PlanningResult::Empty => return Ok(PlanningResult::Empty),
            };
            match self.checker.check(&working_model, &plan) {
                SemanticResult::Valid => {
                    let mut final_plan = plan;
                    final_plan.certificate.refinements = refinement;
                    return Ok(PlanningResult::Plan(final_plan));
                }
                SemanticResult::Invalid { reason } => {
                    let core_vars = extract_core_vars(&reason, &plan);
                    if core_vars.is_empty() {
                        // No core we can learn from — bail.
                        return Err(PlanningError::ModelInvalid(format!(
                            "semantic Invalid without parseable core: {}",
                            reason
                        )));
                    }
                    working_model.add_constraint(Constraint::AtMostOne(
                        core_vars
                            .into_iter()
                            .map(|cid| DecisionVar(cid))
                            .collect(),
                    ));
                }
                SemanticResult::Unknown { .. } => {
                    // Monotonic fallback: on inconclusive semantic
                    // check, trust the planner's output.
                    let mut final_plan = plan;
                    final_plan.certificate.refinements = refinement;
                    return Ok(PlanningResult::Fallback {
                        plan: final_plan,
                        reason: "semantic-checker-unknown",
                    });
                }
            }
        }
        Err(PlanningError::RefinementLimit)
    }
}

/// Parse `"unsat core: [N, M, ...]"` into candidate IDs. The core
/// returned by `Z3SemanticChecker` uses assertion indices, which
/// correspond 1:1 to selected-candidate indices in the plan (see
/// `encode_plan` in component-opt-z3-wasmos).
fn extract_core_vars(reason: &str, plan: &OptimizationPlan) -> Vec<crate::opt::model::CandidateId> {
    let prefix = "unsat core: [";
    let Some(start) = reason.find(prefix) else {
        return Vec::new();
    };
    let after = &reason[start + prefix.len()..];
    let Some(end) = after.find(']') else {
        return Vec::new();
    };
    let body = &after[..end];
    let mut out = Vec::new();
    for part in body.split(',') {
        let n: usize = match part.trim().parse() {
            Ok(n) => n,
            Err(_) => continue,
        };
        if let Some(cid) = plan.selected.get(n).copied() {
            out.push(cid);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::CostVector;
    use crate::opt::model::CandidateKind;
    use crate::opt::planner::greedy::GreedyPlanner;
    use crate::opt::planner::semantic::AcceptAllChecker;

    #[test]
    fn hybrid_with_accept_all_returns_greedy_plan() {
        let mut model = OptimizationModel::new();
        model.alloc_candidate(
            CandidateKind::Other("A".into()),
            CostVector {
                latency: -10,
                ..CostVector::zero()
            },
        );
        let mut hybrid = HybridPlanner::new(GreedyPlanner::new(), AcceptAllChecker);
        let profile = OptimizationProfile::default();
        let result = hybrid.plan(&model, &profile).unwrap();
        assert!(matches!(result, PlanningResult::Plan(_)));
    }

    #[test]
    fn hybrid_empty_model_returns_empty() {
        let model = OptimizationModel::new();
        let mut hybrid = HybridPlanner::new(GreedyPlanner::new(), AcceptAllChecker);
        let profile = OptimizationProfile::default();
        let result = hybrid.plan(&model, &profile).unwrap();
        assert!(matches!(result, PlanningResult::Empty));
    }

    /// A semantic checker that always says Invalid with a one-element
    /// unsat core. The hybrid loop should refine once (adding AtMostOne
    /// over the core), then terminate when the next iteration's plan
    /// has nothing to reject.
    #[derive(Default)]
    struct AlwaysInvalidOnce {
        calls: std::cell::Cell<usize>,
    }
    impl SemanticChecker for AlwaysInvalidOnce {
        fn name(&self) -> &'static str {
            "always-invalid-once"
        }
        fn check(&self, _m: &OptimizationModel, plan: &OptimizationPlan) -> SemanticResult {
            let n = self.calls.get();
            self.calls.set(n + 1);
            if n == 0 && !plan.selected.is_empty() {
                SemanticResult::Invalid {
                    reason: "unsat core: [0]".into(),
                }
            } else {
                SemanticResult::Valid
            }
        }
    }

    #[test]
    fn hybrid_learns_blocking_clause_and_replans() {
        let mut model = OptimizationModel::new();
        model.alloc_candidate(
            CandidateKind::Other("A".into()),
            CostVector {
                latency: -10,
                ..CostVector::zero()
            },
        );
        model.alloc_candidate(
            CandidateKind::Other("B".into()),
            CostVector {
                latency: -5,
                ..CostVector::zero()
            },
        );
        let mut hybrid = HybridPlanner::new(GreedyPlanner::new(), AlwaysInvalidOnce::default());
        let profile = OptimizationProfile::default();
        let result = hybrid.plan(&model, &profile).unwrap();
        match result {
            PlanningResult::Plan(p) => {
                assert!(p.certificate.refinements >= 1);
            }
            other => panic!("expected Plan, got {:?}", other),
        }
    }
}
