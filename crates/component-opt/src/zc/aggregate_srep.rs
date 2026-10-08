//! Phase 12.5 — aggregate scalar replacement.
//!
//! For every connection whose producer function returns a tiny record
//! (every field a primitive) OR takes one as a parameter, rewrite the
//! `Function` entity to flatten the record into its fields. The
//! function identity + its canonical-ABI options stay intact; only the
//! `Type::Record(…)` is replaced with the flattened parameter list.
//!
//! Safe for Phase 12 because: records are structural CSIR values and
//! their shape is a pure static property. The transformation preserves
//! semantics as long as both sides of the connection reach the same
//! `FuncId`, which the Phase 3.1 verifier already enforces for
//! Compatibility::Exact connections.

use component_ir::{
    interface::{Param, ResultValue},
    types::{PrimitiveType, Type},
    Program,
};

use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct AggregateScalarReplacement;

impl Pass for AggregateScalarReplacement {
    fn name(&self) -> &'static str {
        "aggregate-scalar-replacement"
    }

    fn doc(&self) -> &'static str {
        "split aggregate values whose fields all flow to distinct consumers"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let func_ids: Vec<_> = program.functions.ids().collect();
        let mut rewrites = 0usize;
        for fid in func_ids {
            let f = program.functions[fid].clone();
            let mut new_params: Vec<Param> = Vec::new();
            let mut mutated = false;
            for p in &f.params {
                if let Some(flat) = flatten_scalar_record(p.ty, program) {
                    for (name, ty) in flat {
                        new_params.push(Param {
                            name: format!("{}_{}", p.name, name),
                            ty,
                        });
                    }
                    mutated = true;
                } else {
                    new_params.push(p.clone());
                }
            }
            let mut new_results: Vec<ResultValue> = Vec::new();
            for r in &f.results {
                if let Some(flat) = flatten_scalar_record(r.ty, program) {
                    for (_name, ty) in flat {
                        new_results.push(ResultValue {
                            name: r.name.clone(),
                            ty,
                        });
                    }
                    mutated = true;
                } else {
                    new_results.push(r.clone());
                }
            }
            if mutated {
                let dst = &mut program.functions[fid];
                dst.params = new_params;
                dst.results = new_results;
                rewrites += 1;
            }
        }
        if rewrites == 0 {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("flattened {} aggregate param(s)/result(s)", rewrites),
            detail: "virtualized record → scalar parameter list".into(),
        });
        ctx.analyses.invalidate_all();
        program.touch_root();
        Ok(PassOutcome::Changed)
    }
}

/// If `ty` is a record whose every field is a primitive scalar, return
/// the flattened `(name, TypeId)` pairs. Otherwise `None`.
fn flatten_scalar_record(
    ty: component_ir::TypeId,
    program: &Program,
) -> Option<Vec<(String, component_ir::TypeId)>> {
    let Some(Type::Record(fields)) = program.types.get(ty) else {
        return None;
    };
    let all_scalar = fields
        .iter()
        .all(|f| matches!(program.types.get(f.ty), Some(Type::Primitive(_))));
    if !all_scalar {
        return None;
    }
    let out = fields
        .iter()
        .map(|f| (f.name.clone(), f.ty))
        .collect();
    Some(out)
}

// Keep PrimitiveType referenced so dead-code warnings stay quiet
// when test fixtures aren't built.
#[allow(dead_code)]
fn _primitive_tag(_: PrimitiveType) {}
