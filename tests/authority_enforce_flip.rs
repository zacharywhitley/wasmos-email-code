//! ADR-0011 Slice-S7 integration tests — the central capability
//! check in `SqlService::execute_call` flips from present-but-
//! permissive to real `authority.check(...)` gating.
//!
//! Tests exercise the direct API (`set_enforce_capabilities` +
//! `attach_authority` + `set_principal`) rather than the future
//! `capability-authority.enforce` config-body plumbing — that's a
//! separate follow-on. The four scenarios cover:
//!
//! 1. `enforce = false` (default) preserves the pre-S7 permit-all
//!    behavior even with an authority attached.
//! 2. `enforce = true` + no authority = fail-closed (every CALL
//!    denied). Deliberate: a misconfigured boot refuses CALLs
//!    rather than silently permitting.
//! 3. `enforce = true` + authority attached + no grant for the
//!    caller's principal = PermissionDenied.
//! 4. `enforce = true` + authority attached + matching grant seeded
//!    (via the store, bypassing the paradox of grant() itself
//!    needing a grant) = CALL succeeds.
//!
//! The bootstrap-paradox seed lands as a follow-on to S7: with
//! Service("wasmos-runtime") whitelisted for `wasmos:capability-
//! authority/*` inside `authority.check()`, a bare CALL grant from
//! the runtime principal succeeds under enforce=true without a
//! pre-seeded store row. The direct-store-seeding path stays green
//! for regression coverage of the non-runtime pre-seed scenario
//! (e.g. `GenesisPolicy::Config` at boot); the new
//! `enforce_true_permits_bootstrap_paradox_service_principal_via_call`
//! test exercises the CALL path with no store seed at all.

use std::sync::Arc;

use wasmos_capability_authority::{
    install, CapabilityAuthority, CapabilityId, GenesisPolicy, Grant, GrantStore,
    Principal, PrincipalKind, SqliteGrantStore,
};
use wasmos_runtime::sql::{SqlError, SqlService};

fn build(principal: &str) -> (SqlService, Arc<CapabilityAuthority>) {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    svc.set_principal(principal.to_string());
    (svc, authority)
}

#[test]
fn enforce_false_default_permits_regardless_of_grants() {
    // Baseline regression: with the default enforce=false, the
    // authority attachment is inert. Confirms the pre-S7 behaviour
    // (permit-all) is preserved when the flag stays off.
    let (mut svc, authority) = build("user:alice");
    svc.attach_authority(authority.clone());
    // Explicitly assert the flag: default MUST be false.
    assert!(!svc.enforce_capabilities());
    // list requires wasmos:capability-authority/admin — alice has no
    // grant, but permit-all still applies.
    let out = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("list must permit under enforce=false");
    assert_eq!(out.rows.len(), 0);
}

#[test]
fn enforce_true_without_authority_fails_closed() {
    // fail-closed: enforce=true but no authority attached means the
    // check returns Deny. Confirms a misconfigured boot doesn't
    // silently permit.
    let mut svc = SqlService::new().expect("open SqlService");
    // Register the authority's CALL surface via a fresh authority
    // (needed so the procedure resolves), but don't attach it as the
    // check target.
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );
    svc.register_procedure_provider(install(authority));
    // Deliberately DO NOT attach_authority.
    svc.set_enforce_capabilities(true);
    let err = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect_err("enforce=true + no authority must deny");
    match err {
        SqlError::PermissionDenied(reason) => {
            assert!(
                reason.contains("no authority") || reason.contains("fail-closed"),
                "reason should mention fail-closed posture, got {reason:?}"
            );
        }
        other => panic!("expected PermissionDenied, got {other:?}"),
    }
}

#[test]
fn enforce_true_denies_call_without_grant_for_principal() {
    // The most-common case: enforce is on, principal has no grant
    // for the required capability, CALL is refused with a
    // PermissionDenied that names the missing (principal,
    // capability) pair in its reason string.
    let (mut svc, authority) = build("user:mallory");
    svc.attach_authority(authority);
    svc.set_enforce_capabilities(true);
    let err = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect_err("no grant → deny");
    match err {
        SqlError::PermissionDenied(reason) => {
            // reason should mention the principal and capability so
            // operator debug output is actionable.
            assert!(
                reason.contains("mallory") || reason.contains("no grants"),
                "deny reason should mention principal or 'no grants', got {reason:?}"
            );
        }
        other => panic!("expected PermissionDenied, got {other:?}"),
    }
}

#[test]
fn enforce_true_permits_call_with_matching_grant() {
    // Seed a grant into the store directly (bypasses the paradox
    // that grant() itself requires wasmos:capability-authority/admin
    // and is therefore unable to bootstrap under enforce=true
    // without the pre-seed). Then flip enforce and CALL — the
    // matching grant lets the CALL through.
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));

    let admin_cap = CapabilityId::new("wasmos:capability-authority/admin")
        .expect("well-formed cap");
    let principal = Principal::new(PrincipalKind::User, "bob");
    let granted_by = Principal::new(PrincipalKind::Boot, "test-genesis");
    let grant = Grant {
        grant_id: uuid::Uuid::now_v7(),
        principal: principal.clone(),
        capability: admin_cap,
        constraints: Vec::new(),
        expires_at: None,
        granted_by,
        granted_at: 0,
        revoked_at: None,
        provenance: Some("test-genesis-seed".into()),
    };
    store.put(&grant).expect("seed grant");

    // Open the authority AFTER seeding so the grant is in the index
    // at open time.
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc = SqlService::new().expect("open SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    svc.attach_authority(authority);
    svc.set_principal("user:bob");
    svc.set_enforce_capabilities(true);

    // list requires wasmos:capability-authority/admin, which bob now
    // has via the seeded grant.
    let out = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("bob has admin grant → permit");
    // 1 row from the seed grant itself; sanity-check via count.
    assert_eq!(
        out.rows.len(),
        1,
        "list should return the seed grant, got {} rows",
        out.rows.len()
    );
}

#[test]
fn enforce_true_permits_bootstrap_paradox_service_principal_via_call() {
    // The bootstrap-paradox seed lets Service("wasmos-runtime")
    // invoke wasmos.capabilities.grant without a pre-existing
    // grant on wasmos:capability-authority/admin. Without this
    // path, enforce=true + a fresh authority would be
    // un-bootstrappable via the CALL surface: grant() would deny
    // itself on the very first call.
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc = SqlService::new().expect("open SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    svc.attach_authority(authority.clone());
    svc.set_principal("service:wasmos-runtime".to_string());
    svc.set_enforce_capabilities(true);

    // No grants seeded. The paradox seed alone must let this land.
    // Constraints arg is `'[]'` (empty JSON array) so the Slice-11
    // CALL parser (which splits on `,`) sees exactly three args.
    svc.execute(
        "CALL wasmos.capabilities.grant('user:alice', 'some:cap/action', '[]')",
    )
    .expect("bootstrap-paradox seed must permit grant() from wasmos-runtime with no prior grants");

    // The grant landed — verify it's visible via the projection
    // (list also gates on admin, which the seed permits).
    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("list must also flow through the paradox seed");
    assert_eq!(
        listed.rows.len(),
        1,
        "one grant should have been recorded, got {} rows",
        listed.rows.len(),
    );
}

#[test]
fn intrinsic_procedures_are_not_gated_by_enforce() {
    // wasmos.system.refresh is an intrinsic; it doesn't pass through
    // the external-provider dispatch loop and therefore isn't gated
    // by S7. Regression test to confirm the flip doesn't accidentally
    // catch intrinsic dispatch (that would require its own follow-on
    // decision — intrinsics have no required_capability today).
    let (mut svc, authority) = build("user:carol");
    svc.attach_authority(authority);
    svc.set_enforce_capabilities(true);
    let out = svc
        .execute("CALL wasmos.system.refresh()")
        .expect("intrinsic bypass the flip");
    assert!(out.rows.is_empty());
}
