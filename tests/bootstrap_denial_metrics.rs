//! ADR-0016 companion — end-to-end denial metrics wiring.
//!
//! Exercises the boot path through the public `init()` entry point:
//!
//! - The `system.metrics.wired` boot event lands in the boot_events
//!   projection alongside `system.audit.wired` with the expected
//!   phase + payload.
//! - `SELECT * FROM "wasmos.system.metrics.denials"` on a fresh boot
//!   returns zero rows (the projection is queryable, schema resolves,
//!   no accidental bumps happened during startup itself).
//! - Driving a `check(...)` denial through the runtime's exposed
//!   `Arc<CapabilityAuthority>` bumps the shared counter, and the
//!   projection surfaces the row on the very next SELECT — same
//!   `Arc<InMemoryDenialCounter>` flows through both the authority
//!   and the projection, as the bootstrap contract guarantees.

use wasmos_capability_authority::{CapabilityId, Decision, Principal};
use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn metrics_boot_event_lands_alongside_audit_wiring() {
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute(
            "SELECT phase, event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.metrics.wired'",
        )
        .expect("select metrics wired event");
    assert_eq!(
        out.rows.len(),
        1,
        "metrics wiring must emit exactly one boot event",
    );
    // Phase-6g is deliberately adjacent to phase-6f (audit.wired) so
    // ops filtering on `phase LIKE 'phase-6%'` picks up both wiring
    // events in one scan.
    assert!(
        matches!(&out.rows[0][0], Value::String(s) if s == "phase-6g"),
        "expected phase-6g, got {:?}",
        out.rows[0][0],
    );
    let msg = match &out.rows[0][2] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    assert!(
        msg.contains("counter=in-memory"),
        "hardcoded-default boot must land on in-memory counter: {msg}",
    );
    assert!(
        msg.contains("tenant=default"),
        "hardcoded-default boot must land on the default tenant: {msg}",
    );
    assert!(
        msg.contains("consumers=chronos,capability-authority,component-manager"),
        "metrics wiring must record every consumer: {msg}",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn denials_projection_returns_zero_rows_on_fresh_boot() {
    // The projection is registered at boot; a healthy boot with no
    // enforce flip should not bump any counter itself. The SELECT
    // surface must resolve (schema + relation exist) and return an
    // empty row set — proves the wiring hooked in.
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute(
            "SELECT kind, tenant, capability, subject_kind, count \
             FROM \"wasmos.system.metrics.denials\"",
        )
        .expect("select denials must resolve schema");
    assert!(
        out.rows.is_empty(),
        "no bumps during boot; got rows: {:?}",
        out.rows,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn authority_check_deny_lands_row_in_denials_projection() {
    // Drive a `check(...)` denial through the runtime's exposed
    // authority handle. The authority holds the same
    // `Arc<InMemoryDenialCounter>` the projection reads — so the
    // very next SELECT sees the bumped row without any explicit
    // "flush" call.
    let system = init().await.expect("init must succeed");
    let authority = system.authority();
    let d = authority.check(
        &Principal::user("alice"),
        // A capability alice has no grant for and that does not sit
        // in the bootstrap-paradox namespace — guaranteed Deny.
        &CapabilityId::new("wasmos:component-manager/load").unwrap(),
        &[],
    );
    assert!(matches!(d, Decision::Deny(_)), "expected Deny, got {d:?}");

    // Refresh the SqlService — snapshot projections materialize into
    // the :memory: SQLite on scan, so a fresh SELECT after a bump
    // needs a refresh to re-materialize the projection's rows into
    // the queryable table. Same call operators reach for after any
    // mutation that lands outside the CALL/SELECT boundary.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh after bump");

    let out = system
        .sql()
        .execute(
            "SELECT kind, tenant, capability, subject_kind, count \
             FROM \"wasmos.system.metrics.denials\"",
        )
        .expect("select denials");
    assert_eq!(
        out.rows.len(),
        1,
        "one denial bump ⇒ one row; got {:?}",
        out.rows,
    );
    let row = &out.rows[0];
    // Column order matches the projection's declared schema.
    assert!(
        matches!(&row[0], Value::String(s) if s == "wasmos.capabilities.check.denied"),
        "kind, got {:?}",
        row[0],
    );
    assert!(
        matches!(&row[1], Value::String(s) if s == "default"),
        "tenant should be the default from hardcoded config, got {:?}",
        row[1],
    );
    assert!(
        matches!(&row[2], Value::String(s) if s == "wasmos:component-manager/load"),
        "capability, got {:?}",
        row[2],
    );
    assert!(
        matches!(&row[3], Value::String(s) if s == "user"),
        "subject_kind should be `user` for Principal::user(...), got {:?}",
        row[3],
    );
    match &row[4] {
        Value::S64(n) => assert_eq!(*n, 1i64, "one bump ⇒ count = 1"),
        other => panic!("count column must be S64, got {other:?}"),
    }

    // Second denial with the same key bumps the same row's count.
    let d = authority.check(
        &Principal::user("alice"),
        &CapabilityId::new("wasmos:component-manager/load").unwrap(),
        &[],
    );
    assert!(matches!(d, Decision::Deny(_)));
    // Refresh again so the count-increment lands in the queryable
    // materialization.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh after second bump");
    let out = system
        .sql()
        .execute(
            "SELECT count FROM \"wasmos.system.metrics.denials\" \
             WHERE capability = 'wasmos:component-manager/load'",
        )
        .expect("select denials after second bump");
    assert_eq!(out.rows.len(), 1);
    match &out.rows[0][0] {
        Value::S64(n) => assert_eq!(*n, 2i64, "same key ⇒ count increments in place"),
        other => panic!("expected S64, got {other:?}"),
    }
}
