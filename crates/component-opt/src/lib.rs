//! `component-opt` — the Component-Opt compiler's optimization layer.
//!
//! Phase 4 scope:
//!   - `Pass` trait + `AnalysisManager`
//!   - optimization levels (`-O0`..`-O3`, `-Oz`) as declared pass sequences
//!   - deterministic passes: alias canonicalization, dead-component /
//!     dead-import / dead-export elimination, binding canonicalization,
//!     trivial adapter elimination
//!   - `--verify-each` + `--explain` plumbing
//!
//! Phase 5 adds the canonical-ABI optimizer. Phases 8–11 add the
//! solver-guided planner (see `docs/design/component-opt-solver-planning.md`).

pub mod analysis;
pub mod canonical;
pub mod cost;
pub mod explain;
pub mod opt;
pub mod pass;
pub mod passes;
pub mod pipeline;
pub mod zc;

pub use analysis::{Analysis, AnalysisManager, AnalysisResult};
pub use canonical::{AdapterFusion, LiftLowerRoundTripElim, ScalarForwarding};
pub use cost::{CostVector, StaticCostModel};
pub use explain::{Remark, RemarkLog};
pub use pass::{
    Pass, PassContext, PassOutcome, PassResult, SemanticDomain, VerificationContract,
    VerificationStrategy,
};
pub use pipeline::{OptLevel, Pipeline, PipelineOptions, PipelineRunReport};
