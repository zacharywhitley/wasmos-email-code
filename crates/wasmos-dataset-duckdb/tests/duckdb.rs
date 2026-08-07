//! Integration tests for [`wasmos_dataset_duckdb::DuckDbDataset`].
//!
//! Covers the WIT `dataset` contract end-to-end against an
//! in-memory DuckDB:
//!
//! - `query` returns the full result set as a viz-shaped payload.
//! - `query` surfaces bind parameters positionally.
//! - `query` maps DuckDB errors to `DatasetError` variants
//!   (parse vs execution).
//! - `subscribe` emits `Initial` first, then `Delta`s as the
//!   underlying table changes.
//! - `Subscription::close` (and `Drop`) aborts the poller cleanly.
//!
//! The subscription tests use a short poll interval (10ms) so the
//! suite runs in seconds; the Phase-3 DBSP subscription won't need
//! a poller at all.

use std::time::Duration;

use tokio::time::timeout;

use wasmos_dataset_duckdb::{
    Cell, ColumnType, Dataset, DatasetError, DuckDbDataset, ParameterValue,
    Query, Row, SubscriptionUpdate,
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
        .query(Query::new("SELECT category, value FROM sales ORDER BY category"))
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
        .subscribe(Query::new("SELECT category, value FROM sales ORDER BY category"))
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
        .subscribe(Query::new("SELECT category, value FROM sales ORDER BY category"))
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
        db.query(Query::new("SELECT * FROM sales")).await.expect("ok")
    })
    .await;
    assert!(ok.is_ok(), "provider hung after subscription drop");
}
