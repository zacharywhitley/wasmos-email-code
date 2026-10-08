//! Dead port elimination (Phase 4.5).
//!
//! Real rewrite: compute the set of (component, port) pairs with no
//! binding and no connection pointing at them, build a `GcPlan` with
//! `drop_imports` / `drop_exports` populated, and apply.

use std::collections::{BTreeSet, HashMap, HashSet};

use component_ir::{gc, plan_reachable, Program};

use crate::explain::RemarkCategory;
use crate::{
    Pass, PassContext, PassOutcome, PassResult, Remark, SemanticDomain, VerificationContract,
    VerificationStrategy,
};

#[derive(Debug, Default)]
pub struct DeadPortElim;

impl Pass for DeadPortElim {
    fn name(&self) -> &'static str {
        "dead-port-elim"
    }

    fn doc(&self) -> &'static str {
        "remove ports with no connections or export sites"
    }

    fn verification_contract(&self) -> VerificationContract {
        // Dead-port elimination removes an import or export that has
        // zero binding sites and zero consumer connections. Under
        // the design's observation envelope this is strictly
        // structural: no execution path reaches a dropped port, so
        // no Call / Return / ResourceEffect / HostEffect observation
        // is ever emitted against it. Equivalence is proved by a
        // reachability analysis the pass already runs; the formal
        // contract declares that invariant explicitly.
        VerificationContract {
            pass_id: "dead-port-elim",
            version: 1,
            semantic_domains: &[SemanticDomain::Structural, SemanticDomain::Linking],
            preconditions: &[],
            preserved_properties: &[
                "cm.component-instantiation:ImportCompatibility",
                "cm.component-instantiation:NoPartialPublish",
            ],
            verification_strategy: VerificationStrategy::Structural,
        }
    }

    fn run(
        &self,
        program: &mut Program,
        ctx: &mut PassContext<'_>,
    ) -> Result<PassOutcome, PassResult> {
        let mut used_import: HashSet<(u32, u32)> = HashSet::new();
        let mut used_export: HashSet<(u32, u32)> = HashSet::new();
        for (_, inst) in program.instances.iter() {
            for b in &inst.bindings {
                used_import.insert((inst.component.as_u32(), b.import_port.as_u32()));
            }
        }
        for (_, conn) in program.connections.iter() {
            if program.instances.contains(conn.producer.instance) {
                let cmp = program.instances[conn.producer.instance].component;
                used_export.insert((cmp.as_u32(), conn.producer.port.as_u32()));
            }
            if program.instances.contains(conn.consumer.instance) {
                let cmp = program.instances[conn.consumer.instance].component;
                used_import.insert((cmp.as_u32(), conn.consumer.port.as_u32()));
            }
        }
        let root = program.root();
        let mut drop_imports: HashMap<u32, BTreeSet<u32>> = HashMap::new();
        let mut drop_exports: HashMap<u32, BTreeSet<u32>> = HashMap::new();
        let mut dropped = 0usize;
        for (cid, c) in program.components.iter() {
            if Some(cid) == root {
                continue;
            }
            for port in &c.imports {
                if !used_import.contains(&(cid.as_u32(), port.id.as_u32())) {
                    drop_imports
                        .entry(cid.as_u32())
                        .or_default()
                        .insert(port.id.as_u32());
                    dropped += 1;
                }
            }
            for port in &c.exports {
                if !used_export.contains(&(cid.as_u32(), port.id.as_u32())) {
                    drop_exports
                        .entry(cid.as_u32())
                        .or_default()
                        .insert(port.id.as_u32());
                    dropped += 1;
                }
            }
        }
        if dropped == 0 {
            return Ok(PassOutcome::NoChange);
        }
        let mut plan = plan_reachable(program);
        plan.drop_imports = drop_imports;
        plan.drop_exports = drop_exports;
        let (compacted, _remap) = gc(program, &plan).map_err(|e| PassResult::Error {
            name: "dead-port-elim",
            detail: e.to_string(),
        })?;
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("dropped {} dead port(s)", dropped),
            detail: String::new(),
        });
        *program = compacted;
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}
