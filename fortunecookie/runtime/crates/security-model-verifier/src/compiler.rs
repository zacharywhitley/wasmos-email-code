//! FC-0032 §29 trusted-SMT compiler — turns policy IR + runtime
//! authority state into a canonical [`SolverInput`] both
//! implementations (reference + z3-wasm) accept.
//!
//! At this phase the SolverInput is deliberately close to the
//! union of the inputs a caller has to hand: the SolverIR from
//! `security-model-policy`, the active [`AuthoritySet`], the
//! envelope, an optional [`AuthorityDelta`] for V2, and a list
//! of [`DenyInvariant`] entries for V4. Phase 4b's SMT-encoding
//! is what turns this into z3-friendly ASTs; the shape stays
//! stable so both solvers see the same input.

use serde::{Deserialize, Serialize};

use security_model_authority::{AuthorityDelta, AuthorityEnvelope, AuthoritySet};
use security_model_policy::SolverIr;

use crate::property::DenyInvariant;

/// Canonical solver input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolverInput {
    /// The active AuthoritySet the property is checked against.
    pub active: AuthoritySet,
    /// The authority envelope. Used by V1 (containment) + V4
    /// (the deny half — envelope deny rules are treated
    /// identically to invariants).
    pub envelope: AuthorityEnvelope,
    /// Optional delegation delta — required for V2, ignored
    /// for other properties.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_delta: Option<AuthorityDelta>,
    /// Deny invariants — required for V4, ignored otherwise.
    #[serde(default)]
    pub deny_invariants: Vec<DenyInvariant>,
    /// The policy's SolverIR — carried through so Phase 4b can
    /// lower rules to solver predicates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<SolverIr>,
}

impl SolverInput {
    /// Fresh input for a V1 check.
    pub fn for_containment(active: AuthoritySet, envelope: AuthorityEnvelope) -> Self {
        Self {
            active,
            envelope,
            delegation_delta: None,
            deny_invariants: Vec::new(),
            policy: None,
        }
    }
}

/// Errors surfaced by [`compile_solver_input`]. Kept as its own
/// enum for symmetry with the other authority-family crates,
/// though today no failure paths fire — the compiler is
/// intentionally lossless.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CompileError {
    /// Placeholder for future compiler-level rejections (e.g.
    /// an authority set whose grants reference a capability
    /// the SolverIR doesn't know about).
    #[error("compile: {0}")]
    Other(String),
}

/// Bundle the parts into a [`SolverInput`]. Currently a plain
/// constructor — kept as a named function so Phase 4b can grow
/// validation without changing the callsite.
pub fn compile_solver_input(
    active: AuthoritySet,
    envelope: AuthorityEnvelope,
    delegation_delta: Option<AuthorityDelta>,
    deny_invariants: Vec<DenyInvariant>,
    policy: Option<SolverIr>,
) -> Result<SolverInput, CompileError> {
    Ok(SolverInput {
        active,
        envelope,
        delegation_delta,
        deny_invariants,
        policy,
    })
}
