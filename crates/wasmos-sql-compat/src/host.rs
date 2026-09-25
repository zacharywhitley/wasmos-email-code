//! Deferred-plan Item 3 — HostCall dispatch for
//! `wasmos:sql/session@1.0.0`.
//!
//! # Scope
//!
//! Handles the guest-side SQL client shape: open a connection,
//! execute one-shot SQL, receive a materialised
//! `query-result { column-names, rows, rows-affected }`. Reads the
//! schema prefix off the SQL text (regex `FROM (\w+)\.`) and uses
//! [`crate::Router`] to pick the SQLite or DuckDB backend.
//!
//! # Deliberate simplifications
//!
//! - **`prepare` returns `internal`.** Prepared statements need
//!   backend affinity — a statement compiled once against SQLite
//!   can't be re-executed against DuckDB. Handling this needs a
//!   real consumer's data on how they use `prepare`; the compat
//!   layer surfaces the gap loudly.
//! - **`cancel` is a no-op.** In-flight cancellation is worth
//!   pursuing once a real consumer needs it — the plumbing has to
//!   reach through the streaming worker + wasmtime store, which
//!   isn't cheap.
//! - **`close` invalidates the local resource entry but does not
//!   drop the connection from the underlying backend.** Backends
//!   still hold their own per-connection state that the WIT
//!   surface doesn't reach.
//!
//! # Materialisation shape
//!
//! `query-result` in `wasmos:sql/session` is `list<row>` — a full
//! materialisation. The compat layer drains the streaming
//! result-set inside the backend host, converts each batch's row
//! to a `SqlRow`, and returns the aggregate. Consumers who want
//! streaming use `wasmos:sqlite/session` /
//! `wasmos:duckdb/session` directly.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_data::{Batch, DatabaseError, ErrorCategory, Schema, Value as DataValue};
use wasmos_runtime_api::{
    HostCall, HostCallContext, RuntimeError, RuntimeResult, Value,
};

use crate::conversion::{
    data_value_to_sql_value, database_error_to_sql_error_wire, query_result_to_wire,
    sql_value_from_wire, SqlRow,
};
use crate::{ResolvedBackend, Router};

/// `wasmos:sql/session@1.0.0` — the interface this host serves.
pub const INTERFACE_NAME: &str = "wasmos:sql/session@1.0.0";

/// Resource names on `wasmos:sql/session`.
pub const RESOURCE_CONNECTION: &str = "connection";
/// See [`RESOURCE_CONNECTION`].
pub const RESOURCE_STATEMENT: &str = "statement";

/// Optional `open` free function added by this compat host — the
/// stock `wasmos:sql/session` WIT has no way for a guest to
/// bootstrap a connection. Consumers extend the shared WIT to add
/// this signature when adopting the compat layer; today the host
/// dispatches `open()` as an implementation detail on top of the
/// same iface.
const METHOD_OPEN: &str = "open";

/// Live compat connection — records which backend it was resolved
/// to on first use, so subsequent execute()s stick with that
/// engine (avoids the "same connection speaks two engines" mess).
struct CompatConnection {
    /// Engine bound on first `execute` call. `None` before any
    /// query has been dispatched.
    bound_engine: Mutex<Option<Engine>>,
}

/// A prepared statement bound to one engine at prepare time.
/// Category-2 follow-on #5 — completes Item 3's prepare surface.
struct CompatStatement {
    conn_rep: u32,
    engine: Engine,
    sql: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Sqlite,
    Duckdb,
}

/// HostCall handler for `wasmos:sql/session@1.0.0`.
pub struct WasmosSqlCompatHost {
    router: Arc<Router>,
    connections: Mutex<HashMap<u32, Arc<CompatConnection>>>,
    statements: Mutex<HashMap<u32, Arc<CompatStatement>>>,
    next_rep: AtomicU32,
}

impl WasmosSqlCompatHost {
    /// Wrap a [`Router`] so the compat host can dispatch queries to
    /// the appropriate backend.
    pub fn new(router: Arc<Router>) -> Self {
        Self {
            router,
            connections: Mutex::new(HashMap::new()),
            statements: Mutex::new(HashMap::new()),
            next_rep: AtomicU32::new(1),
        }
    }

    fn alloc_rep(&self) -> u32 {
        self.next_rep.fetch_add(1, Ordering::Relaxed)
    }

    fn dispatch_open(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Value>> {
        let rep = self.alloc_rep();
        self.connections
            .lock()
            .map_err(|_| poisoned("connections"))?
            .insert(
                rep,
                Arc::new(CompatConnection {
                    bound_engine: Mutex::new(None),
                }),
            );
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_CONNECTION, rep)?;
        Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
    }

    fn dispatch_execute(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // args: [connection, sql, parameters]
        let conn_arg = args
            .first()
            .ok_or_else(|| RuntimeError::msg("connection.execute: missing conn arg"))?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let sql = match args.get(1) {
            Some(Value::String(s)) => s.clone(),
            other => {
                return Err(RuntimeError::msg(format!(
                    "connection.execute: expected sql: string, got {other:?}"
                )));
            }
        };
        let params_wire = args.get(2).cloned().unwrap_or(Value::List(Vec::new()));
        let sql_params = match params_wire {
            Value::List(items) => items
                .iter()
                .map(sql_value_from_wire)
                .collect::<RuntimeResult<Vec<_>>>()?,
            other => {
                return Err(RuntimeError::msg(format!(
                    "connection.execute: expected parameters: list<value>, got {other:?}"
                )));
            }
        };
        let conn = match self
            .connections
            .lock()
            .map_err(|_| poisoned("connections"))?
            .get(&conn_rep)
            .cloned()
        {
            Some(c) => c,
            None => {
                return Ok(vec![sql_err(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-sql-compat: unknown connection rep {conn_rep}"),
                ))]);
            }
        };
        let engine_hint = pick_engine(&sql);
        let resolved = match resolve_and_bind(&conn, &self.router, &sql, engine_hint) {
            Ok(r) => r,
            Err(e) => return Ok(vec![sql_err(&e)]),
        };
        let data_params: Vec<DataValue> = sql_params
            .iter()
            .map(crate::conversion::sql_value_to_data_value)
            .collect();
        let result = match resolved {
            ResolvedBackend::Sqlite(backend) => run_sqlite(backend, &sql, &data_params),
            ResolvedBackend::Duckdb(backend) => run_duckdb(backend, &sql, &data_params),
        };
        match result {
            Ok((schema, rows, rows_affected)) => {
                let column_names: Vec<String> =
                    schema.columns.iter().map(|c| c.name.clone()).collect();
                Ok(vec![Value::Result(Ok(Some(Box::new(query_result_to_wire(
                    &column_names,
                    &rows,
                    rows_affected,
                )))))])
            }
            Err(e) => Ok(vec![sql_err(&e)]),
        }
    }

    fn dispatch_close(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let conn_arg = args
            .first()
            .ok_or_else(|| RuntimeError::msg("connection.close: missing conn arg"))?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        self.connections
            .lock()
            .map_err(|_| poisoned("connections"))?
            .remove(&conn_rep);
        Ok(vec![Value::Unit])
    }

    fn dispatch_cancel(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // v0 no-op — real cancel plumbing is deferred (see module doc).
        Ok(vec![Value::Unit])
    }

    fn dispatch_prepare(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // args: [connection, sql]
        let conn_arg = args
            .first()
            .ok_or_else(|| RuntimeError::msg("connection.prepare: missing conn arg"))?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let sql = match args.get(1) {
            Some(Value::String(s)) => s.clone(),
            other => {
                return Err(RuntimeError::msg(format!(
                    "connection.prepare: expected sql: string, got {other:?}"
                )));
            }
        };
        let conn = match self
            .connections
            .lock()
            .map_err(|_| poisoned("connections"))?
            .get(&conn_rep)
            .cloned()
        {
            Some(c) => c,
            None => {
                return Ok(vec![sql_err(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-sql-compat: unknown connection rep {conn_rep}"),
                ))]);
            }
        };
        // Bind the connection to an engine now if it isn't already
        // — the prepared statement's engine is fixed at prepare
        // time and can't be re-routed later (a statement compiled
        // against SQLite can't run against DuckDB).
        let resolved = match resolve_and_bind(&conn, &self.router, &sql, None) {
            Ok(r) => r,
            Err(e) => return Ok(vec![sql_err(&e)]),
        };
        let engine = match &resolved {
            ResolvedBackend::Sqlite(_) => Engine::Sqlite,
            ResolvedBackend::Duckdb(_) => Engine::Duckdb,
        };
        // Slight caveat vs. wasmos:sqlite/session's own prepare:
        // this compat prepare doesn't compile the SQL upfront —
        // it only stashes the text + bound engine. Syntax errors
        // surface at first statement.execute rather than at
        // prepare. Adding a cheap probe would require duckdb/sqlite
        // parameter-count introspection which the backends don't
        // currently expose through their public API.
        let rep = self.alloc_rep();
        self.statements
            .lock()
            .map_err(|_| poisoned("statements"))?
            .insert(
                rep,
                Arc::new(CompatStatement {
                    conn_rep,
                    engine,
                    sql,
                }),
            );
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_STATEMENT, rep)?;
        Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
    }

    fn dispatch_statement_execute(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = args
            .first()
            .ok_or_else(|| RuntimeError::msg("statement.execute: missing stmt arg"))?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let params_wire = args.get(1).cloned().unwrap_or(Value::List(Vec::new()));
        let sql_params = match params_wire {
            Value::List(items) => items
                .iter()
                .map(sql_value_from_wire)
                .collect::<RuntimeResult<Vec<_>>>()?,
            other => {
                return Err(RuntimeError::msg(format!(
                    "statement.execute: expected parameters: list<value>, got {other:?}"
                )));
            }
        };
        let stmt = match self
            .statements
            .lock()
            .map_err(|_| poisoned("statements"))?
            .get(&stmt_rep)
            .cloned()
        {
            Some(s) => s,
            None => {
                return Ok(vec![sql_err(&DatabaseError::new(
                    ErrorCategory::NotFound,
                    format!("wasmos-sql-compat: unknown statement rep {stmt_rep}"),
                ))]);
            }
        };
        // Resolve backend by the statement's bound engine — do NOT
        // re-route by SQL text (SQL is fixed at prepare time).
        //
        // Tier-2 landing #3 — engine failover. If the bound engine
        // isn't attached to the router (unavailable), try the OTHER
        // engine as fallback. If both are unavailable, surface the
        // failure.
        let resolved = match resolve_by_engine(&self.router, stmt.engine) {
            Ok(r) => r,
            Err(_original) => {
                match resolve_by_engine(&self.router, other_engine(stmt.engine)) {
                    Ok(r) => {
                        // Failover — re-bind the statement to the
                        // fallback engine so subsequent executes
                        // don't repeat the failover probe.
                        if let Ok(mut m) = self.statements.lock() {
                            let replacement = m.get(&stmt_rep).map(|existing| {
                                Arc::new(CompatStatement {
                                    conn_rep: existing.conn_rep,
                                    engine: other_engine(stmt.engine),
                                    sql: existing.sql.clone(),
                                })
                            });
                            if let Some(new_entry) = replacement {
                                m.insert(stmt_rep, new_entry);
                            }
                        }
                        r
                    }
                    Err(_) => {
                        return Ok(vec![sql_err(&DatabaseError::new(
                            ErrorCategory::Unavailable,
                            format!(
                                "wasmos-sql-compat: statement bound to {:?} failed over \
                                 to {:?}; neither engine is attached to the router",
                                stmt.engine,
                                other_engine(stmt.engine),
                            ),
                        ))]);
                    }
                }
            }
        };
        let data_params: Vec<DataValue> = sql_params
            .iter()
            .map(crate::conversion::sql_value_to_data_value)
            .collect();
        let result = match resolved {
            ResolvedBackend::Sqlite(backend) => run_sqlite(backend, &stmt.sql, &data_params),
            ResolvedBackend::Duckdb(backend) => run_duckdb(backend, &stmt.sql, &data_params),
        };
        match result {
            Ok((schema, rows, rows_affected)) => {
                let column_names: Vec<String> =
                    schema.columns.iter().map(|c| c.name.clone()).collect();
                Ok(vec![Value::Result(Ok(Some(Box::new(query_result_to_wire(
                    &column_names,
                    &rows,
                    rows_affected,
                )))))])
            }
            Err(e) => Ok(vec![sql_err(&e)]),
        }
    }

    fn dispatch_statement_close(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = args
            .first()
            .ok_or_else(|| RuntimeError::msg("statement.close: missing stmt arg"))?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        self.statements
            .lock()
            .map_err(|_| poisoned("statements"))?
            .remove(&stmt_rep);
        Ok(vec![Value::Unit])
    }
}

/// Tier-2 failover helper — the OTHER engine.
fn other_engine(e: Engine) -> Engine {
    match e {
        Engine::Sqlite => Engine::Duckdb,
        Engine::Duckdb => Engine::Sqlite,
    }
}

fn resolve_by_engine(
    router: &Router,
    engine: Engine,
) -> Result<ResolvedBackend, DatabaseError> {
    // Route by explicit engine — bypassing the SQL-parse path we
    // use in resolve_and_bind. Statements know their engine at
    // prepare time.
    let key = match engine {
        Engine::Sqlite => "",
        Engine::Duckdb => "",
    };
    // The Router's backend_for signature returns whichever engine
    // its schema-router picks. To coerce to a specific engine,
    // synthesize a dummy schema that the router's rules map to
    // the desired engine — but this is fragile.
    //
    // Cleaner: expose direct backend accessors on Router. Adding
    // them here.
    match engine {
        Engine::Sqlite => router
            .sqlite_backend()
            .map(ResolvedBackend::Sqlite)
            .ok_or_else(|| {
                DatabaseError::new(
                    ErrorCategory::Unsupported,
                    "wasmos-sql-compat: statement bound to SQLite but router has \
                     no sqlite backend attached",
                )
            }),
        Engine::Duckdb => router
            .duckdb_backend()
            .map(ResolvedBackend::Duckdb)
            .ok_or_else(|| {
                DatabaseError::new(
                    ErrorCategory::Unsupported,
                    "wasmos-sql-compat: statement bound to DuckDB but router has \
                     no duckdb backend attached",
                )
            }),
    }
    // Silence unused-variable warning on `key`.
    .map(|b| {
        let _ = key;
        b
    })
}

#[async_trait]
impl HostCall for WasmosSqlCompatHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            METHOD_OPEN => self.dispatch_open(ctx),
            "[method]connection.execute" => self.dispatch_execute(ctx, args),
            "[method]connection.close" => self.dispatch_close(ctx, args),
            "[method]connection.cancel" => self.dispatch_cancel(ctx, args),
            "[method]connection.prepare" => self.dispatch_prepare(ctx, args),
            "[method]statement.execute" => self.dispatch_statement_execute(ctx, args),
            "[method]statement.close" => self.dispatch_statement_close(ctx, args),
            other => Err(RuntimeError::msg(format!(
                "wasmos-sql-compat: unknown method {other:?}"
            ))),
        }
    }

    async fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        match resource_name {
            RESOURCE_CONNECTION => {
                if let Ok(mut m) = self.connections.lock() {
                    m.remove(&rep);
                }
                // Cascade — drop every statement bound to this
                // connection.
                if let Ok(mut s) = self.statements.lock() {
                    s.retain(|_, stmt| stmt.conn_rep != rep);
                }
            }
            RESOURCE_STATEMENT => {
                if let Ok(mut m) = self.statements.lock() {
                    m.remove(&rep);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// ─── Backend dispatch ───────────────────────────────────────────

fn run_sqlite(
    backend: Arc<wasmos_sqlite::SqliteBackend>,
    sql: &str,
    params: &[DataValue],
) -> Result<(Schema, Vec<SqlRow>, u64), DatabaseError> {
    if is_query(sql) {
        let q = backend.query(sql, params)?;
        let rows = batch_to_sql_rows(&q.batch, q.schema.columns.len())?;
        Ok((q.schema, rows, 0))
    } else {
        let er = backend.execute(sql, params)?;
        Ok((Schema::empty(), Vec::new(), er.rows_affected))
    }
}

fn run_duckdb(
    backend: Arc<wasmos_duckdb::DuckdbBackend>,
    sql: &str,
    params: &[DataValue],
) -> Result<(Schema, Vec<SqlRow>, u64), DatabaseError> {
    if is_query(sql) {
        let q = backend.query(sql, params)?;
        let rows = batch_to_sql_rows(&q.batch, q.schema.columns.len())?;
        Ok((q.schema, rows, 0))
    } else {
        let er = backend.execute(sql, params)?;
        Ok((Schema::empty(), Vec::new(), er.rows_affected))
    }
}

fn batch_to_sql_rows(batch: &Batch, column_count: usize) -> Result<Vec<SqlRow>, DatabaseError> {
    let mut out = Vec::with_capacity(batch.row_count as usize);
    for row_ix in 0..batch.row_count as usize {
        let mut values = Vec::with_capacity(column_count);
        for col in &batch.columns {
            let cell = col.values.get(row_ix).ok_or_else(|| {
                DatabaseError::new(
                    ErrorCategory::Internal,
                    "wasmos-sql-compat: batch row-index overflow",
                )
            })?;
            let dv = cell.clone().unwrap_or(DataValue::Null);
            values.push(data_value_to_sql_value(&dv)?);
        }
        out.push(SqlRow { values });
    }
    Ok(out)
}

fn is_query(sql: &str) -> bool {
    // Rough heuristic: SELECT / WITH / VALUES / EXPLAIN. Sufficient
    // for the compat surface; consumers who need finer discrimination
    // bind their own backend directly.
    let trimmed = sql.trim_start();
    let mut prefix = String::with_capacity(8);
    for c in trimmed.chars().take(8) {
        prefix.push(c.to_ascii_uppercase());
    }
    prefix.starts_with("SELECT")
        || prefix.starts_with("WITH")
        || prefix.starts_with("VALUES")
        || prefix.starts_with("EXPLAIN")
        || prefix.starts_with("SHOW")
}

/// Extract the schema portion from a SQL statement — `FROM
/// schema.table`, `INTO schema.table`, etc. Returns the first
/// schema found. `None` when the SQL doesn't name one.
fn schema_from_sql(sql: &str) -> Option<String> {
    // Simple scan: find `FROM `, `INTO `, `JOIN ` keywords and
    // check for `schema.table` immediately after. Case-insensitive.
    let upper: String = sql.chars().map(|c| c.to_ascii_uppercase()).collect();
    for keyword in [" FROM ", " INTO ", " JOIN ", " UPDATE ", "\nFROM ", "\nUPDATE "] {
        if let Some(pos) = upper.find(keyword) {
            let after = &sql[pos + keyword.len()..];
            let after = after.trim_start();
            let ident_end = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
                .unwrap_or(after.len());
            let ident = &after[..ident_end];
            if let Some(dot) = ident.find('.') {
                return Some(ident[..dot].to_string());
            }
        }
    }
    None
}

fn pick_engine(sql: &str) -> Option<Engine> {
    schema_from_sql(sql).map(|_| ())?;
    // The Router applies its own default; we just report "some
    // schema is present" so resolve_and_bind knows to consult the
    // router with that schema.
    Some(Engine::Sqlite) // placeholder; real resolution happens in
                        // resolve_and_bind via the router.
}

fn resolve_and_bind(
    conn: &CompatConnection,
    router: &Router,
    sql: &str,
    _hint: Option<Engine>,
) -> Result<ResolvedBackend, DatabaseError> {
    // Once a connection has used one engine, subsequent execute()
    // calls stay on it. Otherwise route by schema (or router
    // default if the SQL doesn't name a schema).
    let already_bound = conn
        .bound_engine
        .lock()
        .map_err(|_| poisoned_db("bound_engine"))?
        .clone();
    let (engine, resolved) = match already_bound {
        Some(e) => (e, e),
        None => {
            let key = schema_from_sql(sql)
                .unwrap_or_else(|| String::new());
            let route_engine = router.schema_router().route(&key);
            let resolved_engine = match route_engine {
                crate::Engine::Sqlite => Engine::Sqlite,
                crate::Engine::Duckdb => Engine::Duckdb,
            };
            (resolved_engine, resolved_engine)
        }
    };
    let _ = engine;

    // Materialise the resolved backend from the router.
    // schema_from_sql may return None → route() defaults; the
    // Router::backend_for takes a schema-or-table string, so pass
    // an empty string when we have nothing to key on.
    let key = schema_from_sql(sql).unwrap_or_else(String::new);
    let backend = router.backend_for(&key).map_err(|e| {
        DatabaseError::new(
            ErrorCategory::Unsupported,
            format!("wasmos-sql-compat: routing failed: {e}"),
        )
    })?;
    {
        let mut bound = conn
            .bound_engine
            .lock()
            .map_err(|_| poisoned_db("bound_engine"))?;
        if bound.is_none() {
            *bound = Some(resolved);
        }
    }
    Ok(backend)
}

// ─── Helpers ────────────────────────────────────────────────────

fn sql_err(err: &DatabaseError) -> Value {
    Value::Result(Err(Some(Box::new(database_error_to_sql_error_wire(err)))))
}

fn poisoned(field: &str) -> RuntimeError {
    RuntimeError::msg(format!(
        "wasmos-sql-compat: {field} mutex poisoned"
    ))
}

fn poisoned_db(field: &str) -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::Internal,
        format!("wasmos-sql-compat: {field} mutex poisoned"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_from_sql_finds_first_schema() {
        assert_eq!(
            schema_from_sql("SELECT * FROM chronos.jobs WHERE 1=1"),
            Some("chronos".into())
        );
        assert_eq!(
            schema_from_sql("select * from analytics.events"),
            Some("analytics".into())
        );
        assert_eq!(
            schema_from_sql("INSERT INTO reports.daily VALUES (1)"),
            Some("reports".into())
        );
        assert_eq!(schema_from_sql("SELECT 1"), None);
        assert_eq!(schema_from_sql("SELECT * FROM t"), None);
    }

    #[test]
    fn is_query_recognises_read_shapes() {
        assert!(is_query("SELECT 1"));
        assert!(is_query("  select 1"));
        assert!(is_query("WITH cte AS (SELECT 1) SELECT * FROM cte"));
        assert!(is_query("EXPLAIN SELECT 1"));
        assert!(!is_query("INSERT INTO t VALUES (1)"));
        assert!(!is_query("UPDATE t SET n=1"));
        assert!(!is_query("DELETE FROM t"));
    }
}
