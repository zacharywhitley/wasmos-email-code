//! Slice-5 tests for `wasmos_runtime::bootstrap::init()`.
//!
//! Proves the whole boot sequence + SQL wiring end-to-end from
//! the public entry point: init() succeeds, System reports the
//! expected lifecycle state + description, and a SELECT against
//! wasmos.system.info round-trips the boot's own system_id.

use wasmos_runtime::bootstrap::{init, SystemState};
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn init_returns_a_ready_system() {
    let system = init().await.expect("init must succeed on slice 5");
    assert_eq!(system.state(), SystemState::Ready);
    assert!(!system.id().is_empty(), "system id must be assigned");
    assert!(!system.boot_id().is_empty(), "boot id must be assigned");
    let d = system.description();
    assert_eq!(d.system_id, system.id());
    assert!(!d.degraded, "healthy boot must not be degraded");
    assert_eq!(d.configuration_id, "embedded-default");
    assert_eq!(d.configuration_version, "1.0.0");
    assert_eq!(d.active_profile.as_deref(), Some("default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_populates_sql_catalog_with_the_boot_snapshot() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT system_id, boot_id, state, degraded, configuration_id \
             FROM \"wasmos.system.info\"",
        )
        .expect("select system.info");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // The row emitted by the SQL layer reflects the SAME id/boot
    // System::id/boot_id report — end-to-end proof that the boot
    // record populated the projection AND the SQL materialization
    // saw those values.
    assert!(matches!(&row[0], Value::String(s) if s == system.id()));
    assert!(matches!(&row[1], Value::String(s) if s == system.boot_id()));
    assert!(matches!(&row[2], Value::String(s) if s == "ready"));
    // Bool round-trips through SQLite as INTEGER 0/1 (documented in
    // sql.rs); slice 5 test asserts the wire representation.
    assert!(matches!(&row[3], Value::S64(0)));
    assert!(matches!(&row[4], Value::String(s) if s == "embedded-default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_runtime_features_via_sql() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.runtime.features\"")
        .expect("count features");
    // Regression guard against silent host-features table drift —
    // slice 3 shipped 7 default entries; changing that list requires
    // touching this test too.
    assert!(matches!(&out.rows[0][0], Value::S64(7)));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_init_calls_produce_distinct_system_ids() {
    // System ids are per-boot fresh; concurrent inits (e.g. from a
    // test that spawns multiple wasmos instances) must not collide.
    // Weaker guarantee than a proper UUID but strong enough for
    // slice 5's ns+random-bytes format.
    let a = init().await.expect("init a");
    let b = init().await.expect("init b");
    assert_ne!(a.id(), b.id(), "system ids must differ across boots");
    assert_ne!(a.boot_id(), b.boot_id(), "boot ids must differ across boots");
}

#[tokio::test(flavor = "multi_thread")]
async fn started_at_and_ready_at_land_in_projection() {
    // Started + ready timestamps come out of SystemTime::now() at
    // Phase 0 and Phase 8. Exact values vary per test run; check
    // both are populated (non-zero, ready_at >= started_at) rather
    // than pinning values.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT started_at, ready_at FROM \"wasmos.system.info\"",
        )
        .expect("select timestamps");
    let row = &out.rows[0];
    let started = match &row[0] {
        Value::S64(v) => *v,
        other => panic!("expected S64 started_at, got {other:?}"),
    };
    let ready = match &row[1] {
        Value::S64(v) => *v,
        other => panic!("expected S64 ready_at, got {other:?}"),
    };
    assert!(started > 0, "started_at must be populated");
    assert!(ready > 0, "ready_at must be populated");
    assert!(
        ready >= started,
        "ready_at ({ready}) must be >= started_at ({started})"
    );
}
