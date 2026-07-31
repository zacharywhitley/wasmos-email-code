//! Native SQL service — slice 4 of the SQL-system-interface arc.
//!
//! Fronts a bundled SQLite (via rusqlite) as the SQL execution
//! engine and dispatches SELECT queries against registered
//! [`ProjectionProvider`](crate::projections::ProjectionProvider)s
//! by materializing their relations into `:memory:` tables at
//! connection open.
//!
//! ## Why materialize?
//!
//! Slice 4 targets the catalog projections landed in slice 3 —
//! `wasmos.system.info`, `wasmos.runtime.providers`,
//! `wasmos.runtime.features`, `wasmos.components.instances`.
//! Row counts are tiny (a handful each), and none of them change
//! within a query. Eagerly copying every registered relation into
//! a temp SQLite database is O(rows) once per connection, and
//! subsequent queries run at full SQLite speed with real SQL
//! semantics (joins across projections, aggregates, sub-selects).
//!
//! When a projection's row count justifies it (audit history,
//! telemetry, distributed event logs), the right shape is a
//! SQLite virtual-table module that calls back into `scan()`
//! lazily — that lands as slice 4+ optimization. The public
//! `SqlService` surface here doesn't change; only the
//! materialization strategy internally does.
//!
//! ## Table naming
//!
//! Per spec §15: implementations may flatten catalog/schema
//! namespaces where the SQL engine lacks catalog + schema
//! separation, but the logical names stay stable. SQLite allows
//! dots in quoted identifiers, so we materialize
//! `wasmos.system.info` as the SQLite table `"wasmos.system.info"`.
//! Queries look like `SELECT * FROM "wasmos.system.info"`.
//!
//! ## Not in slice 4
//!
//! - Prepared statements (the WIT declares them; the native
//!   `execute()` handles both prepared + one-shot in one path).
//! - Authorization checks beyond the projection provider's own
//!   row-level filter. Central capability enforcement lives above
//!   the service and gates access to the SqlService itself; slice
//!   4+ grows a `session-context` that carries principal +
//!   capabilities through `execute` for per-relation gating.
//! - Procedure execution (`CALL wasmos.components.start(...)`).
//!   Slice 5+ wires this via the sql-procedure providers landed
//!   in slice 1.
//! - Streaming large result sets. Slice 4 collects into a
//!   `QueryResult`; the WIT `query-result` shape agrees. A cursor
//!   grows here later without an ABI change.

use std::sync::Arc;

use rusqlite::{params_from_iter, types::Value as SqlValue, Connection};

use crate::projections::{
    ColumnType, ProjectionError, ProjectionProvider, ScanRequest, Value,
};

/// Owned mirror of the WIT `wasmos:sql/types.query-result` record.
#[derive(Debug, Clone)]
pub struct QueryResult {
    pub column_names: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub rows_affected: u64,
}

/// Failure taxonomy — mirrors `wasmos:sql/types.sql-error`.
#[derive(Debug)]
pub enum SqlError {
    Syntax(String),
    NotFound(String),
    Unauthorized(String),
    InvalidArgument(String),
    Conflict(String),
    ResourceExhausted(String),
    Internal(String),
}

impl std::fmt::Display for SqlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(s) => write!(f, "syntax: {s}"),
            Self::NotFound(s) => write!(f, "not found: {s}"),
            Self::Unauthorized(s) => write!(f, "unauthorized: {s}"),
            Self::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            Self::Conflict(s) => write!(f, "conflict: {s}"),
            Self::ResourceExhausted(s) => write!(f, "resource exhausted: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
        }
    }
}

impl std::error::Error for SqlError {}

/// SQL service that fronts SQLite for SELECT execution against
/// registered projection providers. Public surface deliberately
/// small for slice 4 — `new()` + `register_provider()` +
/// `execute()`; connection lifecycle is implicit (one :memory:
/// database per SqlService instance for now, so `execute` sees
/// the eagerly-materialized snapshot).
///
/// Slice 5+ grows an explicit `connection` type when procedure
/// invocation + session state land.
pub struct SqlService {
    providers: Vec<Arc<dyn ProjectionProvider>>,
    /// Cached :memory: connection with every registered relation
    /// materialized. Rebuilt on `refresh()` — for slice 4 the
    /// caller triggers refresh explicitly since the catalog data
    /// doesn't change within a boot for the initial 4 relations.
    conn: Connection,
    /// Cached principal / capability snapshot passed to
    /// `ProjectionProvider::scan`. Zero values in slice 4 (the
    /// initial catalog has no row-level authorization); slice 4+
    /// grows a per-connection session context that populates
    /// these.
    principal: String,
    capabilities: Vec<String>,
}

impl SqlService {
    /// Construct a service with an empty provider list and no
    /// materialized rows. Call [`register_provider`] to add
    /// providers, then [`refresh`] to (re)materialize.
    pub fn new() -> Result<Self, SqlError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| SqlError::Internal(format!("open in-memory: {e}")))?;
        Ok(Self {
            providers: Vec::new(),
            conn,
            principal: "wasmos-runtime".into(),
            capabilities: Vec::new(),
        })
    }

    /// Register a projection provider. Not materialized until the
    /// next [`refresh`] call.
    pub fn register_provider(&mut self, provider: Arc<dyn ProjectionProvider>) {
        self.providers.push(provider);
    }

    /// (Re)materialize every registered relation into the internal
    /// :memory: SQLite. Drops any previously-materialized tables
    /// with the same name so callers can update a provider's data
    /// (test injection, boot record refresh, ...) by re-registering
    /// and refreshing.
    pub fn refresh(&mut self) -> Result<(), SqlError> {
        for provider in &self.providers {
            for schema in provider.schemas() {
                for relation in schema.relations {
                    let qualified =
                        format!("{}.{}", schema.schema_name, relation.relation_name);
                    // Drop-then-create to keep re-refresh idempotent.
                    // Quoted identifier for the dotted name.
                    let drop_sql = format!("DROP TABLE IF EXISTS \"{qualified}\"");
                    self.conn
                        .execute(&drop_sql, [])
                        .map_err(|e| SqlError::Internal(format!("drop {qualified}: {e}")))?;

                    let create_sql = build_create_table_sql(&qualified, &relation.columns);
                    self.conn.execute(&create_sql, []).map_err(|e| {
                        SqlError::Internal(format!("create {qualified}: {e}"))
                    })?;

                    let scan_req = ScanRequest {
                        schema_name: schema.schema_name.clone(),
                        relation_name: relation.relation_name.clone(),
                        filter: None,
                        limit: None,
                        principal: self.principal.clone(),
                        capabilities: self.capabilities.clone(),
                    };
                    let stream = provider.scan(&scan_req).map_err(map_projection_err)?;

                    if !stream.rows.is_empty() {
                        let insert_sql =
                            build_insert_sql(&qualified, relation.columns.len());
                        let mut stmt = self.conn.prepare(&insert_sql).map_err(|e| {
                            SqlError::Internal(format!("prepare insert {qualified}: {e}"))
                        })?;
                        for row in stream.rows {
                            let params: Vec<SqlValue> =
                                row.columns.into_iter().map(value_to_sqlite).collect();
                            stmt.execute(params_from_iter(params)).map_err(|e| {
                                SqlError::Internal(format!(
                                    "insert into {qualified}: {e}"
                                ))
                            })?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Execute a SQL query against the materialized catalog.
    /// Returns column names + rows for SELECT; `rows_affected` for
    /// UPDATE / DELETE / DDL. No parameters bound in slice 4 —
    /// prepared-statement + parameter binding land in slice 5.
    pub fn execute(&self, sql: &str) -> Result<QueryResult, SqlError> {
        // rusqlite distinguishes prepare + query — the general path
        // handles both SELECT and DML.
        let mut stmt = self.conn.prepare(sql).map_err(map_sqlite_err)?;
        let column_count = stmt.column_count();
        let column_names: Vec<String> =
            (0..column_count).map(|i| stmt.column_name(i).unwrap_or("").to_string()).collect();

        // Empty column list is DML (INSERT / UPDATE / DELETE / DDL);
        // use the changes()-side path. rusqlite's `execute` returns
        // the affected-row count.
        if column_count == 0 {
            drop(stmt);
            let affected = self.conn.execute(sql, []).map_err(map_sqlite_err)?;
            return Ok(QueryResult {
                column_names: Vec::new(),
                rows: Vec::new(),
                rows_affected: affected as u64,
            });
        }

        let mut rows_out: Vec<Vec<Value>> = Vec::new();
        let mut sqlite_rows = stmt.query([]).map_err(map_sqlite_err)?;
        while let Some(row) = sqlite_rows.next().map_err(map_sqlite_err)? {
            let mut values = Vec::with_capacity(column_count);
            for i in 0..column_count {
                let v: SqlValue = row.get(i).map_err(map_sqlite_err)?;
                values.push(sqlite_to_value(v));
            }
            rows_out.push(values);
        }

        Ok(QueryResult {
            column_names,
            rows: rows_out,
            rows_affected: 0,
        })
    }
}

// ---------------------------------------------------------------------
// Type + error conversions.
// ---------------------------------------------------------------------

fn value_to_sqlite(v: Value) -> SqlValue {
    match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(if b { 1 } else { 0 }),
        Value::S32(i) => SqlValue::Integer(i as i64),
        Value::S64(i) => SqlValue::Integer(i),
        Value::F64(f) => SqlValue::Real(f),
        Value::String(s) => SqlValue::Text(s),
        Value::Bytes(b) => SqlValue::Blob(b),
        // Nanoseconds since epoch — SQLite stores as INTEGER. Cast
        // to i64 loses the top bit for timestamps past ~2262-04-11;
        // acceptable for catalog use (real timestamps here are
        // seconds-since-boot or SystemTime::now).
        Value::TimestampNs(ns) => SqlValue::Integer(ns as i64),
        Value::Json(s) => SqlValue::Text(s),
    }
}

fn sqlite_to_value(v: SqlValue) -> Value {
    // SQLite doesn't preserve column-type declarations at the row
    // level; a column declared TIMESTAMP_NS still returns Integer.
    // Downstream callers that care about the semantic type consult
    // the schema definition; here we surface the wire representation.
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Integer(i) => Value::S64(i),
        SqlValue::Real(f) => Value::F64(f),
        SqlValue::Text(s) => Value::String(s),
        SqlValue::Blob(b) => Value::Bytes(b),
    }
}

/// Column-type → SQLite storage class string. Column definitions
/// are advisory in SQLite (dynamic typing); we still declare them
/// so `PRAGMA table_info` reads meaningfully and future strict-mode
/// tables land cleanly.
fn column_type_sqlite(ct: ColumnType) -> &'static str {
    match ct {
        ColumnType::Bool => "INTEGER",
        ColumnType::S32 => "INTEGER",
        ColumnType::S64 => "INTEGER",
        ColumnType::F64 => "REAL",
        ColumnType::String => "TEXT",
        ColumnType::Bytes => "BLOB",
        ColumnType::TimestampNs => "INTEGER",
        ColumnType::Json => "TEXT",
    }
}

fn build_create_table_sql(
    qualified: &str,
    columns: &[crate::projections::ColumnDefinition],
) -> String {
    let cols: Vec<String> = columns
        .iter()
        .map(|c| {
            let null_clause = if c.nullable { "" } else { " NOT NULL" };
            format!(
                "\"{}\" {}{}",
                c.column_name,
                column_type_sqlite(c.column_type),
                null_clause
            )
        })
        .collect();
    format!("CREATE TABLE \"{qualified}\" ({})", cols.join(", "))
}

fn build_insert_sql(qualified: &str, column_count: usize) -> String {
    let placeholders = std::iter::repeat_n("?", column_count)
        .collect::<Vec<_>>()
        .join(", ");
    format!("INSERT INTO \"{qualified}\" VALUES ({placeholders})")
}

fn map_projection_err(e: ProjectionError) -> SqlError {
    match e {
        ProjectionError::SchemaNotFound => {
            SqlError::NotFound("schema not found".into())
        }
        ProjectionError::RelationNotFound => {
            SqlError::NotFound("relation not found".into())
        }
        ProjectionError::Unauthorized => {
            SqlError::Unauthorized("projection provider denied".into())
        }
        ProjectionError::UnsupportedFilter(s) => SqlError::InvalidArgument(s),
        ProjectionError::Unsupported(s) => SqlError::Internal(s),
        ProjectionError::Internal(s) => SqlError::Internal(s),
    }
}

fn map_sqlite_err(e: rusqlite::Error) -> SqlError {
    match &e {
        rusqlite::Error::SqliteFailure(fe, msg) => {
            let m = msg.clone().unwrap_or_default();
            match fe.code {
                // Missing table / column — surface as NotFound so the
                // caller distinguishes it from a syntax error.
                rusqlite::ffi::ErrorCode::Unknown if m.contains("no such table")
                    || m.contains("no such column") =>
                {
                    SqlError::NotFound(m)
                }
                _ => SqlError::Internal(format!("sqlite: {e}")),
            }
        }
        rusqlite::Error::SqlInputError { msg, .. } => SqlError::Syntax(msg.clone()),
        // Missing-table / missing-column messages that rusqlite maps
        // to InvalidQuery — surface as NotFound.
        rusqlite::Error::InvalidQuery => {
            SqlError::NotFound("invalid query — likely missing table/column".into())
        }
        rusqlite::Error::InvalidColumnName(name) => {
            SqlError::NotFound(format!("column not found: {name}"))
        }
        _ => SqlError::Internal(format!("sqlite: {e}")),
    }
}
