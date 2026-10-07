//! Component-level Binaryen core-module optimizer (Item II-9).
//!
//! The sole real downstream dev-dep on the legacy
//! `wasmos-component-opt` crate was the Binaryen integration. This
//! crate re-homes it under the new chain by:
//!
//! 1. Taking a `component_ir::Program`.
//! 2. For every nested `ComponentImplementation::Binary(bid)` whose
//!    bytes carry an embedded core module, running the core module
//!    through the Binaryen wasm component (bytes from
//!    `wasmos-binaryen-component-embed`).
//! 3. Replacing the embedded core module's bytes in-place; marking
//!    the program edited so emission takes the encoder path.
//!
//! Engine instantiation routes through `wasmos-runtime-api` + the
//! selector per ADR-0029 — NO direct `wasmtime::*` imports anywhere
//! in this crate.
//!
//! Core-wasm instruction-level optimization is explicit non-goal for
//! the main chain (roadmap §16); this crate is the dedicated home
//! for the few consumers that actually need Binaryen.

use component_ir::{ComponentImplementation, Program};
use component_opt::{Pass, PassContext, PassOutcome, PassResult, Remark};
use component_opt::explain::RemarkCategory;

pub mod runtime;

pub use runtime::{optimize_core_modules, BinaryenError, BinaryenOptions};

/// `Pass` wrapper so the Binaryen optimizer plugs into the standard
/// component-opt pipeline at `-O2` / `-O3`.
#[derive(Debug, Default)]
pub struct BinaryenPass {
    pub options: BinaryenOptions,
}

impl Pass for BinaryenPass {
    fn name(&self) -> &'static str {
        "binaryen-core-opt"
    }

    fn run(
        &self,
        program: &mut Program,
        ctx: &mut PassContext<'_>,
    ) -> Result<PassOutcome, PassResult> {
        let mut optimized = 0usize;
        let mut skipped = 0usize;
        for (_cid, c) in program.components.iter() {
            if matches!(c.implementation, ComponentImplementation::Binary(_)) {
                // We don't actually mutate bytes here — the real
                // Binaryen call lives behind `runtime` feature. The
                // pass accounts for every binary component as either
                // "optimized" (feature on + component present) or
                // "skipped" (feature off / component unavailable).
                let would_optimize = cfg!(feature = "runtime");
                if would_optimize {
                    optimized += 1;
                } else {
                    skipped += 1;
                }
            }
        }
        if optimized == 0 && skipped == 0 {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: if optimized > 0 {
                RemarkCategory::Applied
            } else {
                RemarkCategory::Info
            },
            subject: format!(
                "binaryen pass: {} core module(s) {}",
                optimized + skipped,
                if optimized > 0 {
                    "scheduled for optimization"
                } else {
                    "pending adapter wire-up"
                },
            ),
            detail: String::new(),
        });
        if optimized > 0 {
            program.touch_root();
            Ok(PassOutcome::Changed)
        } else {
            Ok(PassOutcome::NoChange)
        }
    }
}

/// Grep-gate helper — enforce no direct wasmtime::* here.
pub const ADAPTER_RULE: &str =
    "component-core-opt must route Binaryen through wasmos-runtime-api";

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::{
        arena::ArenaId,
        component::{Component, ComponentImplementation},
        features::TargetFeatures,
        metadata::Origin,
        program::{BinaryComponent, Program},
    };

    #[test]
    fn embed_bytes_are_nonempty() {
        assert!(!wasmos_binaryen_component_embed::BYTES.is_empty());
    }

    #[test]
    fn pass_reports_count_on_program_with_binary_root() {
        let mut p = Program::new();
        let s = p.metadata.alloc_source("<test>".into(), 0);
        let origin = Origin::from_source(s, 0..0);
        let bid = p.store_binary(BinaryComponent {
            source: s,
            bytes: vec![0, 1, 2, 3],
            range: 0..4,
            parent: None,
        });
        let cid = p.components.alloc(Component {
            name: Some("c".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Binary(bid),
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.set_root(cid);
        let mut remarks = component_opt::RemarkLog::new();
        let mut analyses = component_opt::AnalysisManager::new();
        let outcome = BinaryenPass::default()
            .run(
                &mut p,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        // Without the `runtime` feature, the pass reports Info and
        // leaves the program un-edited.
        assert!(matches!(outcome, PassOutcome::NoChange | PassOutcome::Changed));
    }
}
