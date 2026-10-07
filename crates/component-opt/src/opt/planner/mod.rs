//! Planners — the solver backends.

pub mod cpsat;
pub mod greedy;
pub mod hybrid;
pub mod semantic;

pub use greedy::GreedyPlanner;
pub use hybrid::HybridPlanner;

use crate::opt::model::{OptimizationModel, OptimizationProfile, PlanningError, PlanningResult};

pub trait OptimizationPlanner {
    fn plan(
        &mut self,
        model: &OptimizationModel,
        profile: &OptimizationProfile,
    ) -> Result<PlanningResult, PlanningError>;
}
