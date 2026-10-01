//! `DuckdbHost` — the [`wasmos_runtime_api::HostCall`] handler that
//! wires `wasmos:duckdb/session@1.0.0`'s WIT resource surface to the
//! [`crate::DuckdbBackend`]. Peer of
//! [`wasmos_sqlite::host::SqliteHost`]; same shape plus the
//! DuckDB-specific appender resource + `create-appender` method
//! (design §25).
//!
//! # Slice B (2026-09-25)
//!
//! Dispatches every method + resource drop declared on the interface.
//! Method / drop table matches wasmos-sqlite's plus:
//!
//! ```text
//! [method]connection.create-appender  → result<appender, database-error>
//! [method]appender.append-row         → result<_, database-error>
//! [method]appender.flush              → result<_, database-error>
//! [method]appender.close              → result<_, database-error>
//! [drop]appender                      → runtime hook
//! ```
//!
//! # Appender tradeoff
//!
//! DuckDB's native `Appender<'conn>` carries a `'conn` lifetime that
//! prevents parking it inside a resource-keyed map. Slice B falls
//! back on per-row `INSERT` for correctness: `append-row` runs
//! `INSERT INTO {schema}.{table} VALUES (...)` inline; `flush` +
//! `close` become no-ops (see `crate` module doc for the follow-on
//! streaming-appender note).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use duckdb::Connection;
use wasmos_data::result_set_router::{ResultSetBackend, SharedResultSetRouter};
use wasmos_data::{
    Batch, Column, ColumnData, DataType, DatabaseError, ErrorCategory, Schema, Value as DataValue,
};
use wasmos_runtime_api::{
    HostCall, HostCallContext, RuntimeError, RuntimeResult, Value, WitBridge,
};

/// Rows per streamed batch. Slice B.3.b: fixed at 1024 per plan.
const STREAM_BATCH_SIZE: usize = 1024;

use crate::{
    duckdb_to_database_error, value_ref_to_wasmos_value, wasmos_value_to_duckdb_value,
    DuckdbBackend, ExecutionResult as InternalExecutionResult, INTERFACE_NAME,
};

/// The `wasmos:data/result-set@1.0.0` iface, `use`-imported by
/// `wasmos:duckdb/session`.
pub const RESULT_SET_INTERFACE_NAME: &str = "wasmos:data/result-set@1.0.0";

/// Resource names declared on `wasmos:duckdb/session@1.0.0`.
pub const RESOURCE_DATABASE: &str = "database";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_CONNECTION: &str = "connection";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_STATEMENT: &str = "statement";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_TRANSACTION: &str = "transaction";
/// The DuckDB-specific bulk-load appender (design §25).
pub const RESOURCE_APPENDER: &str = "appender";
/// The `wasmos:data/result-set@1.0.0` resource — `use`-imported.
pub const RESOURCE_RESULT_SET: &str = "result-set";

// ─── Per-resource entries ───────────────────────────────────────

struct ConnectionEntry {
    conn: Mutex<Connection>,
    children: Mutex<ConnectionChildren>,
}

#[derive(Default)]
struct ConnectionChildren {
    statements: Vec<u32>,
    transactions: Vec<u32>,
    result_sets: Vec<u32>,
    appenders: Vec<u32>,
}

struct StatementEntry {
    conn_rep: u32,
    sql: String,
}

struct TransactionEntry {
    conn_rep: u32,
    state: Mutex<TxnState>,
}

#[derive(Debug, PartialEq, Eq)]
enum TxnState {
    Active,
    Committed,
    RolledBack,
}

/// Streaming result-set — a worker thread owns
/// `duckdb::Statement` + `Rows`, holding the connection mutex guard
/// for the query's duration and pushing bounded-size batches over
/// an mpsc channel. Peer of `wasmos-sqlite`'s ResultSetEntry —
/// same shape, different engine.
struct ResultSetEntry {
    conn_rep: u32,
    schema: Schema,
    receiver: Mutex<Option<mpsc::Receiver<StreamMessage>>>,
    exhausted: Mutex<bool>,
}

/// One message on the streaming pipe.
enum StreamMessage {
    Batch(Batch),
    Error(DatabaseError),
    End,
}

/// Deferred-plan Item 2 — worker-thread-owned native
/// `duckdb::Appender<'conn>`.
///
/// The Appender's `'conn` lifetime binds it to the
/// `MutexGuard<Connection>` that produced it, so it can't be parked
/// in a resource map behind an `Arc`. A worker thread owns the
/// guard + appender for the resource's lifetime and receives
/// commands over an mpsc channel — the guest's `append-row` /
/// `flush` / `close` calls translate into commands with reply
/// channels for the Result outcome. Dropping the sender (via
/// `AppenderEntry` drop) signals the worker to exit; the worker
/// invokes the Appender's implicit-flush-on-drop before releasing
/// the guard.
///
/// Concurrency: same "consume-before-interleave" constraint as
/// Slice B.3.b's streaming result-set — the worker holds the
/// connection Mutex until the appender is closed. In practice a
/// bulk-load appender pattern is: `create-appender → append-row×N
/// → flush → close`, with no interleaved connection ops on the
/// same conn.
struct AppenderEntry {
    conn_rep: u32,
    /// Column count on the target table, discovered at
    /// `create-appender` time via a `SELECT * FROM t LIMIT 0`.
    /// `append-row` checks argument arity against this.
    column_count: usize,
    /// Send-side of the command channel to the worker. `None` after
    /// close (either explicit or drop-cascade).
    tx: Mutex<Option<mpsc::SyncSender<AppenderCommand>>>,
    /// Latched `true` once close has been requested (explicit or
    /// dropped-through-cascade). Subsequent `append-row` / `flush`
    /// calls return InvalidState.
    closed: Mutex<bool>,
}

/// One command on the appender command-channel.
enum AppenderCommand {
    AppendRow {
        row: Vec<DataValue>,
        reply: mpsc::SyncSender<Result<(), DatabaseError>>,
    },
    Flush {
        reply: mpsc::SyncSender<Result<(), DatabaseError>>,
    },
    Close {
        reply: mpsc::SyncSender<Result<(), DatabaseError>>,
    },
}

/// Result-set state extracted so the shared router can dispatch
/// into it. Deferred-plan Item 1 — peer of
/// `wasmos_sqlite::host::SqliteResultSetStore`.
pub struct DuckdbResultSetStore {
    entries: Mutex<HashMap<u32, Arc<ResultSetEntry>>>,
}

impl DuckdbResultSetStore {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
    fn insert(&self, rep: u32, entry: Arc<ResultSetEntry>) {
        if let Ok(mut m) = self.entries.lock() {
            m.insert(rep, entry);
        }
    }
    fn get(&self, rep: u32) -> Option<Arc<ResultSetEntry>> {
        self.entries.lock().ok()?.get(&rep).cloned()
    }
    fn remove(&self, rep: u32) -> Option<Arc<ResultSetEntry>> {
        self.entries.lock().ok()?.remove(&rep)
    }
}

impl ResultSetBackend for DuckdbResultSetStore {
    fn result_set_schema(&self, rep: u32) -> Option<Schema> {
        self.get(rep).map(|e| e.schema.clone())
    }
    fn result_set_next_batch(&self, rep: u32) -> Option<Result<Option<Batch>, DatabaseError>> {
        let rs = self.get(rep)?;
        Some(pop_next_batch(&rs))
    }
    fn result_set_drop(&self, rep: u32) {
        self.remove(rep);
    }
}

/// Pop the next streamed batch. Mirror of the sqlite equivalent.
fn pop_next_batch(rs: &ResultSetEntry) -> Result<Option<Batch>, DatabaseError> {
    {
        let exhausted = rs.exhausted.lock().map_err(|_| {
            DatabaseError::new(
                ErrorCategory::Internal,
                "wasmos-duckdb: exhausted mutex poisoned",
            )
        })?;
        if *exhausted {
            return Ok(None);
        }
    }
    let receiver = {
        let mut guard = rs.receiver.lock().map_err(|_| {
            DatabaseError::new(
                ErrorCategory::Internal,
                "wasmos-duckdb: receiver mutex poisoned",
            )
        })?;
        guard.take()
    };
    let Some(receiver) = receiver else {
        if let Ok(mut e) = rs.exhausted.lock() {
            *e = true;
        }
        return Ok(None);
    };
    match receiver.recv() {
        Ok(StreamMessage::Batch(batch)) => {
            if let Ok(mut guard) = rs.receiver.lock() {
                *guard = Some(receiver);
            }
            Ok(Some(batch))
        }
        Ok(StreamMessage::End) => {
            if let Ok(mut e) = rs.exhausted.lock() {
                *e = true;
            }
            Ok(None)
        }
        Ok(StreamMessage::Error(err)) => {
            if let Ok(mut e) = rs.exhausted.lock() {
                *e = true;
            }
            Err(err)
        }
        Err(_) => {
            if let Ok(mut e) = rs.exhausted.lock() {
                *e = true;
            }
            Ok(None)
        }
    }
}

// ─── The handler ────────────────────────────────────────────────

/// HostCall handler for `wasmos:duckdb/session@1.0.0`. See module
/// docs for the resource-lifecycle model and dispatch table.
pub struct DuckdbHost {
    backend: Arc<DuckdbBackend>,
    connections: Mutex<HashMap<u32, Arc<ConnectionEntry>>>,
    statements: Mutex<HashMap<u32, Arc<StatementEntry>>>,
    transactions: Mutex<HashMap<u32, Arc<TransactionEntry>>>,
    /// Result-set state — see [`SqliteResultSetStore`] rationale
    /// (deferred-plan Item 1). Same shape.
    result_set_store: Arc<DuckdbResultSetStore>,
    /// Shared router — see [`SqliteHost::result_set_router`].
    result_set_router: Arc<SharedResultSetRouter>,
    appenders: Mutex<HashMap<u32, Arc<AppenderEntry>>>,
    databases: Mutex<HashMap<u32, ()>>,
    next_rep: AtomicU32,
}

impl DuckdbHost {
    /// Wrap `backend` in a host handler with a fresh private
    /// result-set router.
    pub fn new(backend: Arc<DuckdbBackend>) -> Self {
        Self::new_with_router(backend, Arc::new(SharedResultSetRouter::new()))
    }

    /// Wrap `backend` in a host handler and share `router` with
    /// other backends (deferred-plan Item 1).
    pub fn new_with_router(
        backend: Arc<DuckdbBackend>,
        router: Arc<SharedResultSetRouter>,
    ) -> Self {
        Self {
            backend,
            connections: Mutex::new(HashMap::new()),
            statements: Mutex::new(HashMap::new()),
            transactions: Mutex::new(HashMap::new()),
            result_set_store: Arc::new(DuckdbResultSetStore::new()),
            result_set_router: router,
            appenders: Mutex::new(HashMap::new()),
            databases: Mutex::new(HashMap::new()),
            next_rep: AtomicU32::new(1),
        }
    }

    /// Access the shared router — used by `DuckdbService::bind`.
    pub fn result_set_router(&self) -> &Arc<SharedResultSetRouter> {
        &self.result_set_router
    }

    fn alloc_result_set_rep(&self) -> u32 {
        self.result_set_router
            .allocate_rep(self.result_set_store.clone() as Arc<dyn ResultSetBackend>)
    }

    fn alloc_rep(&self) -> u32 {
        self.next_rep.fetch_add(1, Ordering::Relaxed)
    }

    fn get_conn(&self, rep: u32) -> Option<Arc<ConnectionEntry>> {
        self.connections.lock().ok()?.get(&rep).cloned()
    }
    fn get_txn(&self, rep: u32) -> Option<Arc<TransactionEntry>> {
        self.transactions.lock().ok()?.get(&rep).cloned()
    }
    fn get_stmt(&self, rep: u32) -> Option<Arc<StatementEntry>> {
        self.statements.lock().ok()?.get(&rep).cloned()
    }
    fn get_result_set(&self, rep: u32) -> Option<Arc<ResultSetEntry>> {
        self.result_set_store.get(rep)
    }
    fn get_appender(&self, rep: u32) -> Option<Arc<AppenderEntry>> {
        self.appenders.lock().ok()?.get(&rep).cloned()
    }

    fn insert_connection(&self, rep: u32, entry: Arc<ConnectionEntry>) -> RuntimeResult<()> {
        let mut map = self.connections.lock().map_err(|_| lock_poisoned())?;
        map.insert(rep, entry);
        Ok(())
    }
    fn insert_statement(
        &self,
        rep: u32,
        entry: Arc<StatementEntry>,
        parent_conn_rep: u32,
    ) -> RuntimeResult<()> {
        {
            let mut map = self.statements.lock().map_err(|_| lock_poisoned())?;
            map.insert(rep, entry);
        }
        if let Some(conn) = self.get_conn(parent_conn_rep) {
            let mut c = conn.children.lock().map_err(|_| lock_poisoned())?;
            c.statements.push(rep);
        }
        Ok(())
    }
    fn insert_transaction(
        &self,
        rep: u32,
        entry: Arc<TransactionEntry>,
        parent_conn_rep: u32,
    ) -> RuntimeResult<()> {
        {
            let mut map = self.transactions.lock().map_err(|_| lock_poisoned())?;
            map.insert(rep, entry);
        }
        if let Some(conn) = self.get_conn(parent_conn_rep) {
            let mut c = conn.children.lock().map_err(|_| lock_poisoned())?;
            c.transactions.push(rep);
        }
        Ok(())
    }
    fn insert_result_set(
        &self,
        rep: u32,
        entry: Arc<ResultSetEntry>,
        parent_conn_rep: u32,
    ) -> RuntimeResult<()> {
        self.result_set_store.insert(rep, entry);
        if let Some(conn) = self.get_conn(parent_conn_rep) {
            let mut c = conn.children.lock().map_err(|_| lock_poisoned())?;
            c.result_sets.push(rep);
        }
        Ok(())
    }
    fn insert_appender(
        &self,
        rep: u32,
        entry: Arc<AppenderEntry>,
        parent_conn_rep: u32,
    ) -> RuntimeResult<()> {
        {
            let mut map = self.appenders.lock().map_err(|_| lock_poisoned())?;
            map.insert(rep, entry);
        }
        if let Some(conn) = self.get_conn(parent_conn_rep) {
            let mut c = conn.children.lock().map_err(|_| lock_poisoned())?;
            c.appenders.push(rep);
        }
        Ok(())
    }

    fn remove_statement(&self, rep: u32) -> Option<Arc<StatementEntry>> {
        let stmt = self.statements.lock().ok()?.remove(&rep)?;
        if let Some(conn) = self.get_conn(stmt.conn_rep) {
            if let Ok(mut c) = conn.children.lock() {
                c.statements.retain(|r| *r != rep);
            }
        }
        Some(stmt)
    }
    fn remove_result_set(&self, rep: u32) -> Option<Arc<ResultSetEntry>> {
        let rs = self.result_set_store.remove(rep)?;
        // Router → owner map cleanup.
        self.result_set_router.forget_rep(rep);
        if let Some(conn) = self.get_conn(rs.conn_rep) {
            if let Ok(mut c) = conn.children.lock() {
                c.result_sets.retain(|r| *r != rep);
            }
        }
        Some(rs)
    }
    fn remove_appender(&self, rep: u32) -> Option<Arc<AppenderEntry>> {
        let app = self.appenders.lock().ok()?.remove(&rep)?;
        if let Some(conn) = self.get_conn(app.conn_rep) {
            if let Ok(mut c) = conn.children.lock() {
                c.appenders.retain(|r| *r != rep);
            }
        }
        Some(app)
    }
    fn remove_transaction(&self, rep: u32) -> Option<Arc<TransactionEntry>> {
        let txn = self.transactions.lock().ok()?.remove(&rep)?;
        let should_rollback = matches!(
            txn.state.lock().ok().as_deref(),
            Some(&TxnState::Active) | None
        );
        if should_rollback {
            if let Some(conn) = self.get_conn(txn.conn_rep) {
                if let Ok(guard) = conn.conn.lock() {
                    let _ = guard.execute("ROLLBACK", []);
                }
            }
            if let Ok(mut s) = txn.state.lock() {
                *s = TxnState::RolledBack;
            }
        }
        if let Some(conn) = self.get_conn(txn.conn_rep) {
            if let Ok(mut c) = conn.children.lock() {
                c.transactions.retain(|r| *r != rep);
            }
        }
        Some(txn)
    }

    fn remove_connection(&self, rep: u32) -> Option<Arc<ConnectionEntry>> {
        let cascade = {
            let entry = self.connections.lock().ok()?.get(&rep).cloned()?;
            let snapshot = entry.children.lock().ok()?.clone_for_cascade();
            snapshot
        };
        for r in cascade.statements {
            let _ = self.remove_statement(r);
        }
        for r in cascade.transactions {
            let _ = self.remove_transaction(r);
        }
        for r in cascade.result_sets {
            let _ = self.remove_result_set(r);
        }
        for r in cascade.appenders {
            let _ = self.remove_appender(r);
        }
        self.connections.lock().ok()?.remove(&rep)
    }

    // ── Dispatch: free functions ──────────────────────────────

    fn call_open(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Value>> {
        let rep = self.alloc_rep();
        {
            let mut map = self.databases.lock().map_err(|_| lock_poisoned())?;
            map.insert(rep, ());
        }
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_DATABASE, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    // ── Dispatch: database ────────────────────────────────────

    fn call_database_connect(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let db_arg = require_arg(&args, 0, "database.connect: database resource")?;
        let db_rep = ctx.resource_rep(db_arg)?;
        {
            let map = self.databases.lock().map_err(|_| lock_poisoned())?;
            if !map.contains_key(&db_rep) {
                return Ok(vec![err_variant(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-duckdb: unknown database rep {db_rep}"),
                ))]);
            }
        }
        match self.backend.open_fresh_connection() {
            Ok(conn) => {
                let rep = self.alloc_rep();
                let entry = Arc::new(ConnectionEntry {
                    conn: Mutex::new(conn),
                    children: Mutex::new(ConnectionChildren::default()),
                });
                self.insert_connection(rep, entry)?;
                let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_CONNECTION, rep)?;
                Ok(vec![ok_variant(handle)])
            }
            Err(e) => Ok(vec![err_variant(&e)]),
        }
    }

    // ── Dispatch: connection ──────────────────────────────────

    fn call_connection_execute(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (conn_rep, sql, params) = unpack_conn_sql_params(ctx, &args, "connection.execute")?;
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
        match execute_on(&guard, &sql, &params) {
            Ok(res) => Ok(vec![ok_variant(execution_result_to_value(&res))]),
            Err(e) => Ok(vec![err_variant(&e)]),
        }
    }

    fn call_connection_query(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (conn_rep, sql, params) = unpack_conn_sql_params(ctx, &args, "connection.query")?;
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        let (schema, receiver) = match spawn_streaming_query(entry, sql, params) {
            Ok(p) => p,
            Err(e) => return Ok(vec![err_variant(&e)]),
        };
        let rep = self.alloc_result_set_rep();
        let rs = Arc::new(ResultSetEntry {
            conn_rep,
            schema,
            receiver: Mutex::new(Some(receiver)),
            exhausted: Mutex::new(false),
        });
        self.insert_result_set(rep, rs, conn_rep)?;
        let handle = ctx.new_host_resource(RESULT_SET_INTERFACE_NAME, RESOURCE_RESULT_SET, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    fn call_connection_prepare(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let conn_arg = require_arg(&args, 0, "connection.prepare: connection resource")?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let sql = extract_string(&args, 1, "connection.prepare: sql")?;
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        {
            let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.prepare(&sql).map(drop) {
                return Ok(vec![err_variant(&duckdb_to_database_error(e))]);
            }
        }
        let rep = self.alloc_rep();
        let stmt = Arc::new(StatementEntry { conn_rep, sql });
        self.insert_statement(rep, stmt, conn_rep)?;
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_STATEMENT, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    fn call_connection_begin(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let conn_arg = require_arg(&args, 0, "connection.begin: connection resource")?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let _mode = extract_enum(&args, 1, "connection.begin: mode")?;
        // DuckDB collapses all three modes to plain BEGIN
        // TRANSACTION per design §24 + duckdb.wit comment.
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        {
            let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.execute("BEGIN TRANSACTION", []) {
                return Ok(vec![err_variant(&duckdb_to_database_error(e))]);
            }
        }
        let rep = self.alloc_rep();
        let txn = Arc::new(TransactionEntry {
            conn_rep,
            state: Mutex::new(TxnState::Active),
        });
        self.insert_transaction(rep, txn, conn_rep)?;
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_TRANSACTION, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    fn call_connection_create_appender(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // args: [connection, schema, table]
        let conn_arg = require_arg(&args, 0, "connection.create-appender: connection resource")?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let schema_name = extract_string(&args, 1, "connection.create-appender: schema")?;
        let table_name = extract_string(&args, 2, "connection.create-appender: table")?;
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        // Discover the target table's column count via a
        // LIMIT-0 probe. Same rationale as before — DuckDB needs
        // to execute the statement before column metadata is
        // available. This ALSO validates that the target table
        // exists; a bogus target fails here rather than opaquely
        // on the first append-row.
        let column_count = {
            let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
            let target = if schema_name.is_empty() {
                table_name.clone()
            } else {
                format!("{schema_name}.{table_name}")
            };
            let probe = format!("SELECT * FROM {target} LIMIT 0");
            let mut stmt = match guard.prepare(&probe) {
                Ok(s) => s,
                Err(e) => return Ok(vec![err_variant(&duckdb_to_database_error(e))]),
            };
            let rows = match stmt.query([]) {
                Ok(r) => r,
                Err(e) => return Ok(vec![err_variant(&duckdb_to_database_error(e))]),
            };
            match rows.as_ref() {
                Some(stmt_ref) => stmt_ref.column_count(),
                None => 0,
            }
        };

        // Spawn the appender worker. Capacity 1 gives natural
        // back-pressure: the worker processes commands as the guest
        // sends them; a fast producer batches into DuckDB's own
        // internal buffer.
        let (tx, rx) = mpsc::sync_channel::<AppenderCommand>(1);
        let conn_arc = Arc::clone(&entry);
        let schema_for_worker = schema_name.clone();
        let table_for_worker = table_name.clone();
        std::thread::spawn(move || {
            appender_worker(conn_arc, &schema_for_worker, &table_for_worker, rx);
        });

        let rep = self.alloc_rep();
        let app = Arc::new(AppenderEntry {
            conn_rep,
            column_count,
            tx: Mutex::new(Some(tx)),
            closed: Mutex::new(false),
        });
        self.insert_appender(rep, app, conn_rep)?;
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_APPENDER, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    // ── Dispatch: statement ───────────────────────────────────

    fn call_statement_parameter_count(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = require_arg(&args, 0, "statement.parameter-count: statement resource")?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let stmt = self.get_stmt(stmt_rep).ok_or_else(|| {
            RuntimeError::msg(format!("wasmos-duckdb: unknown statement rep {stmt_rep}"))
        })?;
        let conn = self.get_conn(stmt.conn_rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-duckdb: statement {stmt_rep} references unknown connection {}",
                stmt.conn_rep
            ))
        })?;
        let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
        let prepared = guard.prepare(&stmt.sql).map_err(|e| {
            RuntimeError::msg(format!(
                "wasmos-duckdb: statement.parameter-count re-prepare failed: {e}"
            ))
        })?;
        Ok(vec![Value::U32(prepared.parameter_count() as u32)])
    }

    fn call_statement_schema(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = require_arg(&args, 0, "statement.schema: statement resource")?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let stmt = self.get_stmt(stmt_rep).ok_or_else(|| {
            RuntimeError::msg(format!("wasmos-duckdb: unknown statement rep {stmt_rep}"))
        })?;
        let conn = self.get_conn(stmt.conn_rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-duckdb: statement {stmt_rep} references unknown connection {}",
                stmt.conn_rep
            ))
        })?;
        // DuckDB requires the statement to be executed before column
        // metadata is available (see the note in
        // `DuckdbBackend::query`). For statement.schema on a prepared
        // statement, we can't execute yet — return None so consumers
        // fetch schema from the result-set after executing the query.
        let _ = conn; // suppress "unused" — the lock scope is not needed.
        Ok(vec![Value::Option(None)])
    }

    fn call_statement_execute(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = require_arg(&args, 0, "statement.execute: statement resource")?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let params = extract_parameters(&args, 1, "statement.execute: parameters")?;
        let stmt = match self.get_stmt(stmt_rep) {
            Some(s) => s,
            None => return Ok(vec![err_variant(&unknown_rep("statement", stmt_rep))]),
        };
        let conn = match self.get_conn(stmt.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", stmt.conn_rep))]),
        };
        let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
        match execute_on(&guard, &stmt.sql, &params) {
            Ok(res) => Ok(vec![ok_variant(execution_result_to_value(&res))]),
            Err(e) => Ok(vec![err_variant(&e)]),
        }
    }

    fn call_statement_query(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = require_arg(&args, 0, "statement.query: statement resource")?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let params = extract_parameters(&args, 1, "statement.query: parameters")?;
        let stmt = match self.get_stmt(stmt_rep) {
            Some(s) => s,
            None => return Ok(vec![err_variant(&unknown_rep("statement", stmt_rep))]),
        };
        let conn = match self.get_conn(stmt.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", stmt.conn_rep))]),
        };
        let (schema, receiver) = match spawn_streaming_query(conn, stmt.sql.clone(), params) {
            Ok(p) => p,
            Err(e) => return Ok(vec![err_variant(&e)]),
        };
        let rep = self.alloc_result_set_rep();
        let rs = Arc::new(ResultSetEntry {
            conn_rep: stmt.conn_rep,
            schema,
            receiver: Mutex::new(Some(receiver)),
            exhausted: Mutex::new(false),
        });
        self.insert_result_set(rep, rs, stmt.conn_rep)?;
        let handle = ctx.new_host_resource(RESULT_SET_INTERFACE_NAME, RESOURCE_RESULT_SET, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    // ── Dispatch: transaction ─────────────────────────────────

    fn call_transaction_execute(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (txn_rep, sql, params) = unpack_conn_sql_params(ctx, &args, "transaction.execute")?;
        let txn = match self.get_txn(txn_rep) {
            Some(t) => t,
            None => return Ok(vec![err_variant(&unknown_rep("transaction", txn_rep))]),
        };
        if let Some(err) = require_active(&txn, "transaction.execute") {
            return Ok(vec![err_variant(&err)]);
        }
        let conn = match self.get_conn(txn.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", txn.conn_rep))]),
        };
        let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
        match execute_on(&guard, &sql, &params) {
            Ok(res) => Ok(vec![ok_variant(execution_result_to_value(&res))]),
            Err(e) => Ok(vec![err_variant(&e)]),
        }
    }

    fn call_transaction_query(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (txn_rep, sql, params) = unpack_conn_sql_params(ctx, &args, "transaction.query")?;
        let txn = match self.get_txn(txn_rep) {
            Some(t) => t,
            None => return Ok(vec![err_variant(&unknown_rep("transaction", txn_rep))]),
        };
        if let Some(err) = require_active(&txn, "transaction.query") {
            return Ok(vec![err_variant(&err)]);
        }
        let conn = match self.get_conn(txn.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", txn.conn_rep))]),
        };
        let (schema, receiver) = match spawn_streaming_query(conn, sql, params) {
            Ok(p) => p,
            Err(e) => return Ok(vec![err_variant(&e)]),
        };
        let rep = self.alloc_result_set_rep();
        let rs = Arc::new(ResultSetEntry {
            conn_rep: txn.conn_rep,
            schema,
            receiver: Mutex::new(Some(receiver)),
            exhausted: Mutex::new(false),
        });
        self.insert_result_set(rep, rs, txn.conn_rep)?;
        let handle = ctx.new_host_resource(RESULT_SET_INTERFACE_NAME, RESOURCE_RESULT_SET, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    fn call_transaction_prepare(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let txn_arg = require_arg(&args, 0, "transaction.prepare: transaction resource")?;
        let txn_rep = ctx.resource_rep(txn_arg)?;
        let sql = extract_string(&args, 1, "transaction.prepare: sql")?;
        let txn = match self.get_txn(txn_rep) {
            Some(t) => t,
            None => return Ok(vec![err_variant(&unknown_rep("transaction", txn_rep))]),
        };
        if let Some(err) = require_active(&txn, "transaction.prepare") {
            return Ok(vec![err_variant(&err)]);
        }
        let conn = match self.get_conn(txn.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", txn.conn_rep))]),
        };
        {
            let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.prepare(&sql).map(drop) {
                return Ok(vec![err_variant(&duckdb_to_database_error(e))]);
            }
        }
        let rep = self.alloc_rep();
        let stmt = Arc::new(StatementEntry {
            conn_rep: txn.conn_rep,
            sql,
        });
        self.insert_statement(rep, stmt, txn.conn_rep)?;
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_STATEMENT, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    fn call_transaction_commit(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let txn_arg = require_arg(&args, 0, "transaction.commit: transaction resource")?;
        let txn_rep = ctx.resource_rep(txn_arg)?;
        let txn = match self.get_txn(txn_rep) {
            Some(t) => t,
            None => return Ok(vec![err_variant(&unknown_rep("transaction", txn_rep))]),
        };
        if let Some(err) = require_active(&txn, "transaction.commit") {
            return Ok(vec![err_variant(&err)]);
        }
        let conn = match self.get_conn(txn.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", txn.conn_rep))]),
        };
        {
            let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.execute("COMMIT", []) {
                return Ok(vec![err_variant(&duckdb_to_database_error(e))]);
            }
        }
        {
            let mut s = txn.state.lock().map_err(|_| lock_poisoned())?;
            *s = TxnState::Committed;
        }
        Ok(vec![ok_unit()])
    }

    fn call_transaction_rollback(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let txn_arg = require_arg(&args, 0, "transaction.rollback: transaction resource")?;
        let txn_rep = ctx.resource_rep(txn_arg)?;
        let txn = match self.get_txn(txn_rep) {
            Some(t) => t,
            None => return Ok(vec![err_variant(&unknown_rep("transaction", txn_rep))]),
        };
        if let Some(err) = require_active(&txn, "transaction.rollback") {
            return Ok(vec![err_variant(&err)]);
        }
        let conn = match self.get_conn(txn.conn_rep) {
            Some(c) => c,
            None => return Ok(vec![err_variant(&unknown_rep("connection", txn.conn_rep))]),
        };
        {
            let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.execute("ROLLBACK", []) {
                return Ok(vec![err_variant(&duckdb_to_database_error(e))]);
            }
        }
        {
            let mut s = txn.state.lock().map_err(|_| lock_poisoned())?;
            *s = TxnState::RolledBack;
        }
        Ok(vec![ok_unit()])
    }

    // ── Dispatch: result-set ──────────────────────────────────

    fn call_result_set_schema(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let rs_arg = require_arg(&args, 0, "result-set.schema: result-set resource")?;
        let rs_rep = ctx.resource_rep(rs_arg)?;
        let rs = self.get_result_set(rs_rep).ok_or_else(|| {
            RuntimeError::msg(format!("wasmos-duckdb: unknown result-set rep {rs_rep}"))
        })?;
        Ok(vec![rs.schema.to_value()])
    }

    fn call_result_set_next_batch(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let rs_arg = require_arg(&args, 0, "result-set.next-batch: result-set resource")?;
        let rs_rep = ctx.resource_rep(rs_arg)?;
        let rs = match self.get_result_set(rs_rep) {
            Some(rs) => rs,
            None => return Ok(vec![err_variant(&unknown_rep("result-set", rs_rep))]),
        };
        {
            let exhausted = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
            if *exhausted {
                return Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))]);
            }
        }
        let receiver = {
            let mut guard = rs.receiver.lock().map_err(|_| lock_poisoned())?;
            guard.take()
        };
        let receiver = match receiver {
            Some(r) => r,
            None => {
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                return Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))]);
            }
        };
        let msg = match receiver.recv() {
            Ok(m) => m,
            Err(_) => {
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                return Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))]);
            }
        };
        match msg {
            StreamMessage::Batch(batch) => {
                let mut guard = rs.receiver.lock().map_err(|_| lock_poisoned())?;
                *guard = Some(receiver);
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(
                    Some(Box::new(batch.to_value())),
                )))))])
            }
            StreamMessage::End => {
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))])
            }
            StreamMessage::Error(err) => {
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                Ok(vec![err_variant(&err)])
            }
        }
    }

    // ── Dispatch: appender ────────────────────────────────────

    fn call_appender_append_row(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let app_arg = require_arg(&args, 0, "appender.append-row: appender resource")?;
        let app_rep = ctx.resource_rep(app_arg)?;
        let row = extract_parameters(&args, 1, "appender.append-row: row")?;
        let app = match self.get_appender(app_rep) {
            Some(a) => a,
            None => return Ok(vec![err_variant(&unknown_rep("appender", app_rep))]),
        };
        {
            let closed = app.closed.lock().map_err(|_| lock_poisoned())?;
            if *closed {
                return Ok(vec![err_variant(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    "wasmos-duckdb appender.append-row: appender is closed",
                ))]);
            }
        }
        if row.len() != app.column_count {
            return Ok(vec![err_variant(&DatabaseError::new(
                ErrorCategory::InvalidParameter,
                format!(
                    "wasmos-duckdb appender.append-row: row arity {} does not match \
                     target table column count {}",
                    row.len(),
                    app.column_count,
                ),
            ))]);
        }
        Ok(vec![send_appender_command(&app, |reply| {
            AppenderCommand::AppendRow { row, reply }
        })])
    }

    fn call_appender_flush(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let app_arg = require_arg(&args, 0, "appender.flush: appender resource")?;
        let app_rep = ctx.resource_rep(app_arg)?;
        let app = match self.get_appender(app_rep) {
            Some(a) => a,
            None => return Ok(vec![err_variant(&unknown_rep("appender", app_rep))]),
        };
        {
            let closed = app.closed.lock().map_err(|_| lock_poisoned())?;
            if *closed {
                return Ok(vec![err_variant(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    "wasmos-duckdb appender.flush: appender is closed",
                ))]);
            }
        }
        Ok(vec![send_appender_command(&app, |reply| {
            AppenderCommand::Flush { reply }
        })])
    }

    fn call_appender_close(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let app_arg = require_arg(&args, 0, "appender.close: appender resource")?;
        let app_rep = ctx.resource_rep(app_arg)?;
        let app = match self.get_appender(app_rep) {
            Some(a) => a,
            None => return Ok(vec![err_variant(&unknown_rep("appender", app_rep))]),
        };
        // Idempotent: close-on-closed is a no-op ok.
        {
            let closed = app.closed.lock().map_err(|_| lock_poisoned())?;
            if *closed {
                return Ok(vec![ok_unit()]);
            }
        }
        let result = send_appender_command(&app, |reply| AppenderCommand::Close { reply });
        {
            let mut closed = app.closed.lock().map_err(|_| lock_poisoned())?;
            *closed = true;
        }
        // After close, drop the sender so the worker thread's next
        // recv fails and it exits cleanly.
        if let Ok(mut tx_slot) = app.tx.lock() {
            *tx_slot = None;
        }
        Ok(vec![result])
    }
}

/// Helper: send an [`AppenderCommand`], wait for the reply, and
/// convert the outcome into a `Value` result. Returns the ok/err
/// variant directly so the callers can wrap it in a single Vec.
fn send_appender_command<F>(app: &AppenderEntry, build: F) -> Value
where
    F: FnOnce(mpsc::SyncSender<Result<(), DatabaseError>>) -> AppenderCommand,
{
    let (reply_tx, reply_rx) = mpsc::sync_channel::<Result<(), DatabaseError>>(1);
    let cmd = build(reply_tx);
    let tx_slot = match app.tx.lock() {
        Ok(g) => g,
        Err(_) => {
            return err_variant(&DatabaseError::new(
                ErrorCategory::Internal,
                "wasmos-duckdb: appender.tx mutex poisoned",
            ));
        }
    };
    let tx = match tx_slot.as_ref() {
        Some(t) => t,
        None => {
            return err_variant(&DatabaseError::new(
                ErrorCategory::InvalidState,
                "wasmos-duckdb: appender worker channel has been closed",
            ));
        }
    };
    if tx.send(cmd).is_err() {
        return err_variant(&DatabaseError::new(
            ErrorCategory::Internal,
            "wasmos-duckdb: appender worker thread has exited",
        ));
    }
    drop(tx_slot);
    match reply_rx.recv() {
        Ok(Ok(())) => ok_unit(),
        Ok(Err(e)) => err_variant(&e),
        Err(_) => err_variant(&DatabaseError::new(
            ErrorCategory::Internal,
            "wasmos-duckdb: appender worker dropped reply channel",
        )),
    }
}

/// Deferred-plan Item 2 — the worker owning the DuckDB Appender.
///
/// Runs until the command channel is dropped (from `[drop]appender`
/// cascade OR from `appender.close`); on exit, dropping the
/// Appender performs its implicit-flush-on-drop before releasing
/// the connection Mutex guard.
fn appender_worker(
    conn: Arc<ConnectionEntry>,
    schema: &str,
    table: &str,
    rx: mpsc::Receiver<AppenderCommand>,
) {
    let guard = match conn.conn.lock() {
        Ok(g) => g,
        Err(_) => {
            // Drain the channel so the guest's reply-recv doesn't
            // hang forever on the initial commands.
            drain_replies_with(
                &rx,
                DatabaseError::new(
                    ErrorCategory::Internal,
                    "wasmos-duckdb appender worker: connection mutex poisoned",
                ),
            );
            return;
        }
    };
    // Open the native Appender against the target. `Connection::appender_to_db`
    // accepts a two-arg (schema, table) pair; `appender` uses the
    // main schema.
    let mut appender = if schema.is_empty() {
        match guard.appender(table) {
            Ok(a) => a,
            Err(e) => {
                drain_replies_with(&rx, duckdb_to_database_error(e));
                return;
            }
        }
    } else {
        match guard.appender_to_db(table, schema) {
            Ok(a) => a,
            Err(e) => {
                drain_replies_with(&rx, duckdb_to_database_error(e));
                return;
            }
        }
    };
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AppenderCommand::AppendRow { row, reply } => {
                let params_owned = match values_to_duckdb_params(&row) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        continue;
                    }
                };
                let params_refs: Vec<&dyn duckdb::ToSql> = params_owned
                    .iter()
                    .map(|p| p as &dyn duckdb::ToSql)
                    .collect();
                let result = appender
                    .append_row(params_refs.as_slice())
                    .map_err(duckdb_to_database_error);
                let _ = reply.send(result);
            }
            AppenderCommand::Flush { reply } => {
                let result = appender.flush().map_err(duckdb_to_database_error);
                let _ = reply.send(result);
            }
            AppenderCommand::Close { reply } => {
                // Explicit close — flush first, then let the
                // outer worker exit. Dropping the Appender at
                // function exit performs its own implicit flush
                // in case the user did not call `flush` before
                // `close`, but Appender's docs warn that
                // implicit-flush errors are discarded, so we
                // surface the flush result HERE.
                let result = appender.flush().map_err(duckdb_to_database_error);
                let _ = reply.send(result);
                return;
            }
        }
    }
    // Sender dropped without an explicit close — Appender's Drop
    // impl flushes silently. Guard is released as we return.
    drop(appender);
    drop(guard);
}

/// After the worker fails to construct its Appender, reply to any
/// pending commands with the same failure so the guest sees a
/// clean error rather than a hung recv.
fn drain_replies_with(rx: &mpsc::Receiver<AppenderCommand>, err: DatabaseError) {
    while let Ok(cmd) = rx.recv() {
        let reply = match cmd {
            AppenderCommand::AppendRow { reply, .. } => reply,
            AppenderCommand::Flush { reply } => reply,
            AppenderCommand::Close { reply } => reply,
        };
        let _ = reply.send(Err(err.clone()));
    }
}

impl ConnectionChildren {
    fn clone_for_cascade(&self) -> ConnectionChildren {
        ConnectionChildren {
            statements: self.statements.clone(),
            transactions: self.transactions.clone(),
            result_sets: self.result_sets.clone(),
            appenders: self.appenders.clone(),
        }
    }
}

// ─── HostCall impl ──────────────────────────────────────────────

#[async_trait]
impl HostCall for DuckdbHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "open" => self.call_open(ctx),
            "[method]database.connect" => self.call_database_connect(ctx, args),
            "[method]connection.execute" => self.call_connection_execute(ctx, args),
            "[method]connection.query" => self.call_connection_query(ctx, args),
            "[method]connection.prepare" => self.call_connection_prepare(ctx, args),
            "[method]connection.begin" => self.call_connection_begin(ctx, args),
            "[method]connection.create-appender" => self.call_connection_create_appender(ctx, args),
            "[method]statement.parameter-count" => self.call_statement_parameter_count(ctx, args),
            "[method]statement.schema" => self.call_statement_schema(ctx, args),
            "[method]statement.execute" => self.call_statement_execute(ctx, args),
            "[method]statement.query" => self.call_statement_query(ctx, args),
            "[method]transaction.execute" => self.call_transaction_execute(ctx, args),
            "[method]transaction.query" => self.call_transaction_query(ctx, args),
            "[method]transaction.prepare" => self.call_transaction_prepare(ctx, args),
            "[method]transaction.commit" => self.call_transaction_commit(ctx, args),
            "[method]transaction.rollback" => self.call_transaction_rollback(ctx, args),
            "[method]result-set.schema" => self.call_result_set_schema(ctx, args),
            "[method]result-set.next-batch" => self.call_result_set_next_batch(ctx, args),
            "[method]appender.append-row" => self.call_appender_append_row(ctx, args),
            "[method]appender.flush" => self.call_appender_flush(ctx, args),
            "[method]appender.close" => self.call_appender_close(ctx, args),
            other => Err(RuntimeError::msg(format!(
                "wasmos-duckdb: unknown method {other:?} on wasmos:duckdb/session"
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
            RESOURCE_DATABASE => {
                if let Ok(mut map) = self.databases.lock() {
                    map.remove(&rep);
                }
                Ok(())
            }
            RESOURCE_CONNECTION => {
                let _ = self.remove_connection(rep);
                Ok(())
            }
            RESOURCE_STATEMENT => {
                let _ = self.remove_statement(rep);
                Ok(())
            }
            RESOURCE_TRANSACTION => {
                let _ = self.remove_transaction(rep);
                Ok(())
            }
            RESOURCE_RESULT_SET => {
                let _ = self.remove_result_set(rep);
                Ok(())
            }
            RESOURCE_APPENDER => {
                let _ = self.remove_appender(rep);
                Ok(())
            }
            other => Err(RuntimeError::msg(format!(
                "wasmos-duckdb: unknown resource_name {other:?} on drop"
            ))),
        }
    }
}

// ─── Wire-format helpers ────────────────────────────────────────

fn ok_variant(inner: Value) -> Value {
    Value::Result(Ok(Some(Box::new(inner))))
}

fn ok_unit() -> Value {
    Value::Result(Ok(None))
}

fn err_variant(err: &DatabaseError) -> Value {
    Value::Result(Err(Some(Box::new(err.to_value()))))
}

fn execution_result_to_value(er: &InternalExecutionResult) -> Value {
    Value::Record(vec![
        ("rows-affected".to_string(), Value::U64(er.rows_affected)),
        (
            "last-insert-id".to_string(),
            Value::Option(er.last_insert_id.map(|v| Box::new(Value::S64(v)))),
        ),
    ])
}

fn lock_poisoned() -> RuntimeError {
    RuntimeError::msg("wasmos-duckdb: internal Mutex poisoned by a panic in another thread")
}

fn unknown_rep(kind: &str, rep: u32) -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::InvalidState,
        format!("wasmos-duckdb: unknown {kind} rep {rep}"),
    )
}

fn require_arg<'a>(args: &'a [Value], idx: usize, label: &str) -> RuntimeResult<&'a Value> {
    args.get(idx).ok_or_else(|| {
        RuntimeError::msg(format!("wasmos-duckdb {label}: missing arg at index {idx}"))
    })
}

fn extract_string(args: &[Value], idx: usize, label: &str) -> RuntimeResult<String> {
    match require_arg(args, idx, label)? {
        Value::String(s) => Ok(s.clone()),
        other => Err(RuntimeError::msg(format!(
            "wasmos-duckdb {label}: expected string, got {other:?}"
        ))),
    }
}

fn extract_enum(args: &[Value], idx: usize, label: &str) -> RuntimeResult<String> {
    match require_arg(args, idx, label)? {
        Value::Enum(name) => Ok(name.clone()),
        other => Err(RuntimeError::msg(format!(
            "wasmos-duckdb {label}: expected Value::Enum, got {other:?}"
        ))),
    }
}

fn extract_parameters(args: &[Value], idx: usize, label: &str) -> RuntimeResult<Vec<DataValue>> {
    match require_arg(args, idx, label)? {
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(DataValue::from_value(item.clone())?);
            }
            Ok(out)
        }
        other => Err(RuntimeError::msg(format!(
            "wasmos-duckdb {label}: expected Value::List<value>, got {other:?}"
        ))),
    }
}

fn unpack_conn_sql_params(
    ctx: &mut HostCallContext<'_>,
    args: &[Value],
    label: &str,
) -> RuntimeResult<(u32, String, Vec<DataValue>)> {
    let owner = require_arg(args, 0, &format!("{label}: resource"))?;
    let rep = ctx.resource_rep(owner)?;
    let sql = extract_string(args, 1, &format!("{label}: sql"))?;
    let params = extract_parameters(args, 2, &format!("{label}: parameters"))?;
    Ok((rep, sql, params))
}

fn require_active(txn: &TransactionEntry, label: &str) -> Option<DatabaseError> {
    let state = txn.state.lock().ok()?;
    if *state == TxnState::Active {
        None
    } else {
        Some(DatabaseError::new(
            ErrorCategory::InvalidState,
            format!("wasmos-duckdb {label}: transaction is not active (state = {state:?})"),
        ))
    }
}

// ─── Query + execute helpers ────────────────────────────────────

fn execute_on(
    conn: &Connection,
    sql: &str,
    params: &[DataValue],
) -> Result<InternalExecutionResult, DatabaseError> {
    let params_owned = values_to_duckdb_params(params)?;
    let params_refs: Vec<&dyn duckdb::ToSql> = params_owned
        .iter()
        .map(|p| p as &dyn duckdb::ToSql)
        .collect();
    let rows_affected = conn
        .execute(sql, params_refs.as_slice())
        .map_err(duckdb_to_database_error)?;
    Ok(InternalExecutionResult {
        rows_affected: rows_affected as u64,
        last_insert_id: None,
    })
}

/// Slice B.3.b — spawn a worker thread that owns the
/// `duckdb::Statement` + `Rows` for the query's duration and streams
/// [`STREAM_BATCH_SIZE`]-row batches over an mpsc channel. Peer of
/// `wasmos-sqlite`'s `spawn_streaming_query`. See its module docs for
/// the concurrency + cancellation model.
///
/// DuckDB requires the statement to be `query()`ed before column
/// metadata is available (see [`crate::DuckdbBackend::query`]). We do
/// two prepares — one on the calling thread to fetch the schema
/// (executes + immediately drops Rows), one on the worker for the
/// real streaming pass. Slightly wasteful but keeps error surfacing
/// synchronous and avoids blocking on the channel for schema.
fn spawn_streaming_query(
    conn: Arc<ConnectionEntry>,
    sql: String,
    params: Vec<DataValue>,
) -> Result<(Schema, mpsc::Receiver<StreamMessage>), DatabaseError> {
    let schema = {
        let guard = conn.conn.lock().map_err(|_| {
            DatabaseError::new(
                ErrorCategory::Internal,
                "duckdb streaming: connection mutex poisoned",
            )
        })?;
        let mut probe_stmt = guard.prepare(&sql).map_err(duckdb_to_database_error)?;
        let probe_params = values_to_duckdb_params(&params)?;
        let probe_refs: Vec<&dyn duckdb::ToSql> = probe_params
            .iter()
            .map(|p| p as &dyn duckdb::ToSql)
            .collect();
        let rows = probe_stmt
            .query(probe_refs.as_slice())
            .map_err(duckdb_to_database_error)?;
        let (column_count, columns_meta) = match rows.as_ref() {
            Some(stmt_ref) => {
                let count = stmt_ref.column_count();
                let meta: Vec<Column> = (0..count)
                    .map(|ix| Column {
                        name: stmt_ref
                            .column_name(ix)
                            .map(|s| s.to_string())
                            .unwrap_or_default(),
                        data_type: DataType::String,
                        nullable: true,
                    })
                    .collect();
                (count, meta)
            }
            None => (0usize, Vec::new()),
        };
        let _ = column_count; // used only for symmetry with the sqlite path
        Schema {
            columns: columns_meta,
        }
    };

    let (tx, rx) = mpsc::sync_channel::<StreamMessage>(1);
    let conn_for_worker = Arc::clone(&conn);
    std::thread::spawn(move || {
        let guard = match conn_for_worker.conn.lock() {
            Ok(g) => g,
            Err(_) => {
                let _ = tx.send(StreamMessage::Error(DatabaseError::new(
                    ErrorCategory::Internal,
                    "duckdb streaming worker: mutex poisoned",
                )));
                return;
            }
        };
        let mut stmt = match guard.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(StreamMessage::Error(duckdb_to_database_error(e)));
                return;
            }
        };
        let params_owned = match values_to_duckdb_params(&params) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(StreamMessage::Error(e));
                return;
            }
        };
        let params_refs: Vec<&dyn duckdb::ToSql> = params_owned
            .iter()
            .map(|p| p as &dyn duckdb::ToSql)
            .collect();
        let mut rows = match stmt.query(params_refs.as_slice()) {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(StreamMessage::Error(duckdb_to_database_error(e)));
                return;
            }
        };
        let column_count = match rows.as_ref() {
            Some(s) => s.column_count(),
            None => 0,
        };
        let mut buf: Vec<Vec<Option<DataValue>>> = (0..column_count)
            .map(|_| Vec::with_capacity(STREAM_BATCH_SIZE))
            .collect();
        let mut buffered: u64 = 0;
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    for ix in 0..column_count {
                        let vref = match row.get_ref(ix) {
                            Ok(v) => v,
                            Err(e) => {
                                let _ = tx.send(StreamMessage::Error(duckdb_to_database_error(e)));
                                return;
                            }
                        };
                        let value = match value_ref_to_wasmos_value(vref) {
                            Ok(v) => v,
                            Err(e) => {
                                let _ = tx.send(StreamMessage::Error(e));
                                return;
                            }
                        };
                        buf[ix].push(value);
                    }
                    buffered += 1;
                    if buffered as usize >= STREAM_BATCH_SIZE {
                        let batch = drain_buffer(&mut buf, buffered, column_count);
                        buffered = 0;
                        if tx.send(StreamMessage::Batch(batch)).is_err() {
                            return;
                        }
                    }
                }
                Ok(None) => {
                    if buffered > 0 {
                        let batch = drain_buffer(&mut buf, buffered, column_count);
                        if tx.send(StreamMessage::Batch(batch)).is_err() {
                            return;
                        }
                    }
                    let _ = tx.send(StreamMessage::End);
                    return;
                }
                Err(e) => {
                    let _ = tx.send(StreamMessage::Error(duckdb_to_database_error(e)));
                    return;
                }
            }
        }
    });
    Ok((schema, rx))
}

fn drain_buffer(
    buf: &mut Vec<Vec<Option<DataValue>>>,
    row_count: u64,
    column_count: usize,
) -> Batch {
    let mut cols = Vec::with_capacity(column_count);
    for col in buf.iter_mut() {
        cols.push(ColumnData {
            values: std::mem::take(col),
        });
        col.reserve(STREAM_BATCH_SIZE);
    }
    Batch {
        row_count,
        columns: cols,
    }
}

fn values_to_duckdb_params(
    values: &[DataValue],
) -> Result<Vec<duckdb::types::Value>, DatabaseError> {
    values.iter().map(wasmos_value_to_duckdb_value).collect()
}

// ─── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DuckdbBackend, DuckdbConfig};
    use std::collections::HashMap as StdHashMap;
    use wasmos_runtime_api::{HostCallCtxImpl, HostImports, ServiceRegistry};

    #[derive(Default)]
    struct StubCtxState {
        reps: StdHashMap<(u64, u64), u32>,
        next_handle: u64,
    }
    struct StubCtx {
        state: Arc<Mutex<StubCtxState>>,
    }
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            s.reps.insert((0xD00D, handle_id), rep);
            Ok(Value::Resource {
                store_id: 0xD00D,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(RuntimeError::msg(format!(
                    "stub resource_rep: expected Value::Resource, got {value:?}"
                )));
            };
            let s = self.state.lock().unwrap();
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "stub resource_rep: no rep for ({store_id}, {handle_id})"
                    ))
                })
        }
    }

    fn build() -> (DuckdbHost, Arc<Mutex<StubCtxState>>) {
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let host = DuckdbHost::new(Arc::new(backend));
        (host, Arc::new(Mutex::new(StubCtxState::default())))
    }

    async fn call(
        host: &DuckdbHost,
        state: &Arc<Mutex<StubCtxState>>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Value> {
        let mut stub = StubCtx {
            state: Arc::clone(state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        let mut out = host.call(&mut ctx, method, args).await?;
        assert_eq!(out.len(), 1, "single-return dispatch");
        Ok(out.remove(0))
    }

    fn ok_resource(v: Value) -> Value {
        match v {
            Value::Result(Ok(Some(payload))) => *payload,
            other => panic!("expected result::ok(resource), got {other:?}"),
        }
    }

    async fn open_and_connect(host: &DuckdbHost, state: &Arc<Mutex<StubCtxState>>) -> Value {
        let db = ok_resource(call(host, state, "open", vec![]).await.unwrap());
        ok_resource(
            call(host, state, "[method]database.connect", vec![db])
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn open_returns_database_resource() {
        let (host, state) = build();
        let out = call(&host, &state, "open", vec![]).await.unwrap();
        assert!(matches!(out, Value::Result(Ok(Some(_)))));
    }

    #[tokio::test]
    async fn database_connect_returns_connection() {
        let (host, state) = build();
        let db = ok_resource(call(&host, &state, "open", vec![]).await.unwrap());
        let out = call(&host, &state, "[method]database.connect", vec![db])
            .await
            .unwrap();
        assert!(matches!(out, Value::Result(Ok(Some(_)))));
    }

    #[tokio::test]
    async fn create_table_and_insert() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE t (id INTEGER, name VARCHAR)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        let ins = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn,
                Value::String("INSERT INTO t VALUES (?, ?)".into()),
                Value::List(vec![
                    DataValue::S32(1).to_value(),
                    DataValue::String("hello".into()).to_value(),
                ]),
            ],
        )
        .await
        .unwrap();
        match ins {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Record(fields) => {
                    let rows = fields
                        .iter()
                        .find(|(k, _)| k == "rows-affected")
                        .map(|(_, v)| v.clone());
                    assert!(matches!(rows, Some(Value::U64(1))));
                }
                other => panic!("record, got {other:?}"),
            },
            other => panic!("ok, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn query_stream_batches() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE t (n INTEGER)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        for n in 1..=3i32 {
            let _ = call(
                &host,
                &state,
                "[method]connection.execute",
                vec![
                    conn.clone(),
                    Value::String("INSERT INTO t VALUES (?)".into()),
                    Value::List(vec![DataValue::S32(n).to_value()]),
                ],
            )
            .await
            .unwrap();
        }
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT n FROM t ORDER BY n".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let first = call(
            &host,
            &state,
            "[method]result-set.next-batch",
            vec![rs.clone()],
        )
        .await
        .unwrap();
        match first {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(batch_val)) => {
                    let batch = Batch::from_value(*batch_val).unwrap();
                    assert_eq!(batch.row_count, 3);
                }
                other => panic!("some(batch), got {other:?}"),
            },
            other => panic!("ok(some(batch)), got {other:?}"),
        }
        let second = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        assert!(matches!(
            second,
            Value::Result(Ok(Some(ref inner))) if matches!(&**inner, Value::Option(None))
        ));
    }

    #[tokio::test]
    async fn transaction_commit_and_rollback() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE t (n INTEGER)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();

        // Commit branch: insert 1 row, commit, count=1.
        let txn1 = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.begin",
                vec![conn.clone(), Value::Enum("deferred".into())],
            )
            .await
            .unwrap(),
        );
        let _ = call(
            &host,
            &state,
            "[method]transaction.execute",
            vec![
                txn1.clone(),
                Value::String("INSERT INTO t VALUES (1)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        assert!(matches!(
            call(&host, &state, "[method]transaction.commit", vec![txn1])
                .await
                .unwrap(),
            Value::Result(Ok(None))
        ));

        // Rollback branch: insert another, rollback, count still 1.
        let txn2 = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.begin",
                vec![conn.clone(), Value::Enum("immediate".into())],
            )
            .await
            .unwrap(),
        );
        let _ = call(
            &host,
            &state,
            "[method]transaction.execute",
            vec![
                txn2.clone(),
                Value::String("INSERT INTO t VALUES (2)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        assert!(matches!(
            call(&host, &state, "[method]transaction.rollback", vec![txn2])
                .await
                .unwrap(),
            Value::Result(Ok(None))
        ));

        // Read back count.
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT count(*) FROM t".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let batch_val = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        let n = match batch_val {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let b = Batch::from_value(*bv).unwrap();
                    match &b.columns[0].values[0] {
                        Some(DataValue::S64(n)) => *n,
                        Some(DataValue::U64(n)) => *n as i64,
                        other => panic!("shape: {other:?}"),
                    }
                }
                other => panic!("some(batch), got {other:?}"),
            },
            other => panic!("ok, got {other:?}"),
        };
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn appender_append_and_close_flow() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE t (id INTEGER, label VARCHAR)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        let app = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.create-appender",
                vec![
                    conn.clone(),
                    Value::String("".into()),
                    Value::String("t".into()),
                ],
            )
            .await
            .unwrap(),
        );

        for (id, label) in [(1i32, "a"), (2, "b")] {
            let out = call(
                &host,
                &state,
                "[method]appender.append-row",
                vec![
                    app.clone(),
                    Value::List(vec![
                        DataValue::S32(id).to_value(),
                        DataValue::String(label.into()).to_value(),
                    ]),
                ],
            )
            .await
            .unwrap();
            assert!(matches!(out, Value::Result(Ok(None))));
        }
        let flush = call(&host, &state, "[method]appender.flush", vec![app.clone()])
            .await
            .unwrap();
        assert!(matches!(flush, Value::Result(Ok(None))));

        // Arity mismatch → InvalidParameter.
        let bad = call(
            &host,
            &state,
            "[method]appender.append-row",
            vec![app.clone(), Value::List(vec![DataValue::S32(3).to_value()])],
        )
        .await
        .unwrap();
        match bad {
            Value::Result(Err(Some(payload))) => {
                let err = DatabaseError::from_value(*payload).unwrap();
                assert_eq!(err.category, ErrorCategory::InvalidParameter);
            }
            other => panic!("expected err, got {other:?}"),
        }

        // Close → subsequent append fails with InvalidState.
        let closed = call(&host, &state, "[method]appender.close", vec![app.clone()])
            .await
            .unwrap();
        assert!(matches!(closed, Value::Result(Ok(None))));
        let after_close = call(
            &host,
            &state,
            "[method]appender.append-row",
            vec![
                app,
                Value::List(vec![
                    DataValue::S32(9).to_value(),
                    DataValue::String("nope".into()).to_value(),
                ]),
            ],
        )
        .await
        .unwrap();
        match after_close {
            Value::Result(Err(Some(payload))) => {
                let err = DatabaseError::from_value(*payload).unwrap();
                assert_eq!(err.category, ErrorCategory::InvalidState);
            }
            other => panic!("expected err after close, got {other:?}"),
        }

        // Confirm the 2 successful appends persisted.
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT count(*) FROM t".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let batch_val = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        let n = match batch_val {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let b = Batch::from_value(*bv).unwrap();
                    match &b.columns[0].values[0] {
                        Some(DataValue::S64(n)) => *n,
                        Some(DataValue::U64(n)) => *n as i64,
                        other => panic!("shape: {other:?}"),
                    }
                }
                other => panic!("some(batch), got {other:?}"),
            },
            other => panic!("ok, got {other:?}"),
        };
        assert_eq!(n, 2);
    }

    #[test]
    fn service_bind_installs_handler() {
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let svc = crate::DuckdbService::new(Arc::new(backend));
        let registry = ServiceRegistry::new().register(svc);
        let mut ctx =
            wasmos_runtime_api::ExecutionContext::new().with_host_imports(HostImports::new());
        registry.bind_all(&mut ctx).unwrap();
        assert!(ctx.host_imports.get(INTERFACE_NAME).is_some());
        assert!(ctx.host_imports.get(RESULT_SET_INTERFACE_NAME).is_some());
    }

    #[tokio::test]
    async fn appender_bulk_load_native_path() {
        // Deferred-plan Item 2 — the native duckdb::Appender path
        // handles thousands of rows via the worker thread. Row-count
        // matches after commit + close.
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE bulk (id INTEGER, name VARCHAR)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        let app = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.create-appender",
                vec![
                    conn.clone(),
                    Value::String("".into()),
                    Value::String("bulk".into()),
                ],
            )
            .await
            .unwrap(),
        );
        let total: i32 = 5000;
        for i in 0..total {
            let out = call(
                &host,
                &state,
                "[method]appender.append-row",
                vec![
                    app.clone(),
                    Value::List(vec![
                        DataValue::S32(i).to_value(),
                        DataValue::String(format!("row-{i}")).to_value(),
                    ]),
                ],
            )
            .await
            .unwrap();
            assert!(
                matches!(out, Value::Result(Ok(None))),
                "row {i} failed: {out:?}"
            );
        }
        // Explicit flush + close so the rows are visible on the
        // following SELECT.
        let flush = call(&host, &state, "[method]appender.flush", vec![app.clone()])
            .await
            .unwrap();
        assert!(matches!(flush, Value::Result(Ok(None))));
        let closed = call(&host, &state, "[method]appender.close", vec![app])
            .await
            .unwrap();
        assert!(matches!(closed, Value::Result(Ok(None))));

        // Verify count via a second connection (the appender's own
        // connection is now free — its worker exited on close).
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT count(*) FROM bulk".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let batch_val = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        let n = match batch_val {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let b = Batch::from_value(*bv).unwrap();
                    match &b.columns[0].values[0] {
                        Some(DataValue::S64(n)) => *n,
                        Some(DataValue::U64(n)) => *n as i64,
                        other => panic!("count shape: {other:?}"),
                    }
                }
                other => panic!("some(batch) expected, got {other:?}"),
            },
            other => panic!("ok expected, got {other:?}"),
        };
        assert_eq!(n, total as i64);
    }
}
