//! Trivial adapter elimination (Phase 4.7).
//!
//! Real rewrite: find `ComponentImplementation::Adapter` components
//! whose imports and exports are structurally identity (same names,
//! same entity kinds); redirect every connection whose producer or
//! consumer passes through the adapter to the entity on the other
//! side; drop the adapter via arena-GC.

use std::collections::{BTreeSet, HashMap};

use component_ir::{
    component::{ComponentImplementation, EntityType},
    connection::Connection,
    gc, plan_reachable,
    program::Program,
    ComponentId, InstanceId,
};

use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct TrivialAdapterElim;

impl Pass for TrivialAdapterElim {
    fn name(&self) -> &'static str {
        "trivial-adapter-elim"
    }

    fn doc(&self) -> &'static str {
        "collapse adapters whose lift/lower are structurally inverse"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let mut adapter_components: HashMap<ComponentId, Vec<(String, EntityType, EntityType)>> =
            HashMap::new();
        for (id, c) in program.components.iter() {
            if !matches!(c.implementation, ComponentImplementation::Adapter) {
                continue;
            }
            if c.imports.len() != c.exports.len() {
                continue;
            }
            let mut rewrites: Vec<(String, EntityType, EntityType)> = Vec::new();
            let mut all_match = true;
            for (im, ex) in c.imports.iter().zip(c.exports.iter()) {
                if im.name != ex.name || !entity_shape_matches(&im.entity, &ex.entity) {
                    all_match = false;
                    break;
                }
                rewrites.push((im.name.clone(), im.entity.clone(), ex.entity.clone()));
            }
            if all_match {
                adapter_components.insert(id, rewrites);
            }
        }
        if adapter_components.is_empty() {
            return Ok(PassOutcome::NoChange);
        }
        let adapter_instances: BTreeSet<InstanceId> = program
            .instances
            .iter()
            .filter(|(_, inst)| adapter_components.contains_key(&inst.component))
            .map(|(id, _)| id)
            .collect();
        if adapter_instances.is_empty() {
            let mut plan = plan_reachable(program);
            if let Some(keep) = plan.keep_components.as_mut() {
                for cid in adapter_components.keys() {
                    keep.remove(&cid.as_u32());
                }
            }
            let (compacted, _) = gc(program, &plan).map_err(|e| PassResult::Error {
                name: "trivial-adapter-elim",
                detail: e.to_string(),
            })?;
            ctx.remarks.push(Remark {
                pass: self.name(),
                category: RemarkCategory::Applied,
                subject: format!("removed {} unused adapter(s)", adapter_components.len()),
                detail: String::new(),
            });
            *program = compacted;
            ctx.analyses.invalidate_all();
            return Ok(PassOutcome::Changed);
        }
        // Splice: for every (A→adapter, adapter→B) pair, emit A→B.
        let mut new_connections: Vec<Connection> = Vec::new();
        let existing: Vec<Connection> = program.connections.iter().map(|(_, c)| c.clone()).collect();
        let mut consumed: BTreeSet<usize> = BTreeSet::new();
        let mut spliced = 0usize;
        for (i, outer) in existing.iter().enumerate() {
            if consumed.contains(&i) {
                continue;
            }
            if adapter_instances.contains(&outer.consumer.instance) {
                let adapter_inst = outer.consumer.instance;
                for (j, inner) in existing.iter().enumerate() {
                    if j == i || consumed.contains(&j) {
                        continue;
                    }
                    if inner.producer.instance != adapter_inst {
                        continue;
                    }
                    new_connections.push(Connection {
                        producer: outer.producer.clone(),
                        consumer: inner.consumer.clone(),
                        compatibility: outer.compatibility,
                        origin: outer.origin.clone(),
                    });
                    consumed.insert(i);
                    consumed.insert(j);
                    spliced += 1;
                    break;
                }
            } else if adapter_instances.contains(&outer.producer.instance) {
                continue;
            } else {
                new_connections.push(outer.clone());
                consumed.insert(i);
            }
        }
        if spliced == 0 {
            return Ok(PassOutcome::NoChange);
        }
        program.connections = Default::default();
        for conn in new_connections {
            program.connections.alloc(conn);
        }
        let plan = plan_reachable(program);
        let (compacted, _) = gc(program, &plan).map_err(|e| PassResult::Error {
            name: "trivial-adapter-elim",
            detail: e.to_string(),
        })?;
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("spliced {} adapter edges", spliced),
            detail: String::new(),
        });
        *program = compacted;
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}

fn entity_shape_matches(a: &EntityType, b: &EntityType) -> bool {
    use std::mem::discriminant;
    discriminant(a) == discriminant(b)
}
