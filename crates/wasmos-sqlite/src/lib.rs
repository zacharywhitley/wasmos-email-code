//! Wasmos SQLite service — Phase 4 of the database-API design.
//! See `docs/design/database-api/`.
//!
//! # Slice A (this crate, 2026-09-25)
//!
//! Ships the Rust-facing backend that a `wasmos:sqlite/session`
//! guest will eventually drive:
//!
//! - [`SqliteConfig`] — configures the backing (in-memory or on-disk).
//! - [`SqliteBackend`] — real rusqlite-backed backend; opens the
//!   connection at `open`, dispatches `execute` + `query` returning
//!   wasmos:data batches.
//! - [`SqliteService`] — implements
//!   [`wasmos_runtime_api::Service`] so consumers register on a
//!   [`wasmos_runtime_api::ServiceRegistry`] rather than composing
//!   [`wasmos_runtime_api::HostImports`] by hand.
//!
//! # Slice B (2026-09-25)
//!
//! Adds the [`host::SqliteHost`] handler that dispatches every
//! `wasmos:sqlite/session@1.0.0` WIT method (and the `use`-imported
//! `wasmos:data/result-set@1.0.0` methods) into per-instance
//! rusqlite state. [`SqliteService::bind`] now installs it via
//! [`wasmos_runtime_api::HostImports::register`]. Design §22's
//! drop-rollback invariant, the resource cascade on `[drop]connection`,
//! and the buffered result-set (B.3.a — bounded-memory tradeoff)
//! all land here.
//!
//! # What Slice B still doesn't do
//!
//! - **Migrate existing consumers.** Consumers currently import
//!   `sqlink:wasm/high-level` or `wasmos:sql/session`; they stay
//!   put until Slice C.
//! - **Streaming result-set (B.3.b).** [`host::SqliteHost`] materialises
//!   every query into a buffered `Vec<Batch>` and `next-batch()`
//!   pops one at a time. The self-referential `rusqlite::Rows`
//!   iterator lands with B.3.b if profiling supports it.
//! - **Cross-backend result-set routing.** Wired end-to-end via the
//!   [`wasmos_data::result_set_router::SharedResultSetRouter`]. A
//!   caller wiring both `wasmos:sqlite` and `wasmos:duckdb` on the
//!   same instance constructs one router and passes it to both
//!   services via [`SqliteService::with_router`] /
//!   [`crate::host::SqliteHost::new_with_router`] (mirror on the
//!   DuckDB side). Result-set reps live in a single namespace; the
//!   router dispatches `[method]result-set.*` to the backend that
//!   minted each rep. Single-backend guests are unaffected — the
//!   default `SqliteService::new` path constructs a private router
//!   internally.
//!
//! # Design invariants held (Slice A verification)
//!
//! - **§2.1** (Wasmtime is an implementation detail) — this crate's
//!   only workspace deps are `wasmos-data` and `wasmos-runtime-api`,
//!   both wasmtime-free.
//! - **§35** (database service has no dependency on the Wasmtime
//!   adapter crate) — `Cargo.toml` shows zero
//!   `wasmos-runtime-wasmtime-*` dep.
//! - **§4** (SQLite and DuckDB retain separate semantic
//!   interfaces) — this crate carries no DuckDB code; DuckDB gets
//!   its own peer crate in Phase 5.
//! - **§9** (no SQLite-specific runtime primitive without demonstrated
//!   general concept) — nothing SQLite-shaped leaks into
//!   `wasmos-runtime-api`; the SQLite specifics all live here.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod host;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::types::ValueRef;
use rusqlite::Connection;
use wasmos_data::{
    Batch, Column, ColumnData, DataType, DatabaseError, ErrorCategory, Schema, Value,
};
use wasmos_runtime_api::{ExecutionContext, HostCall, RuntimeError, RuntimeResult, Service};

/// WIT interface name this service registers under.
pub const INTERFACE_NAME: &str = "wasmos:sqlite/session@1.0.0";

/// Where the backing SQLite database lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SqliteSource {
    /// Ephemeral in-memory database. Every [`SqliteBackend::open`]
    /// call with an [`SqliteSource::InMemory`] config gets a fresh
    /// database; the memory is released on backend drop.
    InMemory,
    /// On-disk database at the given path. Created if it doesn't
    /// exist.
    File(PathBuf),
}

/// Configuration for a [`SqliteBackend`].
///
/// Design §19 anticipates capability-based construction
/// (`sqlite.open(storage-capability)`); Slice A carries the simpler
/// filesystem-path / in-memory shape. Capability-driven construction
/// lands when a real consumer needs it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SqliteConfig {
    /// Where the database lives.
    pub source: SqliteSource,
}

impl SqliteConfig {
    /// A fresh in-memory database.
    pub fn in_memory() -> Self {
        Self {
            source: SqliteSource::InMemory,
        }
    }

    /// A database at `path`.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self {
            source: SqliteSource::File(path.into()),
        }
    }
}

/// Result of executing a non-query statement (INSERT / UPDATE /
/// DELETE / CREATE / DROP / ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResult {
    /// Rows affected by the statement.
    pub rows_affected: u64,
    /// SQLite rowid of the last inserted row, or None if the
    /// statement did not insert into a rowid table.
    pub last_insert_id: Option<i64>,
}

/// Materialised result of a query: schema + a single batch holding
/// every row. Slice A returns the whole result set materialised;
/// Slice B replaces this with the streaming `result-set` resource
/// (design §13).
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    /// Schema every row conforms to.
    pub schema: Schema,
    /// Rows, columnar. Slice A returns one batch containing every
    /// row.
    pub batch: Batch,
}

impl QueryResult {
    /// Row count in the batch.
    pub fn row_count(&self) -> u64 {
        self.batch.row_count
    }

    /// Column count in the schema.
    pub fn column_count(&self) -> usize {
        self.schema.columns.len()
    }
}

/// The Rust-facing SQLite backend.
///
/// Owns the config so [`Self::open_fresh_connection`] can hand
/// out independent rusqlite connections (used by the Slice B
/// [`host::SqliteHost`] handler for each guest `database.connect`
/// call), plus a shared initial connection Slice A's Rust-facing
/// [`Self::execute`] / [`Self::query`] operate on.
pub struct SqliteBackend {
    config: SqliteConfig,
    inner: Arc<Mutex<Connection>>,
}

impl SqliteBackend {
    /// Open a backend against the given config.
    pub fn open(config: &SqliteConfig) -> Result<Self, DatabaseError> {
        let conn = open_connection_for(config)?;
        Ok(Self {
            config: config.clone(),
            inner: Arc::new(Mutex::new(conn)),
        })
    }

    /// The config the backend was opened against. Slice B's host
    /// handler reads this to open fresh independent connections for
    /// each guest `database.connect` call — each is unrelated to
    /// this backend's own `inner` connection.
    pub fn config(&self) -> &SqliteConfig {
        &self.config
    }

    /// Open a fresh rusqlite connection against this backend's
    /// config. Used by the WIT host handler; unrelated to
    /// [`Self::inner`].
    pub fn open_fresh_connection(&self) -> Result<Connection, DatabaseError> {
        open_connection_for(&self.config)
    }

    /// Execute a non-query statement.
    pub fn execute(
        &self,
        sql: &str,
        parameters: &[Value],
    ) -> Result<ExecutionResult, DatabaseError> {
        let conn = self.inner.lock().map_err(|_| poisoned())?;
        let mut stmt = conn.prepare(sql).map_err(rusqlite_to_database_error)?;
        let params = values_to_rusqlite_params(parameters)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
        let rows_affected = stmt
            .execute(params_refs.as_slice())
            .map_err(rusqlite_to_database_error)?;
        let last_insert_id = if rows_affected > 0 {
            let id = conn.last_insert_rowid();
            if id != 0 {
                Some(id)
            } else {
                None
            }
        } else {
            None
        };
        Ok(ExecutionResult {
            rows_affected: rows_affected as u64,
            last_insert_id,
        })
    }

    /// Run a query and materialise its results into a single batch.
    ///
    /// Slice A: full materialisation. Slice B will return a
    /// streaming `result-set` resource whose `next-batch()` emits
    /// batches lazily.
    pub fn query(&self, sql: &str, parameters: &[Value]) -> Result<QueryResult, DatabaseError> {
        let conn = self.inner.lock().map_err(|_| poisoned())?;
        let mut stmt = conn.prepare(sql).map_err(rusqlite_to_database_error)?;
        let params = values_to_rusqlite_params(parameters)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();

        // Build schema from the prepared statement's column
        // metadata. SQLite's dynamic typing means declared column
        // types may be missing or non-canonical; when absent we fall
        // back to inferring from the first row's actual affinity
        // below.
        let column_count = stmt.column_count();
        let mut columns_meta: Vec<Column> = (0..column_count)
            .map(|ix| Column {
                name: stmt.column_name(ix).unwrap_or("").to_string(),
                data_type: DataType::String, // provisional; refined by scan below
                nullable: true,
            })
            .collect();

        let mut columns_data: Vec<Vec<Option<Value>>> =
            (0..column_count).map(|_| Vec::new()).collect();

        let mut rows = stmt
            .query(params_refs.as_slice())
            .map_err(rusqlite_to_database_error)?;
        while let Some(row) = rows.next().map_err(rusqlite_to_database_error)? {
            for ix in 0..column_count {
                let value_ref = row.get_ref(ix).map_err(rusqlite_to_database_error)?;
                let value = value_ref_to_wasmos_value(value_ref)?;
                columns_data[ix].push(value);
            }
        }

        // Second pass — refine data-types by picking the first
        // non-null value's discriminator per column. If every value
        // is null, keep the provisional String (SQLite's default
        // affinity for undeclared columns).
        for (ix, col_data) in columns_data.iter().enumerate() {
            if let Some(first_typed) = col_data.iter().find_map(|v| {
                v.as_ref()
                    .and_then(|inner| DataType::of(inner))
            }) {
                columns_meta[ix].data_type = first_typed;
            }
        }

        let batch = Batch {
            row_count: columns_data.first().map(|c| c.len() as u64).unwrap_or(0),
            columns: columns_data
                .into_iter()
                .map(|values| ColumnData { values })
                .collect(),
        };
        Ok(QueryResult {
            schema: Schema {
                columns: columns_meta,
            },
            batch,
        })
    }
}

/// The `wasmos_runtime_api::Service` impl.
///
/// Wraps a shared [`SqliteBackend`]. Slice A's `bind` is a
/// deliberately-minimal stub — it doesn't yet install a working
/// HostCall handler because the WIT resource dispatch pattern for
/// database / connection / statement / transaction resources needs
/// its own design pass. Slice B wires the async_bridge
/// `install_stateless_host_call` route + resource-table wiring.
///
/// Today the interface list is informational (per the
/// [`wasmos_runtime_api::Service::interfaces`] contract, which
/// today's runtime treats as diagnostic).
pub struct SqliteService {
    #[allow(dead_code)]
    backend: Arc<SqliteBackend>,
    /// Optional shared `wasmos:data/result-set` router. When set,
    /// this service's [`host::SqliteHost`] allocates result-set reps
    /// through the shared router and `bind()` registers the router
    /// (not the host) under `wasmos:data/result-set@1.0.0` — so a
    /// caller wiring both SQLite and DuckDB on one instance sees
    /// cross-backend result-set dispatch route correctly. Absent
    /// (default), the host owns its own private router.
    router: Option<Arc<wasmos_data::result_set_router::SharedResultSetRouter>>,
}

impl SqliteService {
    /// Wrap `backend` as a service with a private result-set router.
    pub fn new(backend: Arc<SqliteBackend>) -> Self {
        Self {
            backend,
            router: None,
        }
    }

    /// Wrap `backend` as a service that shares `router` with other
    /// engine services (deferred-plan Item 1). Callers wiring
    /// `wasmos-sqlite` AND `wasmos-duckdb` in one instance construct
    /// a single [`wasmos_data::result_set_router::SharedResultSetRouter`]
    /// and pass its clone to both services via
    /// `SqliteService::with_router` /
    /// `DuckdbService::with_router`.
    pub fn with_router(
        backend: Arc<SqliteBackend>,
        router: Arc<wasmos_data::result_set_router::SharedResultSetRouter>,
    ) -> Self {
        Self {
            backend,
            router: Some(router),
        }
    }

    /// Convenience: open a fresh backend from `config` and wrap it
    /// as a service in one call.
    pub fn open(config: &SqliteConfig) -> Result<Self, DatabaseError> {
        Ok(Self::new(Arc::new(SqliteBackend::open(config)?)))
    }

    /// Access the underlying backend for tests + Rust callers.
    /// Slice B's WIT dispatch routes through this same handle.
    pub fn backend(&self) -> Arc<SqliteBackend> {
        Arc::clone(&self.backend)
    }
}

/// The WIT interface names this service registers under.
///
/// - `wasmos:sqlite/session@1.0.0` — the SQLite-specific
///   database/connection/statement/transaction methods.
/// - `wasmos:data/result-set@1.0.0` — the shared streaming
///   result-set resource `use`-imported from wasmos:data.
///
/// The same [`host::SqliteHost`] instance handles both — method-name
/// dispatch alone disambiguates. See the crate-level Slice B note
/// about cross-backend routing for the multi-backend caveat.
const RESULT_SET_INTERFACE_NAME: &str = "wasmos:data/result-set@1.0.0";

impl Service for SqliteService {
    fn interfaces(&self) -> Vec<String> {
        vec![
            INTERFACE_NAME.to_string(),
            RESULT_SET_INTERFACE_NAME.to_string(),
        ]
    }

    fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
        // Slice B / deferred-plan Item 1: install the SqliteHost
        // handler under the session interface, and register the
        // result-set router (shared or private) under the
        // wasmos:data/result-set interface. Private router: default
        // path, single-backend usage. Shared router: constructed
        // via `SqliteService::with_router` and reused across
        // multiple engine services on the same instance so
        // cross-backend dispatch works.
        let router = self.router.clone().unwrap_or_else(|| {
            Arc::new(wasmos_data::result_set_router::SharedResultSetRouter::new())
        });
        let sqlite_host = host::SqliteHost::new_with_router(
            Arc::clone(&self.backend),
            router.clone(),
        );
        let host_arc: Arc<dyn HostCall> = Arc::new(sqlite_host);
        let router_handler: Arc<dyn HostCall> = router;
        let existing = std::mem::take(&mut ctx.host_imports);
        ctx.host_imports = existing
            .register(INTERFACE_NAME, host_arc)
            .register(RESULT_SET_INTERFACE_NAME, router_handler);
        Ok(())
    }
}

// ─── conversions ───────────────────────────────────────────────

fn open_connection_for(config: &SqliteConfig) -> Result<Connection, DatabaseError> {
    match &config.source {
        SqliteSource::InMemory => Connection::open_in_memory(),
        SqliteSource::File(path) => Connection::open(path),
    }
    .map_err(rusqlite_to_database_error)
}

fn rusqlite_to_database_error(err: rusqlite::Error) -> DatabaseError {
    use rusqlite::Error as RE;
    let category = match &err {
        RE::SqliteFailure(err, _) => {
            use rusqlite::ffi::ErrorCode;
            match err.code {
                ErrorCode::ConstraintViolation => ErrorCategory::Constraint,
                ErrorCode::DatabaseBusy => ErrorCategory::Busy,
                ErrorCode::DatabaseLocked => ErrorCategory::Locked,
                ErrorCode::ReadOnly | ErrorCode::PermissionDenied => {
                    ErrorCategory::PermissionDenied
                }
                ErrorCode::CannotOpen | ErrorCode::DiskFull | ErrorCode::SystemIoFailure => {
                    ErrorCategory::Io
                }
                ErrorCode::DatabaseCorrupt => ErrorCategory::Corrupt,
                ErrorCode::OperationInterrupted => ErrorCategory::Cancelled,
                ErrorCode::OperationAborted => ErrorCategory::Cancelled,
                ErrorCode::TypeMismatch => ErrorCategory::InvalidParameter,
                _ => ErrorCategory::Engine,
            }
        }
        RE::SqlInputError { .. } => ErrorCategory::Syntax,
        RE::InvalidQuery => ErrorCategory::Syntax,
        RE::InvalidParameterName(_)
        | RE::InvalidParameterCount(_, _)
        | RE::InvalidColumnIndex(_)
        | RE::InvalidColumnName(_)
        | RE::InvalidColumnType(_, _, _) => ErrorCategory::InvalidParameter,
        RE::ExecuteReturnedResults => ErrorCategory::InvalidState,
        RE::QueryReturnedNoRows => ErrorCategory::NotFound,
        _ => ErrorCategory::Internal,
    };
    let engine_code = match &err {
        RE::SqliteFailure(sqlite_err, _) => Some(format!("{:?}", sqlite_err.code)),
        _ => None,
    };
    let mut result = DatabaseError::new(category, err.to_string());
    if let Some(code) = engine_code {
        result = result.with_engine_code(code);
    }
    result
}

fn poisoned() -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::Internal,
        "sqlite backend mutex poisoned by a panic in another thread",
    )
}

fn values_to_rusqlite_params(
    values: &[Value],
) -> Result<Vec<rusqlite::types::Value>, DatabaseError> {
    values.iter().map(wasmos_value_to_rusqlite_value).collect()
}

fn wasmos_value_to_rusqlite_value(v: &Value) -> Result<rusqlite::types::Value, DatabaseError> {
    use rusqlite::types::Value as SqValue;
    Ok(match v {
        Value::Null => SqValue::Null,
        Value::Boolean(b) => SqValue::Integer(if *b { 1 } else { 0 }),
        Value::S8(n) => SqValue::Integer(*n as i64),
        Value::S16(n) => SqValue::Integer(*n as i64),
        Value::S32(n) => SqValue::Integer(*n as i64),
        Value::S64(n) => SqValue::Integer(*n),
        Value::U8(n) => SqValue::Integer(*n as i64),
        Value::U16(n) => SqValue::Integer(*n as i64),
        Value::U32(n) => SqValue::Integer(*n as i64),
        Value::U64(n) => {
            if *n > i64::MAX as u64 {
                return Err(DatabaseError::new(
                    ErrorCategory::InvalidParameter,
                    format!("u64 value {n} exceeds SQLite's INTEGER range (i64)"),
                ));
            }
            SqValue::Integer(*n as i64)
        }
        Value::F32(f) => SqValue::Real(*f as f64),
        Value::F64(f) => SqValue::Real(*f),
        Value::Decimal(d) => {
            // SQLite has no native DECIMAL; carry as TEXT.
            // The Decimal payload's unscaled_value + scale round-trip
            // is the caller's responsibility (a Phase 6 SDK layer
            // can materialise typed decimals). For the ABI we just
            // preserve the string form.
            SqValue::Text(format!("{}e-{}", d.unscaled_value, d.scale))
        }
        Value::String(s) => SqValue::Text(s.clone()),
        Value::Bytes(b) => SqValue::Blob(b.clone()),
        Value::Date(_) | Value::Time(_) | Value::Timestamp(_) | Value::TimestampTz(_) => {
            // Design §10: SQLite doesn't have native temporal
            // types. The service carries them as ISO-8601 strings.
            // Phase 6 SDK layer typed materialisation.
            SqValue::Text(temporal_to_iso_string(v))
        }
        Value::Uuid(s) => SqValue::Text(s.clone()),
    })
}

fn temporal_to_iso_string(v: &Value) -> String {
    // Minimal ISO-8601-ish formatting. Callers that want strict
    // formatting materialise typed temporals SDK-side.
    match v {
        Value::Date(d) => format!("{:04}-{:02}-{:02}", d.year, d.month, d.day),
        Value::Time(t) => format!(
            "{:02}:{:02}:{:02}.{:09}",
            t.hour, t.minute, t.second, t.nanosecond
        ),
        Value::Timestamp(ts) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}",
            ts.date.year,
            ts.date.month,
            ts.date.day,
            ts.time.hour,
            ts.time.minute,
            ts.time.second,
            ts.time.nanosecond,
        ),
        Value::TimestampTz(tz) => {
            let sign = if tz.offset_seconds >= 0 { '+' } else { '-' };
            let abs = tz.offset_seconds.unsigned_abs() as i64;
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}{}{:02}:{:02}",
                tz.timestamp.date.year,
                tz.timestamp.date.month,
                tz.timestamp.date.day,
                tz.timestamp.time.hour,
                tz.timestamp.time.minute,
                tz.timestamp.time.second,
                tz.timestamp.time.nanosecond,
                sign,
                abs / 3600,
                (abs % 3600) / 60,
            )
        }
        _ => unreachable!("temporal_to_iso_string called on non-temporal Value"),
    }
}

fn value_ref_to_wasmos_value(v: ValueRef<'_>) -> Result<Option<Value>, DatabaseError> {
    Ok(match v {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(Value::S64(n)),
        ValueRef::Real(f) => Some(Value::F64(f)),
        ValueRef::Text(t) => {
            let s = std::str::from_utf8(t).map_err(|e| {
                DatabaseError::new(
                    ErrorCategory::Corrupt,
                    format!("SQLite TEXT column not valid UTF-8: {e}"),
                )
            })?;
            Some(Value::String(s.to_string()))
        }
        ValueRef::Blob(b) => Some(Value::Bytes(b.to_vec())),
    })
}

// Coerce DatabaseError into RuntimeError for the Service::bind
// return type. Not currently exercised (Slice A's bind is a no-op)
// but reserved for Slice B.
#[allow(dead_code)]
fn database_error_to_runtime_error(e: DatabaseError) -> RuntimeError {
    RuntimeError::msg(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::ServiceRegistry;

    fn open_mem() -> SqliteBackend {
        SqliteBackend::open(&SqliteConfig::in_memory()).expect("open in-memory")
    }

    // ─── Backend basics ─────────────────────────────────────

    #[test]
    fn open_in_memory_ok() {
        let _b = open_mem();
    }

    #[test]
    fn execute_create_table_ok() {
        let b = open_mem();
        let r = b
            .execute(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL, weight REAL)",
                &[],
            )
            .expect("create");
        assert_eq!(r.rows_affected, 0);
        // CREATE TABLE inserts no rows -> no last_insert_id
        assert!(r.last_insert_id.is_none());
    }

    #[test]
    fn insert_reports_rows_affected_and_last_id() {
        let b = open_mem();
        b.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER)", &[])
            .unwrap();
        let r = b
            .execute("INSERT INTO t (n) VALUES (?1)", &[Value::S64(42)])
            .expect("insert");
        assert_eq!(r.rows_affected, 1);
        assert_eq!(r.last_insert_id, Some(1));
    }

    // ─── Query + Batch flow ─────────────────────────────────

    #[test]
    fn query_empty_table_returns_empty_batch() {
        let b = open_mem();
        b.execute("CREATE TABLE t (id INTEGER, name TEXT)", &[]).unwrap();
        let q = b.query("SELECT id, name FROM t", &[]).unwrap();
        assert_eq!(q.row_count(), 0);
        assert_eq!(q.column_count(), 2);
        assert_eq!(q.schema.columns[0].name, "id");
        assert_eq!(q.schema.columns[1].name, "name");
        // Every column has 0 values, matching row_count = 0.
        q.batch.validate(Some(2)).expect("valid batch");
    }

    #[test]
    fn query_three_rows_returns_batch() {
        let b = open_mem();
        b.execute(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT, admin INTEGER)",
            &[],
        )
        .unwrap();
        for (email, admin) in [("a@x", 0), ("b@x", 1), ("c@x", 0)] {
            b.execute(
                "INSERT INTO users (email, admin) VALUES (?1, ?2)",
                &[Value::String(email.into()), Value::S64(admin)],
            )
            .unwrap();
        }
        let q = b
            .query("SELECT id, email, admin FROM users ORDER BY id", &[])
            .unwrap();
        assert_eq!(q.row_count(), 3);
        assert_eq!(q.column_count(), 3);
        q.batch.validate(Some(3)).expect("valid batch");
        // Column 0: id (S64) — three rows [1, 2, 3]
        assert_eq!(
            q.batch.columns[0].values,
            vec![
                Some(Value::S64(1)),
                Some(Value::S64(2)),
                Some(Value::S64(3))
            ]
        );
        // Column 1: email (String) — three rows
        assert_eq!(
            q.batch.columns[1].values,
            vec![
                Some(Value::String("a@x".into())),
                Some(Value::String("b@x".into())),
                Some(Value::String("c@x".into())),
            ]
        );
        // Column 2: admin (S64) — [0, 1, 0]
        assert_eq!(
            q.batch.columns[2].values,
            vec![
                Some(Value::S64(0)),
                Some(Value::S64(1)),
                Some(Value::S64(0))
            ]
        );
    }

    // ─── NULL handling ─────────────────────────────────────

    #[test]
    fn null_bind_and_read_roundtrip() {
        let b = open_mem();
        b.execute("CREATE TABLE t (a INTEGER, b TEXT)", &[]).unwrap();
        b.execute(
            "INSERT INTO t (a, b) VALUES (?1, ?2)",
            &[Value::Null, Value::String("only b".into())],
        )
        .unwrap();
        let q = b.query("SELECT a, b FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![None]);
        assert_eq!(
            q.batch.columns[1].values,
            vec![Some(Value::String("only b".into()))]
        );
    }

    // ─── Types coverage ────────────────────────────────────

    #[test]
    fn integer_range_boundaries() {
        let b = open_mem();
        b.execute("CREATE TABLE t (n INTEGER)", &[]).unwrap();
        for v in [
            Value::S64(i64::MIN),
            Value::S64(-1),
            Value::S64(0),
            Value::S64(1),
            Value::S64(i64::MAX),
        ] {
            b.execute("INSERT INTO t (n) VALUES (?1)", &[v]).unwrap();
        }
        let q = b.query("SELECT n FROM t ORDER BY rowid", &[]).unwrap();
        assert_eq!(
            q.batch.columns[0].values,
            vec![
                Some(Value::S64(i64::MIN)),
                Some(Value::S64(-1)),
                Some(Value::S64(0)),
                Some(Value::S64(1)),
                Some(Value::S64(i64::MAX)),
            ]
        );
    }

    #[test]
    fn float_and_string_bind_roundtrip() {
        let b = open_mem();
        b.execute("CREATE TABLE t (f REAL, s TEXT)", &[]).unwrap();
        b.execute(
            "INSERT INTO t (f, s) VALUES (?1, ?2)",
            &[Value::F64(1.5), Value::String("hello".into())],
        )
        .unwrap();
        let q = b.query("SELECT f, s FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![Some(Value::F64(1.5))]);
        assert_eq!(
            q.batch.columns[1].values,
            vec![Some(Value::String("hello".into()))]
        );
    }

    #[test]
    fn blob_bind_roundtrip() {
        let b = open_mem();
        b.execute("CREATE TABLE t (b BLOB)", &[]).unwrap();
        let payload = vec![0xde, 0xad, 0xbe, 0xef, 0x00, 0xff];
        b.execute("INSERT INTO t (b) VALUES (?1)", &[Value::Bytes(payload.clone())])
            .unwrap();
        let q = b.query("SELECT b FROM t", &[]).unwrap();
        assert_eq!(q.batch.columns[0].values, vec![Some(Value::Bytes(payload))]);
    }

    #[test]
    fn u64_overflow_rejected() {
        let b = open_mem();
        b.execute("CREATE TABLE t (n INTEGER)", &[]).unwrap();
        let err = b
            .execute("INSERT INTO t VALUES (?1)", &[Value::U64(u64::MAX)])
            .expect_err("overflow rejected");
        assert_eq!(err.category, ErrorCategory::InvalidParameter);
    }

    // ─── Error classification ──────────────────────────────

    #[test]
    fn syntax_error_categorised() {
        let b = open_mem();
        let err = b.execute("SELCT bogus", &[]).expect_err("syntax");
        assert_eq!(err.category, ErrorCategory::Syntax);
    }

    #[test]
    fn constraint_violation_categorised() {
        let b = open_mem();
        b.execute(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, email TEXT UNIQUE)",
            &[],
        )
        .unwrap();
        b.execute(
            "INSERT INTO t (email) VALUES ('a')",
            &[],
        )
        .unwrap();
        let err = b
            .execute("INSERT INTO t (email) VALUES ('a')", &[])
            .expect_err("uniq");
        assert_eq!(err.category, ErrorCategory::Constraint);
        // Engine code should carry the SQLite label (ConstraintViolation).
        assert!(
            err.engine_code
                .as_deref()
                .is_some_and(|c| c.contains("Constraint")),
            "engine_code {:?}",
            err.engine_code
        );
    }

    // ─── Service + registry integration ────────────────────

    #[test]
    fn service_registers_under_expected_interfaces() {
        // Slice B: SqliteService registers under BOTH the SQLite
        // session interface and the shared wasmos:data/result-set
        // interface (see host.rs's cross-interface dispatch note).
        let svc = SqliteService::open(&SqliteConfig::in_memory()).unwrap();
        let interfaces = svc.interfaces();
        assert!(interfaces.contains(&INTERFACE_NAME.to_string()));
        assert!(interfaces.contains(&"wasmos:data/result-set@1.0.0".to_string()));
    }

    #[test]
    fn service_binds_through_registry() {
        let svc = SqliteService::open(&SqliteConfig::in_memory()).unwrap();
        let registry = ServiceRegistry::new().register(svc);
        assert_eq!(registry.len(), 1);
        let ctx = ExecutionContext::new()
            .with_services(&registry)
            .expect("with_services");
        // Slice B: bind installs the SqliteHost handler under both
        // the sqlite session and the shared result-set iface.
        assert!(ctx.host_imports.get(INTERFACE_NAME).is_some());
        assert!(
            ctx.host_imports
                .get("wasmos:data/result-set@1.0.0")
                .is_some()
        );
    }

    // ─── Data-type inference from result columns ────────────

    #[test]
    fn schema_infers_types_from_first_non_null() {
        let b = open_mem();
        b.execute("CREATE TABLE t (a, b, c)", &[]).unwrap();
        b.execute(
            "INSERT INTO t (a, b, c) VALUES (?1, ?2, ?3)",
            &[Value::S64(1), Value::F64(3.14), Value::String("hi".into())],
        )
        .unwrap();
        let q = b.query("SELECT a, b, c FROM t", &[]).unwrap();
        assert_eq!(q.schema.columns[0].data_type, DataType::S64);
        assert_eq!(q.schema.columns[1].data_type, DataType::F64);
        assert_eq!(q.schema.columns[2].data_type, DataType::String);
    }
}
