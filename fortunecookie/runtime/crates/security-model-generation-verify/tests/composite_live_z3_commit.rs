//! Live-Z3 end-to-end test for the composite pattern
//! (reference-first, Z3-on-Unknown) through
//! `propose_verify_commit_with`.
//!
//! Complements `tests/composite_commit.rs` (mock-secondary,
//! runs by default) and `tests/live_z3_commit.rs` (raw-Z3,
//! no composite). This file exercises the production wiring:
//! `ReferenceSolver` as the sync primary +
//! `security_model_verifier_z3_wasmos::composite_check_with_z3`
//! as the async check-closure driving the real
//! `~/git/z3-wasm/dist/z3-cli.component.wasm` on the escalation
//! path.
//!
//! Run with:
//! ```sh
//! cargo test -p security-model-generation-verify --features live-z3
//! ```
//!
//! Self-skips (returns early with a note on stderr) when the z3
//! component isn't on disk — matches the pattern in
//! `security-model-verifier-z3-wasmos/tests/live_z3.rs`.

#![cfg(feature = "live-z3")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
    GenerationCommit, VerifyAndCommitError, VerifyOptions, propose_verify_commit_with,
};
use security_model_verifier::{
    ReferenceSolver, ResourceLimits, Solver, SolverError, SolverIdentity, SolverInput,
    SolverResult, VerificationProperty,
};
use security_model_verifier_z3_wasmos::{
    DEFAULT_Z3_TIMEOUT, WasmosZ3Config, WasmosZ3Runner, composite_check_with_z3,
};
use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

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
        policy_hash: Some("composite-live-z3-policy".into()),
        limits: ResourceLimits::default(),
        solver_identity: SolverIdentity {
            name: "composite(reference→z3-wasm)".into(),
            version: "live".into(),
        },
        model_id: "composite-live-z3-model".into(),
        now: 1_726_500_000,
    }
}

async fn build_runner() -> Option<WasmosZ3Runner> {
    let cfg = WasmosZ3Config::default();
    if !cfg.component_path.exists() {
        eprintln!(
            "note: skipping live composite z3 test — {} not present",
            cfg.component_path.display()
        );
        return None;
    }
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("build wasmtime v48 runtime");
    let runtime: Arc<dyn Runtime> = Arc::new(runtime);
    Some(WasmosZ3Runner::new(runtime, cfg))
}

/// [`ReferenceSolver`] wrapper that also counts how many times
/// its `check` was invoked. Lets the fast-path tests prove the
/// primary was called exactly once (composite doesn't double-call).
struct CountingReference {
    inner: ReferenceSolver,
    calls: AtomicUsize,
}

impl CountingReference {
    fn new() -> Self {
        Self {
            inner: ReferenceSolver::new(),
            calls: AtomicUsize::new(0),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Solver for CountingReference {
    fn identity(&self) -> String {
        format!("counting({})", self.inner.identity())
    }
    fn check(
        &self,
        input: &SolverInput,
        property: &VerificationProperty,
        limits: &ResourceLimits,
    ) -> Result<SolverResult, SolverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.check(input, property, limits)
    }
}

// ─── Reference-fast-path: exact V1 verified ───────────────────

/// Reference decides V1 `Verified` on an exact-resource match.
/// Composite MUST NOT invoke Z3. Commit succeeds; the live gen
/// advances; evidence identity carries the composite name so an
/// auditor sees which composition was in play.
#[tokio::test]
async fn composite_reference_verified_skips_z3_and_commits() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();
    let reference = CountingReference::new();

    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = envelope_allowing(cap(0x11), ResourcePattern::exact("x"));

    let GenerationCommit { id, .. } = propose_verify_commit_with(
        &store,
        authority,
        base_opts(envelope),
        |input, property, limits| {
            composite_check_with_z3(
                &reference,
                &runner,
                input,
                property,
                limits,
                DEFAULT_Z3_TIMEOUT,
            )
        },
    )
    .await
    .expect("reference-verified fast-path must commit through composite");

    assert_eq!(store.current().id, id, "live gen advanced");
    assert_ne!(id, GenerationId(0));
    assert_eq!(
        reference.calls(),
        1,
        "reference called exactly once (composite did not double-call on fast-path)"
    );
}

// ─── Reference-fast-path: V1 violated ─────────────────────────

/// Reference decides V1 `Violated` on an escape (grant exists,
/// envelope forbids). Composite MUST NOT invoke Z3. Candidate
/// lands as Rejected; live gen unchanged.
#[tokio::test]
async fn composite_reference_violated_skips_z3_and_does_not_commit() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();
    let reference = CountingReference::new();

    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = AuthorityEnvelope::new("agent"); // empty envelope → escape

    let err = propose_verify_commit_with(
        &store,
        authority,
        base_opts(envelope),
        |input, property, limits| {
            composite_check_with_z3(
                &reference,
                &runner,
                input,
                property,
                limits,
                DEFAULT_Z3_TIMEOUT,
            )
        },
    )
    .await
    .expect_err("reference-violated fast-path must error");

    let candidate_id = match err {
        VerifyAndCommitError::Violated { candidate, .. } => candidate,
        other => panic!("expected Violated, got {other:?}"),
    };
    assert_eq!(reference.calls(), 1);
    assert_eq!(store.current().id, GenerationId(0), "live gen unchanged");
    let gen = store.get(candidate_id).unwrap();
    assert!(matches!(gen.verification, VerificationStatus::Rejected { .. }));
}

// ─── Escalation: reference Unknown → real z3 decides ──────────

/// Reference returns `Unknown` on a glob-resource V1 case; the
/// composite escalates to real Z3, which decides `Verified` on
/// the subset case. Commit succeeds; live gen advances.
#[tokio::test]
async fn composite_reference_unknown_escalates_to_live_z3_verified() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();
    let reference = CountingReference::new();

    // Grant + envelope both cover `/x` (envelope's exact match is a
    // subset of the grant's glob). Reference's direct-match check
    // can't reason about globs → Unknown → z3 escalation → Z3
    // proves the containment holds.
    let grant = read_grant(0x11, ResourcePattern::glob("/x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = envelope_allowing(cap(0x11), ResourcePattern::exact("/x"));

    let GenerationCommit { id, evidence } = propose_verify_commit_with(
        &store,
        authority,
        base_opts(envelope),
        |input, property, limits| {
            composite_check_with_z3(
                &reference,
                &runner,
                input,
                property,
                limits,
                DEFAULT_Z3_TIMEOUT,
            )
        },
    )
    .await
    .expect("escalation to live z3 must decide Verified on subset case");

    assert_eq!(store.current().id, id, "live gen advanced");
    assert_eq!(reference.calls(), 1, "reference called once, then escalated");
    assert_eq!(evidence.solver_result, SolverResult::Verified);
}

// ─── Escalation: reference Unknown → real z3 says Violated ────

/// Reference returns `Unknown` on a glob-resource V1 case; real
/// Z3 decides `Violated` (grant covers `/**` but envelope is
/// empty, so `/x` escapes). Composite surfaces the
/// counterexample; candidate lands Rejected; live gen unchanged.
#[tokio::test]
async fn composite_reference_unknown_escalates_to_live_z3_violated() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();
    let reference = CountingReference::new();

    let grant = read_grant(0x11, ResourcePattern::glob("/**"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let envelope = AuthorityEnvelope::new("agent"); // empty envelope

    let err = propose_verify_commit_with(
        &store,
        authority,
        base_opts(envelope),
        |input, property, limits| {
            composite_check_with_z3(
                &reference,
                &runner,
                input,
                property,
                limits,
                Duration::from_secs(30),
            )
        },
    )
    .await
    .expect_err("escalation to live z3 must decide Violated");

    let candidate_id = match err {
        VerifyAndCommitError::Violated { candidate, .. } => candidate,
        other => panic!("expected Violated, got {other:?}"),
    };
    assert_eq!(reference.calls(), 1);
    assert_eq!(store.current().id, GenerationId(0));
    let gen = store.get(candidate_id).unwrap();
    assert!(matches!(gen.verification, VerificationStatus::Rejected { .. }));
}
