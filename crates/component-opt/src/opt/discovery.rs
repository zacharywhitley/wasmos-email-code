//! Candidate discovery.
//!
//! Phase 8 scope: a trait + a baseline discovery that scans the program
//! for connections carrying scalar-only functions (Phase 5 identified
//! them already) and for `ComponentImplementation::Adapter` singletons.
//! Discovery produces candidates with cost estimates; it does NOT
//! select — that's the planner's job.

use component_ir::Program;

use crate::cost::{CostVector, StaticCostModel};
use crate::opt::model::{Candidate, CandidateKind, OptimizationModel};

pub trait CandidateDiscovery {
    fn name(&self) -> &'static str;
    fn discover(&self, program: &Program, model: &mut OptimizationModel);
}

#[derive(Debug, Default)]
pub struct BaselineDiscovery;

impl CandidateDiscovery for BaselineDiscovery {
    fn name(&self) -> &'static str {
        "baseline"
    }

    fn discover(&self, program: &Program, model: &mut OptimizationModel) {
        let cm = StaticCostModel;
        for (conn_id, conn) in program.connections.iter() {
            let p_inst = conn.producer.instance;
            if !program.instances.contains(p_inst) {
                continue;
            }
            let p_cmp = program.instances[p_inst].component;
            if let Some(port) = program.components[p_cmp]
                .exports
                .iter()
                .find(|p| p.id == conn.producer.port)
            {
                if let component_ir::component::EntityType::Function(_) = &port.entity {
                    model.alloc_candidate(
                        CandidateKind::LiftLowerElim { connection: conn_id },
                        negate(cm.cost_of_canonical_boundary()),
                    );
                }
            }
        }
        for (cid, c) in program.components.iter() {
            if matches!(
                c.implementation,
                component_ir::ComponentImplementation::Adapter
            ) && c.imports.len() == 1
                && c.exports.len() == 1
            {
                model.alloc_candidate(
                    CandidateKind::AdapterFusion {
                        first: cid,
                        second: cid,
                    },
                    negate(cm.cost_of_canonical_boundary()),
                );
            }
        }
        let _ = Candidate::default_cost_assertion;
    }
}

/// A candidate's cost is a *delta*: negative numbers mean improvement.
/// Discovery converts positive weights (what the cost model emits) into
/// negative deltas when the candidate's effect removes the operation.
fn negate(mut v: CostVector) -> CostVector {
    v.latency = -v.latency;
    v.boundary_crossings = -v.boundary_crossings;
    v.canonical_abi_ops = -v.canonical_abi_ops;
    v.allocations = -v.allocations;
    v
}

impl Candidate {
    // Placeholder — keeps the discovery module referencing the type.
    fn default_cost_assertion() {}
}
