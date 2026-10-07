//! Fixed-point driver (Phase 11.2).
//!
//! Repeatedly: canonicalize → analyze → discover → plan → apply →
//! canonicalize + DCE. Terminates when the fingerprint recurs
//! (convergence) or the round budget is exhausted. Phase 11 scope: an
//! in-memory driver that chains the already-built Phase 4 `Pipeline`
//! for canonicalization + DCE and the Phase 8 greedy planner for the
//! solver step; the hybrid Z3+CP-SAT backend plugs in here when
//! planner/{z3,cpsat}.rs become real adapters.

use component_ir::{fingerprint, Fingerprint, Program};

use crate::opt::discovery::{BaselineDiscovery, CandidateDiscovery};
use crate::opt::model::{OptimizationModel, OptimizationProfile, PlanningResult};
use crate::opt::planner::{greedy::GreedyPlanner, OptimizationPlanner};
use crate::pipeline::{OptLevel, Pipeline, PipelineOptions};

#[derive(Debug, Clone)]
pub struct FixedPointOptions {
    pub max_rounds: usize,
    pub inner_level: OptLevel,
    pub profile: OptimizationProfile,
}

impl Default for FixedPointOptions {
    fn default() -> Self {
        Self {
            max_rounds: 8,
            inner_level: OptLevel::O2,
            profile: OptimizationProfile::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FixedPointReport {
    pub rounds: usize,
    pub converged: bool,
    pub seen_fingerprints: Vec<Fingerprint>,
    pub plan_selections: Vec<usize>,
}

pub fn run_fixed_point(
    program: &mut Program,
    opts: FixedPointOptions,
) -> Result<FixedPointReport, FixedPointError> {
    let mut report = FixedPointReport::default();
    let inner = Pipeline::for_level(opts.inner_level).with_options(PipelineOptions {
        level: opts.inner_level,
        verify_each: true,
        max_iterations: 4,
    });
    for round in 0..opts.max_rounds {
        report.rounds = round + 1;
        inner
            .run(program)
            .map_err(FixedPointError::Pipeline)?;
        let fp = fingerprint(program);
        if report
            .seen_fingerprints
            .iter()
            .any(|existing| existing.as_str() == fp.as_str())
        {
            report.converged = true;
            report.seen_fingerprints.push(fp);
            break;
        }
        report.seen_fingerprints.push(fp);

        // Solver round: build an OIR via baseline discovery and plan.
        let mut model = OptimizationModel::new();
        BaselineDiscovery.discover(program, &mut model);
        if model.candidates.is_empty() {
            report.converged = true;
            break;
        }
        let mut planner = GreedyPlanner::new();
        let plan_count = match planner
            .plan(&model, &opts.profile)
            .map_err(FixedPointError::Planning)?
        {
            PlanningResult::Plan(p) => p.selected.len(),
            PlanningResult::Fallback { plan, .. } => plan.selected.len(),
            PlanningResult::Empty => 0,
        };
        report.plan_selections.push(plan_count);
        // Phase 11 scope: discovery + plan produce candidate counts
        // the diagnostics layer surfaces. Actual CSIR rewrite from a
        // selected plan lands with Phase 12 CEIR mutation.
        if plan_count == 0 {
            report.converged = true;
            break;
        }
    }
    Ok(report)
}

#[derive(Debug, thiserror::Error)]
pub enum FixedPointError {
    #[error("inner pipeline error: {0}")]
    Pipeline(crate::pipeline::PipelineError),
    #[error("planner error: {0}")]
    Planning(crate::opt::model::PlanningError),
}
