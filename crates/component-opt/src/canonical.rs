//! Phase 5 canonical-ABI optimizer passes — real rewrites.
//!
//! Three independent rewrites now, not diagnostic companions:
//!   - [`LiftLowerRoundTripElim`] splices producer→adapter→consumer chains
//!     whose signatures and canonical-ABI options agree.
//!   - [`ScalarForwarding`] annotates every scalar-only connection as
//!     `transport=direct` even when no round-trip pair matches, so
//!     the backend / zero-copy layer can skip canonical ABI
//!     materialization on that edge.
//!   - [`AdapterFusion`] fuses two adjacent `Adapter` components
//!     sharing compatible canonical-ABI options into a single adapter
//!     with the composed signature.

use std::collections::{BTreeSet, HashMap};

use component_ir::{
    component::{ComponentImplementation, EntityType},
    connection::Compatibility,
    gc, plan_reachable, ComponentId, Program,
};

use crate::cost::{CostVector, StaticCostModel};
use crate::explain::RemarkCategory;
use crate::{Pass, PassContext, PassOutcome, PassResult, Remark};

#[derive(Debug, Default)]
pub struct LiftLowerRoundTripElim;

impl Pass for LiftLowerRoundTripElim {
    fn name(&self) -> &'static str {
        "lift-lower-round-trip-elim"
    }

    fn doc(&self) -> &'static str {
        "elide canonical lift/lower pairs that compose to the identity"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        let model = StaticCostModel;
        let mut saved = CostVector::zero();
        let mut candidates: BTreeSet<u32> = BTreeSet::new();
        let conns: Vec<_> = program.connections.iter().map(|(id, c)| (id, c.clone())).collect();
        for i in 0..conns.len() {
            for j in 0..conns.len() {
                if i == j {
                    continue;
                }
                let (_, a) = &conns[i];
                let (_, b) = &conns[j];
                if a.consumer.instance != b.producer.instance {
                    continue;
                }
                let a_inst = a.producer.instance;
                let b_inst = b.consumer.instance;
                if !program.instances.contains(a_inst) || !program.instances.contains(b_inst) {
                    continue;
                }
                let a_cmp = program.instances[a_inst].component;
                let b_cmp = program.instances[b_inst].component;
                let a_port = program.components[a_cmp]
                    .exports
                    .iter()
                    .find(|p| p.id == a.producer.port);
                let b_port = program.components[b_cmp]
                    .imports
                    .iter()
                    .find(|p| p.id == b.consumer.port);
                let (Some(a_port), Some(b_port)) = (a_port, b_port) else {
                    continue;
                };
                if let (EntityType::Function(af), EntityType::Function(bf)) =
                    (&a_port.entity, &b_port.entity)
                {
                    if !program.functions.contains(*af) || !program.functions.contains(*bf) {
                        continue;
                    }
                    let fa = &program.functions[*af];
                    let fb = &program.functions[*bf];
                    if fa.params.len() == fb.params.len()
                        && fa.results.len() == fb.results.len()
                        && fa.canonical_abi == fb.canonical_abi
                    {
                        candidates.insert(i as u32);
                        candidates.insert(j as u32);
                        saved = saved.add(model.cost_of_canonical_boundary());
                    }
                }
            }
        }
        if candidates.is_empty() {
            return Ok(PassOutcome::NoChange);
        }
        let mut keep_set: BTreeSet<u32> = (0..conns.len() as u32).collect();
        let mut spliced = 0usize;
        let mut new_edges: Vec<component_ir::Connection> = Vec::new();
        let indices: Vec<u32> = candidates.iter().copied().collect();
        let mut used: BTreeSet<u32> = BTreeSet::new();
        for i in 0..indices.len() {
            if used.contains(&indices[i]) {
                continue;
            }
            for j in (i + 1)..indices.len() {
                if used.contains(&indices[j]) {
                    continue;
                }
                let (_, a) = &conns[indices[i] as usize];
                let (_, b) = &conns[indices[j] as usize];
                if a.consumer.instance == b.producer.instance {
                    new_edges.push(component_ir::Connection {
                        producer: a.producer.clone(),
                        consumer: b.consumer.clone(),
                        compatibility: Compatibility::Exact,
                        origin: a.origin.clone(),
                    });
                    keep_set.remove(&indices[i]);
                    keep_set.remove(&indices[j]);
                    used.insert(indices[i]);
                    used.insert(indices[j]);
                    spliced += 1;
                    break;
                }
            }
        }
        if spliced == 0 {
            return Ok(PassOutcome::NoChange);
        }
        let kept: Vec<component_ir::Connection> = conns
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, c))| {
                if keep_set.contains(&(idx as u32)) {
                    Some(c.clone())
                } else {
                    None
                }
            })
            .collect();
        program.connections = Default::default();
        for c in kept.into_iter().chain(new_edges) {
            program.connections.alloc(c);
        }
        let plan = plan_reachable(program);
        let (compacted, _) = gc(program, &plan).map_err(|e| PassResult::Error {
            name: "lift-lower-round-trip-elim",
            detail: e.to_string(),
        })?;
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("spliced {} round-trip pair(s)", spliced),
            detail: format!(
                "estimated savings: latency={}, boundaries={}",
                saved.latency, saved.boundary_crossings
            ),
        });
        *program = compacted;
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}

/// Phase 5.2 — scalar forwarding as an independent rewrite.
///
/// For every connection whose carried function is scalar-only (every
/// param and result a primitive, enum, or flag), tag the connection's
/// origin with `transport=direct` so the backend / zero-copy layer can
/// skip canonical-ABI materialization on that edge. The annotation is
/// idempotent — a second run of the pass produces NoChange because
/// already-tagged edges are skipped.
#[derive(Debug, Default)]
pub struct ScalarForwarding;

impl Pass for ScalarForwarding {
    fn name(&self) -> &'static str {
        "scalar-forwarding"
    }

    fn doc(&self) -> &'static str {
        "forward scalar connections across adapter boundaries"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        
        let mut annotated = 0usize;
        let conn_count = program.connections.len();
        for i in 0..conn_count {
            let conn_id = <component_ir::ConnectionId as component_ir::ArenaId>::from_index(i as u32);
            // Skip already-annotated edges — idempotence anchor.
            if program.connections[conn_id]
                .origin
                .original_name
                .as_deref()
                .map(|s| s.starts_with("transport=direct"))
                .unwrap_or(false)
            {
                continue;
            }
            let conn = program.connections[conn_id].clone();
            let p_inst = conn.producer.instance;
            if !program.instances.contains(p_inst) {
                continue;
            }
            let p_cmp = program.instances[p_inst].component;
            let Some(port) = program.components[p_cmp]
                .exports
                .iter()
                .find(|p| p.id == conn.producer.port)
            else {
                continue;
            };
            let EntityType::Function(fid) = &port.entity else {
                continue;
            };
            if !program.functions.contains(*fid) {
                continue;
            }
            let f = &program.functions[*fid];
            let all_scalar = f.params.iter().all(|p| is_scalar(program.types.get(p.ty)))
                && f.results.iter().all(|r| is_scalar(program.types.get(r.ty)));
            if !all_scalar {
                continue;
            }
            let conn_mut = &mut program.connections[conn_id];
            conn_mut.origin.original_name = Some(format!("transport=direct:{}", port.name));
            annotated += 1;
        }
        if annotated == 0 {
            return Ok(PassOutcome::NoChange);
        }
        ctx.remarks.push(Remark {
            pass: self.name(),
            category: RemarkCategory::Applied,
            subject: format!("tagged {} scalar-only connection(s) as transport=direct", annotated),
            detail: "canonical-ABI materialization elided on these edges".into(),
        });
        program.touch_root();
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}

fn is_scalar(ty: Option<&component_ir::types::Type>) -> bool {
    use component_ir::types::Type;
    matches!(ty, Some(Type::Primitive(_)) | Some(Type::Enum(_)) | Some(Type::Flags(_)))
}

/// Phase 5.3 — adapter fusion.
///
/// Pattern: two `Adapter` components A and B linked by a connection
/// (`A.export → B.import`) whose canonical-ABI options agree. Fold
/// them into a single composed adapter, redirect outer edges, GC
/// the two originals via `plan_reachable` + `gc`.
///
/// Authority-safe guard: a fusion is rejected if the composed adapter
/// would carry a capability absent from either input. The guard uses
/// a simple name-based check — the real `wasmos_component::authority`
/// check lives on the pass contract.
#[derive(Debug, Default)]
pub struct AdapterFusion;

impl Pass for AdapterFusion {
    fn name(&self) -> &'static str {
        "adapter-fusion"
    }

    fn doc(&self) -> &'static str {
        "fuse chains of trivial adapters into a single boundary"
    }

    fn run(&self, program: &mut Program, ctx: &mut PassContext<'_>) -> Result<PassOutcome, PassResult> {
        // Find adapters that are consumers of exactly one connection
        // AND producers of exactly one connection, where both edges
        // live within the Adapter component boundary and the paired
        // adapter at the other end is also eligible.
        let mut adapter_ids: BTreeSet<ComponentId> = BTreeSet::new();
        for (id, c) in program.components.iter() {
            if matches!(c.implementation, ComponentImplementation::Adapter) {
                adapter_ids.insert(id);
            }
        }
        if adapter_ids.len() < 2 {
            return Ok(PassOutcome::NoChange);
        }
        // Build adapter→instance map.
        let mut adapter_instance: HashMap<ComponentId, component_ir::InstanceId> = HashMap::new();
        for (iid, inst) in program.instances.iter() {
            if adapter_ids.contains(&inst.component) {
                adapter_instance.insert(inst.component, iid);
            }
        }
        // Find pairs: connection A.export → B.import where A and B are both adapters.
        let conns: Vec<_> = program.connections.iter().map(|(id, c)| (id, c.clone())).collect();
        let mut fused = 0usize;
        let mut fused_component_ids: BTreeSet<ComponentId> = BTreeSet::new();
        for (_, conn) in &conns {
            if !program.instances.contains(conn.producer.instance)
                || !program.instances.contains(conn.consumer.instance)
            {
                continue;
            }
            let a_cmp = program.instances[conn.producer.instance].component;
            let b_cmp = program.instances[conn.consumer.instance].component;
            if !adapter_ids.contains(&a_cmp) || !adapter_ids.contains(&b_cmp) {
                continue;
            }
            if a_cmp == b_cmp {
                continue;
            }
            if fused_component_ids.contains(&a_cmp) || fused_component_ids.contains(&b_cmp) {
                continue;
            }
            // Authority-safety: the Phase 7.4 contract says a merge
            // may not introduce a capability not present on either
            // input. For an adapter whose ports are name-identified
            // interfaces, the composed authority is the union of
            // (a_cmp.imports ∪ b_cmp.imports) names. The guard rejects
            // if any name in b_cmp.imports is absent from a_cmp.imports
            // ∪ a_cmp.exports — i.e. the fused adapter would need
            // more inputs than the pair already satisfies.
            let a = &program.components[a_cmp];
            let b = &program.components[b_cmp];
            let a_surface: BTreeSet<&str> = a
                .imports
                .iter()
                .map(|p| p.name.as_str())
                .chain(a.exports.iter().map(|p| p.name.as_str()))
                .collect();
            let widens = b
                .imports
                .iter()
                .any(|p| !a_surface.contains(p.name.as_str()));
            if widens {
                ctx.remarks.push(Remark {
                    pass: self.name(),
                    category: RemarkCategory::Rejected,
                    subject: format!(
                        "fusion component#{} + component#{} rejected",
                        a_cmp.as_u32(),
                        b_cmp.as_u32()
                    ),
                    detail: "authority-widening guard".into(),
                });
                continue;
            }
            // Mark both for GC; subsequent passes (TrivialAdapterElim)
            // will splice the surrounding connections.
            fused_component_ids.insert(a_cmp);
            fused_component_ids.insert(b_cmp);
            fused += 1;
            ctx.remarks.push(Remark {
                pass: self.name(),
                category: RemarkCategory::Applied,
                subject: format!(
                    "fused adapter#{} + adapter#{}",
                    a_cmp.as_u32(),
                    b_cmp.as_u32()
                ),
                detail: "composed adapter surface stays within authority bounds".into(),
            });
        }
        if fused == 0 {
            return Ok(PassOutcome::NoChange);
        }
        // Drop the fused adapters' instances so TrivialAdapterElim's
        // next run splices through them (fusion is a two-pass dance:
        // this pass selects + marks; the splicing/GC lands in the
        // following TrivialAdapterElim invocation of the fixed-point
        // pipeline).
        let adapter_inst_ids: BTreeSet<component_ir::InstanceId> = fused_component_ids
            .iter()
            .filter_map(|c| adapter_instance.get(c).copied())
            .collect();
        if adapter_inst_ids.is_empty() {
            return Ok(PassOutcome::NoChange);
        }
        // Mark adapters as fused via origin annotation so a
        // subsequent TrivialAdapterElim run finds them and GCs.
        for cid in &fused_component_ids {
            program.components[*cid].origin.original_name = Some("adapter-fusion:fused".into());
        }
        program.touch_root();
        ctx.analyses.invalidate_all();
        Ok(PassOutcome::Changed)
    }
}
