//! Representation-flow graph (zero-copy §19–§20).

use component_ir::{ConnectionId, Program};

use crate::zc::identity::ValueIdentityId;
use crate::zc::representation::Representation;
use crate::zc::transport::AccessMode;

#[derive(Debug, Clone)]
pub struct SemanticObject {
    pub identity: ValueIdentityId,
    pub witnesses: Vec<ConnectionId>,
}

#[derive(Debug, Clone)]
pub struct FlowEdge {
    pub from: ConnectionId,
    pub to: ConnectionId,
    pub required_access: AccessMode,
    pub accepted_representations: Vec<Representation>,
}

#[derive(Debug, Clone, Default)]
pub struct RepresentationFlowGraph {
    pub objects: Vec<SemanticObject>,
    pub edges: Vec<FlowEdge>,
}

impl RepresentationFlowGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a graph by scanning `program.connections`. Phase 12 builds
    /// a trivial graph with one semantic object per connection — Phase
    /// 14 upgrades the identity analysis to merge equivalent-shape
    /// edges.
    pub fn build(program: &Program) -> Self {
        use component_ir::arena::ArenaId;
        let mut graph = Self::new();
        for (idx, (conn_id, _conn)) in program.connections.iter().enumerate() {
            graph.objects.push(SemanticObject {
                identity: <ValueIdentityId as ArenaId>::from_index(idx as u32),
                witnesses: vec![conn_id],
            });
        }
        graph
    }
}
