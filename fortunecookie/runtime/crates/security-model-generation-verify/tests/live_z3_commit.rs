//! Live-Z3 end-to-end test for `propose_verify_commit_with`.
//!
//! Drives the propose→verify→commit path through a real
//! `~/git/z3-wasm/dist/z3-cli.component.wasm` — via
//! `WasmosZ3Runner::run_async`, encoded through Phase 4b's
//! encoder, decoded back into a `SolverResult`. Gated behind
//! the `live-z3` cargo feature and skips itself when the wasm
//! component isn't on disk (matches the pattern in
//! `security-model-verifier-z3-wasmos/tests/live_z3.rs`).
//!
//! Run with:
//! ```sh
//! cargo test -p security-model-generation-verify --features live-z3
//! ```

#![cfg(feature = "live-z3")]

use std::sync::Arc;
use std::time::Duration;

use security_model_authority::{
    AuthorityEnvelope, AuthoritySet, EnvelopeRule, PrincipalSelector,
    action::ActionSet,
    grant::GrantBuilder,
    provenance::{Provenance, ProvenanceOrigin},
    resource::{ResourcePattern, ResourceSelector},
    validity::ValidityInterval,
    DelegationPolicy,
};
use security_model_core::{CapabilityId, ENTITY_ID_LEN};
use security_model_generation::{GenerationId, GenerationStore, MemoryGenerationStore, VerificationStatus};
use security_model_generation_verify::{
    GenerationCommit, VerifyAndCommitError, VerifyOptions, propose_verify_commit_with,
};
use security_model_verifier::{
    ResourceLimits, SolverError, SolverIdentity, SolverResult, VerificationProperty,
    compile_solver_input,
};
use security_model_verifier_z3_wasmos::{
    WasmosZ3Config, WasmosZ3Runner, decode_output, encode_solver_input,
};
use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

// ─── shared fixtures ───────────────────────────────────────────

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
            ProvenanceOrigin::MachineRoot {
                machine_id: "m".into(),
            },
            0,
        ))
        .build()
        .unwrap()
}

fn envelope_allowing(cap: CapabilityId, resource: ResourcePattern) -> AuthorityEnvelope {
    let mut env = AuthorityEnvelope::new("agent");
    env.allow.push(EnvelopeRule {
        capability: cap,
        actions: ActionSet::from_iter_impl(["read"]),
        resources: ResourceSelector::single(resource),
    });
    env
}

/// Build the async runner OR return None to skip. Mirrors
/// `security-model-verifier-z3-wasmos/tests/live_z3.rs`.
async fn build_runner() -> Option<WasmosZ3Runner> {
    let cfg = WasmosZ3Config::default();
    if !cfg.component_path.exists() {
        eprintln!(
            "note: skipping live z3 commit test — {} not present",
            cfg.component_path.display()
        );
        return None;
    }
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("build wasmtime v48 runtime");
    let runtime: Arc<dyn Runtime> = Arc::new(runtime);
    Some(WasmosZ3Runner::new(runtime, cfg))
}

fn base_opts(envelope: AuthorityEnvelope) -> VerifyOptions {
    VerifyOptions {
        property: VerificationProperty::AuthorityContainment,
        envelope,
        delegation_delta: None,
        deny_invariants: Vec::new(),
        policy: None,
        policy_hash: Some("live-z3-test".into()),
        limits: ResourceLimits::default(),
        solver_identity: SolverIdentity {
            name: "z3-wasm".into(),
            version: "live".into(),
        },
        model_id: "live-model".into(),
        now: 1_726_500_000,
    }
}

/// Build the async check closure that plugs `WasmosZ3Runner`
/// into `propose_verify_commit_with`. Encapsulates the encode
/// → run_async → decode pipeline the raw `live_z3.rs` test
/// already uses.
async fn run_z3(
    runner: &WasmosZ3Runner,
    input: security_model_verifier::SolverInput,
    property: VerificationProperty,
    _limits: ResourceLimits,
) -> Result<SolverResult, SolverError> {
    let encoded = encode_solver_input(&input, &property)
        .map_err(|e| SolverError::IllFormed(format!("encode: {e:?}")))?;
    let raw = runner
        .run_async(&encoded.script, Duration::from_secs(30))
        .await
        .map_err(|e| SolverError::Runtime(format!("run_async: {e:?}")))?;
    decode_output(&raw, &encoded.metadata)
        .map_err(|e| SolverError::Runtime(format!("decode: {e:?}. raw: {raw}")))
}

// ─── Golden path ───────────────────────────────────────────────

#[tokio::test]
async fn live_z3_verified_v1_commits_generation() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();

    // V1 case the reference solver also decides Verified: grant
    // for `cap:read x`, envelope allows `cap:read x`.
    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let opts = base_opts(envelope_allowing(cap(0x11), ResourcePattern::exact("x")));

    let GenerationCommit { id, evidence } = propose_verify_commit_with(
        &store,
        authority,
        opts,
        |input, property, limits| run_z3(&runner, input, property, limits),
    )
    .await
    .expect("live z3 must decide Verified on a subset V1 case");

    // Live generation advanced to the committed one.
    assert_eq!(store.current().id, id);
    assert_ne!(id, GenerationId(0));

    // Evidence hash is what the store stamped.
    let gen = store.get(id).unwrap();
    match gen.verification {
        VerificationStatus::Verified { verification_hash } => {
            assert_eq!(verification_hash, evidence.evidence_hash());
        }
        other => panic!("expected Verified, got {other:?}"),
    }
    // Solver identity flowed into the evidence.
    assert_eq!(evidence.solver.name, "z3-wasm");
    assert_eq!(evidence.solver_result, SolverResult::Verified);
}

// ─── Violated path — real z3 says the property fails ─────────

#[tokio::test]
async fn live_z3_violated_v1_records_rejected_and_leaves_current_at_genesis() {
    let Some(runner) = build_runner().await else {
        return;
    };
    let store = MemoryGenerationStore::new();

    // V1 violated: grant for `cap:read x`, empty envelope →
    // active authority escapes.
    let grant = read_grant(0x11, ResourcePattern::exact("x"));
    let authority = AuthoritySet::from_iter_canonical([grant]);
    let opts = base_opts(AuthorityEnvelope::new("agent"));

    let err = propose_verify_commit_with(
        &store,
        authority,
        opts,
        |input, property, limits| run_z3(&runner, input, property, limits),
    )
    .await
    .expect_err("live z3 must decide Violated on a V1 escape");

    let candidate_id = match err {
        VerifyAndCommitError::Violated { candidate, .. } => candidate,
        other => panic!("expected Violated, got {other:?}"),
    };

    // Store didn't commit — live generation still genesis.
    assert_eq!(store.current().id, GenerationId(0));

    // Candidate exists on the store, in Rejected.
    let gen = store.get(candidate_id).unwrap();
    assert!(matches!(gen.verification, VerificationStatus::Rejected { .. }));
}

// ─── Sanity: encoding failure surfaces as SolverError::IllFormed ─

#[tokio::test]
async fn live_z3_bare_encode_of_v1_case_round_trips() {
    // Not a commit-path test — just confirms the raw pipeline
    // used inside run_z3 works end-to-end against the real
    // wasm, so a failure in commit path can be blamed on the
    // glue rather than the underlying encoder.
    let Some(runner) = build_runner().await else {
        return;
    };
    let g = read_grant(0x11, ResourcePattern::exact("x"));
    let input = compile_solver_input(
        AuthoritySet::from_iter_canonical([g]),
        envelope_allowing(cap(0x11), ResourcePattern::exact("x")),
        None,
        Vec::new(),
        None,
    )
    .unwrap();
    let encoded = encode_solver_input(&input, &VerificationProperty::AuthorityContainment)
        .expect("encode");
    let raw = runner
        .run_async(&encoded.script, Duration::from_secs(30))
        .await
        .expect("run z3");
    let decoded = decode_output(&raw, &encoded.metadata).expect("decode");
    assert_eq!(decoded, SolverResult::Verified, "raw z3 output was: {raw}");
}
