//! Capability-minimization pass.
//!
//! Real rewrite now: for every component with no connection or
//! binding referencing a given import port, drop the port via a
//! `GcPlan` with `drop_imports` populated.
//!
//! Guarantee: the pass never introduces a capability. Removal-only.

use std::collections::{BTreeSet, HashMap, HashSet};

use component_ir::{gc, plan_reachable, Program};
use component_opt::{
    explain::RemarkCategory, Pass, PassContext, PassOutcome, PassResult, Remark,
};

use crate::capability::capability_for_interface;

#[derive(Debug, Default)]
pub struct CapabilityMinimizationPass;

impl Pass for CapabilityMinimizationPass {
    fn name(&self) -> &'static str {
        "capability-minimize"
    }

    fn run(
        &self,
        program: &mut Program,
        ctx: &mut PassContext<'_>,
    ) -> Result<PassOutcome, PassResult> {
        let mut used_imports: HashSet<(u32, u32)> = HashSet::new();
        for (_, inst) in program.instances.iter() {
            for b in &inst.bindings {
                used_imports.insert((inst.component.as_u32(), b.import_port.as_u32()));
            }
        }
        for (_, conn) in program.connections.iter() {
            if program.instances.contains(conn.consumer.instance) {
                let cmp = program.instances[conn.consumer.instance].component;
                used_imports.insert((cmp.as_u32(), conn.consumer.port.as_u32()));
            }
        }
        let root = program.root();
        let mut drop_imports: HashMap<u32, BTreeSet<u32>> = HashMap::new();
        let mut dropped_caps: Vec<(u32, String, &'static str)> = Vec::new();
        for (cid, c) in program.components.iter() {
            if Some(cid) == root {
                continue;
            }
            for port in &c.imports {
                if !used_imports.contains(&(cid.as_u32(), port.id.as_u32())) {
                    let cap = capability_for_interface(&port.name);
                    drop_imports
                        .entry(cid.as_u32())
                        .or_default()
                        .insert(port.id.as_u32());
                    dropped_caps.push((cid.as_u32(), port.name.clone(), cap.as_str()));
                }
            }
        }
        if drop_imports.is_empty() {
            return Ok(PassOutcome::NoChange);
        }
        for (cid, name, cap) in &dropped_caps {
            ctx.remarks.push(Remark {
                pass: self.name(),
                category: RemarkCategory::Applied,
                subject: format!(
                    "component#{} dropped import `{}` (capability={})",
                    cid, name, cap
                ),
                detail: String::new(),
            });
        }
        let mut plan = plan_reachable(program);
        plan.drop_imports = drop_imports;
        let (compacted, _remap) = gc(program, &plan).map_err(|e| PassResult::Error {
            name: "capability-minimize",
            detail: e.to_string(),
        })?;
        *program = compacted;
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}
