//! Solver-planning §51 acceptance fixture.
//!
//! Four candidates A/B/C/D where:
//!   - A conflicts with B
//!   - C requires A
//!   - D interacts semantically with C (modelled here as an Excludes
//!     constraint so greedy and CP-SAT paths see the same shape)
//!
//! Phase 8 lands greedy + CP-SAT skeleton. Phase 10 will layer the
//! brute-force oracle on top; for now we assert the plan the greedy
//! planner picks is self-consistent and deterministic.

use component_ir::ArenaId;
use component_opt::cost::CostVector;
use component_opt::opt::{
    model::{
        CandidateId, CandidateKind, Constraint, DecisionExpr, DecisionVar, OptimizationModel,
        OptimizationObjective, OptimizationProfile, PlanningResult,
    },
    planner::{greedy::GreedyPlanner, OptimizationPlanner},
};

fn ccost(latency: i64) -> CostVector {
    CostVector {
        latency,
        ..CostVector::zero()
    }
}

fn id(n: u32) -> CandidateId {
    <CandidateId as ArenaId>::from_index(n)
}

#[test]
fn abcd_acceptance_fixture_greedy_is_deterministic() {
    let mut model = OptimizationModel::new();
    let a = model.alloc_candidate(CandidateKind::Other("A".into()), ccost(-10));
    let b = model.alloc_candidate(CandidateKind::Other("B".into()), ccost(-8));
    let c = model.alloc_candidate(CandidateKind::Other("C".into()), ccost(-20));
    let d = model.alloc_candidate(CandidateKind::Other("D".into()), ccost(-5));
    assert_eq!(a, id(0));
    assert_eq!(b, id(1));
    assert_eq!(c, id(2));
    assert_eq!(d, id(3));

    // A conflicts with B.
    model.add_constraint(Constraint::Excludes(
        DecisionExpr::Var(DecisionVar(a)),
        DecisionExpr::Var(DecisionVar(b)),
    ));
    // C requires A (encoded on the candidate itself).
    model.candidates[c.index() as usize].requires.push(a);
    // D excludes C (semantic placeholder).
    model.add_constraint(Constraint::Excludes(
        DecisionExpr::Var(DecisionVar(d)),
        DecisionExpr::Var(DecisionVar(c)),
    ));

    let mut planner = GreedyPlanner::new();
    let profile = OptimizationProfile {
        objective: OptimizationObjective::MinimizeLatency,
        ..OptimizationProfile::default()
    };
    let result = planner.plan(&model, &profile).unwrap();
    let plan = match result {
        PlanningResult::Plan(plan) => plan,
        other => panic!("expected plan, got {:?}", other),
    };
    // Greedy by lowest-latency first picks C (-20) → but C requires A,
    // which is also present. A excludes B. D excludes C. So the
    // deterministic greedy plan is {C, A}, latency delta -30.
    let selected: std::collections::HashSet<CandidateId> = plan.selected.iter().copied().collect();
    assert!(selected.contains(&c));
    assert!(selected.contains(&a));
    assert!(!selected.contains(&b));
    assert!(!selected.contains(&d));
    assert_eq!(plan.objective_value.latency, -30);

    // Determinism check — same input, same plan.
    let mut planner2 = GreedyPlanner::new();
    let result2 = planner2.plan(&model, &profile).unwrap();
    let plan2 = match result2 {
        PlanningResult::Plan(p) => p,
        _ => unreachable!(),
    };
    assert_eq!(plan.selected, plan2.selected);
}

#[test]
fn empty_model_returns_empty_plan() {
    let model = OptimizationModel::new();
    let mut planner = GreedyPlanner::new();
    let profile = OptimizationProfile::default();
    assert!(matches!(
        planner.plan(&model, &profile).unwrap(),
        PlanningResult::Empty
    ));
}
