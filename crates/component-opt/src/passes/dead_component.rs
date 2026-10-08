//! Dead component elimination (Phase 4.4).
//!
//! Real rewrite now: compute the reachable set from the program root,
//! build a `GcPlan` that keeps only those components (plus the types
//! and functions they transitively use), and run `component_ir::gc`
//! to produce a compacted program. The pass swaps the current
//! `Program` for the compacted one atomically.

use component_ir::{gc, plan_reachable, Program};

use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct DeadComponentElim;

impl Pass for DeadComponentElim {
    fn name(&self) -> &'static str {
        "dead-component-elim"
    }

    fn doc(&self) -> &'static str {
        "remove components with no live instance referencing them"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        if program.root().is_none() {
            return Ok(PassOutcome::NoChange);
        }
        let before = program.components.len();
        let plan = plan_reachable(program);
        let (compacted, _remap) = gc(program, &plan).map_err(|e| PassResult::Error {
            name: "dead-component-elim",
            detail: e.to_string(),
        })?;
        let after = compacted.components.len();
        if after == before {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("compacted {} → {} components", before, after),
            detail: format!("{} removed", before - after),
        });
        *program = compacted;
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::{
        arena::ArenaId,
        component::{Component, ComponentImplementation},
        features::TargetFeatures,
        metadata::Origin,
    };

    fn seed(p: &mut Program) -> Origin {
        let s = p.metadata.alloc_source("test".into(), 0);
        Origin::from_source(s, 0..0)
    }

    #[test]
    fn removes_component_not_reachable_from_root() {
        let mut p = Program::new();
        let origin = seed(&mut p);
        let live = p.components.alloc(Component {
            name: Some("live".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.components.alloc(Component {
            name: Some("dead".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.set_root(live);
        assert_eq!(p.components.len(), 2);
        let mut remarks = crate::RemarkLog::new();
        let mut analyses = crate::AnalysisManager::new();
        let outcome = DeadComponentElim
            .run(
                &mut p,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        assert_eq!(outcome, PassOutcome::Changed);
        assert_eq!(p.components.len(), 1);
        let _ = live;
    }

    #[test]
    fn no_change_when_everything_live() {
        let mut p = Program::new();
        let origin = seed(&mut p);
        let only = p.components.alloc(Component {
            name: Some("only".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.set_root(only);
        let mut remarks = crate::RemarkLog::new();
        let mut analyses = crate::AnalysisManager::new();
        let outcome = DeadComponentElim
            .run(
                &mut p,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        assert_eq!(outcome, PassOutcome::NoChange);
    }
}
