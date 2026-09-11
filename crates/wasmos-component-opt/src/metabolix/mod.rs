//! Metabolix policy layer (§56).
//!
//! `Metabolix` selects among transformation strategies to minimize a
//! chosen cost. The trait lives here so downstream tooling can plug
//! in learned policies over time; a default deterministic
//! `RuleBasedMetabolix` ships that picks the pipeline whose scored
//! output is smallest under the given cost model.
//!
//! Nothing in the correctness path depends on Metabolix; §56 states
//! this explicitly. The compiler works perfectly well without it.

use anyhow::Result;

use crate::cost::CostModel;
use crate::ir::Component;
use crate::passes::{
    AliasCleanup, DeadEntityElimination, DuplicateModuleElimination, PassContext, Pipeline,
    TypeDeduplication, UnusedImportElimination,
};

pub struct Choice {
    pub name: &'static str,
    pub pipeline: Pipeline,
}

pub trait Metabolix {
    /// Return the list of candidate pipelines to try. Each candidate
    /// is scored and the lowest-cost survivor wins.
    fn candidates(&self) -> Vec<Choice>;
}

pub struct RuleBasedMetabolix;

impl Metabolix for RuleBasedMetabolix {
    fn candidates(&self) -> Vec<Choice> {
        let mut o1 = Pipeline::new();
        o1.add(AliasCleanup);
        o1.add(DeadEntityElimination);
        o1.add(UnusedImportElimination);

        let mut o2 = Pipeline::new();
        o2.add(AliasCleanup);
        o2.add(DeadEntityElimination);
        o2.add(UnusedImportElimination);
        o2.add(TypeDeduplication);
        o2.add(DuplicateModuleElimination);

        vec![
            Choice {
                name: "O1",
                pipeline: o1,
            },
            Choice {
                name: "O2",
                pipeline: o2,
            },
        ]
    }
}

pub struct SelectionOutcome {
    pub winner: &'static str,
    pub scalar: f64,
    pub component: Component,
    pub log: Vec<crate::passes::PassLogEntry>,
}

pub fn select_best<M: Metabolix, C: CostModel>(
    policy: &M,
    cost_model: &C,
    input: Component,
) -> Result<SelectionOutcome> {
    let mut best: Option<SelectionOutcome> = None;
    for choice in policy.candidates() {
        let mut candidate = input.clone();
        let mut ctx = PassContext::new();
        let mut pipeline = choice.pipeline;
        pipeline.run_fixed_point(&mut candidate, &mut ctx, 16)?;
        let cost = cost_model.score(&candidate);
        let scalar = cost_model.scalar(&cost);
        let outcome = SelectionOutcome {
            winner: choice.name,
            scalar,
            component: candidate,
            log: ctx.log,
        };
        best = Some(match best {
            Some(prev) if prev.scalar <= outcome.scalar => prev,
            _ => outcome,
        });
    }
    best.ok_or_else(|| anyhow::anyhow!("Metabolix policy returned no candidates"))
}
