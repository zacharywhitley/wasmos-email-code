//! [`DuckDbDataset`] — the Phase-2 DuckDB reference provider.
//!
//! Satisfies [`crate::dataset::Dataset`] against an in-memory or
//! file-backed DuckDB instance. Behaviour matches the WIT contract:
//!
//! - `query(spec)` runs the SQL, converts each column + row into
//!   the viz-shaped [`crate::DatasetPayload`], and returns.
//! - `subscribe(spec)` polls the query on a fixed cadence
//!   ([`DEFAULT_POLL_INTERVAL`], overridable via
//!   [`DuckDbDataset::with_poll_interval`]), diffs each snapshot
//!   against the previous, and emits DBSP-shaped deltas
//!   (`positive` = rows new to this snapshot; `negative` = rows
//!   dropped from the previous snapshot).
//!
//! # Concurrency
//!
//! `duckdb::Connection` is not `Send + Sync`, so the provider
//! guards it behind a `std::sync::Mutex<Connection>` and dispatches
//! every DB call to `tokio::task::spawn_blocking`. This preserves
//! the async trait's non-blocking contract without introducing a
//! full connection pool — a production provider should wrap
//! `r2d2` or `bb8-duckdb` around this pattern.
//!
//! # Diff semantics
//!
//! The Phase-2 poller diffs against the entire previous result set
//! using row-position + cell-equality. Positional keying keeps the
//! shape simple; a DBSP-native provider (Phase-3) will surface real
//! DBSP z-weighted deltas without the O(n) snapshot cost.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use duckdb::types::{Value, ValueRef};
use duckdb::{params_from_iter, Connection, ToSql};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::dataset::{Dataset, Subscription};
use crate::types::{
    Cell, Column, ColumnType, DatasetError, DatasetPayload, Delta,
    ParameterValue, Query, Row, SubscriptionUpdate,
};

/// Default polling cadence for [`DuckDbDataset::subscribe`]. Chosen
/// small enough that an interactive `<vela-chart>` viewer sees
/// changes within one animation frame's worth of time, large
/// enough that a full-table diff on a modest dataset is trivially
/// cheap. Real deployments override via
/// [`DuckDbDataset::with_poll_interval`].
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------

/// A DuckDB-backed [`Dataset`] implementation. Constructed from an
/// in-memory or file path; every method dispatches DB work to
/// `spawn_blocking` so the async trait stays honest.
pub struct DuckDbDataset {
    conn: Arc<Mutex<Connection>>,
    poll_interval: Duration,
}

impl DuckDbDataset {
    /// Open an in-memory DuckDB instance. Fresh state per call.
    pub fn in_memory() -> Result<Self, DatasetError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DatasetError::ExecutionError(e.to_string()))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            poll_interval: DEFAULT_POLL_INTERVAL,
        })
    }

    /// Open a file-backed DuckDB instance at `path`. Creates the
    /// file if it does not exist.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, DatasetError> {
        let conn = Connection::open(path)
            .map_err(|e| DatasetError::ExecutionError(e.to_string()))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            poll_interval: DEFAULT_POLL_INTERVAL,
        })
    }

    /// Override the poll cadence for subscriptions. Chaining-style.
    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Run an arbitrary DDL / DML statement against the underlying
    /// connection. Test / setup convenience — the primary API is
    /// the [`Dataset`] trait.
    pub fn execute_batch(&self, sql: &str) -> Result<(), DatasetError> {
        let conn = self.conn.lock().expect("DuckDB mutex poisoned");
        conn.execute_batch(sql)
            .map_err(|e| DatasetError::ExecutionError(e.to_string()))
    }

}

#[async_trait]
impl Dataset for DuckDbDataset {
    async fn query(
        &self,
        q: Query,
    ) -> Result<DatasetPayload, DatasetError> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("DuckDB mutex poisoned");
            execute_snapshot(&guard, &q)
        })
        .await
        .map_err(|e| DatasetError::ExecutionError(format!("join: {e}")))?
    }

    async fn subscribe(
        &self,
        q: Query,
    ) -> Result<Box<dyn Subscription>, DatasetError> {
        // Snapshot once synchronously so `subscribe` fails at the
        // Result boundary if the query is malformed. The initial
        // payload is emitted from the background task.
        let initial = {
            let conn = Arc::clone(&self.conn);
            let q_clone = q.clone();
            tokio::task::spawn_blocking(move || {
                let guard = conn.lock().expect("DuckDB mutex poisoned");
                execute_snapshot(&guard, &q_clone)
            })
            .await
            .map_err(|e| {
                DatasetError::ExecutionError(format!("join: {e}"))
            })??
        };

        let (tx, rx) = mpsc::channel(16);
        let conn = Arc::clone(&self.conn);
        let interval = self.poll_interval;

        // The initial update is enqueued eagerly so a caller who
        // awaits `next()` immediately sees it without waiting for
        // the first tick.
        let _ = tx.try_send(SubscriptionUpdate::Initial(initial.clone()));

        let handle = tokio::spawn(poll_loop(conn, q, interval, initial, tx));

        Ok(Box::new(DuckDbSubscription {
            rx,
            join: Some(handle),
        }))
    }
}

// ---------------------------------------------------------------------
// Subscription
// ---------------------------------------------------------------------

/// A live-query subscription against a [`DuckDbDataset`]. Backed by
/// a `tokio::sync::mpsc` channel fed by a background poller.
pub struct DuckDbSubscription {
    rx: mpsc::Receiver<SubscriptionUpdate>,
    join: Option<JoinHandle<()>>,
}

#[async_trait]
impl Subscription for DuckDbSubscription {
    async fn next(&mut self) -> Option<SubscriptionUpdate> {
        self.rx.recv().await
    }

    fn close(&mut self) {
        if let Some(handle) = self.join.take() {
            handle.abort();
        }
        // Draining the receiver + dropping it here would race the
        // in-flight poll task; `abort` guarantees the task's next
        // await point exits.
        self.rx.close();
    }
}

impl Drop for DuckDbSubscription {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------
// Background poller
// ---------------------------------------------------------------------

/// The subscription poller. Snapshots the query on a fixed cadence,
/// diffs against `previous`, and enqueues deltas onto `tx`. Exits
/// when the receiver is dropped (send fails) or the task is
/// aborted.
async fn poll_loop(
    conn: Arc<Mutex<Connection>>,
    query: Query,
    interval: Duration,
    initial: DatasetPayload,
    tx: mpsc::Sender<SubscriptionUpdate>,
) {
    let mut previous = initial;
    let mut ticker = tokio::time::interval(interval);
    // Skip the first tick — it fires immediately by default, and
    // the initial payload was already enqueued from `subscribe`.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let conn = Arc::clone(&conn);
        let q_clone = query.clone();
        let snapshot = match tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("DuckDB mutex poisoned");
            execute_snapshot(&guard, &q_clone)
        })
        .await
        {
            Ok(Ok(snap)) => snap,
            Ok(Err(err)) => {
                tracing::warn!(?err, "dataset poll failed; closing subscription");
                break;
            }
            Err(join_err) => {
                tracing::warn!(?join_err, "dataset poll join failed");
                break;
            }
        };
        let delta = diff_snapshots(&previous, &snapshot);
        previous = snapshot;
        if delta.is_empty() {
            continue;
        }
        if tx.send(SubscriptionUpdate::Delta(delta)).await.is_err() {
            break;
        }
    }
}

// ---------------------------------------------------------------------
// Snapshot execution + row lifting
// ---------------------------------------------------------------------

fn execute_snapshot(
    conn: &Connection,
    q: &Query,
) -> Result<DatasetPayload, DatasetError> {
    let mut stmt = conn.prepare(&q.sql).map_err(map_prepare_error)?;

    let params: Vec<Value> =
        q.parameters.iter().map(parameter_to_value).collect();
    let param_refs: Vec<&dyn ToSql> =
        params.iter().map(|v| v as &dyn ToSql).collect();

    // Execute first — the duckdb driver reports column metadata as
    // "not yet executed" if we probe before `.query(...)`.
    let mut rows_iter = stmt
        .query(params_from_iter(param_refs.iter().copied()))
        .map_err(map_execute_error)?;

    // With the query executed, column names are available via the
    // Rows's underlying Statement handle (`Rows::as_ref` returns
    // `Option<&Statement>`). Column types default to String and
    // refine per-row from the observed `ValueRef` variant (the
    // renderer branches on cell tag, so a String-typed column
    // carrying number cells still renders).
    let (column_count, column_names) = match rows_iter.as_ref() {
        Some(stmt_ref) => {
            let count = stmt_ref.column_count();
            let names: Vec<String> = (0..count)
                .map(|i| {
                    stmt_ref
                        .column_name(i)
                        .ok()
                        .cloned()
                        .unwrap_or_default()
                })
                .collect();
            (count, names)
        }
        None => (0, Vec::new()),
    };
    let mut columns: Vec<Column> = column_names
        .into_iter()
        .map(|name| Column {
            name: Arc::from(name.as_str()),
            column_type: ColumnType::String,
        })
        .collect();

    let mut rows: Vec<Row> = Vec::new();
    while let Some(row) = rows_iter.next().map_err(map_execute_error)? {
        let mut cells = Vec::with_capacity(column_count);
        for i in 0..column_count {
            let vr = row.get_ref(i).map_err(map_execute_error)?;
            cells.push(value_ref_to_cell(&vr));
            // Refine the column type from the observed cell.
            if let Some(col) = columns.get_mut(i) {
                col.column_type = infer_column_type(&cells[i], col.column_type);
            }
        }
        rows.push(Row { cells });
    }

    Ok(DatasetPayload { columns, rows })
}

fn map_prepare_error(err: duckdb::Error) -> DatasetError {
    let s = err.to_string();
    // DuckDB surfaces parse failures as `SqliteFailure` with a
    // "Parser Error" prefix; treat them as parse errors so callers
    // can surface a syntax-error hint.
    if s.contains("Parser Error") || s.contains("syntax error") {
        DatasetError::ParseError(s)
    } else {
        DatasetError::ExecutionError(s)
    }
}

fn map_execute_error(err: duckdb::Error) -> DatasetError {
    DatasetError::ExecutionError(err.to_string())
}

fn parameter_to_value(p: &ParameterValue) -> Value {
    match p {
        ParameterValue::String(s) => Value::Text(s.clone()),
        ParameterValue::Number(n) => Value::Double(*n),
        ParameterValue::Boolean(b) => Value::Boolean(*b),
        // Cast to i64 for DuckDB; upper bit wraps if the caller
        // stuffed a u64 past i64::MAX (which is billions of years
        // past epoch — not a Phase-2 concern).
        ParameterValue::Temporal(t) => Value::BigInt(*t as i64),
        ParameterValue::Null => Value::Null,
    }
}

/// Lift a DuckDB `ValueRef` into a viz-shaped `Cell`. The DuckDB
/// value spectrum is much broader than the Phase-2 cell vocabulary
/// (blobs, decimals, arrays, structs); those collapse to the
/// closest matching cell or `String` fallback.
fn value_ref_to_cell(vr: &ValueRef<'_>) -> Cell {
    match vr {
        ValueRef::Null => Cell::Null,
        ValueRef::Boolean(b) => Cell::Boolean(*b),
        ValueRef::TinyInt(i) => Cell::Number(f64::from(*i)),
        ValueRef::SmallInt(i) => Cell::Number(f64::from(*i)),
        ValueRef::Int(i) => Cell::Number(f64::from(*i)),
        ValueRef::BigInt(i) => Cell::Number(*i as f64),
        ValueRef::HugeInt(i) => Cell::Number(*i as f64),
        ValueRef::UTinyInt(i) => Cell::Number(f64::from(*i)),
        ValueRef::USmallInt(i) => Cell::Number(f64::from(*i)),
        ValueRef::UInt(i) => Cell::Number(f64::from(*i)),
        ValueRef::UBigInt(i) => Cell::Number(*i as f64),
        ValueRef::Float(f) => Cell::Number(f64::from(*f)),
        ValueRef::Double(f) => Cell::Number(*f),
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(s) => Cell::String(s.to_owned()),
            Err(_) => Cell::Null,
        },
        // Timestamps + dates fold to epoch-millis Temporal. DuckDB's
        // Timestamp variant carries a `TimeUnit` + `i64`; convert
        // to milliseconds for the Phase-2 wire.
        ValueRef::Timestamp(unit, v) => {
            let ms = duckdb_timestamp_to_millis(*unit, *v);
            Cell::Temporal(ms.max(0) as u64)
        }
        ValueRef::Date32(days) => {
            let ms = (*days as i64).saturating_mul(86_400_000);
            Cell::Temporal(ms.max(0) as u64)
        }
        // Everything else — blobs, intervals, decimals, arrays,
        // structs — collapses to a debug-format string. Real
        // callers that need richer wire shapes upgrade to the
        // Phase-3 vocabulary.
        _ => Cell::String(format!("{vr:?}")),
    }
}

fn duckdb_timestamp_to_millis(unit: duckdb::types::TimeUnit, v: i64) -> i64 {
    use duckdb::types::TimeUnit;
    match unit {
        TimeUnit::Second => v.saturating_mul(1_000),
        TimeUnit::Millisecond => v,
        TimeUnit::Microsecond => v / 1_000,
        TimeUnit::Nanosecond => v / 1_000_000,
    }
}

/// Refine a column's declared type from the first non-null cell
/// observed in it. Keeps `String` as the fallback so a mixed-type
/// column doesn't crash.
fn infer_column_type(cell: &Cell, current: ColumnType) -> ColumnType {
    match cell {
        Cell::Null => current,
        Cell::String(_) => ColumnType::String,
        Cell::Number(_) => ColumnType::Number,
        Cell::Boolean(_) => ColumnType::Boolean,
        Cell::Temporal(_) => ColumnType::Temporal,
    }
}

/// Diff two snapshots into a DBSP-shaped delta. `positive` =
/// rows present in `next` but not in `previous`; `negative` = rows
/// present in `previous` but not in `next`. Uses full-row structural
/// equality — the Phase-2 lenient default the WIT interface's
/// "Ambiguity resolution" note documents. A Phase-3 DBSP-native
/// provider will surface real z-weighted deltas without the diff
/// cost.
fn diff_snapshots(previous: &DatasetPayload, next: &DatasetPayload) -> Delta {
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for row in &next.rows {
        if !previous.rows.iter().any(|r| rows_equal(r, row)) {
            positive.push(row.clone());
        }
    }
    for row in &previous.rows {
        if !next.rows.iter().any(|r| rows_equal(r, row)) {
            negative.push(row.clone());
        }
    }
    Delta { positive, negative }
}

fn rows_equal(a: &Row, b: &Row) -> bool {
    if a.cells.len() != b.cells.len() {
        return false;
    }
    for (l, r) in a.cells.iter().zip(b.cells.iter()) {
        if !cells_equal(l, r) {
            return false;
        }
    }
    true
}

fn cells_equal(a: &Cell, b: &Cell) -> bool {
    match (a, b) {
        (Cell::Null, Cell::Null) => true,
        (Cell::String(l), Cell::String(r)) => l == r,
        (Cell::Number(l), Cell::Number(r)) => l == r,
        (Cell::Boolean(l), Cell::Boolean(r)) => l == r,
        (Cell::Temporal(l), Cell::Temporal(r)) => l == r,
        _ => false,
    }
}
