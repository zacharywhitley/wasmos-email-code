//! CP-SAT planner backend (skeleton, Phase 8).
//!
//! The real backend talks to the OR-Tools CP-SAT wasm component at
//! `~/git/or-tools-wasm/` through `component-opt-cpsat-wasmos`
//! (planned adapter crate; see roadmap §9 and `reference_or_tools_wasm_
//! location`). Until that adapter lands, this skeleton transparently
//! falls back to the greedy planner so no code path depends on the
//! solver being present.

use crate::opt::model::{
    OptimizationModel, OptimizationProfile, PlanningError, PlanningResult,
};
use crate::opt::planner::{greedy::GreedyPlanner, OptimizationPlanner};

#[derive(Debug, Default)]
pub struct CpSatPlanner {
    greedy: GreedyPlanner,
}

impl CpSatPlanner {
    pub fn new() -> Self {
        Self::default()
    }
}

impl OptimizationPlanner for CpSatPlanner {
    fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
    ) -> Result<PlanningResult, PlanningError> {
        // Phase 8 placeholder: the OR-Tools CP-SAT adapter isn't wired
        // yet. We fall back to the greedy planner, flagging the result
        // with a `Fallback { reason }` so callers can log it.
        let result = self.greedy.plan(model, profile)?;
        match result {
            PlanningResult::Plan(plan) => Ok(PlanningResult::Fallback {
                plan,
                reason: "cp-sat-adapter-unavailable",
            }),
            other => Ok(other),
        }
    }
}
