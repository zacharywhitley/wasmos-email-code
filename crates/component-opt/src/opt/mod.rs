//! Solver-guided optimization layer (Phases 8–11).
//!
//! The OIR (Optimization IR) is the solver-independent representation
//! of candidate transformations + constraints the planner consumes.
//! Planner backends — greedy, CP-SAT, hybrid — live under `planner/`.
//! The semantic checker is `planner/semantic.rs` (Z3 adapter stub).
//!
//! All of Phase 8 can run without any solver attached: the greedy
//! planner is self-contained and provides a correctness baseline for
//! the Phase 10 differential tests.

pub mod cache;
pub mod discovery;
pub mod model;
pub mod oracle;
pub mod pipeline;
pub mod planner;
pub mod plan;

pub use model::{
    Candidate, CandidateId, CandidateKind, Constraint, DecisionExpr, DecisionVar,
    OptimizationModel, OptimizationObjective, OptimizationProfile, PlanningError,
    PlanningMode, PlanningResult, SolverBudget,
};
pub use planner::{GreedyPlanner, OptimizationPlanner};
pub use plan::{OptimizationPlan, SemanticCertificate};
