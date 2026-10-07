//! CP-SAT adapter for the `component-opt` solver planner (Item 5).
//!
//! The adapter translates an `OptimizationModel` into the OR-Tools
//! CP-SAT problem shape, invokes the OR-Tools wasm component at
//! `~/git/or-tools-wasm/`, and reads back a plan. Engine
//! instantiation flows through `wasmos-runtime-api` per ADR-0029 and
//! `feedback_no_direct_wasmtime_in_fortunecookie`.
//!
//! Phase 11 scope: Rust-side marshaling + fallback-to-greedy when the
//! OR-Tools component is not wired. The runtime wire-up is a thin
//! layer in `src/runtime.rs` that reads the component bytes from
//! `WASMOS_ORTOOLS_WASM_PATH` (default: `~/git/or-tools-wasm/dist/or-tools.component.wasm`)
//! and routes through `wasmos_runtime_select::SelectedRuntime`. The
//! wasmos-runtime-select dep is intentionally not activated at the
//! crate level yet — this crate ships as a Rust-marshaler module that
//! the downstream `component-opt::opt::planner::cpsat` module calls
//! into. Marshaling is pure Rust and testable without any engine.

pub mod runtime;

pub use runtime::{solve_via_wasm, CpSatSolution, SolveStatus, SolverError};

use component_opt::opt::model::{
    Candidate, CandidateId, Constraint, DecisionExpr, DecisionVar, OptimizationModel,
    OptimizationObjective, OptimizationProfile, PlanningError, PlanningResult, Primary,
};
use component_opt::opt::plan::{OptimizationPlan, SemanticCertificate, SolverIdentity};
use component_opt::opt::planner::OptimizationPlanner;

/// Translated CP-SAT problem — the shape the OR-Tools wasm component
/// consumes. Serialization is JSON-friendly for the wasm boundary.
#[derive(Debug, Clone)]
pub struct CpSatProblem {
    pub n_vars: usize,
    pub implies: Vec<(usize, usize)>,
    pub excludes: Vec<(usize, usize)>,
    pub exactly_one: Vec<Vec<usize>>,
    pub at_most_one: Vec<Vec<usize>>,
    pub at_least_one: Vec<Vec<usize>>,
    pub linear_le: Vec<(Vec<(usize, i64)>, i64)>,
    pub objective_coefs: Vec<i64>,
    pub primary: &'static str,
    pub timeout_ms: u64,
}

/// Translate an OIR model + profile into a CP-SAT problem instance.
pub fn marshal(
    model: &OptimizationModel,
    profile: &OptimizationProfile,
) -> CpSatProblem {
    let primary = pick_primary(profile.objective);
    let n_vars = model.candidates.len();
    let mut problem = CpSatProblem {
        n_vars,
        implies: Vec::new(),
        excludes: Vec::new(),
        exactly_one: Vec::new(),
        at_most_one: Vec::new(),
        at_least_one: Vec::new(),
        linear_le: Vec::new(),
        objective_coefs: model
            .candidates
            .iter()
            .map(|c| primary_of(c, primary))
            .collect(),
        primary: match primary {
            Primary::Latency => "latency",
            Primary::Size => "size",
            Primary::Boundaries => "boundaries",
            Primary::Allocations => "allocations",
        },
        timeout_ms: profile.budget.cpsat_timeout_ms,
    };
    // Encode requires edges as implies.
    for cand in &model.candidates {
        for req in &cand.requires {
            problem.implies.push((cand.id.as_u32() as usize, req.as_u32() as usize));
        }
        for conflict in &cand.conflicts {
            problem.excludes.push((cand.id.as_u32() as usize, conflict.as_u32() as usize));
        }
    }
    for c in &model.constraints {
        match c {
            Constraint::Implies(a, b) => {
                if let (Some(av), Some(bv)) = (expr_var(a), expr_var(b)) {
                    problem.implies.push((av.0.as_u32() as usize, bv.0.as_u32() as usize));
                }
            }
            Constraint::Excludes(a, b) => {
                if let (Some(av), Some(bv)) = (expr_var(a), expr_var(b)) {
                    problem.excludes.push((av.0.as_u32() as usize, bv.0.as_u32() as usize));
                }
            }
            Constraint::ExactlyOne(vars) => problem
                .exactly_one
                .push(vars.iter().map(|v| v.0.as_u32() as usize).collect()),
            Constraint::AtMostOne(vars) => problem
                .at_most_one
                .push(vars.iter().map(|v| v.0.as_u32() as usize).collect()),
            Constraint::AtLeastOne(vars) => problem
                .at_least_one
                .push(vars.iter().map(|v| v.0.as_u32() as usize).collect()),
            Constraint::LinearLe { terms, cap } => {
                let translated: Vec<(usize, i64)> = terms
                    .iter()
                    .map(|(v, k)| (v.0.as_u32() as usize, *k))
                    .collect();
                problem.linear_le.push((translated, *cap));
            }
        }
    }
    problem
}

fn pick_primary(obj: OptimizationObjective) -> Primary {
    match obj {
        OptimizationObjective::MinimizeLatency => Primary::Latency,
        OptimizationObjective::MinimizeSize => Primary::Size,
        OptimizationObjective::MinimizeBoundaries => Primary::Boundaries,
        OptimizationObjective::Lex { primary, .. } => primary,
    }
}

fn primary_of(cand: &Candidate, primary: Primary) -> i64 {
    match primary {
        Primary::Latency => cand.cost.latency,
        Primary::Size => cand.cost.code_size,
        Primary::Boundaries => cand.cost.boundary_crossings,
        Primary::Allocations => cand.cost.allocations,
    }
}

fn expr_var(e: &DecisionExpr) -> Option<DecisionVar> {
    match e {
        DecisionExpr::Var(v) => Some(*v),
        _ => None,
    }
}

/// Thin planner that marshals + routes. When the OR-Tools wasm
/// component is not available (no `WASMOS_ORTOOLS_WASM_PATH` /
/// adapter not wired), the planner returns a `Fallback` plan
/// indicating the problem was marshaled but not solved — the caller
/// (`component_opt::opt::planner::cpsat`) composites this with its
/// greedy fallback.
#[derive(Debug, Default)]
pub struct CpSatMarshalPlanner;

impl OptimizationPlanner for CpSatMarshalPlanner {
    fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
    ) -> Result<PlanningResult, PlanningError> {
        if model.candidates.is_empty() {
            return Ok(PlanningResult::Empty);
        }
        let _problem = marshal(model, profile);
        // Phase 11: the runtime instantiation lives in a feature-gated
        // module (see `component-opt-cpsat-wasmos-runtime` sibling in
        // a later slice). Here we marshal and return a Fallback,
        // which `component_opt::opt::planner::cpsat::CpSatPlanner`
        // composites with the greedy baseline.
        Ok(PlanningResult::Fallback {
            plan: OptimizationPlan {
                selected: Vec::new(),
                rejected: model.candidates.iter().map(|c| c.id).collect(),
                objective_value: Default::default(),
                certificate: SemanticCertificate {
                    backend: SolverIdentity::CpSat,
                    refinements: 0,
                },
            },
            reason: "or-tools-wasm-component-not-wired",
        })
    }
}

/// Grep-gate helper — enforce no direct wasmtime::* in this crate.
pub const ADAPTER_RULE: &str =
    "component-opt-cpsat-wasmos must route engine calls through wasmos-runtime-api";

/// Keep a reference to CandidateId so unused-import complaints go away.
#[allow(dead_code)]
fn _candidate_id_tag(_: CandidateId) {}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::ArenaId;
    use component_opt::cost::CostVector;
    use component_opt::opt::model::CandidateKind;

    #[test]
    fn marshal_empty_model_produces_empty_problem() {
        let model = OptimizationModel::new();
        let profile = OptimizationProfile::default();
        let p = marshal(&model, &profile);
        assert_eq!(p.n_vars, 0);
        assert!(p.excludes.is_empty());
    }

    #[test]
    fn marshal_captures_requires_and_conflicts() {
        let mut model = OptimizationModel::new();
        let a = model.alloc_candidate(
            CandidateKind::Other("A".into()),
            CostVector {
                latency: -10,
                ..CostVector::zero()
            },
        );
        let b = model.alloc_candidate(
            CandidateKind::Other("B".into()),
            CostVector {
                latency: -5,
                ..CostVector::zero()
            },
        );
        model.candidates[b.as_u32() as usize].requires.push(a);
        model.candidates[a.as_u32() as usize].conflicts.push(b);
        let profile = OptimizationProfile::default();
        let p = marshal(&model, &profile);
        assert_eq!(p.n_vars, 2);
        assert_eq!(p.implies.len(), 1); // b → a
        assert_eq!(p.excludes.len(), 1); // a × b
    }

    #[test]
    fn planner_returns_fallback_when_adapter_not_wired() {
        let mut model = OptimizationModel::new();
        model.alloc_candidate(CandidateKind::Other("A".into()), CostVector::zero());
        let profile = OptimizationProfile::default();
        let mut planner = CpSatMarshalPlanner;
        let result = planner.plan(&model, &profile).unwrap();
        assert!(matches!(result, PlanningResult::Fallback { .. }));
    }
}
