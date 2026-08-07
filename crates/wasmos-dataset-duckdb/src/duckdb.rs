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
use duckdb::types::{Decimal as DuckDecimal, ListType, Value, ValueRef};
use duckdb::{params_from_iter, Connection, Statement, ToSql};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::dataset::{Dataset, Subscription};
use crate::types::{
    Cell, Column, ColumnType, DatasetError, DatasetPayload, DecimalPayload, Delta, NamedParameter,
    ParameterValue, Query, QueryParams, Row, ScalarCell, ScalarParameter, SubscriptionUpdate,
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
        let conn =
            Connection::open(path).map_err(|e| DatasetError::ExecutionError(e.to_string()))?;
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
    async fn query(&self, q: Query) -> Result<DatasetPayload, DatasetError> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().expect("DuckDB mutex poisoned");
            execute_snapshot(&guard, &q)
        })
        .await
        .map_err(|e| DatasetError::ExecutionError(format!("join: {e}")))?
    }

    async fn subscribe(&self, q: Query) -> Result<Box<dyn Subscription>, DatasetError> {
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
            .map_err(|e| DatasetError::ExecutionError(format!("join: {e}")))??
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

fn execute_snapshot(conn: &Connection, q: &Query) -> Result<DatasetPayload, DatasetError> {
    // Rewrite list-typed placeholders before prepare — DuckDB's Rust
    // driver (as of 1.10505.0) does not bind `Value::List` directly
    // (it surfaces "binding List parameters is not yet supported"),
    // but a DuckDB list literal `[?, ?, ?]` binds each element
    // scalar-wise. `rewrite_list_placeholders` walks the SQL and
    // returns the transformed SQL + the flattened parameter
    // sequence; a query without list params round-trips unchanged.
    let (sql, params) = rewrite_list_placeholders(q)?;
    let mut stmt = conn.prepare(&sql).map_err(map_prepare_error)?;

    // Two binding paths. Positional binds through the ergonomic
    // `stmt.query(params_from_iter(...))` — the same shape Phase-2
    // used — because `Statement::query` internally issues the
    // execute call the column-metadata probe below depends on.
    // Named resolves each placeholder name via
    // `Statement::parameter_name` (DuckDB exposes `$name` / `:name`
    // placeholders by name in the prepared statement's parameter-
    // name registry) and binds by the matched ordinal via
    // `raw_bind_parameter`; execution then goes through
    // `raw_execute` (which returns a row count SELECTs discard),
    // and `raw_query` produces the iterator.
    let mut rows_iter = match &params {
        QueryParams::Positional(params) => {
            let values: Vec<Value> = params
                .iter()
                .map(parameter_to_value)
                .collect::<Result<_, _>>()?;
            let param_refs: Vec<&dyn ToSql> = values.iter().map(|v| v as &dyn ToSql).collect();
            stmt.query(params_from_iter(param_refs.iter().copied()))
                .map_err(map_execute_error)?
        }
        QueryParams::Named(named) => {
            bind_named(&mut stmt, named)?;
            // Discard the reported row count — SELECT returns rows,
            // and the driver's raw_execute happily returns 0 for
            // that case; the actual rows land through raw_query.
            let _ = stmt.raw_execute().map_err(map_execute_error)?;
            stmt.raw_query()
        }
    };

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
                .map(|i| stmt_ref.column_name(i).ok().cloned().unwrap_or_default())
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

/// Rewrite the SQL + parameter list to inline list-typed placeholders
/// as DuckDB list literals `[?, ?, ...]`. DuckDB's Rust driver rejects
/// `Value::List` at bind time (upstream limitation flagged in the
/// crate's own tests as "binding List parameters is not yet
/// supported"); expanding the placeholder before prepare lets each
/// list element bind as an ordinary scalar. Non-list queries
/// round-trip the input unchanged.
///
/// # Positional
///
/// Walk the SQL character-by-character (skipping single-quoted
/// strings, double-quoted identifiers, and line/block comments so an
/// embedded `?` in a literal isn't miscounted); each `?` that is not
/// followed by a digit (DuckDB's `?N` numbered variant) advances the
/// ordinal. When a list-typed parameter maps to a `?`, splice in
/// `[?, ?, ...]` (one placeholder per list element) and flatten the
/// list's `ScalarParameter` elements into the outbound parameter
/// vector at the same position.
///
/// # Named
///
/// The same DuckDB driver limitation applies to named binds. Because
/// the named path re-writes each `$name` occurrence uniformly, we
/// expand `$name` → `[$name__0, $name__1, ...]` and emit the flattened
/// list elements under fresh synthetic names. Non-list named
/// parameters pass through unchanged.
/// Reserved fallible signature — future stricter validation
/// (unbalanced placeholders, illegal nested lists) surfaces here
/// without a further signature churn.
#[allow(clippy::unnecessary_wraps)]
fn rewrite_list_placeholders(q: &Query) -> Result<(String, QueryParams), DatasetError> {
    Ok(match &q.parameters {
        QueryParams::Positional(params) => rewrite_positional(&q.sql, params),
        QueryParams::Named(named) => rewrite_named(&q.sql, named),
    })
}

fn rewrite_positional(sql: &str, params: &[ParameterValue]) -> (String, QueryParams) {
    // Fast path — no list parameters, no SQL edits.
    if !params.iter().any(|p| matches!(p, ParameterValue::List(_))) {
        return (sql.to_owned(), QueryParams::Positional(params.to_vec()));
    }
    let mut out_sql = String::with_capacity(sql.len());
    let mut out_params: Vec<ParameterValue> = Vec::with_capacity(params.len());
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut ordinal = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(skip) = skip_sql_ignored(bytes, i) {
            out_sql.push_str(&sql[i..i + skip]);
            i += skip;
            continue;
        }
        if c == b'?' {
            // DuckDB accepts `?N` numbered placeholders; a digit
            // suffix means "reuse ordinal N" so we do NOT advance
            // the walking ordinal. This matches the driver's own
            // parameter-count logic.
            let is_numbered = bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
            if is_numbered {
                out_sql.push('?');
                i += 1;
                continue;
            }
            // A bare `?` — advance ordinal, splice list placeholders
            // when the matching parameter is a List.
            let param = params.get(ordinal);
            ordinal += 1;
            match param {
                Some(ParameterValue::List(items)) => {
                    if items.is_empty() {
                        // DuckDB rejects `[]` without a type
                        // suffix; use `list_value()` which
                        // produces an empty list.
                        out_sql.push_str("list_value()");
                    } else {
                        out_sql.push('[');
                        for k in 0..items.len() {
                            if k > 0 {
                                out_sql.push_str(", ");
                            }
                            out_sql.push('?');
                        }
                        out_sql.push(']');
                    }
                    for item in items {
                        out_params.push(scalar_to_parameter(item));
                    }
                }
                Some(p) => {
                    out_sql.push('?');
                    out_params.push(p.clone());
                }
                None => {
                    // More placeholders than parameters — surface
                    // to the driver, which will refuse the query
                    // with a clearer error.
                    out_sql.push('?');
                }
            }
            i += 1;
            continue;
        }
        out_sql.push(c as char);
        i += 1;
    }
    (out_sql, QueryParams::Positional(out_params))
}

fn rewrite_named(sql: &str, named: &[NamedParameter]) -> (String, QueryParams) {
    // Fast path — no list parameters, no SQL edits.
    if !named
        .iter()
        .any(|n| matches!(n.value, ParameterValue::List(_)))
    {
        return (sql.to_owned(), QueryParams::Named(named.to_vec()));
    }
    // Build name → list-length + flattened synthetic bindings once.
    let mut expanded: Vec<NamedParameter> = Vec::with_capacity(named.len());
    let mut name_expansion: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for n in named {
        match &n.value {
            ParameterValue::List(items) => {
                let mut synth_names = Vec::with_capacity(items.len());
                for (k, item) in items.iter().enumerate() {
                    let synth = format!("{}__{k}", n.name);
                    synth_names.push(synth.clone());
                    expanded.push(NamedParameter::new(synth, scalar_to_parameter(item)));
                }
                name_expansion.insert(n.name.clone(), synth_names);
            }
            other => {
                expanded.push(NamedParameter::new(n.name.clone(), other.clone()));
            }
        }
    }
    // Walk the SQL and substitute each `$name` / `:name` (bare
    // placeholder, not inside a string or comment) whose name is in
    // `name_expansion`.
    let mut out_sql = String::with_capacity(sql.len() + name_expansion.len() * 8);
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(skip) = skip_sql_ignored(bytes, i) {
            out_sql.push_str(&sql[i..i + skip]);
            i += skip;
            continue;
        }
        let c = bytes[i];
        if c == b'$' || c == b':' {
            // Try to parse a placeholder name — [A-Za-z_][A-Za-z0-9_]*.
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                let name = &sql[start..end];
                if let Some(synth_names) = name_expansion.get(name) {
                    if synth_names.is_empty() {
                        out_sql.push_str("list_value()");
                    } else {
                        out_sql.push('[');
                        for (k, syn) in synth_names.iter().enumerate() {
                            if k > 0 {
                                out_sql.push_str(", ");
                            }
                            out_sql.push('$');
                            out_sql.push_str(syn);
                        }
                        out_sql.push(']');
                    }
                    i = end;
                    continue;
                }
                // Not a list-expanded name — copy verbatim.
                out_sql.push(c as char);
                out_sql.push_str(name);
                i = end;
                continue;
            }
        }
        out_sql.push(c as char);
        i += 1;
    }
    (out_sql, QueryParams::Named(expanded))
}

/// Lift `ScalarParameter` (used inside list literals) back into
/// `ParameterValue` for the flattened outbound parameter list. The
/// caller has already validated the shape, so scalars round-trip
/// identically.
fn scalar_to_parameter(s: &ScalarParameter) -> ParameterValue {
    match s {
        ScalarParameter::String(v) => ParameterValue::String(v.clone()),
        ScalarParameter::Number(v) => ParameterValue::Number(*v),
        ScalarParameter::Boolean(v) => ParameterValue::Boolean(*v),
        ScalarParameter::Temporal(v) => ParameterValue::Temporal(*v),
        ScalarParameter::Null => ParameterValue::Null,
        ScalarParameter::Blob(v) => ParameterValue::Blob(v.clone()),
        ScalarParameter::Decimal(v) => ParameterValue::Decimal(v.clone()),
    }
}

/// Advance past a stretch of SQL bytes the placeholder walker must
/// leave uninterpreted: single-quoted strings, double-quoted
/// identifiers, `--` line comments, and `/* ... */` block comments.
/// Returns `Some(len)` when the byte at `i` starts one of those
/// ignore regions (length including the opening + closing delimiters),
/// `None` otherwise.
fn skip_sql_ignored(bytes: &[u8], i: usize) -> Option<usize> {
    let c = bytes[i];
    match c {
        b'\'' => {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\'' {
                    // Escaped '' inside a string — advance and continue.
                    if bytes.get(j + 1) == Some(&b'\'') {
                        j += 2;
                        continue;
                    }
                    return Some(j - i + 1);
                }
                j += 1;
            }
            // Unterminated string — treat the rest as ignored so the
            // walker doesn't advance into an unbounded region.
            Some(bytes.len() - i)
        }
        b'"' => {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'"' {
                    return Some(j - i + 1);
                }
                j += 1;
            }
            Some(bytes.len() - i)
        }
        b'-' if bytes.get(i + 1) == Some(&b'-') => {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            Some(j - i)
        }
        b'/' if bytes.get(i + 1) == Some(&b'*') => {
            let mut j = i + 2;
            while j + 1 < bytes.len() {
                if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                    return Some(j + 2 - i);
                }
                j += 1;
            }
            Some(bytes.len() - i)
        }
        _ => None,
    }
}

/// Bind a named-parameter list onto `stmt`. Resolves each entry's
/// `name` against DuckDB's placeholder-name registry via
/// `Statement::parameter_name`, and binds by the matched 1-based
/// ordinal. Fails with `DatasetError::ExecutionError` if a name is
/// not declared in the prepared statement.
///
/// Duplicate names take last-write-wins (matches DuckDB's own
/// last-write semantics for named-parameter maps) — the loop over
/// `named` overwrites each ordinal on repeated names.
fn bind_named(stmt: &mut Statement<'_>, named: &[NamedParameter]) -> Result<(), DatasetError> {
    // Build a name → ordinal table once so an N-entry list doesn't
    // pay an O(N * bind_count) scan of parameter_name.
    let count = stmt.parameter_count();
    let mut name_to_idx: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(count);
    for i in 1..=count {
        if let Ok(name) = stmt.parameter_name(i) {
            name_to_idx.insert(name, i);
        }
    }
    for entry in named {
        let idx = name_to_idx
            .get(entry.name.as_str())
            .copied()
            .ok_or_else(|| {
                DatasetError::ExecutionError(format!(
                    "named parameter ${} not declared in query",
                    entry.name
                ))
            })?;
        let value = parameter_to_value(&entry.value)?;
        stmt.raw_bind_parameter(idx, value)
            .map_err(map_execute_error)?;
    }
    Ok(())
}

fn parameter_to_value(p: &ParameterValue) -> Result<Value, DatasetError> {
    Ok(match p {
        ParameterValue::String(s) => Value::Text(s.clone()),
        ParameterValue::Number(n) => Value::Double(*n),
        ParameterValue::Boolean(b) => Value::Boolean(*b),
        // Cast to i64 for DuckDB; upper bit wraps if the caller
        // stuffed a u64 past i64::MAX (which is billions of years
        // past epoch — not a Phase-2 concern).
        ParameterValue::Temporal(t) => Value::BigInt(*t as i64),
        ParameterValue::Null => Value::Null,
        ParameterValue::List(items) => Value::List(
            items
                .iter()
                .map(scalar_parameter_to_value)
                .collect::<Result<_, _>>()?,
        ),
        ParameterValue::Blob(bytes) => Value::Blob(bytes.clone()),
        ParameterValue::Decimal(p) => Value::Decimal(decimal_payload_to_duck(p)?),
    })
}

fn scalar_parameter_to_value(p: &ScalarParameter) -> Result<Value, DatasetError> {
    Ok(match p {
        ScalarParameter::String(s) => Value::Text(s.clone()),
        ScalarParameter::Number(n) => Value::Double(*n),
        ScalarParameter::Boolean(b) => Value::Boolean(*b),
        ScalarParameter::Temporal(t) => Value::BigInt(*t as i64),
        ScalarParameter::Null => Value::Null,
        ScalarParameter::Blob(bytes) => Value::Blob(bytes.clone()),
        ScalarParameter::Decimal(p) => Value::Decimal(decimal_payload_to_duck(p)?),
    })
}

/// Turn a wire-shape `DecimalPayload` (string-encoded to preserve
/// precision) into DuckDB's scaled-i128 `Decimal`. Rejects malformed
/// strings with `DatasetError::ExecutionError` — the caller
/// authored the payload so the failure is a bind-time bug, not a
/// runtime-data issue.
fn decimal_payload_to_duck(p: &DecimalPayload) -> Result<DuckDecimal, DatasetError> {
    let scaled = parse_decimal_scaled_i128(&p.value, p.scale).ok_or_else(|| {
        DatasetError::ExecutionError(format!(
            "invalid decimal value {:?} for DECIMAL({}, {})",
            p.value, p.precision, p.scale
        ))
    })?;
    DuckDecimal::new(p.precision, p.scale, scaled)
        .map_err(|e| DatasetError::ExecutionError(format!("decimal payload rejected: {e}")))
}

/// Parse a fixed-point decimal string ("123.45", "-0.001") into the
/// scaled i128 payload DuckDB stores. `expected_scale` is the caller's
/// declared scale — the parser pads or truncates the fractional
/// portion to match. Returns None on any non-fixed-point input
/// (scientific notation, garbage, empty).
fn parse_decimal_scaled_i128(s: &str, expected_scale: u8) -> Option<i128> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (negative, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => match s.strip_prefix('+') {
            Some(r) => (false, r),
            None => (false, s),
        },
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, f),
        None => (rest, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.chars().all(|c| c.is_ascii_digit())
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    // Pad or truncate the fractional portion to match `expected_scale`.
    let scale = usize::from(expected_scale);
    let padded: String = if frac_part.len() >= scale {
        // Truncate silently — DuckDB's scale is authoritative; a
        // caller who wants exact preservation should encode with the
        // matching scale.
        frac_part[..scale].to_string()
    } else {
        let mut s = frac_part.to_string();
        s.push_str(&"0".repeat(scale - frac_part.len()));
        s
    };
    let combined = if int_part.is_empty() {
        padded
    } else {
        format!("{int_part}{padded}")
    };
    let value: i128 = combined.parse().ok()?;
    Some(if negative { -value } else { value })
}

/// Lift a DuckDB `ValueRef` into a viz-shaped `Cell`. The DuckDB
/// value spectrum is broader than the Phase-3 cell vocabulary
/// (structs, maps, unions, geometry, intervals); those still collapse
/// to the closest matching cell or `String` fallback. `Blob`,
/// `Decimal`, and `List` (of scalars) get proper Phase-3 wire cells.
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
            let ms = i64::from(*days).saturating_mul(86_400_000);
            Cell::Temporal(ms.max(0) as u64)
        }
        ValueRef::Blob(bytes) => Cell::Blob((*bytes).to_vec()),
        ValueRef::Decimal(d) => Cell::Decimal(duck_decimal_to_payload(d)),
        ValueRef::List(list_type, idx) => list_ref_to_cell(list_type, *idx),
        // Everything remaining — intervals, geometry, structs, maps,
        // arrays, unions, enums — collapses to a debug-format string.
        // Real callers that need richer wire shapes upgrade to the
        // future revision that extends the cell vocabulary further.
        _ => Cell::String(format!("{vr:?}")),
    }
}

/// Lift a DuckDB `Value` (owning; used for list elements after
/// `ValueRef::to_owned`) into a scalar cell. Falls back to a
/// debug-format string for shapes outside `ScalarCell`'s vocabulary.
fn value_to_scalar_cell(v: &Value) -> ScalarCell {
    match v {
        Value::Null => ScalarCell::Null,
        Value::Boolean(b) => ScalarCell::Boolean(*b),
        Value::TinyInt(i) => ScalarCell::Number(f64::from(*i)),
        Value::SmallInt(i) => ScalarCell::Number(f64::from(*i)),
        Value::Int(i) => ScalarCell::Number(f64::from(*i)),
        Value::BigInt(i) => ScalarCell::Number(*i as f64),
        Value::HugeInt(i) => ScalarCell::Number(*i as f64),
        Value::UTinyInt(i) => ScalarCell::Number(f64::from(*i)),
        Value::USmallInt(i) => ScalarCell::Number(f64::from(*i)),
        Value::UInt(i) => ScalarCell::Number(f64::from(*i)),
        Value::UBigInt(i) => ScalarCell::Number(*i as f64),
        Value::Float(f) => ScalarCell::Number(f64::from(*f)),
        Value::Double(f) => ScalarCell::Number(*f),
        Value::Text(s) => ScalarCell::String(s.clone()),
        Value::Timestamp(unit, v) => {
            let ms = duckdb_timestamp_to_millis(*unit, *v);
            ScalarCell::Temporal(ms.max(0) as u64)
        }
        Value::Date32(days) => {
            let ms = (i64::from(*days)).saturating_mul(86_400_000);
            ScalarCell::Temporal(ms.max(0) as u64)
        }
        Value::Blob(bytes) => ScalarCell::Blob(bytes.clone()),
        Value::Decimal(d) => ScalarCell::Decimal(duck_decimal_to_payload(d)),
        // Nested lists / structs / everything else collapses to a
        // debug string — a `ScalarCell::List` variant would violate
        // the "scalar" contract and the WIT wire.
        other => ScalarCell::String(format!("{other:?}")),
    }
}

/// Lift a `ValueRef::List(list_type, idx)` into a `Cell::List`.
/// Materializes the list via `to_owned` (DuckDB's own routine, which
/// walks the Arrow-backed list array and produces an owning
/// `Value::List(Vec<Value>)`), then projects each element to
/// `ScalarCell`.
fn list_ref_to_cell(list_type: &ListType<'_>, idx: usize) -> Cell {
    // Reconstruct a ValueRef::List to reuse the driver's own
    // `to_owned` list-materialization path — the alternative is
    // reaching into the private `from_list_value` helper, which the
    // crate does not export.
    let vr = ValueRef::List(*list_type, idx);
    let owned: Value = vr.to_owned();
    match owned {
        Value::List(items) => Cell::List(items.iter().map(value_to_scalar_cell).collect()),
        // Defensive — DuckDB's to_owned on a ValueRef::List always
        // returns Value::List, but branch is here so a future crate
        // revision doesn't silently corrupt the payload.
        other => Cell::String(format!("{other:?}")),
    }
}

/// Convert DuckDB's scaled-i128 Decimal into the wire-shape
/// `DecimalPayload`. `precision` mirrors DuckDB's declared `width`;
/// `value` is the human-readable fixed-point string
/// (`Display for Decimal` produces exactly that).
fn duck_decimal_to_payload(d: &DuckDecimal) -> DecimalPayload {
    DecimalPayload::new(d.width(), d.scale(), format!("{d}"))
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
        Cell::List(_) => ColumnType::List,
        Cell::Blob(_) => ColumnType::Blob,
        Cell::Decimal(_) => ColumnType::Decimal,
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
    // Structural equality — the `Cell` PartialEq derive already
    // implements this shape, but the poll-diff loop calls into
    // `cells_equal` explicitly so the equality semantics stay
    // legible next to the diff routine. Cell::List / Cell::Blob /
    // Cell::Decimal round-trip via the same derive.
    a == b
}
