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
async fn two_providers_tables_coexist_in_one_sqlite() {
    // Slice 8 payoff: prove the multi-provider registration path
    // works. UNION across wasmos.system.info (from
    // SystemProjections) and wasmos_history.audit_events (from
    // AnalyticsProjections) — if the two providers' tables weren't
    // co-materialized, the query would fail with no-such-table on
    // one of them.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT 'system' AS src, system_id AS id FROM \"wasmos.system.info\" \
             UNION ALL \
             SELECT 'history' AS src, event_id AS id FROM \"wasmos_history.audit_events\"",
        )
        .expect("union across providers");
    // SystemProjections has 1 row; AnalyticsProjections has 0. So
    // exactly 1 row comes back.
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(s) if s == "system"));
}

#[tokio::test(flavor = "multi_thread")]
async fn total_schema_count_across_both_providers() {
    // Sanity: init()-materialized SqlService knows about every
    // registered provider's schemas. sqlite_master reports one
    // entry per table — count the wasmos.* / wasmos_history.* /
    // telemetry.* namespaces.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND (name LIKE 'wasmos.%' OR name LIKE 'wasmos_history.%' \
                  OR name LIKE 'telemetry.%') \
             ORDER BY name",
        )
        .expect("select master");
    // Slice 8 total: 7 wasmos.* (system.info, runtime.providers/features,
    // components.instances, configuration.attempts/sources,
    // system.events.boot_events) + 2 wasmos_history.* (audit_events,
    // instance_events) + 1 telemetry.* (metrics) = 10.
    assert_eq!(
        out.rows.len(),
        10,
        "expected 10 catalog tables, got {}",
        out.rows.len()
    );
}
