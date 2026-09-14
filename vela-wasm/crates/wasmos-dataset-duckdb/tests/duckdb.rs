//! Integration tests for [`wasmos_dataset_duckdb::DuckDbDataset`].
//!
//! Covers the WIT `dataset` contract end-to-end against an
//! in-memory DuckDB:
//!
//! - `query` returns the full result set as a viz-shaped payload.
//! - `query` surfaces bind parameters positionally AND by name
//!   (Phase-3).
//! - `query` marshals rich parameter types — list / blob /
//!   decimal — on send AND lifts them from result rows on receive
//!   (Phase-3).
//! - `query` maps DuckDB errors to `DatasetError` variants
//!   (parse vs execution).
//! - `subscribe` emits `Initial` first, then `Delta`s as the
//!   underlying table changes.
//! - `Subscription::close` (and `Drop`) aborts the poller cleanly.
//!
//! The subscription tests use a short poll interval (10ms) so the
//! suite runs in seconds; the Phase-3 DBSP subscription won't need
//! a poller at all.

// The wildcard arms in assertion `match` blocks below are the
// canonical "any other tag panics" shape for negative assertions;
// naming each unmatched variant explicitly bloats the test text
// without buying any additional signal.
#![allow(clippy::match_wildcard_for_single_variants)]

use std::time::Duration;

use tokio::time::timeout;

use wasmos_dataset_duckdb::{
    ApplySpec, Cell, ColumnType, ColumnValue, Dataset, DatasetError, DecimalPayload, DuckDbDataset,
    ParameterValue, Query, Row, ScalarCell, ScalarParameter, SubscriptionUpdate,
};

fn seed(db: &DuckDbDataset) {
    db.execute_batch(
        r"
        CREATE TABLE sales (
            category TEXT NOT NULL,
            value    DOUBLE NOT NULL
        );
        INSERT INTO sales VALUES ('alpha', 12), ('bravo', 28), ('charlie', 19);
        ",
    )
    .expect("seed sales");
}

#[tokio::test]
async fn query_returns_full_result_set() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let payload = db
        .query(Query::new(
            "SELECT category, value FROM sales ORDER BY category",
        ))
        .await
        .expect("query ok");

    assert_eq!(payload.columns.len(), 2);
    assert_eq!(payload.columns[0].name.as_ref(), "category");
    assert_eq!(payload.columns[1].name.as_ref(), "value");
    // Column-type inference refines from the first non-null cell.
    assert_eq!(payload.columns[0].column_type, ColumnType::String);
    assert_eq!(payload.columns[1].column_type, ColumnType::Number);

    assert_eq!(payload.rows.len(), 3);
    assert!(matches!(payload.rows[0].cells[0], Cell::String(ref s) if s == "alpha"));
    assert!(matches!(payload.rows[0].cells[1], Cell::Number(n) if (n - 12.0).abs() < f64::EPSILON));
}

#[tokio::test]
async fn query_uses_positional_bind_parameters() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let payload = db
        .query(
            Query::new("SELECT category FROM sales WHERE value > ?")
                .with_param(ParameterValue::Number(15.0)),
        )
        .await
        .expect("query ok");

    // 'bravo' (28) and 'charlie' (19) satisfy value > 15.
    assert_eq!(payload.rows.len(), 2);
    let names: Vec<&str> = payload
        .rows
        .iter()
        .filter_map(|r| match &r.cells[0] {
            Cell::String(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"bravo"));
    assert!(names.contains(&"charlie"));
}

#[tokio::test]
async fn query_maps_parse_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    let err = db
        .query(Query::new("NOT VALID SQL"))
        .await
        .expect_err("parse error");
    match err {
        DatasetError::ParseError(_) => {}
        other => panic!("expected ParseError, got {other:?}"),
    }
}

#[tokio::test]
async fn query_maps_execution_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    let err = db
        .query(Query::new("SELECT * FROM nonexistent_table"))
        .await
        .expect_err("execution error");
    match err {
        DatasetError::ExecutionError(_) => {}
        other => panic!("expected ExecutionError, got {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_emits_initial_then_delta_on_insert() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(10));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new(
            "SELECT category, value FROM sales ORDER BY category",
        ))
        .await
        .expect("subscribe ok");

    // Initial payload.
    let initial = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("initial did not arrive")
        .expect("channel not drained");
    match initial {
        SubscriptionUpdate::Initial(payload) => {
            assert_eq!(payload.rows.len(), 3);
        }
        other => panic!("expected Initial, got {other:?}"),
    }

    // Insert a new row; the poller diffs it out as a positive delta.
    db.execute_batch("INSERT INTO sales VALUES ('delta', 35);")
        .expect("insert");

    let delta = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("delta did not arrive")
        .expect("channel not drained");
    match delta {
        SubscriptionUpdate::Delta(d) => {
            assert_eq!(d.positive.len(), 1);
            assert!(d.negative.is_empty());
            // First cell should be the category text.
            assert!(matches!(&d.positive[0].cells[0], Cell::String(s) if s == "delta"));
        }
        other => panic!("expected Delta, got {other:?}"),
    }

    sub.close();
}

#[tokio::test]
async fn subscribe_emits_negative_delta_on_delete() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(10));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new(
            "SELECT category, value FROM sales ORDER BY category",
        ))
        .await
        .expect("subscribe ok");

    // Drain the initial.
    let _ = sub.next().await;

    db.execute_batch("DELETE FROM sales WHERE category = 'bravo';")
        .expect("delete");

    let delta = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("delta did not arrive")
        .expect("channel not drained");
    match delta {
        SubscriptionUpdate::Delta(d) => {
            assert!(d.positive.is_empty());
            assert_eq!(d.negative.len(), 1);
            let removed_row: &Row = &d.negative[0];
            assert!(matches!(&removed_row.cells[0], Cell::String(s) if s == "bravo"));
        }
        other => panic!("expected Delta, got {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_close_aborts_poller() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(10));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new("SELECT * FROM sales"))
        .await
        .expect("subscribe ok");
    // Drain initial.
    let _ = sub.next().await;

    sub.close();

    // After close, `next` returns None (channel closed).
    let after = timeout(Duration::from_millis(200), sub.next())
        .await
        .expect("close should drain within the timeout");
    assert!(after.is_none(), "expected None after close, got {after:?}");
}

#[tokio::test]
async fn subscribe_drop_aborts_poller() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(10));
    seed(&db);

    {
        let mut sub = db
            .subscribe(Query::new("SELECT * FROM sales"))
            .await
            .expect("subscribe ok");
        let _ = sub.next().await;
        // Sub dropped here.
    }

    // If the poller kept the connection mutex indefinitely, this
    // second query would deadlock. Guard with a timeout to fail
    // loud rather than hanging.
    let ok = timeout(Duration::from_secs(2), async {
        db.query(Query::new("SELECT * FROM sales"))
            .await
            .expect("ok")
    })
    .await;
    assert!(ok.is_ok(), "provider hung after subscription drop");
}

// ---------------------------------------------------------------------
// Phase-3 landings — named parameters + rich types
// ---------------------------------------------------------------------

#[tokio::test]
async fn query_uses_named_bind_parameters() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let payload = db
        .query(
            Query::new("SELECT category FROM sales WHERE value > $floor")
                .with_named("floor", ParameterValue::Number(15.0)),
        )
        .await
        .expect("query ok");

    // Same filter as the positional test — 'bravo' (28) and
    // 'charlie' (19) satisfy value > 15.
    assert_eq!(payload.rows.len(), 2);
    let names: Vec<&str> = payload
        .rows
        .iter()
        .filter_map(|r| match &r.cells[0] {
            Cell::String(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"bravo"));
    assert!(names.contains(&"charlie"));
}

#[tokio::test]
async fn query_rejects_undeclared_named_parameter() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // The SQL declares $floor; the bindings include $ceiling instead
    // — the driver has to surface a structured error, not silently
    // treat the missing bind as NULL.
    let err = db
        .query(
            Query::new("SELECT category FROM sales WHERE value > $floor")
                .with_named("ceiling", ParameterValue::Number(15.0)),
        )
        .await
        .expect_err("undeclared named parameter");
    match err {
        DatasetError::ExecutionError(msg) => {
            assert!(
                msg.contains("ceiling"),
                "message should name the offender: {msg}"
            );
        }
        other => panic!("expected ExecutionError, got {other:?}"),
    }
}

#[tokio::test]
async fn query_binds_list_parameter() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // list_contains(?, sales.category) — the list literal binds to
    // a DuckDB LIST parameter; DuckDB's list_contains returns rows
    // whose category equals any element.
    let payload = db
        .query(
            Query::new("SELECT category FROM sales WHERE list_contains(?, category)").with_param(
                ParameterValue::List(vec![
                    ScalarParameter::String("alpha".into()),
                    ScalarParameter::String("charlie".into()),
                ]),
            ),
        )
        .await
        .expect("query ok");

    assert_eq!(payload.rows.len(), 2);
    let names: Vec<&str> = payload
        .rows
        .iter()
        .filter_map(|r| match &r.cells[0] {
            Cell::String(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"alpha"));
    assert!(names.contains(&"charlie"));
}

#[tokio::test]
async fn query_binds_blob_parameter_and_lifts_blob_cell() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch("CREATE TABLE artefacts (id INTEGER, payload BLOB);")
        .expect("seed artefacts");

    // Bind a blob parameter into an INSERT, then SELECT it back —
    // the round-trip is the assertion that BLOB survives the send /
    // receive path.
    db.query(
        Query::new("INSERT INTO artefacts VALUES (1, ?)")
            .with_param(ParameterValue::Blob(vec![0x01, 0x02, 0x03, 0xFF])),
    )
    .await
    .expect("insert ok");

    let payload = db
        .query(Query::new("SELECT payload FROM artefacts WHERE id = 1"))
        .await
        .expect("select ok");

    assert_eq!(payload.rows.len(), 1);
    assert_eq!(payload.columns[0].column_type, ColumnType::Blob);
    match &payload.rows[0].cells[0] {
        Cell::Blob(bytes) => {
            assert_eq!(bytes.as_slice(), &[0x01, 0x02, 0x03, 0xFF]);
        }
        other => panic!("expected Blob cell, got {other:?}"),
    }
}

#[tokio::test]
async fn query_binds_decimal_parameter_and_lifts_decimal_cell() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch("CREATE TABLE ledger (id INTEGER, amount DECIMAL(9,2));")
        .expect("seed ledger");

    db.query(
        Query::new("INSERT INTO ledger VALUES (1, ?)")
            .with_param(ParameterValue::Decimal(DecimalPayload::new(9, 2, "123.45"))),
    )
    .await
    .expect("insert ok");

    let payload = db
        .query(Query::new("SELECT amount FROM ledger WHERE id = 1"))
        .await
        .expect("select ok");

    assert_eq!(payload.rows.len(), 1);
    assert_eq!(payload.columns[0].column_type, ColumnType::Decimal);
    match &payload.rows[0].cells[0] {
        Cell::Decimal(payload) => {
            assert_eq!(payload.precision, 9);
            assert_eq!(payload.scale, 2);
            assert_eq!(payload.value, "123.45");
        }
        other => panic!("expected Decimal cell, got {other:?}"),
    }
}

#[tokio::test]
async fn query_rejects_malformed_decimal_parameter() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch("CREATE TABLE ledger (id INTEGER, amount DECIMAL(9,2));")
        .expect("seed ledger");

    // Non-numeric decimal string — the parser rejects it before the
    // driver ever sees the bind.
    let err =
        db.query(Query::new("INSERT INTO ledger VALUES (1, ?)").with_param(
            ParameterValue::Decimal(DecimalPayload::new(9, 2, "not-a-number")),
        ))
        .await
        .expect_err("malformed decimal");
    match err {
        DatasetError::ExecutionError(msg) => {
            assert!(msg.to_lowercase().contains("decimal"));
        }
        other => panic!("expected ExecutionError, got {other:?}"),
    }
}

#[tokio::test]
async fn query_lifts_list_cell_from_result_row() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch(
        "CREATE TABLE bags (id INTEGER, tags INTEGER[]);
         INSERT INTO bags VALUES (1, [10, 20, 30]);",
    )
    .expect("seed bags");

    let payload = db
        .query(Query::new("SELECT tags FROM bags WHERE id = 1"))
        .await
        .expect("select ok");

    assert_eq!(payload.rows.len(), 1);
    assert_eq!(payload.columns[0].column_type, ColumnType::List);
    match &payload.rows[0].cells[0] {
        Cell::List(items) => {
            assert_eq!(items.len(), 3);
            let mut got: Vec<f64> = items
                .iter()
                .filter_map(|c| match c {
                    ScalarCell::Number(n) => Some(*n),
                    _ => None,
                })
                .collect();
            got.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(got, vec![10.0, 20.0, 30.0]);
        }
        other => panic!("expected List cell, got {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_named_parameter_round_trip() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(10));
    seed(&db);

    // Same wire shape as `subscribe_emits_initial_then_delta_on_insert`
    // but the query binds by name — asserts the subscription path
    // (which snapshots via execute_snapshot, same as query) accepts
    // the named-parameter shape.
    let mut sub = db
        .subscribe(
            Query::new(
                "SELECT category, value FROM sales WHERE value > $floor \
                 ORDER BY category",
            )
            .with_named("floor", ParameterValue::Number(15.0)),
        )
        .await
        .expect("subscribe ok");

    let initial = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("initial did not arrive")
        .expect("channel not drained");
    match initial {
        SubscriptionUpdate::Initial(payload) => {
            // Only 'bravo' (28) and 'charlie' (19) satisfy the filter.
            assert_eq!(payload.rows.len(), 2);
        }
        other => panic!("expected Initial, got {other:?}"),
    }

    sub.close();
}

#[tokio::test]
async fn query_binds_named_list_parameter() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // Named + list combined — the rewriter has to expand `$picks`
    // into `[$picks__0, $picks__1]` and bind synthetic scalars.
    let payload = db
        .query(
            Query::new(
                "SELECT category FROM sales \
                 WHERE list_contains($picks, category)",
            )
            .with_named(
                "picks",
                ParameterValue::List(vec![
                    ScalarParameter::String("alpha".into()),
                    ScalarParameter::String("charlie".into()),
                ]),
            ),
        )
        .await
        .expect("query ok");

    assert_eq!(payload.rows.len(), 2);
}

#[tokio::test]
async fn query_binds_empty_list_parameter() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // An empty list produces `list_value()` in the rewritten SQL,
    // which DuckDB accepts as an empty list literal.
    // `list_contains([], anything) = false`, so no rows.
    let payload = db
        .query(
            Query::new("SELECT category FROM sales WHERE list_contains(?, category)")
                .with_param(ParameterValue::List(Vec::new())),
        )
        .await
        .expect("query ok");

    assert!(payload.rows.is_empty());
}

#[tokio::test]
async fn query_positional_bind_survives_string_with_question_mark() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // A `?` inside a single-quoted literal must NOT be counted as
    // a placeholder; the walker skips string regions. The literal
    // itself is a red-herring the ordinal counter must ignore.
    let payload = db
        .query(
            Query::new("SELECT '?' AS marker, category FROM sales WHERE category = ?")
                .with_param(ParameterValue::String("bravo".into())),
        )
        .await
        .expect("query ok");

    assert_eq!(payload.rows.len(), 1);
    assert!(matches!(&payload.rows[0].cells[0], Cell::String(s) if s == "?"));
}

#[tokio::test]
async fn query_lifts_blob_and_decimal_in_multi_column_row() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch(
        "CREATE TABLE mixed (
            id INTEGER,
            payload BLOB,
            amount DECIMAL(5,2)
         );
         INSERT INTO mixed VALUES (1, 'ab', 12.34);",
    )
    .expect("seed mixed");

    let payload = db
        .query(Query::new("SELECT id, payload, amount FROM mixed"))
        .await
        .expect("select ok");

    assert_eq!(payload.rows.len(), 1);
    assert_eq!(payload.columns.len(), 3);
    assert_eq!(payload.columns[0].column_type, ColumnType::Number);
    assert_eq!(payload.columns[1].column_type, ColumnType::Blob);
    assert_eq!(payload.columns[2].column_type, ColumnType::Decimal);
    match &payload.rows[0].cells[1] {
        Cell::Blob(bytes) => assert_eq!(bytes, b"ab"),
        other => panic!("expected Blob, got {other:?}"),
    }
    match &payload.rows[0].cells[2] {
        Cell::Decimal(d) => {
            assert_eq!(d.scale, 2);
            assert_eq!(d.value, "12.34");
        }
        other => panic!("expected Decimal, got {other:?}"),
    }
}

#[test]
fn query_builder_forbids_mixing_positional_and_named() {
    // Positional first, then named — mixing is a design mistake the
    // builder rejects at panic-time so the wire never carries it.
    let base = Query::new("SELECT ?").with_param(ParameterValue::Number(1.0));
    let result = std::panic::catch_unwind(|| base.with_named("floor", ParameterValue::Number(2.0)));
    assert!(result.is_err(), "mixing positional then named must panic");

    // Named first, then positional — same failure mode.
    let base = Query::new("SELECT $x").with_named("x", ParameterValue::Number(1.0));
    let result = std::panic::catch_unwind(|| base.with_param(ParameterValue::Number(2.0)));
    assert!(result.is_err(), "mixing named then positional must panic");
}

// ---------------------------------------------------------------------
// Phase-3 write side — `apply` + delta fan-out
// Landed 2026-08-08 per D-018 §Follows-from write-side candidate.
// ---------------------------------------------------------------------

/// Seed a table with a primary-key so upsert conflict tests have a
/// well-defined key. Columns are `id INTEGER PRIMARY KEY, label TEXT,
/// score DOUBLE`.
fn seed_keyed(db: &DuckDbDataset) {
    db.execute_batch(
        r"
        CREATE TABLE items (
            id    INTEGER PRIMARY KEY,
            label TEXT NOT NULL,
            score DOUBLE NOT NULL
        );
        INSERT INTO items VALUES (1, 'alpha', 10), (2, 'bravo', 20);
        ",
    )
    .expect("seed items");
}

fn cell_i(n: i64) -> Cell {
    Cell::Number(n as f64)
}
fn cell_s(s: &str) -> Cell {
    Cell::String(s.to_owned())
}
fn cell_f(n: f64) -> Cell {
    Cell::Number(n)
}
fn row(cells: Vec<Cell>) -> Row {
    Row { cells }
}

#[tokio::test]
async fn apply_insert_appends_rows_and_returns_delta() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::insert(
            "sales",
            vec![row(vec![cell_s("delta"), cell_f(41.0)])],
        ))
        .await
        .expect("insert ok");

    assert_eq!(result.affected_rows, 1);
    // The returned delta is the DBSP-shaped delta a subscriber
    // against `sales` would observe — one positive row, no negatives.
    assert_eq!(result.delta.positive.len(), 1);
    assert!(result.delta.negative.is_empty());
    assert!(matches!(&result.delta.positive[0].cells[0], Cell::String(s) if s == "delta"));

    // The row is really persisted — re-query to confirm.
    let payload = db
        .query(Query::new(
            "SELECT category FROM sales WHERE category = 'delta'",
        ))
        .await
        .expect("query ok");
    assert_eq!(payload.rows.len(), 1);
}

#[tokio::test]
async fn apply_insert_conflict_maps_to_write_conflict() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);

    let err = db
        .apply(ApplySpec::insert(
            "items",
            // id = 1 already exists — PK conflict.
            vec![row(vec![cell_i(1), cell_s("dup"), cell_f(99.0)])],
        ))
        .await
        .expect_err("PK conflict");
    match err {
        DatasetError::WriteConflict(_) => {}
        other => panic!("expected WriteConflict, got {other:?}"),
    }
}

#[tokio::test]
async fn apply_insert_multiple_rows_atomic_rollback_on_conflict() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);

    // Second row conflicts with id = 1. DuckDB rolls the whole
    // multi-VALUES statement back — neither row lands.
    let err = db
        .apply(ApplySpec::insert(
            "items",
            vec![
                row(vec![cell_i(99), cell_s("new"), cell_f(50.0)]),
                row(vec![cell_i(1), cell_s("dup"), cell_f(50.0)]),
            ],
        ))
        .await
        .expect_err("PK conflict on second row");
    assert!(matches!(err, DatasetError::WriteConflict(_)));

    // Verify id=99 is NOT in the table (whole statement rolled back).
    let payload = db
        .query(Query::new("SELECT id FROM items WHERE id = 99"))
        .await
        .expect("query ok");
    assert!(payload.rows.is_empty(), "atomic insert should roll back");
}

#[tokio::test]
async fn apply_upsert_inserts_fresh_row_and_returns_positive_delta() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);

    let result = db
        .apply(ApplySpec::upsert(
            "items",
            vec![row(vec![cell_i(3), cell_s("charlie"), cell_f(30.0)])],
            vec!["id".to_owned()],
        ))
        .await
        .expect("upsert ok");
    assert_eq!(result.affected_rows, 1);
    assert_eq!(result.delta.positive.len(), 1);
    assert!(result.delta.negative.is_empty());
}

#[tokio::test]
async fn apply_upsert_overwrites_existing_row_and_returns_paired_delta() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);

    // id=1 already exists as ('alpha', 10). Upsert overrides its
    // label + score.
    let result = db
        .apply(ApplySpec::upsert(
            "items",
            vec![row(vec![cell_i(1), cell_s("alpha-2"), cell_f(11.5)])],
            vec!["id".to_owned()],
        ))
        .await
        .expect("upsert ok");
    // The DBSP delta drops the old row and adds the new.
    assert_eq!(result.delta.positive.len(), 1);
    assert_eq!(result.delta.negative.len(), 1);
    assert!(matches!(&result.delta.positive[0].cells[1], Cell::String(s) if s == "alpha-2"));
    assert!(matches!(&result.delta.negative[0].cells[1], Cell::String(s) if s == "alpha"));
}

#[tokio::test]
async fn apply_upsert_is_idempotent() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);

    let spec = ApplySpec::upsert(
        "items",
        vec![row(vec![cell_i(5), cell_s("echo"), cell_f(50.0)])],
        vec!["id".to_owned()],
    );
    // First upsert — fresh insert.
    db.apply(spec.clone()).await.expect("first ok");
    // Second upsert — matches key, overwrites with identical values.
    let second = db.apply(spec).await.expect("second ok");
    // Second call is a no-op from the table's POV — no observable
    // row change, so the delta is empty.
    assert!(second.delta.is_empty());

    // Table state: exactly one row with id=5.
    let payload = db
        .query(Query::new("SELECT id FROM items WHERE id = 5"))
        .await
        .expect("query ok");
    assert_eq!(payload.rows.len(), 1);
}

#[tokio::test]
async fn apply_update_sets_and_returns_paired_delta() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    // Set every row with value > 20 to value = 100.
    let result = db
        .apply(ApplySpec::update(
            "sales",
            vec![ColumnValue::new("value", ParameterValue::Number(100.0))],
            Query::new("value > ?").with_param(ParameterValue::Number(20.0)),
        ))
        .await
        .expect("update ok");
    // 'bravo' (28) matches; 'alpha' (12) and 'charlie' (19) don't.
    assert_eq!(result.affected_rows, 1);
    // Delta: the old bravo row drops, the new bravo row lands.
    assert_eq!(result.delta.positive.len(), 1);
    assert_eq!(result.delta.negative.len(), 1);
    assert!(matches!(&result.delta.positive[0].cells[0], Cell::String(s) if s == "bravo"));
    assert!(
        matches!(&result.delta.positive[0].cells[1], Cell::Number(n) if (n - 100.0).abs() < f64::EPSILON)
    );
}

#[tokio::test]
async fn apply_update_with_named_where_binds() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::update(
            "sales",
            vec![ColumnValue::new("value", ParameterValue::Number(0.0))],
            Query::new("category = $target")
                .with_named("target", ParameterValue::String("alpha".into())),
        ))
        .await
        .expect("update ok");
    assert_eq!(result.affected_rows, 1);
    assert_eq!(result.delta.positive.len(), 1);
    assert!(matches!(&result.delta.positive[0].cells[0], Cell::String(s) if s == "alpha"));
    assert!(matches!(&result.delta.positive[0].cells[1], Cell::Number(n) if *n == 0.0));
}

#[tokio::test]
async fn apply_update_with_empty_where_touches_every_row() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::update(
            "sales",
            vec![ColumnValue::new("value", ParameterValue::Number(7.0))],
            Query::new(""),
        ))
        .await
        .expect("update ok");
    // All three original rows touched.
    assert_eq!(result.affected_rows, 3);
    assert_eq!(result.delta.positive.len(), 3);
    assert_eq!(result.delta.negative.len(), 3);
}

#[tokio::test]
async fn apply_delete_removes_matching_row_and_returns_negative_delta() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::delete(
            "sales",
            Query::new("category = ?").with_param(ParameterValue::String("bravo".into())),
        ))
        .await
        .expect("delete ok");
    assert_eq!(result.affected_rows, 1);
    assert!(result.delta.positive.is_empty());
    assert_eq!(result.delta.negative.len(), 1);
    assert!(matches!(&result.delta.negative[0].cells[0], Cell::String(s) if s == "bravo"));
}

#[tokio::test]
async fn apply_delete_no_match_is_not_an_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::delete(
            "sales",
            Query::new("category = ?").with_param(ParameterValue::String("nonexistent".into())),
        ))
        .await
        .expect("delete no-match ok");
    // Zero-match delete: affected = 0, delta is empty.
    assert_eq!(result.affected_rows, 0);
    assert!(result.delta.is_empty());
}

#[tokio::test]
async fn apply_delete_with_empty_where_drops_every_row() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);

    let result = db
        .apply(ApplySpec::delete("sales", Query::new("")))
        .await
        .expect("delete ok");
    assert_eq!(result.affected_rows, 3);
    assert!(result.delta.positive.is_empty());
    assert_eq!(result.delta.negative.len(), 3);
}

#[tokio::test]
async fn apply_unknown_table_maps_to_unknown_table_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    let err = db
        .apply(ApplySpec::insert(
            "nonexistent_table",
            vec![row(vec![cell_i(1)])],
        ))
        .await
        .expect_err("unknown table");
    match err {
        DatasetError::UnknownTable(msg) => {
            assert!(msg.contains("nonexistent_table"));
        }
        other => panic!("expected UnknownTable, got {other:?}"),
    }
}

#[tokio::test]
async fn apply_insert_shape_mismatch_maps_to_execution_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db); // sales has 2 columns
    let err = db
        .apply(ApplySpec::insert(
            "sales",
            vec![row(vec![cell_s("only-one-cell")])],
        ))
        .await
        .expect_err("shape mismatch");
    assert!(matches!(err, DatasetError::ExecutionError(_)));
}

#[tokio::test]
async fn apply_insert_fans_delta_to_matching_subscription() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        // Use a longer poll cadence so the fan-out delta from apply
        // reaches the subscriber BEFORE the poll_loop ticks and might
        // observe the same change independently — the write-side
        // guard should still prevent duplication either way, but this
        // makes the test signal clean.
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new(
            "SELECT category, value FROM sales ORDER BY category",
        ))
        .await
        .expect("subscribe ok");
    // Drain the initial.
    let _ = timeout(Duration::from_millis(500), sub.next())
        .await
        .unwrap();

    // Apply an insert.
    db.apply(ApplySpec::insert(
        "sales",
        vec![row(vec![cell_s("delta"), cell_f(41.0)])],
    ))
    .await
    .expect("insert ok");

    // Subscriber sees the delta as an ordinary Delta update —
    // indistinguishable from a poll-observed change.
    let upd = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("delta did not arrive")
        .expect("channel not drained");
    match upd {
        SubscriptionUpdate::Delta(d) => {
            assert_eq!(d.positive.len(), 1);
            assert!(d.negative.is_empty());
            assert!(matches!(&d.positive[0].cells[0], Cell::String(s) if s == "delta"));
        }
        other => panic!("expected Delta, got {other:?}"),
    }
    sub.close();
}

#[tokio::test]
async fn apply_update_fans_paired_delta_to_subscription() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new(
            "SELECT category, value FROM sales ORDER BY category",
        ))
        .await
        .expect("subscribe ok");
    let _ = timeout(Duration::from_millis(500), sub.next())
        .await
        .unwrap();

    db.apply(ApplySpec::update(
        "sales",
        vec![ColumnValue::new("value", ParameterValue::Number(999.0))],
        Query::new("category = ?").with_param(ParameterValue::String("alpha".into())),
    ))
    .await
    .expect("update ok");

    let upd = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("delta did not arrive")
        .expect("channel not drained");
    match upd {
        SubscriptionUpdate::Delta(d) => {
            // Paired: old ('alpha', 12) → new ('alpha', 999).
            assert_eq!(d.positive.len(), 1);
            assert_eq!(d.negative.len(), 1);
            assert!(
                matches!(&d.positive[0].cells[1], Cell::Number(n) if (n - 999.0).abs() < f64::EPSILON)
            );
            assert!(
                matches!(&d.negative[0].cells[1], Cell::Number(n) if (n - 12.0).abs() < f64::EPSILON)
            );
        }
        other => panic!("expected Delta, got {other:?}"),
    }
    sub.close();
}

#[tokio::test]
async fn apply_fans_delta_to_multiple_subscriptions() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub_a = db
        .subscribe(Query::new("SELECT category, value FROM sales"))
        .await
        .expect("sub A ok");
    let mut sub_b = db
        .subscribe(Query::new("SELECT category, value FROM sales"))
        .await
        .expect("sub B ok");
    let _ = timeout(Duration::from_millis(500), sub_a.next())
        .await
        .unwrap();
    let _ = timeout(Duration::from_millis(500), sub_b.next())
        .await
        .unwrap();

    db.apply(ApplySpec::insert(
        "sales",
        vec![row(vec![cell_s("delta"), cell_f(50.0)])],
    ))
    .await
    .expect("insert ok");

    for (name, sub) in [("A", &mut sub_a), ("B", &mut sub_b)] {
        let upd = timeout(Duration::from_millis(500), sub.next())
            .await
            .unwrap_or_else(|_| panic!("sub {name} did not receive delta"))
            .unwrap_or_else(|| panic!("sub {name} channel drained"));
        assert!(matches!(upd, SubscriptionUpdate::Delta(_)));
    }
    sub_a.close();
    sub_b.close();
}

#[tokio::test]
async fn apply_delete_no_match_does_not_fan_delta() {
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new("SELECT category FROM sales"))
        .await
        .expect("subscribe ok");
    let _ = timeout(Duration::from_millis(500), sub.next())
        .await
        .unwrap();

    // Delete matches nothing.
    db.apply(ApplySpec::delete(
        "sales",
        Query::new("category = ?").with_param(ParameterValue::String("nope".into())),
    ))
    .await
    .expect("no-match delete ok");

    // Subscriber sees no delta within the short window — nothing to fan.
    let after = timeout(Duration::from_millis(200), sub.next()).await;
    assert!(after.is_err(), "no delta expected; got {after:?}");
    sub.close();
}

#[tokio::test]
async fn apply_delta_shape_matches_subscription_filter() {
    // A subscription that filters WHERE value > 15 sees only rows
    // matching that predicate. When apply inserts a row that DOES
    // match, the subscriber sees exactly that row; when apply inserts
    // one that DOESN'T match, the subscriber sees no delta.
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new(
            "SELECT category, value FROM sales WHERE value > 15",
        ))
        .await
        .expect("subscribe ok");
    let _ = timeout(Duration::from_millis(500), sub.next())
        .await
        .unwrap();

    // Insert a row that DOES match the WHERE — sub sees it.
    db.apply(ApplySpec::insert(
        "sales",
        vec![row(vec![cell_s("delta"), cell_f(41.0)])],
    ))
    .await
    .expect("insert ok");
    let upd = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("delta did not arrive")
        .expect("channel not drained");
    assert!(matches!(upd, SubscriptionUpdate::Delta(d) if d.positive.len() == 1));

    // Insert a row that does NOT match the WHERE — sub sees nothing.
    db.apply(ApplySpec::insert(
        "sales",
        vec![row(vec![cell_s("epsilon"), cell_f(5.0)])],
    ))
    .await
    .expect("insert ok");
    let after = timeout(Duration::from_millis(200), sub.next()).await;
    assert!(after.is_err(), "filtered subscriber should see no delta");
    sub.close();
}

#[tokio::test]
async fn apply_upsert_row_shape_mismatch_maps_to_execution_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db); // 3 cols
    let err = db
        .apply(ApplySpec::upsert(
            "items",
            vec![row(vec![cell_i(1), cell_s("only-two-cells")])], // 2 cells
            vec!["id".to_owned()],
        ))
        .await
        .expect_err("shape mismatch");
    assert!(matches!(err, DatasetError::ExecutionError(_)));
}

#[tokio::test]
async fn apply_upsert_rejects_key_column_not_in_table() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed_keyed(&db);
    let err = db
        .apply(ApplySpec::upsert(
            "items",
            vec![row(vec![cell_i(9), cell_s("nope"), cell_f(9.0)])],
            vec!["ghost_column".to_owned()],
        ))
        .await
        .expect_err("bogus key col");
    // The helper rejects with ExecutionError before DuckDB even sees it.
    assert!(matches!(err, DatasetError::ExecutionError(_)));
}

#[tokio::test]
async fn apply_update_with_empty_set_is_execution_error() {
    let db = DuckDbDataset::in_memory().expect("open");
    seed(&db);
    let err = db
        .apply(ApplySpec::update("sales", Vec::new(), Query::new("")))
        .await
        .expect_err("empty SET");
    assert!(matches!(err, DatasetError::ExecutionError(_)));
}

#[tokio::test]
async fn apply_round_trips_rich_cell_types_through_insert() {
    let db = DuckDbDataset::in_memory().expect("open");
    db.execute_batch(
        "CREATE TABLE mixed (
             id INTEGER PRIMARY KEY,
             payload BLOB,
             amount DECIMAL(9,2),
             tags INTEGER[]
         );",
    )
    .expect("seed mixed");

    let result = db
        .apply(ApplySpec::insert(
            "mixed",
            vec![row(vec![
                cell_i(1),
                Cell::Blob(vec![0xAA, 0xBB, 0xCC]),
                Cell::Decimal(DecimalPayload::new(9, 2, "42.50")),
                Cell::List(vec![
                    ScalarCell::Number(1.0),
                    ScalarCell::Number(2.0),
                    ScalarCell::Number(3.0),
                ]),
            ])],
        ))
        .await
        .expect("insert ok");
    assert_eq!(result.affected_rows, 1);

    let payload = db
        .query(Query::new(
            "SELECT id, payload, amount, tags FROM mixed WHERE id = 1",
        ))
        .await
        .expect("read back");
    assert_eq!(payload.rows.len(), 1);
    let cells = &payload.rows[0].cells;
    assert!(matches!(&cells[1], Cell::Blob(b) if b == &[0xAA, 0xBB, 0xCC]));
    assert!(matches!(&cells[2], Cell::Decimal(d) if d.value == "42.50" && d.scale == 2));
    match &cells[3] {
        Cell::List(items) => assert_eq!(items.len(), 3),
        other => panic!("expected List, got {other:?}"),
    }
}

#[tokio::test]
async fn apply_closed_subscription_does_not_receive_delta() {
    // A closed sub should be pruned; a subsequent apply must not
    // attempt to send onto its (dropped) channel.
    let db = DuckDbDataset::in_memory()
        .expect("open")
        .with_poll_interval(Duration::from_millis(500));
    seed(&db);

    let mut sub = db
        .subscribe(Query::new("SELECT category FROM sales"))
        .await
        .expect("subscribe ok");
    let _ = timeout(Duration::from_millis(500), sub.next())
        .await
        .unwrap();
    sub.close();
    drop(sub);

    // Apply should complete cleanly with no panic even though the
    // sub is gone.
    db.apply(ApplySpec::insert(
        "sales",
        vec![row(vec![cell_s("delta"), cell_f(50.0)])],
    ))
    .await
    .expect("insert ok");
}
