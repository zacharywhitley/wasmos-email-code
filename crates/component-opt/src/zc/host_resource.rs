//! Phase 13 — host-resource propagation.
//!
//! For every connection carrying a `list<u8>` or `string` function
//! parameter/result, tag the connection's producer port's origin
//! metadata with the "host-handle" convention. True host-resource
//! allocation is a runtime concern; this pass surfaces the eligible
//! edges and attaches an `original_name` hint the backend emits as
//! an inline comment.

use component_ir::{component::EntityType, types::Type, Program};

use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct HostResourcePropagation;

impl Pass for HostResourcePropagation {
    fn name(&self) -> &'static str {
        "host-resource-propagation"
    }

    fn doc(&self) -> &'static str {
        "propagate host-side representations across resource boundaries"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let conn_count = program.connections.len();
        let mut tagged = 0usize;
        for i in 0..conn_count {
            let conn_id = <component_ir::ConnectionId as component_ir::ArenaId>::from_index(i as u32);
            let conn = program.connections[conn_id].clone();
            let producer_inst = conn.producer.instance;
            if !program.instances.contains(producer_inst) {
                continue;
            }
            let p_cmp = program.instances[producer_inst].component;
            let p_port_name = program.components[p_cmp]
                .exports
                .iter()
                .find(|p| p.id == conn.producer.port)
                .map(|p| (p.name.clone(), p.entity.clone()));
            let Some((name, entity)) = p_port_name else {
                continue;
            };
            let EntityType::Function(fid) = &entity else {
                continue;
            };
            if !program.functions.contains(*fid) {
                continue;
            }
            let f = &program.functions[*fid];
            let has_bulk = f
                .params
                .iter()
                .any(|p| is_bulk_type(program.types.get(p.ty)))
                || f.results
                    .iter()
                    .any(|r| is_bulk_type(program.types.get(r.ty)));
            if !has_bulk {
                continue;
            }
            // Tag via origin.original_name.
            let conn_mut = &mut program.connections[conn_id];
            if conn_mut.origin.original_name.is_none() {
                conn_mut.origin.original_name =
                    Some(format!("host-handle:{}", name));
                tagged += 1;
            }
        }
        if tagged == 0 {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("tagged {} bulk-data edge(s) for host-handle transport", tagged),
            detail: "propagates host-backed representation across the connection".into(),
        });
        ctx.analyses.invalidate_all();
        program.touch_root();
        Ok(PassOutcome::Changed)
    }
}

fn is_bulk_type(ty: Option<&component_ir::types::Type>) -> bool {
    use component_ir::types::PrimitiveType;
    match ty {
        Some(Type::List(_)) => true,
        Some(Type::Primitive(PrimitiveType::String)) => true,
        _ => false,
    }
}
