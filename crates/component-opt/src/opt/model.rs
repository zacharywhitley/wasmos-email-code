//! OIR data model (solver-planning §3–§9).

use component_ir::arena::ArenaId;

use crate::cost::CostVector;

macro_rules! define_opt_id {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            pub fn as_u32(self) -> u32 {
                self.0
            }
        }

        impl ArenaId for $name {
            fn from_index(index: u32) -> Self {
                Self(index)
            }
            fn index(self) -> u32 {
                self.0
            }
            fn kind() -> &'static str {
                $kind
            }
        }
    };
}

define_opt_id!(CandidateId, "candidate");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionVar(pub CandidateId);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionExpr {
    Var(DecisionVar),
    Not(Box<DecisionExpr>),
    And(Vec<DecisionExpr>),
    Or(Vec<DecisionExpr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    Implies(DecisionExpr, DecisionExpr),
    Excludes(DecisionExpr, DecisionExpr),
    ExactlyOne(Vec<DecisionVar>),
    AtMostOne(Vec<DecisionVar>),
    AtLeastOne(Vec<DecisionVar>),
    /// Hard-capped linear budget: `sum(coef * x) <= cap`.
    LinearLe {
        terms: Vec<(DecisionVar, i64)>,
        cap: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: CandidateId,
    pub kind: CandidateKind,
    pub cost: CostVector,
    pub requires: Vec<CandidateId>,
    pub conflicts: Vec<CandidateId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateKind {
    AdapterFusion {
        first: component_ir::ComponentId,
        second: component_ir::ComponentId,
    },
    DeadComponentRemoval {
        component: component_ir::ComponentId,
    },
    LiftLowerElim {
        connection: component_ir::ConnectionId,
    },
    ScalarForward {
        connection: component_ir::ConnectionId,
    },
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimizationObjective {
    MinimizeLatency,
    MinimizeSize,
    MinimizeBoundaries,
    /// Lexicographic: first minimize `primary`, then `secondary` as
    /// tie-breaker.
    Lex { primary: Primary, secondary: Primary },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primary {
    Latency,
    Size,
    Boundaries,
    Allocations,
}

#[derive(Debug, Clone)]
pub struct OptimizationProfile {
    pub objective: OptimizationObjective,
    pub budget: SolverBudget,
}

impl Default for OptimizationProfile {
    fn default() -> Self {
        Self {
            objective: OptimizationObjective::MinimizeLatency,
            budget: SolverBudget::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SolverBudget {
    pub z3_timeout_ms: u64,
    pub cpsat_timeout_ms: u64,
    pub max_refinements: usize,
    pub max_candidates: usize,
}

impl Default for SolverBudget {
    fn default() -> Self {
        Self {
            z3_timeout_ms: 100,
            cpsat_timeout_ms: 100,
            max_refinements: 8,
            max_candidates: 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanningMode {
    None,
    Greedy,
    Solver,
}

#[derive(Debug, Clone, Default)]
pub struct OptimizationModel {
    pub candidates: Vec<Candidate>,
    pub constraints: Vec<Constraint>,
}

impl OptimizationModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc_candidate(&mut self, kind: CandidateKind, cost: CostVector) -> CandidateId {
        let id = <CandidateId as ArenaId>::from_index(self.candidates.len() as u32);
        self.candidates.push(Candidate {
            id,
            kind,
            cost,
            requires: Vec::new(),
            conflicts: Vec::new(),
        });
        id
    }

    pub fn add_constraint(&mut self, c: Constraint) {
        self.constraints.push(c);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlanningError {
    #[error("solver unavailable (fallback to greedy applied)")]
    SolverUnavailable,
    #[error("solver timeout")]
    Timeout,
    #[error("model invalid: {0}")]
    ModelInvalid(String),
    #[error("refinement limit reached")]
    RefinementLimit,
}

#[derive(Debug)]
pub enum PlanningResult {
    Plan(crate::opt::plan::OptimizationPlan),
    Fallback {
        plan: crate::opt::plan::OptimizationPlan,
        reason: &'static str,
    },
    Empty,
}
