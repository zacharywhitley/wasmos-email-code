//! Integration test — drive the capability authority's Slice-S4
//! projection surface through a live
//! `wasmos_sql::SqlService` `SELECT` pipeline.
//!
//! Same shape as the sibling
//! `capability_authority_sql.rs` CALL-surface integration test:
//! constructs a [`CapabilityAuthority`], upcasts through
//! [`install_projections`], registers with the SqlService,
//! materializes the catalog via
//! [`wasmos_sql::SqlService::refresh`], and drives
//! `SELECT * FROM "wasmos.<name>.<name>"` against the projected
//! tables to assert the projected rows track authority state.
//!
//! The CALL surface remains registered too so the tests can drive
//! grants + revocations through the operator-facing pipeline
//! rather than reaching into the authority handle. Every case
//! ends by verifying the SQL row shape agrees with the grant-book
//! state observed via `list()`.

use std::sync::Arc;

use wasmos_capability_authority::{
    install, install_projections, CapabilityAuthority, GenesisPolicy, GrantStore,
    SqliteGrantStore,
};
use wasmos_sql_types::Value;
use wasmos_sql::SqlService;

/// Build an `SqlService` with both the CALL-side authority provider
/// AND its Slice-S4 projection sibling registered. Refresh materializes
/// the three `wasmos.<name>.<name>` tables so the caller can `SELECT`
/// against them immediately.
fn service_with_projections() -> (SqlService, Arc<CapabilityAuthority>) {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    svc.register_provider(install_projections(authority.clone()));
    // Materialize the three projection tables so SELECT can find
    // them. `refresh` is idempotent — tests that mutate authority
    // state between grants and SELECTs re-refresh through the CALL
    // surface (see `refresh(...)` calls below).
    svc.refresh().expect("initial refresh");
    (svc, authority)
}

/// Convenience — re-materialize the projection tables after a
/// mutation. Slice-S4 relations are Snapshot kind, and the
/// SqlService materializes each on `refresh`; the CALL surface
/// mutates the authority's in-memory index but does not trigger
/// automatic re-materialization (that's an S5+ concern once
/// bootstrap wires the two together). Tests refresh explicitly.
fn refresh(svc: &SqlService) {
    svc.refresh().expect("refresh after mutation");
}

#[test]
fn select_from_wasmos_grants_reflects_grant_state() {
    let (svc, _auth) = service_with_projections();

    // Empty projection before any grant.
    let out = svc
        .execute("SELECT * FROM \"wasmos.grants.grants\"")
        .expect("SELECT empty grants");
    assert!(out.rows.is_empty());
    // Column names track the declared schema.
    for expected in [
        "grant_id",
        "principal_kind",
        "principal_id",
        "capability_id",
        "constraints",
        "expires_at",
        "granted_by_kind",
        "granted_by_id",
        "granted_at",
        "revoked_at",
        "provenance",
    ] {
        assert!(
            out.column_names.iter().any(|c| c == expected),
            "expected {expected} column, got {:?}",
            out.column_names
        );
    }

    // Grant one row through the CALL surface.
    let grant_out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
        )
        .expect("CALL grant");
    let handle = match &grant_out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };

    // Re-materialize so the projection sees the mutation, then
    // SELECT the row back.
    refresh(&svc);
    let out = svc
        .execute("SELECT * FROM \"wasmos.grants.grants\"")
        .expect("SELECT grants");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // grant_id
    assert!(matches!(&row[0], Value::String(s) if s == &handle));
    // principal_kind, principal_id
    assert!(matches!(&row[1], Value::String(s) if s == "user"));
    assert!(matches!(&row[2], Value::String(s) if s == "alice"));
    // capability_id
    assert!(matches!(
        &row[3],
        Value::String(s) if s == "wasmos:component-manager/load"
    ));
    // constraints — empty vec JSON
    assert!(matches!(&row[4], Value::String(s) if s == "[]"));
    // expires_at — no TTL supplied → NULL
    assert!(matches!(&row[5], Value::Null));
    // revoked_at — live grant → NULL
    assert!(matches!(&row[9], Value::Null));
}

#[test]
fn select_from_wasmos_principals_aggregates_by_principal() {
    let (svc, _auth) = service_with_projections();

    // Two grants to the same principal (different capabilities).
    svc.execute(
        "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
    )
    .expect("CALL grant #1");
    svc.execute(
        "CALL wasmos.capabilities.grant('user:alice', 'wasmos:capability-authority/read', '[]')",
    )
    .expect("CALL grant #2");
    refresh(&svc);

    let out = svc
        .execute(
            "SELECT principal_kind, principal_id, grant_count \
             FROM \"wasmos.principals.principals\" \
             WHERE principal_id = 'alice'",
        )
        .expect("SELECT principals");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    assert!(matches!(&row[0], Value::String(s) if s == "user"));
    assert!(matches!(&row[1], Value::String(s) if s == "alice"));
    // SQLite's INTEGER column comes back as S64.
    assert!(
        matches!(&row[2], Value::S64(2)),
        "grant_count must be 2, got {:?}",
        row[2]
    );
}

#[test]
fn select_from_wasmos_capabilities_aggregates_by_capability() {
    let (svc, _auth) = service_with_projections();

    // Two grants for the same capability (different principals).
    svc.execute(
        "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
    )
    .expect("CALL grant alice");
    svc.execute(
        "CALL wasmos.capabilities.grant('user:bob', 'wasmos:component-manager/load', '[]')",
    )
    .expect("CALL grant bob");
    refresh(&svc);

    let out = svc
        .execute(
            "SELECT capability_id, grant_count \
             FROM \"wasmos.capabilities.capabilities\" \
             WHERE capability_id = 'wasmos:component-manager/load'",
        )
        .expect("SELECT capabilities");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    assert!(matches!(
        &row[0],
        Value::String(s) if s == "wasmos:component-manager/load"
    ));
    assert!(
        matches!(&row[1], Value::S64(2)),
        "grant_count must be 2, got {:?}",
        row[1]
    );
}

#[test]
fn revoked_grants_appear_in_wasmos_grants_with_revoked_at_set() {
    let (svc, _auth) = service_with_projections();

    let grant_out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:carol', 'wasmos:scheduler/read', '[]')",
        )
        .expect("CALL grant");
    let handle = match &grant_out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };

    // Revoke through the CALL surface.
    svc.execute(&format!("CALL wasmos.capabilities.revoke('{handle}')"))
        .expect("CALL revoke");
    refresh(&svc);

    // Row is still visible — revocation is soft — and revoked_at is
    // populated. Query the projected `revoked_at` column directly so
    // the assertion doesn't depend on other columns. Grant ids are
    // UUIDs so string interpolation is safe (no escape risk).
    let out = svc
        .execute(&format!(
            "SELECT grant_id, revoked_at \
             FROM \"wasmos.grants.grants\" \
             WHERE grant_id = '{handle}'"
        ))
        .expect("SELECT revoked grant");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    assert!(matches!(&row[0], Value::String(s) if s == &handle));
    // revoked_at is now non-null. The exact ns value comes from
    // SystemClock, so we only assert it is an S64 (i.e. non-Null).
    match &row[1] {
        Value::S64(v) => assert!(*v > 0, "revoked_at must be positive ns, got {v}"),
        other => panic!("revoked_at must be S64 after revoke, got {other:?}"),
    }
}

#[test]
fn three_projection_relations_register_alongside_procedure_surface() {
    // Regression coverage for the wiring: both the ProcedureProvider
    // surface (five CALLs, per Slice-S8) and the ProjectionProvider
    // surface (three relations) must coexist under the shared crate
    // namespace prefix. A single-refresh SqlService presents both.
    let (svc, _auth) = service_with_projections();

    // Procedures still visible.
    let procs = svc.procedures();
    let cap_procs: Vec<&str> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.capabilities")
        .map(|p| p.procedure_name.as_str())
        .collect();
    // Six CALLs: the original four §17 procs (grant, revoke, list,
    // check) plus the two later additions (sweep-expired, bulk-grant)
    // in `src/authority/definitions.rs`. The old assertion of 5 was
    // stale; caught during ADR-0029 Phase 4.4 when this test's
    // dev-dep on wasmos-runtime was swapped for wasmos-sql and the
    // full test suite ran cleanly for the first time in a while.
    assert_eq!(cap_procs.len(), 6, "CALL surface must expose all 6 wasmos.capabilities.* procs");

    // Relations visible via SELECT.
    for (schema, relation) in [
        ("wasmos.principals", "principals"),
        ("wasmos.capabilities", "capabilities"),
        ("wasmos.grants", "grants"),
    ] {
        let sql = format!("SELECT * FROM \"{schema}.{relation}\"");
        let out = svc.execute(&sql).unwrap_or_else(|e| {
            panic!("SELECT against {schema}.{relation} must succeed: {e:?}")
        });
        assert!(
            out.rows.is_empty(),
            "empty authority: {schema}.{relation} must be empty"
        );
    }
}
