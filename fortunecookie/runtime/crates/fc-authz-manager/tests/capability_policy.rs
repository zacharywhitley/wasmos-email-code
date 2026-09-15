//! FC-0029 Phase 3 capability derivation tests.
//!
//! Verifies that when the caller supplies a
//! [`fc_authz_manager::CapabilityPolicy`] on `AuthorizeInput`, the
//! manager mints a hash-bound [`CapabilityReference`] through
//! `fc-authz-cap::issue_from_binding` — carrying `operation_hash`,
//! `policy_version`, `scope`, `use_count`, and `expires_at` — and
//! that `fc_authz_cap::verify_binding` accepts the resulting
//! capability. Without a policy the manager keeps emitting the
//! pre-Phase-3 stub so existing callers see no shape change.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use fc_authz_manager::{
    AuthorizationRequestManager, AuthorizeInput, CapabilityPolicy,
};
use fc_authz_request::{
    AuthorizationOutcome, Operation, OperationHash, Requirement, RequirementId, SatisfiedValue,
    Scope, UseCount,
};
use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
use fc_resolver::{ResolutionStatus, Resolver, ResolverRegistry, RetryPolicy};

fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let counter = Arc::new(AtomicI64::new(1_700_000_000));
    Arc::new(move || counter.fetch_add(1, Ordering::SeqCst))
}

fn requirement(id: &str, resolver_kind: &str) -> Requirement {
    Requirement {
        id: RequirementId::new(id),
        resolver_kind: resolver_kind.into(),
        attribute: "human.confirmed".into(),
        details: None,
        satisfied: None,
        provenance: None,
        target_principal: None,
    }
}

struct StaticSuccessResolver;

impl Resolver for StaticSuccessResolver {
    fn kind(&self) -> &str {
        "static-success"
    }
    fn retry_policy(&self) -> RetryPolicy {
        RetryPolicy::Never
    }
    fn resolve(
        &self,
        _request_id: &fc_authz_request::RequestId,
        _requirement: &Requirement,
    ) -> ResolutionStatus {
        ResolutionStatus::Success(SatisfiedValue::Boolean(true))
    }
}

fn build_manager() -> AuthorizationRequestManager {
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(StaticSuccessResolver));
    AuthorizationRequestManager::new(store, registry, ticking_clock())
}

/// The `Operation` shape whose canonical hash the tests use to
/// build both the `AuthorizeInput`'s `operation_hash` and — later
/// — the invocation-time verification input.
fn sample_op() -> Operation {
    Operation {
        interface: "wasi:filesystem/types@0.2.3".into(),
        method: "read-file".into(),
        resource: Some("descriptor:42".into()),
        arguments: vec![1, 2, 3, 4],
    }
}

#[test]
fn phase3_policy_produces_hash_bound_capability_and_verifies() {
    let manager = build_manager();
    let op = sample_op();
    let hash = fc_authz_cap::derive_operation_hash(&op);

    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: hash.clone(),
            requirements: vec![],
            audit_context: None,
            capability_policy: Some(CapabilityPolicy {
                policy_version: 7,
                scope: Scope::TimeBounded { until: 9_999_999_999 },
                use_count: UseCount::Bounded { remaining: 3 },
                expires_at: Some(9_999_999_999),
            }),
        })
        .expect("authorize");

    let cap = match outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        other => panic!("expected Allowed, got {other:?}"),
    };
    // The minted capability carries the caller's policy fields
    // (not the pre-Phase-3 defaults) and the operation_hash the
    // caller supplied.
    assert_eq!(cap.operation_hash, hash);
    assert_eq!(cap.policy_version, 7);
    assert_eq!(cap.expires_at, Some(9_999_999_999));
    assert!(matches!(cap.scope, Scope::TimeBounded { until: 9_999_999_999 }));
    assert!(matches!(cap.use_count, UseCount::Bounded { remaining: 3 }));

    // fc-authz-cap accepts the capability at invocation time when
    // the invocation's operation hashes to the same value.
    // Signature: (cap, op, current_time, current_policy_version).
    fc_authz_cap::verify_binding(&cap, &op, 1_700_000_100, /* runtime policy */ 7)
        .expect("verify_binding accepts");
}

#[test]
fn phase3_policy_rejects_runtime_behind_capability_at_verify() {
    // FC-0029 §32 — a capability's policy_version pins the policy
    // shape it was issued under. If the runtime's current policy
    // version is BEHIND the capability's, verify_binding fails
    // (`PolicyVersionOutdated`): the runtime cannot honor a
    // capability issued against a policy it doesn't yet understand.
    let manager = build_manager();
    let op = sample_op();
    let hash = fc_authz_cap::derive_operation_hash(&op);

    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: hash,
            requirements: vec![],
            audit_context: None,
            capability_policy: Some(CapabilityPolicy {
                policy_version: 10,
                scope: Scope::OneShot,
                use_count: UseCount::OneShot,
                expires_at: None,
            }),
        })
        .expect("authorize");

    let cap = match outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        other => panic!("expected Allowed, got {other:?}"),
    };
    // Runtime is at v3, capability was issued at v10 — fails.
    let result = fc_authz_cap::verify_binding(&cap, &op, 1_700_000_100, /* runtime */ 3);
    assert!(
        result.is_err(),
        "runtime behind capability must be rejected: {result:?}"
    );
}

#[test]
fn phase3_policy_rejects_wrong_operation_at_verify() {
    let manager = build_manager();
    let op = sample_op();
    let hash = fc_authz_cap::derive_operation_hash(&op);

    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: hash,
            requirements: vec![],
            audit_context: None,
            capability_policy: Some(CapabilityPolicy {
                policy_version: 1,
                scope: Scope::OneShot,
                use_count: UseCount::OneShot,
                expires_at: None,
            }),
        })
        .expect("authorize");

    let cap = match outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        _ => panic!("expected Allowed"),
    };
    // Try to invoke against a different operation — the hash won't
    // match, verify_binding rejects.
    let mut other = sample_op();
    other.method = "write-file".into();
    let result = fc_authz_cap::verify_binding(&cap, &other, 1_700_000_100, /* runtime */ 1);
    assert!(result.is_err(), "wrong operation must be rejected: {result:?}");
}

#[test]
fn no_policy_preserves_pre_phase3_stub_shape() {
    // Regression: existing callers who don't opt in still get the
    // stub shape (policy_version = 0, Scope::OneShot,
    // UseCount::OneShot, no expiry).
    let manager = build_manager();
    let op = sample_op();
    let hash = fc_authz_cap::derive_operation_hash(&op);

    let (_id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: hash.clone(),
            requirements: vec![],
            audit_context: None,
            capability_policy: None,
        })
        .expect("authorize");

    let cap = match outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        other => panic!("expected Allowed, got {other:?}"),
    };
    assert_eq!(cap.operation_hash, hash);
    assert_eq!(cap.policy_version, 0);
    assert!(matches!(cap.scope, Scope::OneShot));
    assert!(matches!(cap.use_count, UseCount::OneShot));
    assert_eq!(cap.expires_at, None);
}

#[test]
fn phase3_policy_survives_submit_fact_terminal_transition() {
    // When the initial authorize returns Waiting and a later
    // submit_fact drives Allowed, the policy remembered on the
    // authorize call MUST be applied to the eventual capability.
    // A resolver that always Pending forces the two-step path.
    struct PendingResolver;
    impl Resolver for PendingResolver {
        fn kind(&self) -> &str {
            "static-pending"
        }
        fn retry_policy(&self) -> RetryPolicy {
            RetryPolicy::Never
        }
        fn resolve(
            &self,
            _req: &fc_authz_request::RequestId,
            _r: &Requirement,
        ) -> ResolutionStatus {
            ResolutionStatus::Pending
        }
    }
    let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
    let mut registry = ResolverRegistry::new();
    registry.register(Arc::new(PendingResolver));
    let manager = AuthorizationRequestManager::new(store, registry, ticking_clock());

    let op = sample_op();
    let hash = fc_authz_cap::derive_operation_hash(&op);

    let (id, outcome) = manager
        .authorize(AuthorizeInput {
            operation_hash: hash.clone(),
            requirements: vec![requirement("R1", "static-pending")],
            audit_context: None,
            capability_policy: Some(CapabilityPolicy {
                policy_version: 42,
                scope: Scope::Session("s-1".into()),
                use_count: UseCount::Unlimited,
                expires_at: Some(2_000_000_000),
            }),
        })
        .expect("authorize");
    assert!(matches!(outcome, AuthorizationOutcome::Waiting(_)));

    let outcome = manager
        .submit_fact(
            &id,
            &RequirementId::new("R1"),
            SatisfiedValue::Boolean(true),
            "static-pending",
        )
        .expect("submit");
    let cap = match outcome {
        AuthorizationOutcome::Allowed(cap) => cap,
        other => panic!("expected Allowed, got {other:?}"),
    };
    // Policy survived the Waiting → submit_fact → Allowed path.
    assert_eq!(cap.policy_version, 42);
    assert!(matches!(cap.scope, Scope::Session(ref s) if s == "s-1"));
    assert!(matches!(cap.use_count, UseCount::Unlimited));
    assert_eq!(cap.expires_at, Some(2_000_000_000));
    // And the operation-hash gate still works.
    fc_authz_cap::verify_binding(&cap, &op, 1_999_999_999, /* runtime */ 42).expect("verify");
}

// Silence any unused-imports on toolchains that don't need the
// full OperationHash re-export.
#[allow(dead_code)]
fn _touch(_h: OperationHash) {}
