//! FC-0031 §46 Required V1 Invariants — mechanical test suite.
//!
//! One test per invariant. The test name maps 1:1 to the spec §46
//! label so a CI failure points at the exact clause. Every test
//! composes only public APIs from the substrate + integration
//! crates FC-0031 §43 defines; no crate-internal reach-around.

use std::collections::BTreeMap;
use std::sync::Arc;

use security_model_core::{
    compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, IssuanceRule, ModelSource,
    PrincipalType, RelationshipDef, ResourceDef, RuleLiteral, SecurityModel,
};
use security_model_iam::{
    evaluate, verify_attenuation, ApprovalDecision, ApprovalRegistry, AttenuationError,
    AuthorityGrant, AuthoritySet, AttributeValue, Decision, EvalError, IdentityContext,
    IssuanceContext, MemoryApprovalRegistry, NoHooks, PrincipalRef, RelationshipEdge,
};
use security_model_interposer::{
    DenyReason, InterceptionDecision, InterceptionRequest, Interposer, MemoryAuthorityLookup,
    ModelInterposer,
};

// ─────────────────────────────────────────────────────────────────────
// Shared fixture — a small git-shaped model with two principals,
// three capabilities (one resource-scoped), one relationship, and
// enough vocabulary to exercise every invariant path.
// ─────────────────────────────────────────────────────────────────────

fn build_git_model() -> CompiledModel {
    let src = ModelSource {
        model: SecurityModel {
            namespace: "test:git".into(),
            version: "1.0.0".into(),
            principals: vec![
                PrincipalType { name: "user".into() },
                PrincipalType { name: "agent".into() },
            ],
            attributes: vec![AttributeDef {
                principal: "user".into(),
                name: "verified".into(),
                ty: AttributeType::Bool,
            }],
            relationships: vec![RelationshipDef {
                name: "owns".into(),
                from: "user".into(),
                to: "repository".into(),
            }],
            resources: vec![ResourceDef {
                name: "repository".into(),
                wit_type: "test:git/types.repository-id".into(),
            }],
            capabilities: vec![
                CapabilityDef {
                    operation: "test:git/repository.read@1.0.0".into(),
                    resource_parameter: Some("repository".into()),
                },
                CapabilityDef {
                    operation: "test:git/repository.write@1.0.0".into(),
                    resource_parameter: Some("repository".into()),
                },
                CapabilityDef {
                    // Namespace-wide administrative op — no
                    // resource parameter.
                    operation: "test:git/admin.rotate@1.0.0".into(),
                    resource_parameter: None,
                },
            ],
        },
    };
    compile(&src).expect("model compiles")
}

fn alice_identity() -> IdentityContext {
    let mut attributes = BTreeMap::new();
    attributes.insert("verified".into(), AttributeValue::Bool(true));
    IdentityContext {
        principal: PrincipalRef::new("user", "alice"),
        attributes,
        relationships: vec![RelationshipEdge::new(
            "owns",
            "user:alice",
            "repository:wasmos",
        )],
    }
}

// ─────────────────────────────────────────────────────────────────────
// I1 — Stable semantics
//
// "Every capability references an immutable security-model identity."
//
// Two compilations of the same source produce the same ModelId, and
// each CapabilityDef resolves to the same CapabilityId across them.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i1_stable_semantics_model_id_and_capability_ids_are_deterministic() {
    let a = build_git_model();
    let b = build_git_model();
    assert_eq!(a.id, b.id, "same source must produce same ModelId");
    for (op, cap_a) in &a.capability_ids {
        let cap_b = b
            .capability_ids
            .get(op)
            .expect("same op must map to a cap in b");
        assert_eq!(
            cap_a, cap_b,
            "capability {op} must be stable across recompilations"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────
// I2 — WIT correspondence
//
// "Every runtime capability maps to an actual WIT operation."
//
// CompiledModel::capability_id resolves the canonical operation string
// that is also the shape security_model_wit::extract_from_world emits.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i2_wit_correspondence_capability_maps_to_operation() {
    let model = build_git_model();
    assert!(
        model.capability_id("test:git/repository.read@1.0.0").is_some(),
        "declared operation must resolve"
    );
    assert!(
        model
            .capability_id("test:git/repository.nonexistent@1.0.0")
            .is_none(),
        "undeclared operation must NOT resolve"
    );
}

// ─────────────────────────────────────────────────────────────────────
// I3 — Explicit resources
//
// "Resource-scoped capabilities identify their protected resource
// unambiguously."
//
// A capability whose `resource_parameter` is set surfaces that name
// through the compiled model; a capability without one surfaces `None`.
// The two cannot be conflated.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i3_explicit_resources_scoped_and_unscoped_are_distinct() {
    let model = build_git_model();
    let scoped = model
        .source
        .capabilities
        .iter()
        .find(|c| c.operation == "test:git/repository.read@1.0.0")
        .unwrap();
    let unscoped = model
        .source
        .capabilities
        .iter()
        .find(|c| c.operation == "test:git/admin.rotate@1.0.0")
        .unwrap();
    assert_eq!(scoped.resource_parameter.as_deref(), Some("repository"));
    assert_eq!(unscoped.resource_parameter, None);
}

// ─────────────────────────────────────────────────────────────────────
// I4 — Identity separation
//
// "Authentication alone never implies authority."
//
// A fully-populated IdentityContext with valid attributes still
// evaluates to `Decision::Deny` when the rule doesn't grant anything.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i4_identity_separation_authenticated_but_unauthorized_is_deny() {
    let model = build_git_model();
    let ctx = IssuanceContext::new(&model, alice_identity(), 0);
    // A rule that requires `verified == false` — Alice is verified,
    // so this must Deny even though she's fully authenticated.
    let rule = IssuanceRule::attr_eq("verified", RuleLiteral::Bool(false));
    assert_eq!(evaluate(&rule, &ctx, &NoHooks).unwrap(), Decision::Deny);
}

// ─────────────────────────────────────────────────────────────────────
// I5 — Authority separation
//
// "Possession of a FortuneCookie does not change the caller's
// TegmentumIAM identity."
//
// Structural: IssuanceContext::identity is populated from the
// IdentityContext the caller supplies, NOT from any token or manifest.
// A hypothetical token with any security_model_id cannot mutate
// PrincipalRef — the caller-supplied identity round-trips verbatim.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i5_authority_separation_context_identity_is_caller_supplied() {
    let model = build_git_model();
    let alice = alice_identity();
    let ctx = IssuanceContext::new(&model, alice.clone(), 0);
    assert_eq!(
        ctx.identity.principal, alice.principal,
        "IssuanceContext must not mutate the caller's PrincipalRef"
    );
    assert_eq!(
        ctx.identity.attributes, alice.attributes,
        "IssuanceContext must not mutate the caller's attributes"
    );
}

// ─────────────────────────────────────────────────────────────────────
// I6 — No authority amplification
//
// "Delegation cannot create authority absent from the parent
// capability."
//
// verify_attenuation rejects a child that names a capability the
// parent set does not carry.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i6_no_authority_amplification_child_extends_parent_is_rejected() {
    let model = build_git_model();
    let read = *model
        .capability_id("test:git/repository.read@1.0.0")
        .unwrap();
    let write = *model
        .capability_id("test:git/repository.write@1.0.0")
        .unwrap();
    let parent = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
    let child = AuthoritySet::from_grants([AuthorityGrant::new(write)]);
    let err = verify_attenuation(&model, &parent, &child).unwrap_err();
    assert!(
        matches!(err, AttenuationError::CapabilityNotInParent(id) if id == write),
        "child capability absent from parent must fail attenuation, got {err:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────
// I7 — Constraint monotonicity
//
// "Delegation can add restrictions but cannot remove parent
// restrictions."
//
// Parent scoped to resource X. Child unbounded (would widen). Rejected.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i7_constraint_monotonicity_child_widens_scope_is_rejected() {
    let model = build_git_model();
    let read = *model
        .capability_id("test:git/repository.read@1.0.0")
        .unwrap();
    let parent = AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "repo:x")]);
    let child = AuthoritySet::from_grants([AuthorityGrant::new(read)]); // unbounded — widens
    let err = verify_attenuation(&model, &parent, &child).unwrap_err();
    assert!(
        matches!(err, AttenuationError::ResourceWidens { .. }),
        "child widening scope must fail attenuation, got {err:?}"
    );
    // Sanity: the reverse — child ⊆ parent — succeeds.
    let child_narrowed =
        AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "repo:x")]);
    verify_attenuation(&model, &parent, &child_narrowed).expect("narrowing must succeed");
}

// ─────────────────────────────────────────────────────────────────────
// I8 — Explicit predicate authority
//
// "Policy WebAssembly receives only declared imports."
//
// A predicate reference in a rule with NO hooks wired produces
// `EvalError::NoPredicateHook`, not `Decision::Allow`. Predicate
// authority is opt-in — the evaluator refuses to fabricate it.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i8_explicit_predicate_authority_missing_hook_errors_not_allow() {
    let model = build_git_model();
    let ctx = IssuanceContext::new(&model, alice_identity(), 0);
    let rule = IssuanceRule::Predicate {
        id: "undeclared".into(),
    };
    let err = evaluate(&rule, &ctx, &NoHooks).unwrap_err();
    assert!(
        matches!(&err, EvalError::NoPredicateHook(id) if id == "undeclared"),
        "predicate without a hook must error, not Allow, got {err:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────
// I9 — Fail closed
//
// "Unknown or unverifiable authority cannot produce Allow."
//
// The interposer's ModelInterposer returns Deny when the caller has
// no authority in the lookup, and again when the operation is
// grounded but the authority set doesn't cover it — every path fails
// closed.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i9_fail_closed_unknown_authority_is_deny() {
    let model = build_git_model();
    let lookup = MemoryAuthorityLookup::new();
    let interposer = ModelInterposer::new(&model, &lookup);
    // Caller not in the lookup: NoAuthority.
    let dec = interposer.check(&InterceptionRequest {
        caller: PrincipalRef::new("user", "unknown"),
        operation: "test:git/repository.read@1.0.0".into(),
        resource: None,
    });
    assert!(
        matches!(dec, InterceptionDecision::Deny(DenyReason::NoAuthority { .. })),
        "unknown caller must fail closed, got {dec:?}"
    );
    // Operation not in the model at all: UnknownCapability.
    let dec = interposer.check(&InterceptionRequest {
        caller: PrincipalRef::new("user", "alice"),
        operation: "test:git/repository.nonexistent@1.0.0".into(),
        resource: None,
    });
    assert!(
        matches!(
            dec,
            InterceptionDecision::Deny(DenyReason::UnknownCapability { .. })
        ),
        "unknown operation must fail closed, got {dec:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────
// I10 — Boundary enforcement
//
// "The reference WasmOS integration can enforce authorization
// without modifying the protected component."
//
// Guardrails::register wraps a caller-supplied HostCall handler
// under a new HostImports registration keyed at the same interface
// name — the wrapping happens at the boundary, the inner handler is
// untouched.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i10_boundary_enforcement_guardrails_wraps_without_touching_inner() {
    use security_model_interposer_wasmos::Guardrails;
    use wasmos_runtime_api::{HostCall, HostCallContext, HostImports, RuntimeResult, Value};

    // Minimal HostCall stub — the point is the boundary wrapping,
    // not invocation. The stub carries NO authorization logic; if
    // it were reachable without Guardrails' interposer allowing it,
    // that would falsify I10.
    #[derive(Debug)]
    struct SentinelHandler;
    #[async_trait::async_trait]
    impl HostCall for SentinelHandler {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            Ok(vec![])
        }
    }

    // A trivial always-deny interposer — the test is that Guardrails
    // wraps the inner handler at the same interface name, not that
    // any specific model authorises the call.
    struct DenyAll;
    impl Interposer for DenyAll {
        fn check(&self, r: &InterceptionRequest) -> InterceptionDecision {
            InterceptionDecision::Deny(DenyReason::NoAuthority {
                caller: r.caller.to_string(),
            })
        }
    }

    let guardrails = Guardrails::new(Arc::new(DenyAll), PrincipalRef::new("user", "alice"));
    let inner: Arc<dyn HostCall> = Arc::new(SentinelHandler);
    let imports = HostImports::new();
    let imports = guardrails.register(imports, "test:git/repository@1.0.0", Arc::clone(&inner));
    // I10 assertion: the registration IS present under the same
    // interface name — the wrapping happens at the boundary, so the
    // "protected component" (whose handler is `inner`) requires no
    // modification to receive interposition.
    assert!(imports.get("test:git/repository@1.0.0").is_some());
}

// ─────────────────────────────────────────────────────────────────────
// I11 — Provenance
//
// "An issued/delegated capability can explain its authority chain."
//
// verify_attenuation produces an AttenuationSummary whose GrantBinding
// records name the parent grant that authorised each child grant —
// the provenance record §46 requires.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i11_provenance_attenuation_summary_names_parent_grant() {
    let model = build_git_model();
    let read = *model
        .capability_id("test:git/repository.read@1.0.0")
        .unwrap();
    let parent = AuthoritySet::from_grants([AuthorityGrant::new(read)]);
    let child = AuthoritySet::from_grants([AuthorityGrant::resource_scoped(read, "repo:wasmos")]);
    let summary = verify_attenuation(&model, &parent, &child).unwrap();
    assert_eq!(summary.bindings.len(), 1);
    // The child grant's parent record has the same capability — the
    // authorising grant is nameable, i.e. provenance is preserved.
    assert_eq!(summary.bindings[0].child.capability, read);
    assert_eq!(summary.bindings[0].parent.capability, read);
}

// ─────────────────────────────────────────────────────────────────────
// I12 — Asynchrony
//
// "An issuance decision may become Pending without being represented
// as denial or failure."
//
// ApprovalDecision::Pending is a first-class variant distinct from
// Denied/Approved — MemoryApprovalRegistry preserves it end-to-end.
// ─────────────────────────────────────────────────────────────────────

#[test]
fn i12_asynchrony_pending_is_first_class_not_denial() {
    let mut reg = MemoryApprovalRegistry::new();
    reg.set("sec-review", ApprovalDecision::Pending);
    let model = build_git_model();
    let ctx = IssuanceContext::new(&model, alice_identity(), 0);
    let dec = reg.decide("sec-review", &ctx).unwrap();
    assert_eq!(
        dec,
        ApprovalDecision::Pending,
        "Pending must round-trip as Pending, not collapse to Denied"
    );
    // Sanity: Denied is a distinct variant with different meaning.
    assert!(matches!(dec, ApprovalDecision::Pending));
    assert!(!matches!(dec, ApprovalDecision::Denied));
    // And Pending is not Unknown, either.
    assert!(!matches!(dec, ApprovalDecision::Unknown));
}
