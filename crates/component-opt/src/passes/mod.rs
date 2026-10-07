//! Deterministic passes shipped in Phase 4.
//!
//! Each pass is a small struct implementing [`crate::Pass`]. The
//! pipeline composes them in declared order per optimization level
//! (see `pipeline::OptLevel`).

pub mod alias_canonicalize;
pub mod binding_canonicalize;
pub mod dead_component;
pub mod dead_port;
pub mod trivial_adapter_elim;

pub use alias_canonicalize::AliasCanonicalize;
pub use binding_canonicalize::BindingCanonicalize;
pub use dead_component::DeadComponentElim;
pub use dead_port::DeadPortElim;
pub use trivial_adapter_elim::TrivialAdapterElim;
