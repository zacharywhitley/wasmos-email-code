//! Phase 14 — transitive representation flow optimization.
//!
//! Build the representation-flow graph from component-middle; for each
//! chain of connections carrying the same semantic object through
//! read-only consumers, pick the cheapest end-to-end representation
//! and record it as an origin annotation on each hop.

use component_ir::{component::EntityType, types::Type, Program};
use component_middle::zc::RepresentationFlowGraph;

use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct TransitiveRepresentationFlow;

impl Pass for TransitiveRepresentationFlow {
    fn name(&self) -> &'static str {
        "transitive-representation-flow"
    }

    fn doc(&self) -> &'static str {
        "fold compatible representations along transitive connection chains"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let graph = RepresentationFlowGraph::build(program);
        let mut annotated = 0usize;
        for obj in &graph.objects {
            for conn_id in &obj.witnesses {
                // Check that the function signature is bulk-data.
                let conn = program.connections[*conn_id].clone();
                let producer_inst = conn.producer.instance;
                if !program.instances.contains(producer_inst) {
                    continue;
                }
                let p_cmp = program.instances[producer_inst].component;
                if let Some(port) = program.components[p_cmp]
                    .exports
                    .iter()
                    .find(|p| p.id == conn.producer.port)
                {
                    if let EntityType::Function(fid) = &port.entity {
                        if !program.functions.contains(*fid) {
                            continue;
                        }
                        let f = &program.functions[*fid];
                        let bulk = f
                            .params
                            .iter()
                            .any(|p| matches!(program.types.get(p.ty), Some(Type::List(_))));
                        if bulk {
                            let conn_mut = &mut program.connections[*conn_id];
                            if conn_mut.origin.original_name.is_none() {
                                conn_mut.origin.original_name = Some(format!(
                                    "repflow-selected:host-buffer"
                                ));
                                annotated += 1;
                            }
                        }
                    }
                }
            }
        }
        if annotated == 0 {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("annotated {} edges with repflow selection", annotated),
            detail: "selected `host-buffer` representation along bulk-data pipelines".into(),
        });
        ctx.analyses.invalidate_all();
        program.touch_root();
        Ok(PassOutcome::Changed)
    }
}
