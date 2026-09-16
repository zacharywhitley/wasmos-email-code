//! Composite [`Solver`] — try a primary, escalate to a secondary
//! on [`SolverResult::Unknown`].
//!
//! # Motivation
//!
//! FC-0032 §9 mandates that `Unknown` MUST NOT be interpreted as
//! success — but the reference solver returns `Unknown` for any
//! case its direct-match check can't decide precisely
//! (wildcard/glob resource patterns, capability composition,
//! rule quantifiers). Rather than force every caller to build
//! its own primary+fallback loop, this module packages the
//! pattern behind the same `Solver` trait.
//!
//! Typical wiring:
//!
//! ```rust,ignore
//! use security_model_verifier::{CompositeSolver, ReferenceSolver};
//! use security_model_verifier_z3_wasmos::{Z3Solver, WasmosZ3Runner, WasmosZ3Config};
//! use std::sync::Arc;
//!
//! let z3 = Z3Solver::from_owned(WasmosZ3Runner::new(runtime, WasmosZ3Config::default()));
//! let composite = CompositeSolver::new(ReferenceSolver::new(), z3);
//! // Cheap direct-match cases stay in the reference solver;
//! // wildcard / composition cases automatically escalate to z3.
//! let result = composite.check(&input, &property, &limits)?;
//! ```
//!
//! # Semantics
//!
//! - [`SolverResult::Verified`] / [`SolverResult::Violated`] from
//!   the primary are returned as-is; the secondary is never
//!   invoked.
//! - [`SolverResult::Unknown`] triggers a call to the secondary.
//!   The secondary's answer is returned as-is, whatever it is —
//!   including `Unknown` (so a `CompositeSolver` composed of two
//!   solvers that both give up returns `Unknown`, not `Verified`).
//! - [`SolverError::IllFormed`] from the primary is *also*
//!   escalated: the reference solver rejects V2 without a
//!   delta, but the z3 encoder rejects it in a friendlier way.
//!   (In practice both refuse; the escalation just lets the
//!   secondary produce the operator-visible message.)
//! - [`SolverError::Runtime`] from the primary is returned
//!   as-is — a runtime crash isn't an "I can't decide", it's a
//!   failure the caller must see.
//!
//! # Identity
//!
//! The composite's identity string names both children so
//! [`crate::VerificationEvidence`] records the concrete
//! composition that produced a given answer.

use crate::{
    compiler::SolverInput,
    property::VerificationProperty,
    solver::{ResourceLimits, Solver, SolverError, SolverResult},
};

/// Two-tier composite [`Solver`]. See module docs.
pub struct CompositeSolver {
    primary: Box<dyn Solver>,
    secondary: Box<dyn Solver>,
}

impl std::fmt::Debug for CompositeSolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeSolver")
            .field("primary", &self.primary.identity())
            .field("secondary", &self.secondary.identity())
            .finish()
    }
}

impl CompositeSolver {
    /// New composite. The primary is tried first; the secondary
    /// picks up on `Unknown` or `IllFormed`.
    pub fn new<P: Solver + 'static, S: Solver + 'static>(primary: P, secondary: S) -> Self {
        Self {
            primary: Box::new(primary),
            secondary: Box::new(secondary),
        }
    }

    /// Same as [`Self::new`] but for consumers that already hold
    /// their solvers boxed.
    pub fn from_boxed(primary: Box<dyn Solver>, secondary: Box<dyn Solver>) -> Self {
        Self { primary, secondary }
    }
}

impl Solver for CompositeSolver {
    fn identity(&self) -> String {
        format!(
            "composite({}→{})",
            self.primary.identity(),
            self.secondary.identity()
        )
    }

    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        match self.primary.check(input, property, limits) {
            Ok(SolverResult::Unknown { .. }) => self.secondary.check(input, property, limits),
            Ok(other) => Ok(other),
            Err(SolverError::IllFormed(_)) => self.secondary.check(input, property, limits),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        compiler::compile_solver_input, property::Counterexample, reference::ReferenceSolver,
    };
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval, AuthorityEnvelope, AuthoritySet, DelegationPolicy,
        EnvelopeRule, PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};
    use std::sync::{Arc, Mutex};

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn read_grant(seed: u8, resource: ResourcePattern) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(ResourceSelector::single(resource))
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    fn envelope_allowing(cap_id: CapabilityId, resource: ResourcePattern) -> AuthorityEnvelope {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule {
            capability: cap_id,
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(resource),
        });
        e
    }

    /// A recording secondary that returns a fixed answer and
    /// counts how many times it was invoked.
    #[derive(Debug)]
    struct RecordingSolver {
        answer: SolverResult,
        calls: Arc<Mutex<usize>>,
        id: String,
    }

    impl RecordingSolver {
        fn new(answer: SolverResult, id: &str) -> (Self, Arc<Mutex<usize>>) {
            let calls = Arc::new(Mutex::new(0));
            (
                Self {
                    answer,
                    calls: calls.clone(),
                    id: id.into(),
                },
                calls,
            )
        }
    }

    impl Solver for RecordingSolver {
        fn identity(&self) -> String {
            self.id.clone()
        }
        fn check(
            &self,
            _: &SolverInput,
            _: &VerificationProperty,
            _: &ResourceLimits,
        ) -> Result<SolverResult, SolverError> {
            *self.calls.lock().unwrap() += 1;
            Ok(self.answer.clone())
        }
    }

    #[test]
    fn identity_names_both_children() {
        let (secondary, _) = RecordingSolver::new(SolverResult::Verified, "z3-mock@1");
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        let id = composite.identity();
        assert!(id.contains("reference-solver"));
        assert!(id.contains("z3-mock@1"));
    }

    #[test]
    fn primary_verified_short_circuits_secondary() {
        // ReferenceSolver decides V1 verified — secondary MUST NOT be called.
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope_allowing(cap(0x11), ResourcePattern::exact("x")),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, calls) =
            RecordingSolver::new(SolverResult::Verified, "z3-mock@1");
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        assert_eq!(
            composite
                .check(
                    &input,
                    &VerificationProperty::AuthorityContainment,
                    &Default::default()
                )
                .unwrap(),
            SolverResult::Verified
        );
        assert_eq!(*calls.lock().unwrap(), 0, "secondary should not be called");
    }

    #[test]
    fn primary_violated_short_circuits_secondary() {
        // ReferenceSolver decides V1 violated with a concrete resource.
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, calls) =
            RecordingSolver::new(SolverResult::Verified, "z3-mock@1");
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        match composite
            .check(
                &input,
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap()
        {
            SolverResult::Violated { .. } => {}
            other => panic!("expected Violated, got {other:?}"),
        }
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[test]
    fn primary_unknown_escalates_to_secondary() {
        // Wildcard resource → reference returns Unknown → secondary picks up.
        let g = read_grant(0x11, ResourcePattern::glob("/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, calls) =
            RecordingSolver::new(SolverResult::Verified, "z3-mock@1");
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        assert_eq!(
            composite
                .check(
                    &input,
                    &VerificationProperty::AuthorityContainment,
                    &Default::default()
                )
                .unwrap(),
            SolverResult::Verified
        );
        assert_eq!(*calls.lock().unwrap(), 1, "secondary should be called once");
    }

    #[test]
    fn secondary_unknown_survives_as_unknown() {
        // Both give up → composite returns Unknown, not Verified.
        let g = read_grant(0x11, ResourcePattern::glob("/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, _) = RecordingSolver::new(
            SolverResult::Unknown { reason: "timeout".into() },
            "z3-mock@1",
        );
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        match composite
            .check(
                &input,
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap()
        {
            SolverResult::Unknown { reason } => assert_eq!(reason, "timeout"),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn secondary_can_produce_violated_when_primary_is_unknown() {
        let g = read_grant(0x11, ResourcePattern::glob("/**"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        use security_model_authority::EnvelopeViolation;
        let ce = Counterexample::Envelope {
            violation: EnvelopeViolation {
                capability: cap(0x11),
                action: "read".into(),
                resource: "/x".into(),
                grant_id_hex: "-".into(),
            },
        };
        let (secondary, _) =
            RecordingSolver::new(SolverResult::Violated { counterexample: ce }, "z3-mock@1");
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        match composite
            .check(
                &input,
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap()
        {
            SolverResult::Violated { counterexample: Counterexample::Envelope { violation } } => {
                assert_eq!(violation.resource, "/x");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn primary_ill_formed_escalates_to_secondary() {
        // V2 without a delta — ReferenceSolver returns IllFormed;
        // composite forwards to secondary.
        let input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, calls) = RecordingSolver::new(
            SolverResult::Unknown { reason: "delta missing".into() },
            "z3-mock@1",
        );
        let composite = CompositeSolver::new(ReferenceSolver::new(), secondary);
        let _ = composite
            .check(
                &input,
                &VerificationProperty::DelegationContainment,
                &Default::default(),
            )
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    /// A solver that always returns a Runtime error.
    #[derive(Debug)]
    struct RuntimeErrorSolver;
    impl Solver for RuntimeErrorSolver {
        fn identity(&self) -> String { "runtime-err".into() }
        fn check(
            &self,
            _: &SolverInput,
            _: &VerificationProperty,
            _: &ResourceLimits,
        ) -> Result<SolverResult, SolverError> {
            Err(SolverError::Runtime("primary crashed".into()))
        }
    }

    #[test]
    fn primary_runtime_error_is_not_escalated() {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let input = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let (secondary, calls) =
            RecordingSolver::new(SolverResult::Verified, "z3-mock@1");
        let composite = CompositeSolver::new(RuntimeErrorSolver, secondary);
        let err = composite
            .check(
                &input,
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap_err();
        assert!(matches!(err, SolverError::Runtime(_)));
        assert_eq!(*calls.lock().unwrap(), 0, "secondary should not be called on primary Runtime error");
    }
}
