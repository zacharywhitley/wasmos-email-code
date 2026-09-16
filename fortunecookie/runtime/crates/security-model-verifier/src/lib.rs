//! FC-0032 Phase 4 — formal verifier.
//!
//! # Layering
//!
//! ```text
//!  policy → SolverIR (from security-model-policy)
//!             │
//!             ▼
//!  trusted SMT compiler (this crate, `compiler` module)
//!             │
//!             ▼
//!     SolverInput
//!             │
//!             ▼
//!     Solver::check(SolverInput, Property) → SolverResult
//!             │
//!             ▼
//!     VerificationEvidence
//! ```
//!
//! # The two implementations
//!
//! - **[`ReferenceSolver`]** — pure-Rust direct-match verifier
//!   that answers V1 / V2 / V4 using the checks
//!   `security-model-authority` already ships
//!   (`AuthorityEnvelope::contains`, `AuthorityDelta::is_pure_addition`,
//!   deny-list scan). Sound but incomplete: it cannot reason
//!   about glob-vs-glob resource containment, capability
//!   composition, or predicate rules — it answers `Unknown` in
//!   those cases per FC-0032 §9.
//! - **`security-model-verifier-z3-wasmos`** (separate crate;
//!   Phase 4b) — a `Solver` impl over `wasmos-runtime-api` that
//!   loads the Z3 Wasm component at `~/git/z3-wasm/`. Follows
//!   the same adapter shape as `security-model-predicate-wasmos`.
//!
//! Both implementations receive the same `SolverInput` from the
//! trusted compiler; substituting one for the other is a
//! `Box<dyn Solver>` swap.

#![deny(missing_docs)]

pub mod cache;
pub mod compiler;
pub mod composite;
pub mod delegation;
pub mod evidence;
pub mod explain;
pub mod property;
pub mod reference;
pub mod solver;

pub use delegation::{verify_delegation, DelegationError, DelegationVerification};

pub use cache::{CacheKey, VerificationCache};
pub use compiler::{compile_solver_input, CompileError, SolverInput};
pub use composite::CompositeSolver;
pub use evidence::{SolverIdentity, VerificationEvidence};
pub use explain::{explain, CounterexampleExplanation};
pub use property::{Counterexample, DenyInvariant, VerificationProperty};
pub use reference::ReferenceSolver;
pub use solver::{ResourceLimits, Solver, SolverError, SolverResult};
