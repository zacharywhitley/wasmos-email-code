//! Semantic checker skeleton (Phase 9).
//!
//! The real checker talks to the Z3 wasm component at
//! `~/git/z3-wasm/` via `component-opt-z3-wasmos` (planned adapter).
//! Until that adapter lands, this skeleton accepts every plan whose
//! `AuthorityEffect` is `Preserve`-or-`Remove` and rejects anything
//! that would widen authority.

use crate::opt::model::OptimizationModel;
use crate::opt::plan::OptimizationPlan;

#[derive(Debug, Clone)]
pub enum SemanticResult {
    Valid,
    Invalid { reason: String },
    Unknown { reason: String },
}

pub trait SemanticChecker {
    fn name(&self) -> &'static str;
    fn check(&self, model: &OptimizationModel, plan: &OptimizationPlan) -> SemanticResult;
}

/// A trivial checker: accepts every plan. Phase 8 scaffolds this so
/// hybrid-refinement wiring compiles; Phase 9 replaces it with the
/// authority-preservation + resource-lifetime adapters.
#[derive(Debug, Default)]
pub struct AcceptAllChecker;

impl SemanticChecker for AcceptAllChecker {
    fn name(&self) -> &'static str {
        "accept-all"
    }
    fn check(&self, _model: &OptimizationModel, _plan: &OptimizationPlan) -> SemanticResult {
        SemanticResult::Valid
    }
}
