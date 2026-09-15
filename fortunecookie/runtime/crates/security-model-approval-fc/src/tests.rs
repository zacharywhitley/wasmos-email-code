//! FC-0031 Phase 9 bridge tests — exercise every state → decision
//! mapping through a real [`AuthorizationRequestManager`] backed
//! by the reference [`fc_authz_store::MemoryAuthorizationStore`].

#![cfg(test)]

use std::sync::Arc;

use fc_authz_manager::AuthorizationRequestManager;
use fc_authz_request::{OperationHash, RequestId, RequestState};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::ResolverRegistry;

use security_model_core::{
    compile, CapabilityDef, CompiledModel, ModelSource, PrincipalType, SecurityModel,
};
use security_model_iam::{
    approval::{ApprovalDecision, ApprovalError, ApprovalRegistry},
    IdentityContext, IssuanceContext, PrincipalRef,
};

use crate::{
    ApprovalIdError, ApprovalIdResolver, FcAuthzApprovalRegistry, StaticApprovalIdMap,
};

// ─── shared fixtures ────────────────────────────────────────────

fn build_model() -> CompiledModel {
    compile(&ModelSource {
        model: SecurityModel {
            namespace: "test".into(),
            version: "1.0.0".into(),
            principals: vec![PrincipalType {
                name: "user".into(),
            }],
            attributes: Vec::new(),
            relationships: Vec::new(),
            resources: Vec::new(),
            capabilities: vec![CapabilityDef {
                operation: "test:svc/op@1".into(),
                resource_parameter: None,
            }],
        },
    })
    .unwrap()
}

fn alice() -> IdentityContext {
    IdentityContext {
        principal: PrincipalRef::new("user", "alice"),
        attributes: Default::default(),
        relationships: Vec::new(),
    }
}

/// Build a manager + inject a request already in `target` state
/// by constructing the record directly against a fresh store.
fn manager_with_request_in(target: RequestState) -> (Arc<AuthorizationRequestManager>, RequestId) {
    use fc_authz_request::Denial;
    let store = Arc::new(MemoryAuthorizationStore::default());
    let id = store
        .create(OperationHash(vec![0u8; 32]), Vec::new(), 1_800_000_000)
        .expect("create");
    // Fresh request is Waiting by default with no requirements.
    // The manager's `evaluate` would immediately move it to
    // Allowed on `authorize`, but here we work at the store
    // level to pin the exact state we need.
    match target {
        RequestState::Waiting => {
            // Nothing to do — freshly created requests are Waiting.
        }
        RequestState::Allowed => {
            // Move to Allowed with a synthetic outcome. The
            // capability shape doesn't matter for the bridge.
            let outcome = fc_authz_request::AuthorizationOutcome::Allowed(
                fc_authz_cap::issue_hash_bound(
                    &fc_authz_request::Operation {
                        interface: "test:svc@1".into(),
                        method: "op".into(),
                        resource: None,
                        arguments: Vec::new(),
                    },
                    "cap-approved",
                    0,
                    fc_authz_request::Scope::OneShot,
                    None,
                    fc_authz_request::UseCount::OneShot,
                ),
            );
            store
                .set_state(&id, RequestState::Allowed, Some(outcome), 1_800_000_000)
                .expect("set Allowed");
        }
        RequestState::Denied => {
            let outcome = fc_authz_request::AuthorizationOutcome::Denied(Denial {
                code: "test-denial".into(),
                message: "denied by fixture".into(),
            });
            store
                .set_state(&id, RequestState::Denied, Some(outcome), 1_800_000_000)
                .expect("set Denied");
        }
        RequestState::Expired => {
            store
                .set_state(&id, RequestState::Expired, None, 1_800_000_000)
                .expect("set Expired");
        }
        RequestState::Cancelled => {
            store
                .set_state(&id, RequestState::Cancelled, None, 1_800_000_000)
                .expect("set Cancelled");
        }
    }
    let m = Arc::new(AuthorizationRequestManager::new(
        store,
        ResolverRegistry::new(),
        Arc::new(|| 1_800_000_000),
    ));
    (m, id)
}

fn registry_with(id_map_entries: &[(&str, RequestId)]) -> impl ApprovalRegistry {
    let (m, _) = manager_with_request_in(RequestState::Waiting);
    let map = StaticApprovalIdMap::new();
    for (sym, rid) in id_map_entries {
        map.insert(*sym, rid.clone());
    }
    FcAuthzApprovalRegistry::new(m, map)
}

// ─── ApprovalIdResolver ────────────────────────────────────────

#[test]
fn static_map_resolves_registered_symbol() {
    let map = StaticApprovalIdMap::new();
    map.insert("sec-team-review", RequestId::new("req-42"));
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    let rid = map.resolve("sec-team-review", &ctx).unwrap();
    assert_eq!(rid, RequestId::new("req-42"));
}

#[test]
fn static_map_missing_symbol_is_not_mapped() {
    let map = StaticApprovalIdMap::new();
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    let err = map.resolve("nope", &ctx).unwrap_err();
    assert_eq!(err, ApprovalIdError::NotMapped("nope".into()));
}

// ─── decide: state → decision mapping ─────────────────────────

fn decide_for_state(state: RequestState) -> ApprovalDecision {
    let (m, id) = manager_with_request_in(state);
    let map = StaticApprovalIdMap::new();
    map.insert("wf", id);
    let reg = FcAuthzApprovalRegistry::new(m, map);
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    reg.decide("wf", &ctx).unwrap()
}

#[test]
fn waiting_maps_to_pending() {
    assert_eq!(decide_for_state(RequestState::Waiting), ApprovalDecision::Pending);
}

#[test]
fn allowed_maps_to_approved() {
    assert_eq!(decide_for_state(RequestState::Allowed), ApprovalDecision::Approved);
}

#[test]
fn denied_maps_to_denied() {
    assert_eq!(decide_for_state(RequestState::Denied), ApprovalDecision::Denied);
}

#[test]
fn expired_maps_to_expired() {
    assert_eq!(decide_for_state(RequestState::Expired), ApprovalDecision::Expired);
}

#[test]
fn cancelled_maps_to_denied() {
    // Cancelled means the workflow won't resolve as approved.
    // See the module docstring for the rationale.
    assert_eq!(
        decide_for_state(RequestState::Cancelled),
        ApprovalDecision::Denied
    );
}

// ─── decide: not-mapped + not-found paths ─────────────────────

#[test]
fn unmapped_symbol_reads_as_unknown() {
    // The resolver returns NotMapped — the bridge translates to
    // Unknown so RegistryHooks maps to Deny at evaluation time
    // rather than blowing up as a hook error.
    let reg = registry_with(&[]);
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    let out = reg.decide("ghost", &ctx).unwrap();
    assert_eq!(out, ApprovalDecision::Unknown);
}

#[test]
fn mapped_symbol_pointing_at_missing_request_reads_as_unknown() {
    // The resolver returns a real RequestId, but the manager has
    // no record of it. Same class of "workflow not present" — the
    // bridge surfaces Unknown, not a backend error.
    let (m, _real_id) = manager_with_request_in(RequestState::Waiting);
    let map = StaticApprovalIdMap::new();
    map.insert("phantom", RequestId::new("not-in-store"));
    let reg = FcAuthzApprovalRegistry::new(m, map);
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    let out = reg.decide("phantom", &ctx).unwrap();
    assert_eq!(out, ApprovalDecision::Unknown);
}

// ─── resolver-backend errors bubble ────────────────────────────

#[test]
fn resolver_backend_error_surfaces_as_approval_backend() {
    struct FailingResolver;
    impl ApprovalIdResolver for FailingResolver {
        fn resolve(
            &self,
            _: &str,
            _: &IssuanceContext<'_>,
        ) -> Result<RequestId, ApprovalIdError> {
            Err(ApprovalIdError::Backend("kv-store down".into()))
        }
    }
    let (m, _) = manager_with_request_in(RequestState::Waiting);
    let reg = FcAuthzApprovalRegistry::new(m, FailingResolver);
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    let err = reg.decide("any", &ctx).unwrap_err();
    match err {
        ApprovalError::Backend(msg) => assert!(msg.contains("kv-store")),
    }
}

// ─── override callback ────────────────────────────────────────

#[test]
fn override_callback_can_short_circuit_state_mapping() {
    // Contrived: force every Pending to read as Approved. The
    // override runs before the default mapping.
    let (m, id) = manager_with_request_in(RequestState::Waiting);
    let map = StaticApprovalIdMap::new();
    map.insert("wf", id);
    let reg = FcAuthzApprovalRegistry::new(m, map).with_override(Arc::new(
        |_id, state| match state {
            RequestState::Waiting => Some(ApprovalDecision::Approved),
            _ => None,
        },
    ));
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    assert_eq!(reg.decide("wf", &ctx).unwrap(), ApprovalDecision::Approved);
}

#[test]
fn override_returning_none_falls_through_to_default_mapping() {
    let (m, id) = manager_with_request_in(RequestState::Denied);
    let map = StaticApprovalIdMap::new();
    map.insert("wf", id);
    let reg = FcAuthzApprovalRegistry::new(m, map)
        .with_override(Arc::new(|_id, _state| None));
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    // Denied per default mapping (override said None).
    assert_eq!(reg.decide("wf", &ctx).unwrap(), ApprovalDecision::Denied);
}

// ─── end-to-end composition ────────────────────────────────────

#[test]
fn integrates_with_registry_hooks_and_rule_evaluator() {
    // The whole reason this bridge exists: an
    // IssuanceRule::Approval { id } gets its Allow/Deny answer
    // from a real fc-authz-manager request. Wire it through the
    // RuleHooks adapter that Phase 5's evaluator consumes.
    use security_model_core::IssuanceRule;
    use security_model_iam::{
        evaluate, predicate::{NoPredicates, RegistryHooks},
        Decision,
    };

    let (m, id) = manager_with_request_in(RequestState::Allowed);
    let map = StaticApprovalIdMap::new();
    map.insert("sec-team-review", id);
    let bridge = FcAuthzApprovalRegistry::new(m, map);
    let hooks = RegistryHooks::new(&NoPredicates, &bridge);

    let rule = IssuanceRule::Approval {
        id: "sec-team-review".into(),
    };
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Allow);
}

#[test]
fn pending_approval_denies_at_rule_evaluation_time() {
    // A Pending workflow surfaces as Pending from the bridge,
    // then RegistryHooks maps that to Deny — safe default so a
    // caller can retry when the workflow resolves.
    use security_model_core::IssuanceRule;
    use security_model_iam::{
        evaluate, predicate::{NoPredicates, RegistryHooks},
        Decision,
    };

    let (m, id) = manager_with_request_in(RequestState::Waiting);
    let map = StaticApprovalIdMap::new();
    map.insert("sec-team-review", id);
    let bridge = FcAuthzApprovalRegistry::new(m, map);
    let hooks = RegistryHooks::new(&NoPredicates, &bridge);

    let rule = IssuanceRule::Approval {
        id: "sec-team-review".into(),
    };
    let model = build_model();
    let ctx = IssuanceContext::new(&model, alice(), 0);
    assert_eq!(evaluate(&rule, &ctx, &hooks).unwrap(), Decision::Deny);
}

