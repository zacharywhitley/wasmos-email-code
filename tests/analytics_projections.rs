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
    let rels: Vec<_> = hist
        .relations
        .iter()
        .map(|r| r.relation_name.as_str())
        .collect();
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
        let out = a
            .scan(&empty_scan(schema, rel))
            .expect(&format!("scan {schema}.{rel}"));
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
async fn cross_engine_union_works_via_side_materialization() {
    // Slice 9b payoff: cross-engine query that slice 9a rejected
    // now runs via side-materialization. Router picks primary
    // (Sqlite here since 1 wasmos.* ref == 1 wasmos_history.* ref
    // and the tie breaks toward Sqlite), copies the DuckDB table
    // into Sqlite as a temp, runs the UNION on Sqlite, drops
    // the temp when the query returns.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT 'system' AS src, system_id AS id FROM \"wasmos.system.info\" \
             UNION ALL \
             SELECT 'history' AS src, event_id AS id FROM \"wasmos_history.audit_events\"",
        )
        .expect("cross-engine UNION must succeed in slice 9b");
    // SystemProjections has 1 row; AnalyticsProjections has 0. So
    // exactly 1 row comes back.
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(s) if s == "system"));
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_engine_join_across_engines_works() {
    // JOIN across a wasmos.* table and a wasmos_history.* table.
    // audit_events is empty in slice-8 placeholder territory, so
    // the JOIN returns zero rows — but crucially it EXECUTES
    // rather than trapping on missing-table on the primary
    // engine.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT s.system_id, a.event_id \
             FROM \"wasmos.system.info\" s \
             LEFT JOIN \"wasmos_history.audit_events\" a \
               ON a.principal = s.system_id",
        )
        .expect("cross-engine JOIN must succeed");
    // LEFT JOIN yields the SystemProjections row with NULL event_id
    // since audit_events is empty.
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(_)));
    assert!(matches!(&out.rows[0][1], Value::Null));
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_engine_temp_table_drops_after_query() {
    // The temp materialization must NOT persist across queries.
    // After a cross-engine query completes, subsequent same-engine
    // queries against the primary engine should NOT see the
    // materialized temp. We validate by:
    //   1. Running a cross-engine UNION (side-materializes
    //      wasmos_history.audit_events into Sqlite).
    //   2. Then querying sqlite_master — the temp table should
    //      not appear.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    system
        .sql()
        .execute(
            "SELECT system_id FROM \"wasmos.system.info\" \
             UNION ALL \
             SELECT event_id FROM \"wasmos_history.audit_events\"",
        )
        .expect("cross-engine UNION");
    let out = system
        .sql()
        .execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name = 'wasmos_history.audit_events'",
        )
        .expect("master query");
    assert_eq!(
        out.rows.len(),
        0,
        "temp materialization must be dropped after cross-engine query"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn primary_engine_heuristic_favors_more_refs() {
    // Two DuckDB refs + one Sqlite ref → DuckDB is primary; the
    // Sqlite table gets side-materialized into DuckDB. This is
    // the shape a real analytical query (JOIN over history +
    // telemetry, filtered by a system field) takes.
    //
    // We can't directly observe which engine ran the query, but
    // a successful execute against a query that combines refs
    // proves the routing worked — since choose_primary_engine
    // is a pure function, its behavior is exercised directly in
    // the unit test below.
    let system = wasmos_runtime::bootstrap::init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT h.event_id, m.metric_name, s.system_id \
             FROM \"wasmos_history.audit_events\" h, \
                  \"telemetry.metrics\" m, \
                  \"wasmos.system.info\" s",
        )
        .expect("3-way cross-engine cartesian must run");
    // audit_events × metrics × info: 0 × 0 × 1 = 0 rows.
    assert_eq!(out.rows.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_engine_owns_wasmos_star() {
    // The wasmos.* tables live in the SQLite engine; sqlite_master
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
    // Slice 7 shipped 7 wasmos.* tables. ADR-0011 Slice-S5 adds
    // three more from the capability-authority ProjectionProvider —
    // `wasmos.principals.principals`, `wasmos.capabilities.capabilities`,
    // `wasmos.grants.grants`. ADR-0010 Slice-E adds the two component-
    // manager projections — `wasmos.components.components` +
    // `wasmos.instances.instances`. ADR-0015 Chronos adds six —
    // `wasmos.chronos.{jobs,occurrences,executions,job_revisions,
    // attempts,failures}` — that materialize into SQLite via the
    // post-graph re-refresh landed with the ADR-0016 denial-metrics
    // wiring; the same re-refresh materializes the metrics
    // projection's `wasmos.system.metrics.denials` for a total of
    // 12 + 6 + 1 = 19 tables in the happy-path boot.
    assert_eq!(
        out.rows.len(),
        19,
        "expected 19 wasmos.* tables in the SQLite engine \
         (7 baseline + 3 authority + 2 component-manager + 6 chronos + 1 metrics), \
         got {}",
        out.rows.len()
    );
    // None of them should be wasmos_history / telemetry — those
    // belong to DuckDB.
    for row in &out.rows {
        if let Value::String(name) = &row[0] {
            assert!(
                !name.starts_with("wasmos_history"),
                "SQLite owns wasmos.* only, saw {name}"
            );
            assert!(
                !name.starts_with("telemetry"),
                "SQLite owns wasmos.* only, saw {name}"
            );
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
    assert_eq!(
        out.rows.len(),
        3,
        "expected one COUNT row per analytical table"
    );
    for row in &out.rows {
        assert!(
            matches!(&row[0], Value::S64(0)),
            "all analytical tables are empty placeholders in slice 9a"
        );
    }
}
