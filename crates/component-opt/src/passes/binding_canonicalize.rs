//! Binding canonicalization (Phase 4.6).
//!
//! Ensure each instance's `bindings` list is sorted by `import_port`
//! insertion order (so two logically equivalent instances have
//! textually equivalent CSIR). Reject conflicting bindings (two entries
//! targeting the same import port) by emitting a remark; actual verifier
//! rejection lives in `component_ir::verify`.

use std::collections::HashSet;

use component_ir::Program;

use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};
use crate::explain::RemarkCategory;

#[derive(Debug, Default)]
pub struct BindingCanonicalize;

impl Pass for BindingCanonicalize {
    fn name(&self) -> &'static str {
        "binding-canonicalize"
    }

    fn doc(&self) -> &'static str {
        "resolve binding sources to their ultimate producer"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let mut changed = false;
        let mut conflicts = 0usize;
        let instance_ids: Vec<_> = program.instances.ids().collect();
        for instance_id in instance_ids {
            let bindings = program.instances[instance_id].bindings.clone();
            let mut seen = HashSet::new();
            for b in &bindings {
                if !seen.insert(b.import_port.as_u32()) {
                    conflicts += 1;
                    ctx.remarks.push(Remark {
                        pass: "binding-canonicalize",
                        category: RemarkCategory::Rejected,
                        subject: format!(
                            "instance#{} port#{} bound twice",
                            instance_id.as_u32(),
                            b.import_port.as_u32()
                        ),
                        detail: "duplicate binding".into(),
                    });
                }
            }
            let mut sorted = bindings.clone();
            sorted.sort_by_key(|b| b.import_port.as_u32());
            if sorted != bindings {
                program.instances[instance_id].bindings = sorted;
                changed = true;
            }
        }
        if changed {
            ctx.remarks.push(Remark {
                pass: self.name(),
                category: RemarkCategory::Applied,
                subject: "normalized binding order".into(),
                detail: String::new(),
            });
            ctx.analyses.invalidate_all();
            program.touch_root();
            Ok(PassOutcome::Changed)
        } else {
            let _ = conflicts;
            Ok(PassOutcome::NoChange)
        }
    }
}
