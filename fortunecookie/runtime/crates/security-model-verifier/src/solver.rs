//! The [`Solver`] seam.
//!
//! Same shape as `security_model_iam::PredicateRegistry` — an
//! abstract check-sat-shape interface with a
//! reference-in-tree implementation and a real-runtime adapter
//! layered on top per ADR-0029.

use serde::{Deserialize, Serialize};

use crate::{
    compiler::SolverInput,
    property::{Counterexample, VerificationProperty},
};

/// The [`Solver::check`] outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SolverResult {
    /// The property is satisfied — no counterexample exists in
    /// the modelled domain. Corresponds to Z3's UNSAT (the
    /// negation of the property was proven unsatisfiable).
    Verified,
    /// The property is violated. `counterexample` is the
    /// specific model the solver produced; the verifier's
    /// caller (typically `security-model-generation::commit`)
    /// records this on the candidate and refuses activation.
    Violated {
        /// The counterexample.
        counterexample: Counterexample,
    },
    /// The solver returned `unknown` — timeout / fuel exceeded /
    /// out-of-fragment. FC-0032 §9 mandates: UNKNOWN MUST NOT be
    /// interpreted as success. The caller decides whether to
    /// treat as DENY or REQUIRE_APPROVAL per its policy.
    Unknown {
        /// Solver-provided reason.
        reason: String,
    },
}

impl SolverResult {
    /// True iff the result is [`SolverResult::Verified`].
    pub fn is_verified(&self) -> bool {
        matches!(self, SolverResult::Verified)
    }
}

/// Solver resource limits — passed to every check per FC-0032
/// §30. A solver that exceeds any cap MUST return
/// `SolverResult::Unknown`, not `Verified`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Wall-clock timeout in milliseconds.
    pub timeout_ms: u64,
    /// Solver fuel (implementation-defined; z3 uses the term
    /// "rlimit"). 0 = "use default".
    #[serde(default)]
    pub fuel: u64,
    /// Peak memory ceiling in mebibytes.
    #[serde(default)]
    pub memory_mib: u64,
    /// Maximum expression size the solver will consider (raw
    /// term count).
    #[serde(default)]
    pub max_expression_size: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 5_000,
            fuel: 0,
            memory_mib: 512,
            max_expression_size: 100_000,
        }
    }
}

/// The abstract solver seam.
pub trait Solver: Send + Sync {
    /// Check `property` against `input` within `limits`.
    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError>;

    /// Solver-identity string used on [`super::VerificationEvidence`].
    fn identity(&self) -> String;
}

/// Errors surfaced by [`Solver::check`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SolverError {
    /// The solver-input was ill-formed for this solver (e.g.
    /// the reference solver rejects an input it cannot reason
    /// about; a Z3 adapter rejects one whose fragment is
    /// out-of-support).
    #[error("solver rejected input: {0}")]
    IllFormed(String),
    /// Transport / IPC / runtime failure — the solver process
    /// crashed, the wasm component trapped, etc. Distinct from
    /// `SolverResult::Unknown` (which is a legitimate answer)
    /// so a caller can decide whether to retry.
    #[error("solver runtime failure: {0}")]
    Runtime(String),
}
