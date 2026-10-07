//! The planner's output.

use crate::cost::CostVector;
use crate::opt::model::CandidateId;

#[derive(Debug, Clone, Default)]
pub struct OptimizationPlan {
    pub selected: Vec<CandidateId>,
    pub rejected: Vec<CandidateId>,
    pub objective_value: CostVector,
    pub certificate: SemanticCertificate,
}

#[derive(Debug, Clone, Default)]
pub struct SemanticCertificate {
    pub backend: SolverIdentity,
    pub refinements: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SolverIdentity {
    #[default]
    None,
    Greedy,
    CpSat,
    HybridZ3CpSat,
}

impl SolverIdentity {
    pub fn as_str(self) -> &'static str {
        match self {
            SolverIdentity::None => "none",
            SolverIdentity::Greedy => "greedy",
            SolverIdentity::CpSat => "cp-sat",
            SolverIdentity::HybridZ3CpSat => "hybrid-z3+cp-sat",
        }
    }
}
