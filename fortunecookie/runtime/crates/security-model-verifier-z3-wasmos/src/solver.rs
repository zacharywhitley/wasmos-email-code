//! [`Z3Solver`] — the [`Solver`] impl that composes encoder +
//! [`Z3Runner`] + decoder.

use std::sync::Arc;
use std::time::Duration;

use security_model_verifier::{
    property::VerificationProperty, ResourceLimits, Solver, SolverError, SolverResult,
};
use security_model_verifier::compiler::SolverInput;

use crate::decoder::{decode_output, DecodeError};
use crate::encoder::{encode_solver_input, EncodeError};
use crate::runner::{RunnerError, Z3Runner};

/// The Z3-wasm [`Solver`] adapter.
///
/// Composes the SMT encoder, an [`Z3Runner`] the caller supplies
/// (typically `WasmosZ3Runner` in production, `MockZ3Runner` in
/// tests), and the SMT-LIB2 output decoder into an end-to-end
/// `Solver` impl.
pub struct Z3Solver {
    runner: Arc<dyn Z3Runner>,
}

impl std::fmt::Debug for Z3Solver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Z3Solver")
            .field("runner", &self.runner.identity())
            .finish()
    }
}

impl Z3Solver {
    /// New solver wrapping `runner`.
    pub fn new(runner: Arc<dyn Z3Runner>) -> Self {
        Self { runner }
    }

    /// Convenience: wrap an owned runner into an `Arc`.
    pub fn from_owned<R: Z3Runner + 'static>(runner: R) -> Self {
        Self::new(Arc::new(runner))
    }
}

impl Solver for Z3Solver {
    fn identity(&self) -> String {
        format!("z3-solver:{}", self.runner.identity())
    }

    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        let encoded = encode_solver_input(input, property).map_err(map_encode_err)?;
        let timeout = Duration::from_millis(limits.timeout_ms.max(1));
        let raw = self
            .runner
            .run(&encoded.script, timeout)
            .map_err(map_runner_err)?;
        decode_output(&raw, &encoded.metadata).map_err(map_decode_err)
    }
}

fn map_encode_err(e: EncodeError) -> SolverError {
    SolverError::IllFormed(e.to_string())
}

fn map_runner_err(e: RunnerError) -> SolverError {
    match e {
        RunnerError::Timeout(d) => SolverError::Runtime(format!("timeout after {d:?}")),
        RunnerError::Start(s) => SolverError::Runtime(format!("runner start: {s}")),
        RunnerError::Execution(s) => SolverError::Runtime(format!("runner execution: {s}")),
    }
}

fn map_decode_err(e: DecodeError) -> SolverError {
    SolverError::Runtime(format!("z3 output decode: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::MockZ3Runner;
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::{ResourcePattern, ResourceSelector},
        validity::ValidityInterval, AuthorityEnvelope, AuthoritySet, DelegationPolicy,
        EnvelopeRule, PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::{CapabilityId, ENTITY_ID_LEN};
    use security_model_verifier::compile_solver_input;
    use security_model_verifier::property::Counterexample;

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

    fn envelope(cap_id: CapabilityId, resource: &str) -> AuthorityEnvelope {
        let mut e = AuthorityEnvelope::new("agent");
        e.allow.push(EnvelopeRule {
            capability: cap_id,
            actions: ActionSet::from_iter_impl(["read"]),
            resources: ResourceSelector::single(ResourcePattern::exact(resource)),
        });
        e
    }

    fn sample_input() -> SolverInput {
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            envelope(cap(0x11), "x"),
            None,
            Vec::new(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn solver_verified_on_unsat() {
        let s = Z3Solver::from_owned(MockZ3Runner::new("unsat\n", "mock@1"));
        let r = s
            .check(
                &sample_input(),
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap();
        assert_eq!(r, SolverResult::Verified);
    }

    #[test]
    fn solver_unknown_on_unknown() {
        let s = Z3Solver::from_owned(MockZ3Runner::new(
            "unknown\n(:reason-unknown \"resource-limit\")\n",
            "mock@1",
        ));
        match s
            .check(
                &sample_input(),
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap()
        {
            SolverResult::Unknown { reason } => assert_eq!(reason, "resource-limit"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn solver_violated_on_sat_with_metadata_projection() {
        // Real z3 sat output on a violation. Decoder projects
        // the counterexample from metadata truth-tables — the
        // raw model text doesn't need to name specific triples.
        // Feed a sample input the encoder decides violates
        // (empty envelope so every active triple lacks allow):
        let g = read_grant(0x11, ResourcePattern::exact("x"));
        let violating = compile_solver_input(
            AuthoritySet::from_iter_canonical([g]),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        let s = Z3Solver::from_owned(MockZ3Runner::new("sat\n(model ...)\n", "mock@1"));
        match s
            .check(
                &violating,
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap()
        {
            SolverResult::Violated { counterexample: Counterexample::Envelope { violation } } => {
                assert_eq!(violation.resource, "x");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn solver_ill_formed_when_encoder_rejects() {
        let s = Z3Solver::from_owned(MockZ3Runner::new("unsat\n", "mock@1"));
        let input = compile_solver_input(
            AuthoritySet::new(),
            AuthorityEnvelope::new("agent"),
            None,
            Vec::new(),
            None,
        )
        .unwrap();
        // V2 without a delta → encoder returns MissingDelegationDelta →
        // mapped to IllFormed.
        let err = s
            .check(&input, &VerificationProperty::DelegationContainment, &Default::default())
            .unwrap_err();
        assert!(matches!(err, SolverError::IllFormed(_)));
    }

    #[test]
    fn solver_runtime_error_when_runner_fails() {
        let s = Z3Solver::from_owned(MockZ3Runner::failing("mock@1", "no z3"));
        let err = s
            .check(
                &sample_input(),
                &VerificationProperty::AuthorityContainment,
                &Default::default(),
            )
            .unwrap_err();
        assert!(matches!(err, SolverError::Runtime(_)));
    }

    #[test]
    fn solver_identity_includes_runner_identity() {
        let s = Z3Solver::from_owned(MockZ3Runner::new("unsat\n", "mock@1"));
        assert!(s.identity().contains("mock@1"));
    }
}
