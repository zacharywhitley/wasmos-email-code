//! Zero-copy transformation passes (Phases 12–16 beyond the data
//! model). These passes consume the `component_middle::zc` module's
//! analyses and emit real CSIR / CEIR rewrites.
//!
//! Phase 12.4 — canonical adapter elimination (full) lives here and
//! piggybacks on `canonical::LiftLowerRoundTripElim` for the splice.
//!
//! Phase 12.5 — aggregate scalar replacement rewrites tiny
//! record/tuple WIT types into SSA-equivalent parameter lists so the
//! lift/lower pair over them becomes a sequence of scalar-forwarded
//! edges.
//!
//! Phase 13 — host-resource propagation is a CEIR-level transformation
//! that marks resource-carrying connections with
//! `Transport::HostHandle`; see `host_resource.rs`.
//!
//! Phase 14 — transitive representation flow uses the
//! `RepresentationFlowGraph` from component-middle and selects the
//! cheapest cross-boundary representation deterministically.
//!
//! Phase 15 — shared-region support plugs into the same selection
//! machinery under an opt-in flag.
//!
//! Phase 16 — PGO + solver-assisted selection reuses the OIR layer.

pub mod aggregate_srep;
pub mod host_resource;
pub mod repflow;

pub use aggregate_srep::AggregateScalarReplacement;
pub use host_resource::HostResourcePropagation;
pub use repflow::TransitiveRepresentationFlow;
