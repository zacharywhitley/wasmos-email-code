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
async fn init_publishes_configuration_attempts_via_sql() {
    // Slice 7: init()'s discovery walk lands in the
    // wasmos.configuration.attempts relation. With no env var set
    // (typical test env), there's exactly one attempt — the
    // hardcoded-default that Selected.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT attempt_index, candidate, outcome_kind \
             FROM \"wasmos.configuration.attempts\" \
             ORDER BY attempt_index",
        )
        .expect("select attempts");
    assert!(!out.rows.is_empty(), "attempts relation must be populated");
    // Last row must be the Selected candidate (the walk stops there).
    let last = out.rows.last().unwrap();
    assert!(matches!(&last[2], Value::String(s) if s == "selected"));
    // At least one hardcoded-default row present.
    let has_default = out.rows.iter().any(|r| {
        matches!(&r[1], Value::String(s) if s == "hardcoded-default")
    });
    assert!(has_default, "hardcoded-default must appear in attempts");
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_configuration_sources_via_sql() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT source_id, source_type FROM \"wasmos.configuration.sources\"",
        )
        .expect("select sources");
    // Hardcoded default carries one provenance record.
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(s) if s == "hardcoded-default"));
    assert!(matches!(&out.rows[0][1], Value::String(s) if s == "in-code"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_boot_events_via_sql_in_sequence() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT sequence, phase, event_code \
             FROM \"wasmos.system.events.boot_events\" \
             ORDER BY sequence",
        )
        .expect("select boot_events");
    // Slice 7 baseline emitted 3 events. Slice 9c-2a inserts one
    // additional phase-6a `sql.extensions.discovered` event between
    // phase-4 and phase-8 so operators see the extension-discovery
    // walk in the boot record. Total: 4 events in the happy path
    // with no operator-supplied SQL extensions.
    assert_eq!(out.rows.len(), 4);
    // Sequence is monotonic starting at 0.
    for (i, row) in out.rows.iter().enumerate() {
        assert!(matches!(&row[0], Value::S64(v) if *v == i as i64));
    }
    // Event codes in order.
    let codes: Vec<String> = out
        .rows
        .iter()
        .map(|r| match &r[2] {
            Value::String(s) => s.clone(),
            _ => panic!("string expected"),
        })
        .collect();
    assert_eq!(
        codes,
        vec![
            "boot.context.assigned",
            "config.discovery.selected",
            "sql.extensions.discovered",
            "boot.record.published",
        ]
    );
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
