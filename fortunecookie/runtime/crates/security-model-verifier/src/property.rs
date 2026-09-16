//! FC-0032 §11 verification properties.
//!
//! The initial vocabulary lands here as a plain enum plus a
//! `DenyInvariant` value type; the reference solver and the
//! future z3-wasm adapter both dispatch on it.

use serde::{Deserialize, Serialize};

use security_model_authority::EnvelopeViolation;
use security_model_core::CapabilityId;

/// One property the verifier can prove.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VerificationProperty {
    /// V1 — authority containment. The [`SolverInput`]'s
    /// `active` AuthoritySet MUST be a subset of the
    /// `envelope`. Counterexample: an operation the active
    /// authority permits that the envelope denies.
    AuthorityContainment,
    /// V2 — delegation containment. The delta between
    /// `delegator_before` and `delegator_after` MUST NOT widen
    /// the delegator's authority. Counterexample: a grant that
    /// appears in the delta without appearing in the
    /// delegator's before-state.
    DelegationContainment,
    /// V4 — explicit deny invariants. Every operation
    /// enumerated in `deny_invariants` MUST be unreachable
    /// under the active authority. Counterexample: a grant
    /// that would authorise a deny-invariant operation.
    DenyInvariants,
}

/// One deny invariant. The verifier proves that no combination
/// of active grants authorises the named operation.
///
/// Kept structurally identical to `EnvelopeRule` — a deny
/// invariant is essentially "always deny this specific op" —
/// but a separate type so audit output can distinguish
/// "envelope deny" (per-principal policy) from "safety
/// invariant" (global).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DenyInvariant {
    /// Human-readable name; surfaces in counterexamples.
    pub label: String,
    /// The capability that MUST NOT be reachable.
    pub capability: CapabilityId,
    /// Optional action narrowing. `None` = every action on the
    /// capability is forbidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Optional resource narrowing. `None` = every resource is
    /// forbidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
}

/// The counterexample kind a verifier returns on SAT.
///
/// Constructor variants mirror the property vocabulary; the
/// reference solver produces `EnvelopeViolation` shapes for
/// V1, `WidensDelegation` for V2, and `DenyInvariantReached`
/// for V4. Phase 4b's z3-wasm adapter produces the same
/// counterexample shapes from decoded SAT models.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Counterexample {
    /// V1 witness — an envelope rule the active authority
    /// escaped.
    Envelope {
        /// The specific violation.
        violation: EnvelopeViolation,
    },
    /// V2 witness — a grant that appeared in the delegation
    /// delta without being present in the delegator's before-
    /// state. Carries the grant's hex id and a short shape
    /// summary.
    WidensDelegation {
        /// The offending grant's hex id.
        grant_id: String,
        /// Operator-readable shape summary.
        summary: String,
    },
    /// V4 witness — a deny invariant an active grant would
    /// authorise.
    DenyInvariantReached {
        /// The invariant that fired.
        invariant: DenyInvariant,
        /// The grant that would reach it.
        grant_id: String,
    },
}
