//! End-to-end wiring for [`CompositeSolver`] through
//! `propose_verify_commit` + `MemoryGenerationStore`.
//!
//! Demonstrates the FC-0032 §9 recommended composition:
//! [`ReferenceSolver`] handles the cheap direct-match V1 cases,
//! escalating anything it can't decide (`SolverResult::Unknown` /
//! `SolverError::IllFormed`) to a secondary solver. Both branches
//! feed the same `propose → record → commit` pipeline; the store
//! sees exactly one candidate per call regardless of which
//! solver's answer landed.
//!
//! # Why this test exists
//!
//! `security-model-verifier::composite::tests` covers the pure
//! composite semantics against in-memory `Solver` mocks.
//! `security-model-generation-verify::tests::propose_verify_commit`
//! covers the propose→verify→commit path against a single `Solver`
//! mock. This file joins them: `CompositeSolver` +
//! [`ReferenceSolver`] + a mock secondary, driven through the
//! commit path, so a caller migrating an in-tree consumer to the
//! composite pattern has a working reference wiring to copy.
//!
//! # Async / real-z3
//!
//! `Z3Solver::check` (sync) spins a per-call tokio runtime that
//! deadlocks inside `#[tokio::test]`, so `CompositeSolver`
//! wrapping a `Z3Solver` cannot be used through the sync
//! `propose_verify_commit` wrapper from an async context. Callers
//! inside tokio drive the composite pattern by hand through
//! `propose_verify_commit_with` — try the reference sync, and on
//! `Ok(Unknown)` / `Err(IllFormed)` call `WasmosZ3Runner::run_async`
//! + the encode/decode pipeline. `tests/live_z3_commit.rs`
//! demonstrates the raw async z3 wiring; a composite variant of
//! that lands when a workload asks.

use std::sync::atomic::{AtomicUsize, Ordering};

use security_model_authority::{
    AuthorityEnvelope, AuthoritySet, DelegationPolicy, EnvelopeRule, PrincipalSelector,
    action::ActionSet,
    grant::GrantBuilder,
    provenance::{Provenance, ProvenanceOrigin},
    resource::{ResourcePattern, ResourceSelector},
    validity::ValidityInterval,
};
use security_model_core::{CapabilityId, ENTITY_ID_LEN};
use security_model_generation::{
    GenerationId, GenerationStore, MemoryGenerationStore, VerificationStatus,
};
use security_model_generation_verify::{
    GenerationCommit, VerifyAndCommitError, VerifyOptions, propose_verify_commit,
};
use security_model_verifier::{
    CompositeSolver, Counterexample, ReferenceSolver, ResourceLimits, Solver, SolverError,
    SolverIdentity, SolverInput, SolverResult, VerificationProperty,
};

// ─── Fixtures ─────────────────────────────────────────────────

fn cap(seed: u8) -> CapabilityId {
    CapabilityId([seed; ENTITY_ID_LEN])
}

fn read_grant(seed: u8, resource: ResourcePattern) -> security_model_authority::Grant {
    GrantBuilder::new()
        .subject(PrincipalSelector::Component {
            name: "agent".into(),
        })
        .capability(cap(seed))
        .actions(ActionSet::from_iter_impl(["read"]))
        .resources(ResourceSelector::single(resource))
        .delegation(DelegationPolicy::forbidden())
        .validity(ValidityInterval::open())
        .provenance(Provenance::single(
            ProvenanceOrigin::MachineRoot {
                machine_id: "m".into(),
            },
            0,
        ))
        .build()
        .unwrap()
}

fn envelope_allowing(cap_id: CapabilityId, resource: ResourcePattern) -> AuthorityEnvelope {
    let mut env = AuthorityEnvelope::new("agent");
    env.allow.push(EnvelopeRule {
        capability: cap_id,
        actions: ActionSet::from_iter_impl(["read"]),
        resources: ResourceSelector::single(resource),
    });
    env
}

fn base_opts(envelope: AuthorityEnvelope) -> VerifyOptions {
    VerifyOptions {
        property: VerificationProperty::AuthorityContainment,
        envelope,
        delegation_delta: None,
        deny_invariants: Vec::new(),
        policy: None,
        policy_hash: Some("composite-test-policy".into()),
        limits: ResourceLimits::default(),
        solver_identity: SolverIdentity {
            name: "composite(reference→secondary-mock)".into(),
            version: "0.1.0".into(),
        },
        model_id: "composite-test-model".into(),
        now: 1_726_500_000,
    }
}

/// Mock secondary that returns a caller-supplied fixed answer
/// and records how many times it was invoked. The composite is
/// driven by [`ReferenceSolver`] on the primary; this mock stands
/// in for the real Z3 secondary — a full live-z3 test would run
/// through `propose_verify_commit_with` with `WasmosZ3Runner`
/// per the async-composite note in the module docstring.
struct RecordingSecondary {
    answer: SolverResult,
    calls: AtomicUsize,
}

impl RecordingSecondary {
    fn new(answer: SolverResult) -> Self {
        Self {
            answer,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Solver for RecordingSecondary {
    fn identity(&self) -> String {
        "secondary-mock@0.1".into()
    }

    fn check(
        &self,
        _input: &SolverInput,
        _property: &VerificationProperty,
        _limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.answer.clone())
    }
}

/// Wrap the composite so a test can inspect the secondary's
/// call count after the composite runs. `CompositeSolver::new`
/// takes owned solvers; this holds the shared secondary alongside
/// so the count is reachable post-hoc.
struct SharedSecondary(std::sync::Arc<RecordingSecondary>);

impl Solver for SharedSecondary {
    fn identity(&self) -> String {
        self.0.identity()
    }
    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        self.0.check(input, property, limits)
    }
}

// ─── Reference-fast-path: exact V1 verified ───────────────────

/// [`ReferenceSolver`] decides V1 `Verified` on an exact-resource
/// grant+envelope match. The composite MUST short-circuit — the
/// secondary is never called — and the commit path completes as
/// if only the primary existed. Evidence records the composite's
/// identity so an audit trail can prove which solver decided.
#[tokio::test]
async fn reference_verified_short_circuits_secondary_and_commits() {
    let store = MemoryGenerationStore::new();

    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = envelope_allowing(cap(0x11), ResourcePattern::exact("x"));

    let secondary = std::sync::Arc::new(RecordingSecondary::new(SolverResult::Verified));
    let composite = CompositeSolver::new(
        ReferenceSolver::new(),
        SharedSecondary(std::sync::Arc::clone(&secondary)),
    );

    // The composite's identity flows through opts so evidence
    // records `composite(reference→secondary-mock)` — an auditor
    // can prove BOTH solvers were in play, even if only the
    // primary decided.
    let mut opts = base_opts(envelope);
    opts.solver_identity = SolverIdentity {
        name: composite.identity(),
        version: "0.1.0".into(),
    };

    let GenerationCommit { id, evidence } =
        propose_verify_commit(&store, &composite, authority, opts)
            .await
            .expect("V1 verified fast-path must commit");

    assert_eq!(store.current().id, id, "live gen advanced");
    assert_ne!(id, GenerationId(0));
    assert_eq!(
        secondary.calls(),
        0,
        "secondary must NOT be called when reference decides Verified"
    );

    // Evidence identity carries the composite name so audit can
    // walk the composition, and hash matches the stamped one.
    assert!(evidence.solver.name.contains("reference-solver"));
    assert!(evidence.solver.name.contains("secondary-mock"));
    let gen = store.get(id).unwrap();
    match gen.verification {
        VerificationStatus::Verified { verification_hash } => {
            assert_eq!(verification_hash, evidence.evidence_hash());
        }
        other => panic!("expected Verified, got {other:?}"),
    }
}

// ─── Reference-fast-path: exact V1 violated ───────────────────

/// [`ReferenceSolver`] decides V1 `Violated` on an escape (grant
/// exists but envelope forbids). The composite MUST short-circuit
/// — the secondary is never called — and the commit path records
/// `Rejected` on the candidate without advancing the live
/// generation.
#[tokio::test]
async fn reference_violated_short_circuits_secondary_and_does_not_commit() {
    let store = MemoryGenerationStore::new();

    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    // Empty envelope → the grant's active authority escapes.
    let envelope = AuthorityEnvelope::new("agent");

    let secondary = std::sync::Arc::new(RecordingSecondary::new(SolverResult::Verified));
    let composite = CompositeSolver::new(
        ReferenceSolver::new(),
        SharedSecondary(std::sync::Arc::clone(&secondary)),
    );

    let err = propose_verify_commit(&store, &composite, authority, base_opts(envelope))
        .await
        .expect_err("V1 violated fast-path must error");

    let (candidate_id, cex) = match err {
        VerifyAndCommitError::Violated {
            candidate,
            counterexample,
        } => (candidate, counterexample),
        other => panic!("expected Violated, got {other:?}"),
    };

    assert!(
        matches!(cex, Counterexample::Envelope { .. }),
        "expected envelope violation, got {cex:?}"
    );
    assert_eq!(
        secondary.calls(),
        0,
        "secondary must NOT be called when reference decides Violated"
    );

    // Live generation stayed at genesis; the candidate landed as
    // Rejected.
    assert_eq!(store.current().id, GenerationId(0));
    let gen = store.get(candidate_id).unwrap();
    assert!(matches!(gen.verification, VerificationStatus::Rejected { .. }));
}

// ─── Escalation: reference Unknown → secondary decides ────────

/// [`ReferenceSolver`] returns `Unknown` on a glob-resource case
/// (its direct-match check can't decide precisely). The composite
/// MUST escalate to the secondary; the secondary's answer drives
/// the commit path. This is the FC-0032 §9 pattern the composite
/// exists to package.
#[tokio::test]
async fn reference_unknown_escalates_to_secondary_and_commits_on_secondary_verified() {
    let store = MemoryGenerationStore::new();

    // Glob resource → reference returns Unknown (the exact-match
    // check can't reason about `/**`).
    let grant = read_grant(0x11, ResourcePattern::glob("/**"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    // Empty envelope — the reference would ordinarily flag this
    // as an escape, but with a glob resource its direct-match
    // check can't decide and returns Unknown instead.
    let envelope = AuthorityEnvelope::new("agent");

    let secondary = std::sync::Arc::new(RecordingSecondary::new(SolverResult::Verified));
    let composite = CompositeSolver::new(
        ReferenceSolver::new(),
        SharedSecondary(std::sync::Arc::clone(&secondary)),
    );

    let GenerationCommit { id, .. } =
        propose_verify_commit(&store, &composite, authority, base_opts(envelope))
            .await
            .expect("secondary Verified must commit through composite");

    assert_eq!(store.current().id, id, "live gen advanced");
    assert_ne!(id, GenerationId(0));
    assert_eq!(
        secondary.calls(),
        1,
        "secondary MUST be called exactly once when reference returns Unknown"
    );
}

/// Same escalation shape, but the secondary itself returns
/// `Unknown` — per FC-0032 §9, the composite MUST NOT interpret
/// this as `Verified`. Candidate lands as `Rejected` with the
/// secondary's reason, live generation unchanged.
#[tokio::test]
async fn reference_unknown_escalates_to_secondary_and_surfaces_secondary_unknown() {
    let store = MemoryGenerationStore::new();

    let grant = read_grant(0x11, ResourcePattern::glob("/**"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = AuthorityEnvelope::new("agent");

    let secondary = std::sync::Arc::new(RecordingSecondary::new(SolverResult::Unknown {
        reason: "secondary gave up too".into(),
    }));
    let composite = CompositeSolver::new(
        ReferenceSolver::new(),
        SharedSecondary(std::sync::Arc::clone(&secondary)),
    );

    let err = propose_verify_commit(&store, &composite, authority, base_opts(envelope))
        .await
        .expect_err("double-unknown must not commit");

    let candidate_id = match err {
        VerifyAndCommitError::Unknown { candidate, reason } => {
            assert!(
                reason.contains("secondary gave up"),
                "reason should preserve secondary's message, got {reason}"
            );
            candidate
        }
        other => panic!("expected Unknown, got {other:?}"),
    };

    assert_eq!(secondary.calls(), 1);
    assert_eq!(store.current().id, GenerationId(0), "live gen unchanged");
    let gen = store.get(candidate_id).unwrap();
    match gen.verification {
        VerificationStatus::Rejected { reason } => {
            assert!(reason.contains("solver unknown"), "got {reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
}

/// Same escalation shape with the secondary returning `Violated`.
/// The composite forwards the secondary's counterexample through
/// `VerifyAndCommitError::Violated`; the candidate lands as
/// `Rejected` with the counterexample rendering.
#[tokio::test]
async fn reference_unknown_escalates_to_secondary_and_surfaces_secondary_violated() {
    use security_model_authority::envelope::EnvelopeViolation;
    use security_model_authority::Action;

    let store = MemoryGenerationStore::new();

    let grant = read_grant(0x11, ResourcePattern::glob("/**"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = AuthorityEnvelope::new("agent");

    let secondary_cex = Counterexample::Envelope {
        violation: EnvelopeViolation {
            capability: cap(0x11),
            action: Action("read".into()),
            resource: "/x".into(),
            grant_id_hex: "deadbeef".into(),
        },
    };
    let secondary = std::sync::Arc::new(RecordingSecondary::new(SolverResult::Violated {
        counterexample: secondary_cex.clone(),
    }));
    let composite = CompositeSolver::new(
        ReferenceSolver::new(),
        SharedSecondary(std::sync::Arc::clone(&secondary)),
    );

    let err = propose_verify_commit(&store, &composite, authority, base_opts(envelope))
        .await
        .expect_err("secondary Violated must not commit");

    let (candidate_id, cex) = match err {
        VerifyAndCommitError::Violated {
            candidate,
            counterexample,
        } => (candidate, counterexample),
        other => panic!("expected Violated, got {other:?}"),
    };

    assert_eq!(cex, secondary_cex);
    assert_eq!(secondary.calls(), 1);
    assert_eq!(store.current().id, GenerationId(0));
    let gen = store.get(candidate_id).unwrap();
    assert!(matches!(gen.verification, VerificationStatus::Rejected { .. }));
}
