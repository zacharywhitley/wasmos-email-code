//! FC-0032 Phase 1 — canonical authority model.
//!
//! This crate owns the rich authority data types FC-0032 §5–§8
//! describes. Everything is IR — pure Rust structs with serde
//! derives, canonical CBOR + SHA-256 for content addressing, no
//! runtime dependency. Phase 3's authority-generation store and
//! Phase 4's Z3 verifier layer on top; both operate on the shapes
//! declared here.
//!
//! # Layer map
//!
//! - `security-model-core` — ModelId, PrincipalId, CapabilityId,
//!   entity IDs, canonical IR for the *vocabulary* a model
//!   declares (FC-0031 substrate).
//! - `security-model-iam` — IdentityContext, IssuanceContext,
//!   evaluator, plus a *lightweight* `AuthorityGrant` /
//!   `AuthoritySet` used by the interposer's boundary decision.
//! - **`security-model-authority`** (this crate) — the *rich*
//!   FC-0032 shape: Grant carries subject / actions /
//!   ResourceSelector / typed Constraints / DelegationPolicy /
//!   ValidityInterval / Provenance, and knows how to derive its
//!   own content-addressed GrantId. AuthoritySet is a
//!   deterministically-ordered collection of these Grants;
//!   AuthorityEnvelope carries paired allow/deny rule sets;
//!   AuthorityDelta records the diff between two AuthoritySets.
//! - `security-model-authority::projection` — one-way conversion
//!   FROM the rich AuthoritySet TO the lightweight
//!   `security_model_iam::AuthoritySet` the interposer consumes.
//!   The projection intentionally drops constraint / delegation
//!   / provenance metadata — those are policy-side concepts, not
//!   boundary-decision concepts.

#![deny(missing_docs)]

pub mod action;
pub mod constraint;
pub mod delegation;
pub mod delta;
pub mod envelope;
pub mod grant;
pub mod projection;
pub mod provenance;
pub mod resource;
pub mod set;
pub mod validity;

pub use action::{Action, ActionSet};
pub use constraint::{Constraint, ConstraintKey, ConstraintValidationError};
pub use delegation::DelegationPolicy;
pub use delta::AuthorityDelta;
pub use envelope::{AuthorityEnvelope, EnvelopeRule, EnvelopeViolation};
pub use grant::{Grant, GrantBuilder, GrantId, GrantError, PrincipalSelector};
pub use projection::{project_to_iam, ProjectionError};
pub use provenance::{Provenance, ProvenanceOrigin, ProvenanceStep};
pub use resource::{ResourcePattern, ResourceSelector};
pub use set::AuthoritySet;
pub use validity::ValidityInterval;

// Re-export the ids the FC-0031 substrate owns so callers can pull
// everything they need from a single crate name.
pub use security_model_core::{CapabilityId, ModelId, PrincipalId};
