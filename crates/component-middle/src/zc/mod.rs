//! Zero-copy / WIT boundary subsystem (Phases 12–16).
//!
//! Phase 12 lands the data model that every subsequent zero-copy phase
//! consumes: `ValueIdentity`, `Representation`, `Transport`, `Region`,
//! `Ownership`, and `materialize.canonical` as a movable op.
//!
//! Phases 13–16 add host-resource propagation, transitive flow,
//! shared regions, and PGO + solver-assisted representation selection.

pub mod flow;
pub mod identity;
pub mod legality;
pub mod ownership;
pub mod region;
pub mod representation;
pub mod transport;

pub use flow::{FlowEdge, RepresentationFlowGraph, SemanticObject};
pub use identity::{ValueIdentity, ValueIdentityId};
pub use legality::{Borrowability, Forwardability, ForwardBlocker};
pub use ownership::{Ownership, OwnershipLattice};
pub use region::{Region, RegionId, RegionKind};
pub use representation::{Representation, StringEncoding};
pub use transport::{AccessMode, Transport};
