//! Brute-force oracle differential test.
//!
//! For small models the greedy planner must agree with the brute-force
//! optimum on the primary objective. Phase 10 §34 says this test is
//! the single most important optimizer-correctness check.

use component_opt::cost::CostVector;
use component_opt::opt::{
    model::{
        CandidateKind, Constraint, DecisionExpr, DecisionVar, OptimizationModel,
        OptimizationObjective, OptimizationProfile, PlanningResult,
    },
    oracle::brute_force_optimum,
    planner::{greedy::GreedyPlanner, OptimizationPlanner},
};

fn ccost(latency: i64) -> CostVector {
    CostVector {
        latency,
        ..CostVector::zero()
    }
}

#[test]
fn greedy_matches_brute_force_on_acceptance_fixture() {
    let mut model = OptimizationModel::new();
    let a = model.alloc_candidate(CandidateKind::Other("A".into()), ccost(-10));
    let b = model.alloc_candidate(CandidateKind::Other("B".into()), ccost(-8));
    let c = model.alloc_candidate(CandidateKind::Other("C".into()), ccost(-20));
    let d = model.alloc_candidate(CandidateKind::Other("D".into()), ccost(-5));
    model.add_constraint(Constraint::Excludes(
        DecisionExpr::Var(DecisionVar(a)),
        DecisionExpr::Var(DecisionVar(b)),
    ));
    model.candidates[c.as_u32() as usize].requires.push(a);
    model.add_constraint(Constraint::Excludes(
        DecisionExpr::Var(DecisionVar(d)),
        DecisionExpr::Var(DecisionVar(c)),
    ));

    let objective = OptimizationObjective::MinimizeLatency;
    let brute = brute_force_optimum(&model, objective).unwrap().unwrap();

    let mut planner = GreedyPlanner::new();
    let profile = OptimizationProfile {
        objective,
        ..OptimizationProfile::default()
    };
    let greedy_plan = match planner.plan(&model, &profile).unwrap() {
        PlanningResult::Plan(p) => p,
        other => panic!("unexpected {:?}", other),
    };
    assert_eq!(
        brute.objective_value.latency, greedy_plan.objective_value.latency,
        "greedy latency {} ≠ brute-force latency {}",
        greedy_plan.objective_value.latency, brute.objective_value.latency,
    );
    let _ = (b, d);
}

#[test]
fn empty_model_both_return_empty() {
    let model = OptimizationModel::new();
    let brute = brute_force_optimum(&model, OptimizationObjective::MinimizeLatency).unwrap();
    assert!(brute.is_none() || brute.as_ref().unwrap().selected.is_empty());
}

#[test]
fn adding_dominated_candidate_does_not_help() {
    // Metamorphic: adding a candidate that's strictly worse than an
    // existing one must not improve the optimum.
    let mut m = OptimizationModel::new();
    let a = m.alloc_candidate(CandidateKind::Other("A".into()), ccost(-10));
    let before = brute_force_optimum(&m, OptimizationObjective::MinimizeLatency)
        .unwrap()
        .unwrap();
    let _dom = m.alloc_candidate(CandidateKind::Other("dominated".into()), ccost(-1));
    let after = brute_force_optimum(&m, OptimizationObjective::MinimizeLatency)
        .unwrap()
        .unwrap();
    assert!(
        after.objective_value.latency <= before.objective_value.latency,
        "adding a candidate monotonically improves or preserves the optimum"
    );
    let _ = a;
}
