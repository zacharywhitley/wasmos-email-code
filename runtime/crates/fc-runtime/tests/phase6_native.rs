//! Integration tests for the FC-0018 v0.2 Phase 6 role wiring on the
//! native [`fc_runtime::Executor`].
//!
//! These tests exercise the per-role parity story with
//! [`fc_runtime_wasmtime::WasmtimeExecutor`]:
//!
//! * `single_produce_closure_round_trips_into_produced_attributes` — a
//!   registered [`ComponentBehaviour::Produce`] closure's output lands
//!   on [`RuntimeResult::produced_attributes`]. Framing attributes are
//!   surfaced to the closure through [`HostCtx`] but are not leaked
//!   onto [`RuntimeResult::attributes`], which stays empty post
//!   wave-13 (mirrors [`fc_runtime_wasmtime::WasmtimeExecutor`]).
//! * `single_explain_closure_round_trips_into_explanations` — an
//!   [`ComponentBehaviour::Explain`] closure's [`Explanation`] appends
//!   to [`RuntimeResult::explanations`] (in addition to collapsing into
//!   [`RuntimeResult::explanation`] for backward compat).
//! * `single_delegate_closure_round_trips_into_delegations` — a
//!   [`ComponentBehaviour::Delegate`] closure's `Ok(DelegationResult)`
//!   appends to [`RuntimeResult::delegations`] without disturbing the
//!   aggregated [`Decision`].
//! * `single_authorize_closure_round_trips_into_grants` — an
//!   [`ComponentBehaviour::Authorize`] closure's `AuthorizeOutput::Ok`
//!   grants land on [`RuntimeResult::grants`].
//! * `multi_produce_first_writer_wins` — FC-0018 v0.2's
//!   first-writer-wins rule for [`RuntimeResult::produced_attributes`].
//! * `advisory_delegate_error_does_not_change_decision` — a
//!   [`ComponentBehaviour::Delegate`] closure returning
//!   `Err(explanation)` appends the rationale to
//!   [`RuntimeResult::explanations`] and leaves the aggregated
//!   [`Decision`] alone (mirrors the wasmtime executor's
//!   advisory-failure contract).
//!
//! The cross-executor equivalence test (native vs. wasmtime) is
//! deferred — constructing a wasmtime guest bundle that mirrors these
//! Rust closures via `Phase6GuestBuilder` is disproportionate to the
//! parity assertion this file already lands. See the integration
//! backlog for the follow-on.

use std::collections::BTreeMap;

use fc_broker::{Constraint, InterfaceId, RequestedGrant};
use fc_context::{
    Attribute, AttributeValue, Attributes, Decision, DenyReason, Explanation,
    ExplanationDetail, Severity,
};
use fc_manifest::{
    ComponentDecl, ComponentRole, ComponentSource, Manifest, Principal, MANIFEST_VERSION,
};
use fc_runtime::{
    AuthorizeOutput, ComponentBehaviour, ComponentRegistry, ConfigOverride,
    DelegationResult, Executor, ExecutorError, ScopeHint,
};
use fc_testing::{build_signed_envelope, StubSigner};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn test_issuer_principal() -> Principal {
    Principal::DidWeb("auth.example.com".into())
}

fn test_signer_principal() -> Principal {
    Principal::DidWeb("signer.example.com".into())
}

fn comp_decl(
    bytes_seed: &str,
    name: &str,
    role: ComponentRole,
    provides: &[&str],
    consumes: &[&str],
) -> (ComponentDecl, Vec<u8>) {
    let bytes = bytes_seed.as_bytes().to_vec();
    let id = fc_artifact::component_id(&bytes);
    let decl = ComponentDecl {
        id,
        name: name.into(),
        role,
        source: ComponentSource::Embedded,
        imports: Vec::new(),
        provides: provides.iter().map(|s| s.to_string()).collect(),
        consumes: consumes.iter().map(|s| s.to_string()).collect(),
        config: BTreeMap::new(),
    };
    (decl, bytes)
}

fn manifest(components: Vec<ComponentDecl>) -> Manifest {
    Manifest {
        version: MANIFEST_VERSION,
        issuer: test_issuer_principal(),
        issued: 1_800_000_000,
        not_before: None,
        expires: Some(1_800_003_600),
        nonce: None,
        components,
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
    }
}

fn setup_verification(
    m: Manifest,
    bag: BTreeMap<[u8; 32], Vec<u8>>,
) -> fc_verify::Verification {
    let signer = StubSigner::ed25519(test_signer_principal());
    let (envelope_bytes, _) = build_signed_envelope(&m, bag, &signer).expect("issue");
    let verifier = fc_verify::Verifier::builder()
        .trusted_signer(test_signer_principal())
        .now(1_800_000_100)
        .build()
        .unwrap();
    verifier.verify(&envelope_bytes).expect("verify")
}

fn attrs_one(key: &str, value: AttributeValue) -> Attributes {
    Attributes {
        entries: vec![Attribute {
            key: key.to_string(),
            value,
        }],
    }
}

fn requested_grant(iface: &str) -> RequestedGrant {
    RequestedGrant {
        component: [0; fc_broker::COOKIE_ID_LEN],
        interface: InterfaceId::new("wasi", iface, "types", "0.2.3"),
        resource: Some("/tmp".into()),
        operations: vec!["read".into()],
        constraints: vec![Constraint::BooleanValue("fc.fs.read-only".into(), true)],
        expires_at: Some(1_800_003_600),
    }
}

fn allowing_verify() -> ComponentBehaviour {
    ComponentBehaviour::Verify(Box::new(|_ctx| Decision::Allow))
}

fn delegation_result_stub() -> DelegationResult {
    DelegationResult {
        permitted_signers: vec![Principal::DidWeb("child.example.com".into())],
        permitted_constraint_additions: vec![Constraint::BooleanValue(
            "fc.fs.read-only".into(),
            true,
        )],
        permitted_depth: 1,
        permitted_scope_hints: vec![ScopeHint::SameHost],
        additional_components: Vec::new(),
        config_overrides: vec![ConfigOverride {
            component: "child-verify".into(),
            key: "fc.attenuation.tighten".into(),
            value: AttributeValue::Boolean(true),
        }],
        expires_at: Some(1_800_002_000),
    }
}

// ---------------------------------------------------------------------------
// single_produce_closure_round_trips_into_produced_attributes
// ---------------------------------------------------------------------------

#[test]
// Reads the deprecated `RuntimeResult.attributes` field to guard the
// wave-15 invariant that the flat bag stays empty. Migrating to
// `produced_attributes` would drop the regression coverage.
#[allow(deprecated)]
fn single_produce_closure_round_trips_into_produced_attributes() {
    // producer("token") sits ahead of a trivially-allowing verify so
    // the run reaches the aggregation surface with a real decision.
    let (p_decl, p_bytes) = comp_decl(
        "prod-token",
        "prod",
        ComponentRole::Produce,
        &["token"],
        &[],
    );
    let (v_decl, v_bytes) = comp_decl(
        "verify-any",
        "verify",
        ComponentRole::Verify,
        &[],
        &["token"],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(p_decl.id, p_bytes);
    bytes_bag.insert(v_decl.id, v_bytes);
    let m = manifest(vec![p_decl.clone(), v_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(
        p_decl.id,
        ComponentBehaviour::Produce(Box::new(|_ctx| {
            attrs_one("token", AttributeValue::String("t42".into()))
        })),
    );
    reg.register(v_decl.id, allowing_verify());

    // -----------------------------------------------------------------
    // Per-role surface — execute_produce round-trips the closure's
    // output verbatim.
    // -----------------------------------------------------------------
    let per_role = Executor::new()
        .execute_produce(&ver, &reg, &p_decl)
        .expect("execute_produce")
        .expect("closure fired");
    assert_eq!(per_role.len(), 1);
    assert_eq!(per_role[0].key, "token");
    assert_eq!(per_role[0].value, AttributeValue::String("t42".into()));

    // -----------------------------------------------------------------
    // Full pipeline — the aggregation surface carries the same
    // attribute.
    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    let token = out
        .produced_attributes
        .iter()
        .find(|a| a.key == "token")
        .expect("produced_attributes has token");
    assert_eq!(token.value, AttributeValue::String("t42".into()));
    // The flat attributes surface is always empty post wave-13 —
    // framing attributes reach guests through `HostCtx` and producer
    // outputs land on `produced_attributes`, mirroring the wasmtime
    // executor's contract.
    assert!(
        out.attributes.entries.is_empty(),
        "flat attributes bag is always empty post wave-13",
    );
}

// ---------------------------------------------------------------------------
// single_explain_closure_round_trips_into_explanations
// ---------------------------------------------------------------------------

#[test]
fn single_explain_closure_round_trips_into_explanations() {
    let (v_decl, v_bytes) = comp_decl(
        "verify-any",
        "verify",
        ComponentRole::Verify,
        &[],
        &[],
    );
    let (e_decl, e_bytes) = comp_decl(
        "explain",
        "explainer",
        ComponentRole::Explain,
        &[],
        &[],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(v_decl.id, v_bytes);
    bytes_bag.insert(e_decl.id, e_bytes);
    let m = manifest(vec![v_decl.clone(), e_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(v_decl.id, allowing_verify());
    reg.register(
        e_decl.id,
        ComponentBehaviour::Explain(Box::new(|ctx| Explanation {
            summary: "cookie observed".into(),
            details: vec![ExplanationDetail {
                component: ctx.self_name().to_string(),
                severity: Severity::Info,
                message: "hello".into(),
            }],
        })),
    );

    // Per-role surface.
    let per_role = Executor::new()
        .execute_explain(&ver, &reg, &e_decl)
        .expect("execute_explain")
        .expect("closure fired");
    assert_eq!(per_role.summary, "cookie observed");
    assert_eq!(per_role.details.len(), 1);
    assert_eq!(per_role.details[0].component, "explainer");

    // Full pipeline — the aggregation surface AND the flat collapse
    // both carry the explanation.
    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert_eq!(
        out.explanations.len(),
        1,
        "one per-guest explanation appended",
    );
    assert_eq!(out.explanations[0].summary, "cookie observed");
    let flat = out.explanation.expect("collapsed explanation present");
    assert!(flat.summary.contains("cookie observed"));
}

// ---------------------------------------------------------------------------
// single_delegate_closure_round_trips_into_delegations
// ---------------------------------------------------------------------------

#[test]
fn single_delegate_closure_round_trips_into_delegations() {
    let (v_decl, v_bytes) = comp_decl(
        "verify-any",
        "verify",
        ComponentRole::Verify,
        &[],
        &[],
    );
    let (d_decl, d_bytes) = comp_decl(
        "delegate",
        "delegator",
        ComponentRole::Delegate,
        &[],
        &[],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(v_decl.id, v_bytes);
    bytes_bag.insert(d_decl.id, d_bytes);
    let m = manifest(vec![v_decl.clone(), d_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(v_decl.id, allowing_verify());
    reg.register(
        d_decl.id,
        ComponentBehaviour::Delegate(Box::new(|_ctx| Ok(delegation_result_stub()))),
    );

    // Per-role surface.
    let per_role = Executor::new()
        .execute_delegate(&ver, &reg, &d_decl)
        .expect("execute_delegate")
        .expect("closure fired");
    assert_eq!(per_role, delegation_result_stub());

    // Full pipeline.
    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert_eq!(out.delegations.len(), 1, "one delegation observed");
    assert_eq!(out.delegations[0], delegation_result_stub());
    // A pure Ok(delegate) run leaves the advisory diagnostic surface
    // empty.
    assert!(
        out.explanations.is_empty(),
        "Ok(delegate) does not append to explanations",
    );
}

// ---------------------------------------------------------------------------
// single_authorize_closure_round_trips_into_grants
// ---------------------------------------------------------------------------

#[test]
fn single_authorize_closure_round_trips_into_grants() {
    let (a_decl, a_bytes) = comp_decl(
        "authz",
        "authorize",
        ComponentRole::Authorize,
        &[],
        &[],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(a_decl.id, a_bytes);
    let m = manifest(vec![a_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(
        a_decl.id,
        ComponentBehaviour::Authorize(Box::new(|_ctx| {
            AuthorizeOutput::Ok(vec![requested_grant("filesystem")])
        })),
    );

    // Per-role surface.
    let per_role = Executor::new()
        .execute_authorize(&ver, &reg, &a_decl)
        .expect("execute_authorize")
        .expect("closure fired");
    assert_eq!(per_role.len(), 1);
    assert_eq!(per_role[0].interface.canonical(), "wasi:filesystem/types@0.2.3");

    // Full pipeline.
    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow);
    assert_eq!(out.grants.len(), 1);
    assert_eq!(
        out.grants[0].interface.canonical(),
        "wasi:filesystem/types@0.2.3",
    );
}

// ---------------------------------------------------------------------------
// multi_produce_first_writer_wins
// ---------------------------------------------------------------------------

#[test]
// Reads the deprecated `RuntimeResult.attributes` field to guard the
// wave-15 empty-bag invariant alongside the first-writer-wins check
// on `produced_attributes`.
#[allow(deprecated)]
fn multi_produce_first_writer_wins() {
    // Two producers whose provides lists diverge (so the graph build
    // accepts both) both emit an attribute keyed "shared". The
    // aggregation surface follows FC-0018 v0.2's first-writer-wins
    // rule: the earlier producer's value survives on
    // produced_attributes and the later producer's write is silently
    // dropped.
    let (p1_decl, p1_bytes) = comp_decl(
        "prod-a",
        "p1",
        ComponentRole::Produce,
        &["alpha"],
        &[],
    );
    let (p2_decl, p2_bytes) = comp_decl(
        "prod-b",
        "p2",
        ComponentRole::Produce,
        &["beta"],
        &[],
    );
    let (v_decl, v_bytes) = comp_decl(
        "verify-any",
        "verify",
        ComponentRole::Verify,
        &[],
        &["alpha", "beta"],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(p1_decl.id, p1_bytes);
    bytes_bag.insert(p2_decl.id, p2_bytes);
    bytes_bag.insert(v_decl.id, v_bytes);
    let m = manifest(vec![p1_decl.clone(), p2_decl.clone(), v_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    // p1 emits both alpha=1 (its declared provides) AND shared=1.
    reg.register(
        p1_decl.id,
        ComponentBehaviour::Produce(Box::new(|_| Attributes {
            entries: vec![
                Attribute {
                    key: "alpha".into(),
                    value: AttributeValue::Integer(1),
                },
                Attribute {
                    key: "shared".into(),
                    value: AttributeValue::Integer(1),
                },
            ],
        })),
    );
    // p2 emits beta=2 AND shared=2 — the second write to shared is
    // silently dropped under FC-0018 v0.2 first-writer-wins.
    reg.register(
        p2_decl.id,
        ComponentBehaviour::Produce(Box::new(|_| Attributes {
            entries: vec![
                Attribute {
                    key: "beta".into(),
                    value: AttributeValue::Integer(2),
                },
                Attribute {
                    key: "shared".into(),
                    value: AttributeValue::Integer(2),
                },
            ],
        })),
    );
    reg.register(v_decl.id, allowing_verify());

    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow);

    // produced_attributes: one entry per distinct key.
    let shared_entries: Vec<_> = out
        .produced_attributes
        .iter()
        .filter(|a| a.key == "shared")
        .collect();
    assert_eq!(shared_entries.len(), 1, "duplicate shared key dropped");
    assert_eq!(shared_entries[0].value, AttributeValue::Integer(1));

    // Distinct-key entries survive verbatim.
    let alpha = out
        .produced_attributes
        .iter()
        .find(|a| a.key == "alpha")
        .expect("alpha present");
    assert_eq!(alpha.value, AttributeValue::Integer(1));
    let beta = out
        .produced_attributes
        .iter()
        .find(|a| a.key == "beta")
        .expect("beta present");
    assert_eq!(beta.value, AttributeValue::Integer(2));

    // The flat attributes surface is always empty post wave-13 —
    // producer outputs land only on `produced_attributes`. The
    // internal bag still applies first-writer-wins for downstream
    // `HostCtx::get` reads, but that surface is not observable on
    // the runtime result.
    assert!(
        out.attributes.entries.is_empty(),
        "flat attributes bag is always empty post wave-13",
    );
}

// ---------------------------------------------------------------------------
// advisory_delegate_error_does_not_change_decision
// ---------------------------------------------------------------------------

#[test]
fn advisory_delegate_error_does_not_change_decision() {
    // A verify that grants Allow plus a delegate whose closure returns
    // Err(explanation). The advisory failure appends the explanation
    // to RuntimeResult.explanations without disturbing the aggregated
    // Decision — mirrors the wasmtime executor's advisory-failure
    // contract (FC-0018 § Advisory failures).
    let (v_decl, v_bytes) = comp_decl(
        "verify-any",
        "verify",
        ComponentRole::Verify,
        &[],
        &[],
    );
    let (d_decl, d_bytes) = comp_decl(
        "delegate",
        "delegator",
        ComponentRole::Delegate,
        &[],
        &[],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(v_decl.id, v_bytes);
    bytes_bag.insert(d_decl.id, d_bytes);
    let m = manifest(vec![v_decl.clone(), d_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(v_decl.id, allowing_verify());
    reg.register(
        d_decl.id,
        ComponentBehaviour::Delegate(Box::new(|_ctx| {
            Err(Explanation {
                summary: "attenuation refused".into(),
                details: vec![ExplanationDetail {
                    component: "delegator".into(),
                    severity: Severity::Warning,
                    message: "cannot narrow scope".into(),
                }],
            })
        })),
    );

    // Per-role surface — Err propagates as GuestExplanation.
    let per_role_err = Executor::new()
        .execute_delegate(&ver, &reg, &d_decl)
        .unwrap_err();
    match per_role_err {
        ExecutorError::GuestExplanation(exp) => {
            assert_eq!(exp.summary, "attenuation refused");
            assert_eq!(exp.details.len(), 1);
        }
        other => panic!("expected GuestExplanation, got {other:?}"),
    }

    // Full pipeline — Decision unaffected, explanation appended.
    let out = Executor::new().execute(&ver, &reg).expect("execute");
    assert_eq!(out.decision, Decision::Allow, "advisory failure leaves Decision alone");
    assert!(out.delegations.is_empty(), "Err(delegate) does not append to delegations");
    assert_eq!(
        out.explanations.len(),
        1,
        "advisory Err appended to explanations",
    );
    assert_eq!(out.explanations[0].summary, "attenuation refused");
}

// ---------------------------------------------------------------------------
// advisory_failure_survives_denied_verify
// ---------------------------------------------------------------------------

#[test]
fn advisory_failure_still_populates_on_deny() {
    // A verifying component that denies and a delegate that fires an
    // advisory error. The Deny does not suppress the advisory surface
    // — explanations still receives the delegate's rationale, and the
    // aggregated Decision stays Deny (not upgraded, not downgraded by
    // the advisory failure).
    let (v_decl, v_bytes) = comp_decl(
        "verify-deny",
        "verify",
        ComponentRole::Verify,
        &[],
        &[],
    );
    let (d_decl, d_bytes) = comp_decl(
        "delegate",
        "delegator",
        ComponentRole::Delegate,
        &[],
        &[],
    );
    let mut bytes_bag = BTreeMap::new();
    bytes_bag.insert(v_decl.id, v_bytes);
    bytes_bag.insert(d_decl.id, d_bytes);
    let m = manifest(vec![v_decl.clone(), d_decl.clone()]);
    let ver = setup_verification(m, bytes_bag);

    let mut reg = ComponentRegistry::new();
    reg.register(
        v_decl.id,
        ComponentBehaviour::Verify(Box::new(|_ctx| {
            Decision::Deny(DenyReason {
                code: "fc.test.no".into(),
                message: "denied".into(),
            })
        })),
    );
    reg.register(
        d_decl.id,
        ComponentBehaviour::Delegate(Box::new(|_ctx| {
            Err(Explanation {
                summary: "delegate advisory".into(),
                details: vec![],
            })
        })),
    );

    let out = Executor::new().execute(&ver, &reg).expect("execute");
    match &out.decision {
        Decision::Deny(reason) => assert_eq!(reason.code, "fc.test.no"),
        other => panic!("expected Deny, got {other:?}"),
    }
    assert_eq!(out.explanations.len(), 1);
    assert_eq!(out.explanations[0].summary, "delegate advisory");
}
