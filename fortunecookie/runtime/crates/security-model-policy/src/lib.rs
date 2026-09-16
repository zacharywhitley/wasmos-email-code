//! FC-0032 Phase 2 — normalized policy IR.
//!
//! The compile pipeline (FC-0032 §32):
//!
//! ```text
//! YAML / JSON / API
//!         │
//!         ▼
//!      Parser
//!         │
//!         ▼
//!    Policy AST
//!         │
//!         ▼
//!    Validation
//!         │
//!         ▼
//!  NormalizedPolicy
//!        / \
//!       ▼   ▼
//!  RuntimeIR SolverIR
//! ```
//!
//! # Where the pieces live
//!
//! - **Authoring format** — YAML/JSON/TOML. This crate accepts
//!   all three; every input parses through serde into
//!   [`PolicyAst`].
//! - **Policy AST** — [`PolicyAst`]. Retains authoring intent
//!   (comment-friendly, non-canonical field order).
//! - **Validation** — [`PolicyAst::validate`] runs the structural
//!   checks a caller can perform without a compiled model. A
//!   caller with a compiled model runs
//!   [`PolicyAst::validate_against_model`] to ground grant
//!   subjects / capability ids / relationship names.
//! - **NormalizedPolicy** — the canonical form. Deterministic
//!   serialisation, content-addressed [`PolicyId`], the
//!   *semantic source of truth* the runtime and solver both
//!   derive from.
//! - **RuntimeIR** — projection of NormalizedPolicy to the
//!   existing [`security_model_core::IssuanceRule`] AST + a
//!   collection of [`security_model_authority::Grant`] records.
//!   The Phase 5 evaluator in `security-model-iam` already
//!   consumes both types.
//! - **SolverIR** — separate shape for Phase 4's Z3 lowering.
//!   Stubbed here with the type + a `from_normalized` conversion
//!   that mirrors RuntimeIR one-to-one; the actual SMT-encoding
//!   lands in `security-model-verifier`.

#![deny(missing_docs)]

pub mod ast;
pub mod ir;
pub mod normalize;
pub mod parser;
pub mod runtime_ir;
pub mod solver_ir;
pub mod validate;

pub use ast::{GrantAst, PolicyAst, RuleAst};
pub use ir::{NormalizedPolicy, PolicyId};
pub use normalize::{normalize, NormalizeError};
pub use parser::{parse_json, parse_toml, ParseError, ParseFormat};
pub use runtime_ir::{RuntimeIr, RuntimeIrGrant};
pub use solver_ir::{SolverIr, SolverIrGrant};
pub use validate::{ValidationError, ValidatorContext};
