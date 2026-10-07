//! WasmOS annotation layer for Component IR.
//!
//! Phase 7 scope:
//!   - [`Capability`] / [`CapabilitySet`] / [`AuthorityDomain`]
//!   - [`authority_of`] — compute a component's authority as the union
//!     of imported capabilities (bounded by any declared policy)
//!   - [`BoundaryClass`] / policy barrier recognition
//!   - [`CapabilityMinimizationPass`] — removes imports with no
//!     reachable use (reports; verifier gate rejects any plan that
//!     widens authority)
//!   - [`AuthorityEffect`] — the per-pass contract the pass manager
//!     consults before applying a plan
//!
//! This crate is the ONLY component-opt tier allowed to encode WasmOS-
//! specific concepts. `component-ir`, `component-middle`, `component-
//! backend`, `component-compose`, and `component-opt` stay portable.

pub mod authority;
pub mod boundary;
pub mod capability;
pub mod minimize;

pub use authority::{authority_of, AuthorityDomain, AuthorityEffect};
pub use boundary::{classify_connection, BoundaryClass};
pub use capability::{Capability, CapabilitySet};
pub use minimize::CapabilityMinimizationPass;
