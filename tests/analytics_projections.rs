//! Slice-8 tests for the analytics projection provider + the
//! SqlService multi-provider registration path.
//!
//! Direct-trait coverage of AnalyticsProjections's schemas + scan;
//! then end-to-end via init() proving both providers coexist in the
//! same :memory: SQLite (SqlService materializes wasmos.* and
//! wasmos_history.* tables side-by-side, queries UNION cleanly).

use wasmos_runtime::analytics::AnalyticsProjections;
use wasmos_runtime::projections::{
    ProjectionError, ProjectionProvider, RelationKind, ScanRequest, Value,
};

fn empty_scan(schema: &str, relation: &str) -> ScanRequest {
    ScanRequest {
        schema_name: schema.into(),
        relation_name: relation.into(),
        filter: None,
        limit: None,
        principal: "test".into(),
        capabilities: vec![],
    }
}

#[test]
fn analytics_schemas_advertise_wasmos_history_and_telemetry() {
    let a = AnalyticsProjections::new();
    let schemas = a.schemas();
    let names: Vec<_> = schemas.iter().map(|s| s.schema_name.as_str()).collect();
    assert_eq!(names, vec!["wasmos_history", "telemetry"]);

    // wasmos_history has audit_events + instance_events.
    let hist = &schemas[0];
    assert_eq!(hist.relations.len(), 2);
    let rels: Vec<_> = hist.relations.iter().map(|r| r.relation_name.as_str()).collect();
    assert_eq!(rels, vec!["audit_events", "instance_events"]);
    // Both are EventLog kind — spec §24 says analytical data is
    // append-only.
    assert!(matches!(hist.relations[0].kind, RelationKind::EventLog));
    assert!(matches!(hist.relations[1].kind, RelationKind::EventLog));

    // telemetry has metrics.
    let telem = &schemas[1];
    assert_eq!(telem.relations.len(), 1);
    assert_eq!(telem.relations[0].relation_name, "metrics");
    assert!(matches!(telem.relations[0].kind, RelationKind::EventLog));
}

#[test]
fn analytics_scans_return_empty_row_streams() {
    let a = AnalyticsProjections::new();
    for (schema, rel) in [
        ("wasmos_history", "audit_events"),
        ("wasmos_history", "instance_events"),
        ("telemetry", "metrics"),
    ] {
        let out = a.scan(&empty_scan(schema, rel)).expect(&format!("scan {schema}.{rel}"));
        assert!(
            out.rows.is_empty(),
            "{schema}.{rel} is placeholder in slice 8 — expected empty rows"
        );
    }
}

#[test]
fn analytics_unknown_schema_returns_schema_not_found() {
    let a = AnalyticsProjections::new();
    let err = a
        .scan(&empty_scan("nope.nada", "audit_events"))
        .expect_err("unknown schema must error");
    assert_eq!(err, ProjectionError::SchemaNotFound);
}

#[test]
fn analytics_unknown_relation_returns_relation_not_found() {
    let a = AnalyticsProjections::new();
    let err = a
        .scan(&empty_scan("wasmos_history", "not_a_real_relation"))
        .expect_err("unknown relation must error");
    assert_eq!(err, ProjectionError::RelationNotFound);
}

// ---------------------------------------------------------------------
// End-to-end via init() — both providers coexist in one SqlService.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn init_makes_wasmos_history_queryable_via_sql() {
    let system = wasmos_runtime::bootstrap::init().await.expect("init");

    // SELECT against a wasmos_history table must work — the
    // SqlService materialized the analytics provider's tables
    // alongside system's.
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos_history.audit_events\"")
        .expect("select");
    assert_eq!(out.rows.len(), 0, "audit_events is empty placeholder");
    // Column names present so downstream SELECT-projection queries
    // can target them.
    assert!(out.column_names.iter().any(|c| c == "event_id"));
    assert!(out.column_names.iter().any(|c| c == "principal"));
    assert!(out.column_names.iter().any(|c| c == "details_digest"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_makes_telemetry_metrics_queryable_via_sql() {
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT * FROM \"telemetry.metrics\"")
        .expect("select");
    assert_eq!(out.rows.len(), 0);
    assert!(out.column_names.iter().any(|c| c == "metric_name"));
    assert!(out.column_names.iter().any(|c| c == "dimensions"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_engine_query_fails_cleanly_in_slice_9a() {
    // Slice 9a payoff: dual-engine routing means a query that
    // references tables from both engines fails with a specific
    // InvalidArgument rather than a no-such-table trap. Slice 9b
    // will handle this via side-materialization.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let err = system
        .sql()
        .execute(
            "SELECT 'system' AS src, system_id AS id FROM \"wasmos.system.info\" \
             UNION ALL \
             SELECT 'history' AS src, event_id AS id FROM \"wasmos_history.audit_events\"",
        )
        .expect_err("cross-engine query must fail in slice 9a");
    match err {
        wasmos_runtime::sql::SqlError::InvalidArgument(msg) => {
            assert!(
                msg.contains("cross-engine"),
                "error should mention cross-engine routing: {msg}"
            );
        }
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_engine_owns_wasmos_star() {
    // The 7 wasmos.* tables live in the SQLite engine; sqlite_master
    // counts them. wasmos_history.* / telemetry.* aren't here — they
    // live in DuckDB, invisible to sqlite_master.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             ORDER BY name",
        )
        .expect("sqlite_master");
    // 7 wasmos.* tables per slice 7.
    assert_eq!(
        out.rows.len(),
        7,
        "expected 7 wasmos.* tables in the SQLite engine, got {}",
        out.rows.len()
    );
    // None of them should be wasmos_history / telemetry — those
    // belong to DuckDB.
    for row in &out.rows {
        if let Value::String(name) = &row[0] {
            assert!(!name.starts_with("wasmos_history"), "SQLite owns wasmos.* only, saw {name}");
            assert!(!name.starts_with("telemetry"), "SQLite owns wasmos.* only, saw {name}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn duckdb_engine_owns_wasmos_history_and_telemetry() {
    // Symmetric check: each of the 3 analytical tables IS in the
    // DuckDB engine — a UNION ALL of COUNT(*) queries touches
    // every table and confirms it exists (no "table not found"
    // error path) while yielding 3 rows of zero (empty
    // placeholder rows in slice 9a).
    //
    // Only-DuckDB refs → router picks DuckDB → succeeds. If any
    // of these tables had accidentally been assigned to SQLite by
    // a misconfiguration, this query would trap on one of them.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT COUNT(*) AS c FROM \"wasmos_history.audit_events\" \
             UNION ALL \
             SELECT COUNT(*) AS c FROM \"wasmos_history.instance_events\" \
             UNION ALL \
             SELECT COUNT(*) AS c FROM \"telemetry.metrics\"",
        )
        .expect("count analytical tables");
    assert_eq!(out.rows.len(), 3, "expected one COUNT row per analytical table");
    for row in &out.rows {
        assert!(
            matches!(&row[0], Value::S64(0)),
            "all analytical tables are empty placeholders in slice 9a"
        );
    }
}
