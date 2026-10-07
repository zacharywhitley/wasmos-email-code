//! Component Execution IR (CEIR).
//!
//! CEIR is the execution-level IR produced by lowering CSIR. Where CSIR
//! describes *what* a component is (interfaces, worlds, imports, exports,
//! connections), CEIR describes *how* a component is executed: lift/lower
//! ops, resource ops, start, canonical-ABI option bundles on each op.
//!
//! Phase 2.1 (this slice) scopes just the data model + CSIR → CEIR
//! lowering. Phase 2.2 wires lowering; Phase 2.3 emits wasm bytes from
//! CEIR in the sibling `component-backend` crate.

pub mod ceir;
pub mod lower;
pub mod zc;

pub use ceir::{
    Block, BlockId, CanonicalOptionBundle, CeirProgram, LiftOp, LowerOp, Op, OpArena, OpId, OpKind,
    ResourceOpKind, StartOp,
};
pub use lower::{lower_program, LowerError};
pub use zc::{
    AccessMode, Borrowability, FlowEdge, ForwardBlocker, Forwardability, Ownership,
    OwnershipLattice, Region, RegionId, RegionKind, Representation, RepresentationFlowGraph,
    SemanticObject, StringEncoding as ZcStringEncoding, Transport, ValueIdentity,
    ValueIdentityId,
};
