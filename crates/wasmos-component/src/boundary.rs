//! Boundary classification per zero-copy design §25.
//!
//! Each `Connection` carries a `BoundaryClass` so later optimization
//! passes know whether the boundary is erasable. Phase 7 scope: compute
//! the class per connection; Phase 12+ consumes it when evaluating
//! zero-copy forwarding.

use component_ir::{connection::Connection, Program};

use crate::capability::{capability_for_interface, Capability};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryClass {
    Logical,
    Dynamic,
    Isolation,
    Capability,
    Observability,
    External,
}

impl BoundaryClass {
    pub fn as_str(self) -> &'static str {
        match self {
            BoundaryClass::Logical => "logical",
            BoundaryClass::Dynamic => "dynamic",
            BoundaryClass::Isolation => "isolation",
            BoundaryClass::Capability => "capability",
            BoundaryClass::Observability => "observability",
            BoundaryClass::External => "external",
        }
    }
}

/// Classify a connection. Phase 7 heuristic: if the port name resolves
/// to a non-`Other` capability, treat the boundary as `Capability` so
/// authority mediation survives any later representation optimization.
pub fn classify_connection(program: &Program, conn: &Connection) -> BoundaryClass {
    let p_inst = conn.producer.instance;
    if !program.instances.contains(p_inst) {
        return BoundaryClass::External;
    }
    let p_cmp = program.instances[p_inst].component;
    let port = program.components[p_cmp]
        .exports
        .iter()
        .find(|p| p.id == conn.producer.port);
    let Some(port) = port else {
        return BoundaryClass::External;
    };
    let cap = capability_for_interface(&port.name);
    match cap {
        Capability::Filesystem
        | Capability::Network
        | Capability::Identity
        | Capability::Authorization => BoundaryClass::Capability,
        Capability::Other => BoundaryClass::Logical,
        _ => BoundaryClass::Logical,
    }
}
