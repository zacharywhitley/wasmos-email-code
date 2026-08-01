//! Integration test — drive the capability authority's four
//! `wasmos.capabilities.*` procedures through a live
//! `wasmos_runtime::sql::SqlService` `CALL` pipeline.
//!
//! Same shape as `wasmos-component-manager`'s integration test:
//! constructs a [`CapabilityAuthority`], upcasts through
//! [`install`], registers with the SqlService, drives
//! `SqlService::execute("CALL wasmos.capabilities.*")`, and asserts
//! the CALL surface behaves per ADR-0011 §The four procedures.
//!
//! Slice-S1 assertions:
//!
//! 1. **Registration path works.** The four procedures show up in
//!    `svc.procedures()` alongside the intrinsic
//!    `wasmos.system.refresh` and follow the ADR-0012 grammar.
//! 2. **grant + list round-trip.** A `CALL … .grant(...)` returns a
//!    UUIDv7 handle, `CALL … .list()` echoes it.
//! 3. **revoke is soft.** After `CALL … .revoke(<id>)` the row
//!    stays visible in `list()` with `revoked_at` stamped.
//! 4. **check is permissive.** `CALL … .check(...)` returns
//!    `Bool(true)` regardless of grant state (S1 contract; S3 grows
//!    real matching, S7 flips the SqlService central check).
//!
//! Does NOT touch the future bootstrap wiring — Slice-S1 is
//! deliberately opt-in for the same reasons as CM Slice-A.

use std::sync::Arc;

use wasmos_capability_authority::{
    install, CapabilityAuthority, GenesisPolicy, GrantStore, SqliteGrantStore,
};
use wasmos_runtime::sql::SqlService;

/// Build an `SqlService` with a `CapabilityAuthority` provider
/// registered under `wasmos.capabilities`.
fn service_with_authority() -> (SqlService, Arc<CapabilityAuthority>) {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    (svc, authority)
}

#[test]
fn four_procedures_enumerated_alongside_intrinsics() {
    let (svc, _auth) = service_with_authority();
    let procs = svc.procedures();
    let ours: Vec<String> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.capabilities")
        .map(|p| p.procedure_name.clone())
        .collect();
    assert_eq!(ours.len(), 4, "got: {ours:?}");
    for expected in ["grant", "revoke", "list", "check"] {
        assert!(
            ours.iter().any(|n| n == expected),
            "missing procedure: {expected} in {ours:?}"
        );
    }
    // Intrinsic still there.
    assert!(procs
        .iter()
        .any(|p| p.schema_name == "wasmos.system" && p.procedure_name == "refresh"));
}

#[test]
fn required_capabilities_use_adr_0012_grammar() {
    let (svc, _auth) = service_with_authority();
    let procs = svc.procedures();
    let cap = |name: &str| -> String {
        procs
            .iter()
            .find(|p| {
                p.schema_name == "wasmos.capabilities" && p.procedure_name == name
            })
            .unwrap_or_else(|| panic!("procedure not found: {name}"))
            .required_capability
            .clone()
    };
    assert_eq!(cap("grant"), "wasmos:capability-authority/admin");
    assert_eq!(cap("revoke"), "wasmos:capability-authority/admin");
    assert_eq!(cap("list"), "wasmos:capability-authority/admin");
    assert_eq!(cap("check"), "wasmos:capability-authority/read");
}

#[test]
fn call_grant_then_list_sees_uuidv7_handle() {
    let (svc, _auth) = service_with_authority();
    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
        )
        .expect("CALL grant");
    assert_eq!(out.rows.len(), 1);
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };
    let uuid = uuid::Uuid::parse_str(&handle).expect("uuid parses");
    assert_eq!(uuid.get_version_num(), 7);

    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list");
    assert_eq!(listed.rows.len(), 1);
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected json/string row, got {other:?}"),
    };
    assert!(
        row.contains(&handle),
        "list row must reference fabricated handle {handle}: {row}"
    );
    assert!(
        row.contains("\"kind\":\"user\""),
        "list row must include principal kind: {row}"
    );
    assert!(
        row.contains("wasmos:component-manager/load"),
        "list row must include capability: {row}"
    );
}

#[test]
fn call_revoke_soft_deletes_and_list_still_shows_row() {
    let (svc, _auth) = service_with_authority();

    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:bob', 'wasmos:capability-authority/read', 'null')",
        )
        .expect("CALL grant");
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };

    let revoke_sql = format!("CALL wasmos.capabilities.revoke('{handle}')");
    let revoke = svc.execute(&revoke_sql).expect("CALL revoke");
    // Void surfaces as an empty result — no columns, no rows.
    assert!(revoke.column_names.is_empty());
    assert!(revoke.rows.is_empty());

    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list post-revoke");
    assert_eq!(
        listed.rows.len(),
        1,
        "soft-revoke keeps the row visible in list()"
    );
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected json/string row, got {other:?}"),
    };
    assert!(
        row.contains(&handle),
        "list row must still reference revoked grant {handle}: {row}"
    );
    assert!(
        !row.contains("\"revoked_at\":null"),
        "revoked_at must be stamped after revoke: {row}"
    );
}

#[test]
fn call_check_is_permissive_regardless_of_grants() {
    let (svc, _auth) = service_with_authority();
    // Zero grants — check still returns Bool(true) per S1 contract.
    let out = svc
        .execute(
            "CALL wasmos.capabilities.check('user:no-one', 'wasmos:anything/goes', '[]')",
        )
        .expect("CALL check on empty index");
    assert_eq!(out.column_names, vec!["result"]);
    assert_eq!(out.rows.len(), 1);
    assert!(
        matches!(
            &out.rows[0][0],
            wasmos_runtime::projections::Value::Bool(true)
        ),
        "check must return Bool(true) in S1: {:?}",
        &out.rows[0][0]
    );

    // Same answer after a real grant — permissive means answer is
    // decoupled from grant state.
    svc.execute(
        "CALL wasmos.capabilities.grant('service:wasmos-runtime', 'wasmos:capability-authority/admin', '[]')",
    )
    .expect("seed a grant");
    let out = svc
        .execute(
            "CALL wasmos.capabilities.check('user:no-one', 'wasmos:anything/goes', '[]')",
        )
        .expect("CALL check with a grant present");
    assert!(matches!(
        &out.rows[0][0],
        wasmos_runtime::projections::Value::Bool(true)
    ));
}

#[test]
fn call_unknown_capability_procedure_returns_not_found() {
    let (svc, _auth) = service_with_authority();
    let err = svc
        .execute("CALL wasmos.capabilities.nope()")
        .expect_err("unknown must not-found");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::NotFound(_)),
        "got {err:?}"
    );
}

#[test]
fn call_grant_rejects_bad_capability_grammar() {
    let (svc, _auth) = service_with_authority();
    let err = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:alice', 'no whitespace allowed', '[]')",
        )
        .expect_err("must reject whitespace in capability id");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::InvalidArgument(_)),
        "got {err:?}"
    );
}
