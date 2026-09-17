//! Unit coverage for `propose_verify_commit_with` / `propose_verify_commit`.
//!
//! Drives the helper against `MemoryGenerationStore` using mock
//! solver closures / a mock `Solver` impl that returns each of
//! the four possible outcomes (Verified / Violated / Unknown /
//! Err) and asserts:
//!
//! * The candidate lands on the store in each case.
//! * On Verified, `verification_hash` on the committed
//!   generation equals `evidence.evidence_hash()`.
//! * On Violated / Unknown / Err, the candidate is recorded as
//!   `Rejected` and NOT committed (so the current live
//!   generation stays at genesis).
//! * The error variants carry the candidate id.

use std::sync::Mutex;

use security_model_authority::envelope::EnvelopeViolation;
use security_model_authority::{Action, AuthorityEnvelope, AuthoritySet};
use security_model_core::CapabilityId;
use security_model_generation::{
    GenerationId, GenerationStore, MemoryGenerationStore, VerificationStatus,
};
use security_model_generation_verify::{
    GenerationCommit, VerifyAndCommitError, VerifyOptions, propose_verify_commit,
    propose_verify_commit_with,
};
use security_model_verifier::{
    Counterexample, ResourceLimits, Solver, SolverError, SolverIdentity, SolverInput, SolverResult,
    VerificationProperty,
};

// ─── Test doubles ───────────────────────────────────────────────

fn stub_options() -> VerifyOptions {
    VerifyOptions {
        property: VerificationProperty::AuthorityContainment,
        envelope: AuthorityEnvelope::new("agent"),
        delegation_delta: None,
        deny_invariants: Vec::new(),
        policy: None,
        policy_hash: Some("policy-abc".into()),
        limits: ResourceLimits::default(),
        solver_identity: SolverIdentity {
            name: "mock".into(),
            version: "0.1.0".into(),
        },
        model_id: "model-42".into(),
        now: 1_726_500_000,
    }
}

/// One-shot mock — takes the outcome by value on first
/// `check`. Callers construct with the specific
/// `Result<SolverResult, SolverError>` they want; a second
/// `check` would panic (tests only call once). Kept one-shot
/// because `SolverError` doesn't impl `Clone`, so we can't
/// return a copy on repeated calls.
struct MockSolver {
    outcome: Mutex<Option<Result<SolverResult, SolverError>>>,
}

impl MockSolver {
    fn new(outcome: Result<SolverResult, SolverError>) -> Self {
        Self {
            outcome: Mutex::new(Some(outcome)),
        }
    }
}

impl Solver for MockSolver {
    fn check(
        &self,
        _input: &SolverInput,
        _property: &VerificationProperty,
        _limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        self.outcome
            .lock()
            .unwrap()
            .take()
            .expect("MockSolver::check called twice — test bug")
    }

    fn identity(&self) -> String {
        "mock".into()
    }
}

fn violated_counterexample() -> Counterexample {
    Counterexample::Envelope {
        violation: EnvelopeViolation {
            capability: CapabilityId([0x11; 16]),
            action: Action("read".into()),
            resource: "x".into(),
            grant_id_hex: "abcd1234".into(),
        },
    }
}

// ─── Verified path ─────────────────────────────────────────────

#[tokio::test]
async fn verified_outcome_commits_and_returns_evidence_hash() {
    let store = MemoryGenerationStore::new();
    let solver = MockSolver::new(Ok(SolverResult::Verified));
    let GenerationCommit { id, evidence } = propose_verify_commit(
        &store,
        &solver,
        AuthoritySet::new(),
        stub_options(),
    )
    .await
    .expect("verified path must commit");

    // The current live generation is now the committed one, not
    // genesis (id 0).
    assert_eq!(store.current().id, id);
    assert_ne!(id, GenerationId(0));

    // The generation's verification_hash matches evidence.
    let gen = store.get(id).unwrap();
    match gen.verification {
        VerificationStatus::Verified { verification_hash } => {
            assert_eq!(verification_hash, evidence.evidence_hash());
        }
        other => panic!("expected Verified, got {other:?}"),
    }

    // Evidence carried the property + solver identity we passed.
    assert_eq!(evidence.property, VerificationProperty::AuthorityContainment);
    assert_eq!(evidence.solver.name, "mock");
    assert_eq!(evidence.policy_hash.as_deref(), Some("policy-abc"));
    assert_eq!(evidence.model_id, "model-42");
    assert_eq!(evidence.timestamp, 1_726_500_000);
}

// ─── Violated path ─────────────────────────────────────────────

#[tokio::test]
async fn violated_outcome_records_rejected_and_does_not_commit() {
    let store = MemoryGenerationStore::new();
    let cex = violated_counterexample();
    let solver = MockSolver::new(Ok(SolverResult::Violated {
        counterexample: cex.clone(),
    }));
    let err = propose_verify_commit(&store, &solver, AuthoritySet::new(), stub_options())
        .await
        .expect_err("violated path must error");

    let candidate_id = match err {
        VerifyAndCommitError::Violated { candidate, counterexample } => {
            assert_eq!(counterexample, cex);
            candidate
        }
        other => panic!("expected Violated, got {other:?}"),
    };

    // Store holds the candidate as Rejected, not committed.
    assert_eq!(store.current().id, GenerationId(0), "live gen unchanged");
    let gen = store.get(candidate_id).unwrap();
    match gen.verification {
        VerificationStatus::Rejected { reason } => {
            assert!(reason.contains("property violated"), "got {reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
}

// ─── Unknown path (FC-0032 §9 UNKNOWN ≠ Verified) ─────────────

#[tokio::test]
async fn unknown_outcome_records_rejected_and_does_not_commit() {
    let store = MemoryGenerationStore::new();
    let solver = MockSolver::new(Ok(SolverResult::Unknown {
        reason: "timeout after 5s".into(),
    }));
    let err = propose_verify_commit(&store, &solver, AuthoritySet::new(), stub_options())
        .await
        .expect_err("unknown must error");

    let candidate_id = match err {
        VerifyAndCommitError::Unknown { candidate, reason } => {
            assert_eq!(reason, "timeout after 5s");
            candidate
        }
        other => panic!("expected Unknown, got {other:?}"),
    };

    assert_eq!(store.current().id, GenerationId(0));
    let gen = store.get(candidate_id).unwrap();
    match gen.verification {
        VerificationStatus::Rejected { reason } => {
            assert!(reason.contains("solver unknown"), "got {reason}");
            assert!(reason.contains("timeout"), "got {reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
}

// ─── Solver error path ────────────────────────────────────────

#[tokio::test]
async fn solver_error_records_rejected_and_surfaces_candidate() {
    let store = MemoryGenerationStore::new();
    let solver = MockSolver::new(Err(SolverError::Runtime("z3 wasm trapped".into())));
    let err = propose_verify_commit(&store, &solver, AuthoritySet::new(), stub_options())
        .await
        .expect_err("solver error must surface");

    let candidate_id = match err {
        VerifyAndCommitError::Solver { source, candidate } => {
            assert!(matches!(source, SolverError::Runtime(_)));
            candidate
        }
        other => panic!("expected Solver, got {other:?}"),
    };
    assert_eq!(store.current().id, GenerationId(0));
    let gen = store.get(candidate_id).unwrap();
    match gen.verification {
        VerificationStatus::Rejected { reason } => {
            assert!(reason.contains("solver error"), "got {reason}");
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
}

// ─── Async-primitive path ─────────────────────────────────────

#[tokio::test]
async fn async_closure_variant_composes_the_same_way() {
    // Prove the async closure primitive works identically to
    // the Solver-trait wrapper — a caller with an async runner
    // (WasmosZ3Runner::run_async) plugs into this signature.
    let store = MemoryGenerationStore::new();
    let GenerationCommit { id, evidence } = propose_verify_commit_with(
        &store,
        AuthoritySet::new(),
        stub_options(),
        |_input, _property, _limits| async move {
            Ok::<_, SolverError>(SolverResult::Verified)
        },
    )
    .await
    .expect("async closure verified path");

    assert_eq!(store.current().id, id);
    let gen = store.get(id).unwrap();
    match gen.verification {
        VerificationStatus::Verified { verification_hash } => {
            assert_eq!(verification_hash, evidence.evidence_hash());
        }
        other => panic!("expected Verified, got {other:?}"),
    }
}

// ─── Idempotency + audit trail ────────────────────────────────

#[tokio::test]
async fn two_verified_commits_advance_the_live_generation() {
    // Sequential propose→verify→commits should each advance
    // the live generation exactly once.
    let store = MemoryGenerationStore::new();
    let opts = stub_options();
    let first = propose_verify_commit_with(
        &store,
        AuthoritySet::new(),
        opts.clone(),
        |_i, _p, _l| async move { Ok::<_, SolverError>(SolverResult::Verified) },
    )
    .await
    .expect("first verified");
    let second = propose_verify_commit_with(
        &store,
        AuthoritySet::new(),
        opts,
        |_i, _p, _l| async move { Ok::<_, SolverError>(SolverResult::Verified) },
    )
    .await
    .expect("second verified");

    assert_ne!(first.id, second.id);
    assert_eq!(store.current().id, second.id);
    // History: genesis (0), first, second — 3 entries.
    let all = store.all();
    assert_eq!(all.len(), 3);
}

#[tokio::test]
async fn rejection_leaves_current_at_genesis_but_records_candidate() {
    // Even a rejected candidate must be visible on the store
    // for audit — §17 says "not authoritative", not "not
    // recorded".
    let store = MemoryGenerationStore::new();
    let solver = MockSolver::new(Ok(SolverResult::Unknown {
        reason: "insufficient fuel".into(),
    }));
    let _err = propose_verify_commit(&store, &solver, AuthoritySet::new(), stub_options())
        .await
        .expect_err("unknown must error");

    assert_eq!(store.current().id, GenerationId(0));
    // Genesis + one rejected candidate.
    assert_eq!(store.all().len(), 2);
}
