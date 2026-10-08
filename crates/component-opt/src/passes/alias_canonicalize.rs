//! Alias canonicalization (Phase 4.3).
//!
//! CSIR types include a `Type::Alias(target)` leaf — the binary front-
//! end emits one when a component type declaration (instance type,
//! component type) must resolve into a type leaf but the full
//! structural shape would require instance-type lowering we have not
//! wired yet. This pass flattens alias chains so `Alias(Alias(x))`
//! becomes `Alias(x)`. It never removes aliases that terminate at a
//! non-alias — the surviving single-hop alias is still a semantic
//! anchor.

use std::collections::HashMap;

use component_ir::{types::Type, Program, TypeId};

use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};
use crate::explain::RemarkCategory;

#[derive(Debug, Default)]
pub struct AliasCanonicalize;

impl Pass for AliasCanonicalize {
    fn name(&self) -> &'static str {
        "alias-canonicalize"
    }

    fn doc(&self) -> &'static str {
        "flatten `Type::Alias` chains so Alias(Alias(x)) becomes Alias(x)"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let mut shortcuts: HashMap<u32, TypeId> = HashMap::new();
        for (id, ty) in program.types.iter() {
            if let Type::Alias(target) = ty {
                let resolved = resolve(program, *target);
                if resolved != *target {
                    shortcuts.insert(id.as_u32(), resolved);
                }
            }
        }
        if shortcuts.is_empty() {
            return Ok(PassOutcome::NoChange);
        }
        let mut changed = 0usize;
        for (idx, new_target) in shortcuts {
            let id = <TypeId as component_ir::ArenaId>::from_index(idx);
            if let Type::Alias(existing) = &mut program.types[id] {
                if *existing != new_target {
                    *existing = new_target;
                    changed += 1;
                }
            }
        }
        if changed > 0 {
            ctx.remarks.push(Remark {
                pass: self.name(),
                category: RemarkCategory::Applied,
                subject: format!("flattened {} alias chain(s)", changed),
                detail: String::new(),
            });
            ctx.analyses.invalidate_all();
            program.touch_root();
            Ok(PassOutcome::Changed)
        } else {
            Ok(PassOutcome::NoChange)
        }
    }
}

fn resolve(program: &Program, mut cur: TypeId) -> TypeId {
    let mut seen = std::collections::HashSet::new();
    loop {
        if !seen.insert(cur.as_u32()) {
            // cycle — stop and return current. The verifier catches
            // cycles separately; we don't want to loop forever here.
            return cur;
        }
        match program.types.get(cur) {
            Some(Type::Alias(next)) => cur = *next,
            _ => return cur,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::types::PrimitiveType;

    #[test]
    fn flattens_two_hop_chain() {
        let mut program = Program::new();
        let u32_ty = program.types.alloc(Type::Primitive(PrimitiveType::U32));
        let a1 = program.types.alloc(Type::Alias(u32_ty));
        let a2 = program.types.alloc(Type::Alias(a1));
        let mut remarks = crate::RemarkLog::new();
        let mut analyses = crate::AnalysisManager::new();
        let outcome = AliasCanonicalize
            .run(
                &mut program,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        assert_eq!(outcome, PassOutcome::Changed);
        // a2 now points directly at u32_ty, not at a1.
        if let Type::Alias(target) = program.types[a2] {
            assert_eq!(target, u32_ty);
        } else {
            panic!("expected alias");
        }
    }

    #[test]
    fn is_idempotent() {
        let mut program = Program::new();
        let u32_ty = program.types.alloc(Type::Primitive(PrimitiveType::U32));
        let _ = program.types.alloc(Type::Alias(u32_ty));
        let mut remarks = crate::RemarkLog::new();
        let mut analyses = crate::AnalysisManager::new();
        let first = AliasCanonicalize
            .run(
                &mut program,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        let second = AliasCanonicalize
            .run(
                &mut program,
                &mut PassContext {
                    analyses: &mut analyses,
                    remarks: &mut remarks,
                },
            )
            .unwrap();
        assert_eq!(first, PassOutcome::NoChange);
        assert_eq!(second, PassOutcome::NoChange);
    }
}
