//! `SqliteHost` — the [`wasmos_runtime_api::HostCall`] handler
//! that wires `wasmos:sqlite/session@1.0.0`'s WIT resource surface
//! to the [`crate::SqliteBackend`].
//!
//! # Slice B (2026-09-25)
//!
//! Dispatches every method + resource drop declared on the interface:
//!
//! ```text
//! open                                          → result<database, database-error>
//! [method]database.connect                      → result<connection, database-error>
//! [method]connection.execute                    → result<execution-result, database-error>
//! [method]connection.query                      → result<result-set, database-error>
//! [method]connection.prepare                    → result<statement, database-error>
//! [method]connection.begin                      → result<transaction, database-error>
//! [method]statement.parameter-count             → u32
//! [method]statement.schema                      → option<schema>
//! [method]statement.execute                     → result<execution-result, database-error>
//! [method]statement.query                       → result<result-set, database-error>
//! [method]transaction.execute                   → result<execution-result, database-error>
//! [method]transaction.query                     → result<result-set, database-error>
//! [method]transaction.prepare                   → result<statement, database-error>
//! [method]transaction.commit                    → result<_, database-error>
//! [method]transaction.rollback                  → result<_, database-error>
//! [method]result-set.schema                     → schema
//! [method]result-set.next-batch                 → result<option<batch>, database-error>
//! [drop]database / connection / statement /     → runtime hook (finalise host state)
//!     transaction / result-set
//! ```
//!
//! Reference pattern: `crates/wasmos-compose-dynlink/src/lib.rs`
//! [method]instance.invoke dispatch.
//!
//! # State model
//!
//! Per-instance state lives inside `Mutex<HashMap<u32, T>>` maps
//! keyed by u32 reps allocated from the host's atomic counter.
//! Each resource type has its own map:
//!
//! - **database** — allocation-only; the entry is nothing but a
//!   marker. `[method]database.connect` opens a fresh rusqlite
//!   connection unrelated to the singleton `SqliteBackend::inner`.
//! - **connection** — owns a `Mutex<Connection>` + a `Mutex` of
//!   its live child reps so `[drop]connection` cascades.
//! - **statement** — the SQL text + parent connection rep.
//!   Re-prepared on each execute/query call (Slice B tradeoff;
//!   see [B.3.b follow-on](phase-5-slice-b-plan.md)).
//! - **transaction** — parent connection rep + Active/Committed/
//!   RolledBack state flag. Design §22: drop-of-active rolls back.
//! - **result-set** — cached schema + `VecDeque<Batch>` +
//!   idempotent-exhausted flag. Slice B.3.a: query results fully
//!   materialised at query-time; `next-batch` pops one at a time.
//!
//! # Wire-format helpers
//!
//! [`ok_variant`] / [`ok_unit`] / [`err_variant`] lower
//! `result<T, database-error>` into [`wasmos_runtime_api::Value`];
//! the wasmos-data types (Value / Schema / Batch / DatabaseError)
//! carry [`wasmos_runtime_api::WitBridge`] so their to_value /
//! from_value do the heavy lifting.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusqlite::Connection;
use wasmos_data::result_set_router::{ResultSetBackend, SharedResultSetRouter};
use wasmos_data::{
    Batch, Column, ColumnData, DataType, DatabaseError, ErrorCategory, Schema, Value as DataValue,
};
use wasmos_runtime_api::{
    HostCall, HostCallContext, RuntimeError, RuntimeResult, Value, WitBridge,
};

/// Rows per streamed batch. Slice B.3.b: fixed at 1024 per plan;
/// tune if profiling supports a different value.
const STREAM_BATCH_SIZE: usize = 1024;

use crate::{
    rusqlite_to_database_error, value_ref_to_wasmos_value, wasmos_value_to_rusqlite_value,
    ExecutionResult as InternalExecutionResult, SqliteBackend, INTERFACE_NAME,
};

/// Resource names declared in the `wasmos:sqlite/session@1.0.0`
/// interface. Match verbatim what the adapter's `[method]...` /
/// `[drop]...` decoration keys against.
pub const RESOURCE_DATABASE: &str = "database";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_CONNECTION: &str = "connection";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_STATEMENT: &str = "statement";
/// See [`RESOURCE_DATABASE`].
pub const RESOURCE_TRANSACTION: &str = "transaction";
/// The `wasmos:data/result-set@1.0.0` resource — `use`-imported by
/// `wasmos:sqlite/session`; drop dispatch fires with this name.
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

/// A streaming result-set — a worker thread owns the
/// `rusqlite::Statement` + `Rows` (holding the connection mutex
/// guard for the query's duration) and pushes batches over the
/// mpsc receiver. When the ResultSetEntry drops (cascade or
/// explicit `[drop]result-set`), the receiver drops, the worker's
/// next send fails, and it exits — releasing the connection lock
/// naturally. See module docs for the consume-before-interleave
/// caveat.
struct ResultSetEntry {
    conn_rep: u32,
    /// The declared column schema. Computed on the worker thread
    /// before any rows are streamed; the entry buffers it here so
    /// `result-set.schema()` can answer without touching the
    /// channel.
    schema: Schema,
    /// The stream of batches. `None` after end-of-stream to keep
    /// `next-batch()` idempotent.
    receiver: Mutex<Option<mpsc::Receiver<StreamMessage>>>,
    /// Latched after the first `None` — subsequent `next-batch`
    /// calls stay idempotent per design §13.
    exhausted: Mutex<bool>,
}

/// One message on the streaming pipe.
enum StreamMessage {
    /// A bounded chunk of rows (≤ [`STREAM_BATCH_SIZE`]).
    Batch(Batch),
    /// An engine error surfaced mid-stream.
    Error(DatabaseError),
    /// End-of-stream marker. Sent exactly once; the receiver drops
    /// the channel after seeing it.
    End,
}

/// Result-set state extracted from [`SqliteHost`] so it can be
/// shared with a [`SharedResultSetRouter`] without needing an
/// `Arc::new_cyclic` back-pointer to the whole host.
///
/// Deferred-plan Item 1 — the store is what the router calls
/// [`ResultSetBackend`] methods against; the host holds an
/// `Arc<SqliteResultSetStore>` field and passes clones of it to
/// `router.allocate_rep(...)`.
pub struct SqliteResultSetStore {
    entries: Mutex<HashMap<u32, Arc<ResultSetEntry>>>,
}

impl SqliteResultSetStore {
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

impl ResultSetBackend for SqliteResultSetStore {
    fn result_set_schema(&self, rep: u32) -> Option<Schema> {
        self.get(rep).map(|e| e.schema.clone())
    }
    fn result_set_next_batch(&self, rep: u32) -> Option<Result<Option<Batch>, DatabaseError>> {
        let rs = self.get(rep)?;
        // Reuse the same streaming-pop logic
        // `SqliteHost::call_result_set_next_batch` runs; kept in a
        // single place here so the router-facing path and the
        // direct-call path share behaviour.
        Some(pop_next_batch(&rs))
    }
    fn result_set_drop(&self, rep: u32) {
        self.remove(rep);
    }
}

/// Pop the next streamed batch for `rs` per the idempotent-exhausted
/// contract in design §13.
fn pop_next_batch(rs: &ResultSetEntry) -> Result<Option<Batch>, DatabaseError> {
    {
        let exhausted = rs.exhausted.lock().map_err(|_| {
            DatabaseError::new(
                ErrorCategory::Internal,
                "wasmos-sqlite: result-set exhausted mutex poisoned",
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
                "wasmos-sqlite: result-set receiver mutex poisoned",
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

/// HostCall handler for `wasmos:sqlite/session@1.0.0`. See module
/// docs for the resource-lifecycle model and dispatch table.
pub struct SqliteHost {
    backend: Arc<SqliteBackend>,
    connections: Mutex<HashMap<u32, Arc<ConnectionEntry>>>,
    statements: Mutex<HashMap<u32, Arc<StatementEntry>>>,
    transactions: Mutex<HashMap<u32, Arc<TransactionEntry>>>,
    /// Result-set state — extracted into an Arc'd store so the
    /// shared router can dispatch into it (deferred-plan Item 1).
    result_set_store: Arc<SqliteResultSetStore>,
    /// Shared result-set router. Every result-set rep is allocated
    /// here; the router's rep counter is process-wide across
    /// backends. Consumers wiring multiple engine services onto a
    /// single ExecutionContext pass the same router to both
    /// services via `SqliteService::with_router` /
    /// `DuckdbService::with_router`.
    result_set_router: Arc<SharedResultSetRouter>,
    databases: Mutex<HashMap<u32, ()>>,
    next_rep: AtomicU32,
}

impl SqliteHost {
    /// Wrap `backend` in a host handler with a fresh (private)
    /// result-set router. Reps start at 1 so a 0-rep never
    /// accidentally aliases a real entry.
    pub fn new(backend: Arc<SqliteBackend>) -> Self {
        Self::new_with_router(backend, Arc::new(SharedResultSetRouter::new()))
    }

    /// Wrap `backend` in a host handler and share `router` with
    /// other backends. Deferred-plan Item 1 — a caller that wires
    /// both `wasmos-sqlite` and `wasmos-duckdb` on one instance
    /// passes the SAME router to both, so result-set reps live in a
    /// single namespace and cross-backend dispatch works.
    pub fn new_with_router(
        backend: Arc<SqliteBackend>,
        router: Arc<SharedResultSetRouter>,
    ) -> Self {
        Self {
            backend,
            connections: Mutex::new(HashMap::new()),
            statements: Mutex::new(HashMap::new()),
            transactions: Mutex::new(HashMap::new()),
            result_set_store: Arc::new(SqliteResultSetStore::new()),
            result_set_router: router,
            databases: Mutex::new(HashMap::new()),
            next_rep: AtomicU32::new(1),
        }
    }

    /// Access the shared router — used by `SqliteService::bind` to
    /// register the router under `wasmos:data/result-set@1.0.0` and
    /// by tests to inspect state.
    pub fn result_set_router(&self) -> &Arc<SharedResultSetRouter> {
        &self.result_set_router
    }

    fn alloc_rep(&self) -> u32 {
        self.next_rep.fetch_add(1, Ordering::Relaxed)
    }

    /// Allocate a fresh rep for a result-set through the shared
    /// router. The router remembers `self.result_set_store` as the
    /// owner so cross-backend dispatch to result-set methods lands
    /// on the right backend.
    fn alloc_result_set_rep(&self) -> u32 {
        self.result_set_router
            .allocate_rep(self.result_set_store.clone() as Arc<dyn ResultSetBackend>)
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
            let mut children = conn.children.lock().map_err(|_| lock_poisoned())?;
            children.statements.push(rep);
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
            let mut children = conn.children.lock().map_err(|_| lock_poisoned())?;
            children.transactions.push(rep);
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
            let mut children = conn.children.lock().map_err(|_| lock_poisoned())?;
            children.result_sets.push(rep);
        }
        Ok(())
    }

    fn remove_statement(&self, rep: u32) -> Option<Arc<StatementEntry>> {
        let stmt = self.statements.lock().ok()?.remove(&rep)?;
        if let Some(conn) = self.get_conn(stmt.conn_rep) {
            if let Ok(mut children) = conn.children.lock() {
                children.statements.retain(|r| *r != rep);
            }
        }
        Some(stmt)
    }

    fn remove_result_set(&self, rep: u32) -> Option<Arc<ResultSetEntry>> {
        let rs = self.result_set_store.remove(rep)?;
        // Notify the shared router so its rep-owner map stays in
        // sync — otherwise a stale rep would still point at this
        // store after we've forgotten the entry.
        self.result_set_router.forget_rep(rep);
        if let Some(conn) = self.get_conn(rs.conn_rep) {
            if let Ok(mut children) = conn.children.lock() {
                children.result_sets.retain(|r| *r != rep);
            }
        }
        Some(rs)
    }

    /// Drop-remove a transaction. If the transaction is still
    /// `Active` (no commit / rollback observed), attempt a rollback
    /// so design §22's drop-rollback invariant holds. Errors from
    /// the rollback are logged but not surfaced — dropping is
    /// invoked from the runtime destructor path and cannot fail
    /// visibly.
    fn remove_transaction(&self, rep: u32) -> Option<Arc<TransactionEntry>> {
        let txn = self.transactions.lock().ok()?.remove(&rep)?;
        // §22: rollback-on-drop if still active.
        let should_rollback = matches!(
            txn.state.lock().ok().as_deref(),
            Some(&TxnState::Active) | None
        );
        if should_rollback {
            if let Some(conn) = self.get_conn(txn.conn_rep) {
                if let Ok(guard) = conn.conn.lock() {
                    let _ = guard.execute_batch("ROLLBACK");
                }
            }
            if let Ok(mut s) = txn.state.lock() {
                *s = TxnState::RolledBack;
            }
        }
        if let Some(conn) = self.get_conn(txn.conn_rep) {
            if let Ok(mut children) = conn.children.lock() {
                children.transactions.retain(|r| *r != rep);
            }
        }
        Some(txn)
    }

    /// Drop-remove a connection AND every child (statement /
    /// transaction / result-set) opened through it. Cascades per
    /// design §7 (WIT resources determine guest-visible lifetime).
    fn remove_connection(&self, rep: u32) -> Option<Arc<ConnectionEntry>> {
        let child_snapshot = {
            let entry = self.connections.lock().ok()?.get(&rep).cloned()?;
            let children = entry.children.lock().ok()?.clone_for_cascade();
            children
        };
        for stmt_rep in child_snapshot.statements {
            let _ = self.remove_statement(stmt_rep);
        }
        for txn_rep in child_snapshot.transactions {
            let _ = self.remove_transaction(txn_rep);
        }
        for rs_rep in child_snapshot.result_sets {
            let _ = self.remove_result_set(rs_rep);
        }
        self.connections.lock().ok()?.remove(&rep)
    }

    // ── Dispatch: free functions ──────────────────────────────

    fn call_open(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Value>> {
        // Nothing here can fail on the backend side — opening the
        // database logically happens on the host at construction
        // time; `open` just hands the guest a fresh handle to it.
        let rep = self.alloc_rep();
        {
            let mut map = self.databases.lock().map_err(|_| lock_poisoned())?;
            map.insert(rep, ());
        }
        let handle = ctx.new_host_resource(INTERFACE_NAME, RESOURCE_DATABASE, rep)?;
        Ok(vec![ok_variant(handle)])
    }

    // ── Dispatch: database resource ───────────────────────────

    fn call_database_connect(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Only arg is the database resource — check it exists.
        let db_arg = require_arg(&args, 0, "database.connect: database resource")?;
        let db_rep = ctx.resource_rep(db_arg)?;
        {
            let map = self.databases.lock().map_err(|_| lock_poisoned())?;
            if !map.contains_key(&db_rep) {
                return Ok(vec![err_variant(&DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-sqlite: unknown database rep {db_rep}"),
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

    // ── Dispatch: connection resource ─────────────────────────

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
            Ok(pair) => pair,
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
        // args: [connection, sql]
        let conn_arg = require_arg(&args, 0, "connection.prepare: connection resource")?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let sql = extract_string(&args, 1, "connection.prepare: sql")?;
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        // Validate the SQL by preparing it once — surfaces syntax
        // errors immediately rather than deferring them to
        // statement.execute / statement.query. `.map(drop)`
        // consumes the returned `Statement<'_>` inline so no borrow
        // of `guard` outlives this expression.
        {
            let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.prepare(&sql).map(drop) {
                return Ok(vec![err_variant(&rusqlite_to_database_error(e))]);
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
        // args: [connection, mode-enum]
        let conn_arg = require_arg(&args, 0, "connection.begin: connection resource")?;
        let conn_rep = ctx.resource_rep(conn_arg)?;
        let mode = extract_enum(&args, 1, "connection.begin: mode")?;
        let sql = match mode.as_str() {
            "deferred" => "BEGIN DEFERRED",
            "immediate" => "BEGIN IMMEDIATE",
            "exclusive" => "BEGIN EXCLUSIVE",
            other => {
                return Ok(vec![err_variant(&DatabaseError::new(
                    ErrorCategory::InvalidParameter,
                    format!("wasmos-sqlite: unknown transaction-mode {other:?}"),
                ))])
            }
        };
        let entry = match self.get_conn(conn_rep) {
            Some(e) => e,
            None => return Ok(vec![err_variant(&unknown_rep("connection", conn_rep))]),
        };
        {
            let guard = entry.conn.lock().map_err(|_| lock_poisoned())?;
            if let Err(e) = guard.execute_batch(sql) {
                return Ok(vec![err_variant(&rusqlite_to_database_error(e))]);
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

    // ── Dispatch: statement resource ──────────────────────────

    fn call_statement_parameter_count(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let stmt_arg = require_arg(&args, 0, "statement.parameter-count: statement resource")?;
        let stmt_rep = ctx.resource_rep(stmt_arg)?;
        let stmt = self.get_stmt(stmt_rep).ok_or_else(|| {
            RuntimeError::msg(format!("wasmos-sqlite: unknown statement rep {stmt_rep}"))
        })?;
        let conn = self.get_conn(stmt.conn_rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-sqlite: statement {stmt_rep} references unknown connection {}",
                stmt.conn_rep
            ))
        })?;
        let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
        let prepared = guard.prepare(&stmt.sql).map_err(|e| {
            RuntimeError::msg(format!(
                "wasmos-sqlite: statement.parameter-count re-prepare failed: {e}"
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
            RuntimeError::msg(format!("wasmos-sqlite: unknown statement rep {stmt_rep}"))
        })?;
        let conn = self.get_conn(stmt.conn_rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "wasmos-sqlite: statement {stmt_rep} references unknown connection {}",
                stmt.conn_rep
            ))
        })?;
        let guard = conn.conn.lock().map_err(|_| lock_poisoned())?;
        let prepared = guard.prepare(&stmt.sql).map_err(|e| {
            RuntimeError::msg(format!(
                "wasmos-sqlite: statement.schema re-prepare failed: {e}"
            ))
        })?;
        let column_count = prepared.column_count();
        if column_count == 0 {
            return Ok(vec![Value::Option(None)]);
        }
        let columns: Vec<Column> = (0..column_count)
            .map(|ix| Column {
                name: prepared.column_name(ix).unwrap_or("").to_string(),
                // Before execute we don't know the column's actual
                // runtime type; declare as String (SQLite's default
                // affinity). Consumers wanting typed columns read
                // the schema from the result-set after running the
                // query.
                data_type: DataType::String,
                nullable: true,
            })
            .collect();
        let schema = Schema { columns };
        Ok(vec![Value::Option(Some(Box::new(schema.to_value())))])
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
            Ok(pair) => pair,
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

    // ── Dispatch: transaction resource ────────────────────────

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
            Ok(pair) => pair,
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
                return Ok(vec![err_variant(&rusqlite_to_database_error(e))]);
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
            if let Err(e) = guard.execute_batch("COMMIT") {
                return Ok(vec![err_variant(&rusqlite_to_database_error(e))]);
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
            if let Err(e) = guard.execute_batch("ROLLBACK") {
                return Ok(vec![err_variant(&rusqlite_to_database_error(e))]);
            }
        }
        {
            let mut s = txn.state.lock().map_err(|_| lock_poisoned())?;
            *s = TxnState::RolledBack;
        }
        Ok(vec![ok_unit()])
    }

    // ── Dispatch: result-set resource ─────────────────────────

    fn call_result_set_schema(
        &self,
        ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let rs_arg = require_arg(&args, 0, "result-set.schema: result-set resource")?;
        let rs_rep = ctx.resource_rep(rs_arg)?;
        let rs = self.get_result_set(rs_rep).ok_or_else(|| {
            RuntimeError::msg(format!("wasmos-sqlite: unknown result-set rep {rs_rep}"))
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
        // Idempotent-exhausted per design §13 result-set contract.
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
                // Already end-of-stream from a previous call race —
                // treat as exhausted.
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                return Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))]);
            }
        };
        // Blocking recv — the worker thread drives on its own thread,
        // so this only pauses the async task until the next batch is
        // ready. Under wasmtime's async runtime, this is safe: the
        // host-call is a dedicated blocking step per §Slice B B.3.a
        // (rusqlite itself is sync).
        let msg = match receiver.recv() {
            Ok(m) => m,
            Err(_) => {
                // Worker dropped the sender without an End — treat
                // as end-of-stream. Latch exhausted; put the receiver
                // back (empty) is unnecessary since a dead sender
                // means further recv() will also error.
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                return Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(None)))))]);
            }
        };
        match msg {
            StreamMessage::Batch(batch) => {
                // Restore the receiver for future calls.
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
                // Latch exhausted so subsequent next-batch returns
                // None cleanly; the error is delivered once.
                let mut e = rs.exhausted.lock().map_err(|_| lock_poisoned())?;
                *e = true;
                Ok(vec![err_variant(&err)])
            }
        }
    }
}

impl ConnectionChildren {
    fn clone_for_cascade(&self) -> ConnectionChildren {
        ConnectionChildren {
            statements: self.statements.clone(),
            transactions: self.transactions.clone(),
            result_sets: self.result_sets.clone(),
        }
    }
}

// ─── Interface names ────────────────────────────────────────────

const RESULT_SET_INTERFACE_NAME: &str = "wasmos:data/result-set@1.0.0";

// ─── HostCall impl ──────────────────────────────────────────────

#[async_trait]
impl HostCall for SqliteHost {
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
            other => Err(RuntimeError::msg(format!(
                "wasmos-sqlite: unknown method {other:?} on wasmos:sqlite/session"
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
            other => Err(RuntimeError::msg(format!(
                "wasmos-sqlite: unknown resource_name {other:?} on drop"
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
    RuntimeError::msg("wasmos-sqlite: internal Mutex poisoned by a panic in another thread")
}

fn unknown_rep(kind: &str, rep: u32) -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::InvalidState,
        format!("wasmos-sqlite: unknown {kind} rep {rep}"),
    )
}

fn require_arg<'a>(args: &'a [Value], idx: usize, label: &str) -> RuntimeResult<&'a Value> {
    args.get(idx).ok_or_else(|| {
        RuntimeError::msg(format!("wasmos-sqlite {label}: missing arg at index {idx}"))
    })
}

fn extract_string(args: &[Value], idx: usize, label: &str) -> RuntimeResult<String> {
    match require_arg(args, idx, label)? {
        Value::String(s) => Ok(s.clone()),
        other => Err(RuntimeError::msg(format!(
            "wasmos-sqlite {label}: expected string, got {other:?}"
        ))),
    }
}

fn extract_enum(args: &[Value], idx: usize, label: &str) -> RuntimeResult<String> {
    match require_arg(args, idx, label)? {
        Value::Enum(name) => Ok(name.clone()),
        other => Err(RuntimeError::msg(format!(
            "wasmos-sqlite {label}: expected Value::Enum, got {other:?}"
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
            "wasmos-sqlite {label}: expected Value::List<value>, got {other:?}"
        ))),
    }
}

/// Unpack an `(resource, sql, parameters)` triple — used by
/// connection.execute / connection.query / transaction.execute /
/// transaction.query. Returns the parent resource's rep so the
/// caller can look it up in the appropriate state map.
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
            format!("wasmos-sqlite {label}: transaction is not active (state = {state:?})"),
        ))
    }
}

// ─── Query + execute helpers ────────────────────────────────────

fn execute_on(
    conn: &Connection,
    sql: &str,
    params: &[DataValue],
) -> Result<InternalExecutionResult, DatabaseError> {
    let mut stmt = conn.prepare(sql).map_err(rusqlite_to_database_error)?;
    let params_owned = values_to_rusqlite_params(params)?;
    let params_refs: Vec<&dyn rusqlite::ToSql> = params_owned
        .iter()
        .map(|p| p as &dyn rusqlite::ToSql)
        .collect();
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
    Ok(InternalExecutionResult {
        rows_affected: rows_affected as u64,
        last_insert_id,
    })
}

/// Slice B.3.b — spawn a worker thread that owns the
/// `rusqlite::Statement` + `Rows` for the duration of the query and
/// streams `STREAM_BATCH_SIZE`-row batches over an mpsc channel.
///
/// # Concurrency
///
/// The worker locks `conn.conn` (a `Mutex<rusqlite::Connection>`)
/// for the query's lifetime. Guests that interleave a second
/// operation on the same connection while a result-set is being
/// streamed block on the mutex until the streaming worker completes
/// or the guest drops the result-set. This matches the design
/// tradeoff spelled out in `phase-5-slice-b-plan.md` §B.3.b: real
/// streaming with a caller-consumes-before-interleave constraint.
///
/// # Cancellation
///
/// Dropping the returned [`mpsc::Receiver`] (via `ResultSetEntry`
/// drop, either explicit `[drop]result-set` or the connection
/// cascade) causes the worker's next `send` to fail; the worker
/// exits cleanly and the connection lock releases.
///
/// # Errors
///
/// Prepare failures surface synchronously (before the thread
/// spawns). Runtime errors during row iteration are delivered as a
/// [`StreamMessage::Error`] over the channel.
fn spawn_streaming_query(
    conn: Arc<ConnectionEntry>,
    sql: String,
    params: Vec<DataValue>,
) -> Result<(Schema, mpsc::Receiver<StreamMessage>), DatabaseError> {
    // Prepare on the current thread to (a) surface prepare-time
    // errors synchronously and (b) read the column metadata so the
    // caller can populate `ResultSetEntry.schema` before spawning.
    // The prepared statement is dropped at end-of-block; the worker
    // re-prepares under its own lock.
    let (schema, params_owned) = {
        let guard = conn.conn.lock().map_err(|_| {
            DatabaseError::new(
                ErrorCategory::Internal,
                "sqlite streaming: connection mutex poisoned",
            )
        })?;
        let stmt = guard.prepare(&sql).map_err(rusqlite_to_database_error)?;
        let column_count = stmt.column_count();
        let columns_meta: Vec<Column> = (0..column_count)
            .map(|ix| Column {
                name: stmt.column_name(ix).unwrap_or("").to_string(),
                // Slice B.3.b: schema is stable across next-batch
                // calls (design §13), so we can't refine on first row
                // like the buffered path did. Declared as String —
                // matches SQLite's dynamic-typing default. Guests
                // that want typed columns read variant tags off the
                // batch's actual values.
                data_type: DataType::String,
                nullable: true,
            })
            .collect();
        drop(stmt);
        let params_owned = values_to_rusqlite_params(&params)?;
        (
            Schema {
                columns: columns_meta,
            },
            params_owned,
        )
    };

    // Bounded so the worker computes at most one batch ahead of the
    // consumer — natural back-pressure. Zero-capacity would ping-pong
    // and hurt throughput; one is the sweet spot.
    let (tx, rx) = mpsc::sync_channel::<StreamMessage>(1);

    let conn_for_worker = Arc::clone(&conn);
    std::thread::spawn(move || {
        let guard = match conn_for_worker.conn.lock() {
            Ok(g) => g,
            Err(_) => {
                let _ = tx.send(StreamMessage::Error(DatabaseError::new(
                    ErrorCategory::Internal,
                    "sqlite streaming worker: connection mutex poisoned",
                )));
                return;
            }
        };
        let mut stmt = match guard.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(StreamMessage::Error(rusqlite_to_database_error(e)));
                return;
            }
        };
        let column_count = stmt.column_count();
        let params_refs: Vec<&dyn rusqlite::ToSql> = params_owned
            .iter()
            .map(|p| p as &dyn rusqlite::ToSql)
            .collect();
        let mut rows = match stmt.query(params_refs.as_slice()) {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(StreamMessage::Error(rusqlite_to_database_error(e)));
                return;
            }
        };
        let mut buf: Vec<Vec<Option<DataValue>>> = (0..column_count)
            .map(|_| Vec::with_capacity(STREAM_BATCH_SIZE))
            .collect();
        let mut buffered_rows: u64 = 0;

        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    for ix in 0..column_count {
                        let vref = match row.get_ref(ix) {
                            Ok(v) => v,
                            Err(e) => {
                                let _ =
                                    tx.send(StreamMessage::Error(rusqlite_to_database_error(e)));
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
                    buffered_rows += 1;
                    if buffered_rows as usize >= STREAM_BATCH_SIZE {
                        let batch = drain_buffer(&mut buf, buffered_rows, column_count);
                        buffered_rows = 0;
                        if tx.send(StreamMessage::Batch(batch)).is_err() {
                            return; // receiver dropped
                        }
                    }
                }
                Ok(None) => {
                    if buffered_rows > 0 {
                        let batch = drain_buffer(&mut buf, buffered_rows, column_count);
                        if tx.send(StreamMessage::Batch(batch)).is_err() {
                            return;
                        }
                    }
                    let _ = tx.send(StreamMessage::End);
                    return;
                }
                Err(e) => {
                    let _ = tx.send(StreamMessage::Error(rusqlite_to_database_error(e)));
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
        // Preallocate next batch's capacity.
        col.reserve(STREAM_BATCH_SIZE);
    }
    Batch {
        row_count,
        columns: cols,
    }
}

fn values_to_rusqlite_params(
    values: &[DataValue],
) -> Result<Vec<rusqlite::types::Value>, DatabaseError> {
    values.iter().map(wasmos_value_to_rusqlite_value).collect()
}

// ─── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SqliteBackend, SqliteConfig};
    use std::collections::HashMap as StdHashMap;
    use wasmos_runtime_api::{HostCallCtxImpl, HostImports, ServiceRegistry};

    // A synthetic HostCallCtxImpl: mints unique (store_id=0xCAFE,
    // handle_id=N) → rep mappings so resource lift/lower round-trips
    // work inside the test process. Same pattern as the
    // artifact-service-host tests.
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
            s.reps.insert((0xCAFE, handle_id), rep);
            Ok(Value::Resource {
                store_id: 0xCAFE,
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

    fn build() -> (SqliteHost, Arc<Mutex<StubCtxState>>) {
        let backend = SqliteBackend::open(&SqliteConfig::in_memory()).unwrap();
        let host = SqliteHost::new(Arc::new(backend));
        (host, Arc::new(Mutex::new(StubCtxState::default())))
    }

    fn with_ctx<F, R>(state: &Arc<Mutex<StubCtxState>>, f: F) -> R
    where
        F: FnOnce(&mut HostCallContext<'_>) -> R,
    {
        let mut stub = StubCtx {
            state: Arc::clone(state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        f(&mut ctx)
    }

    async fn call(
        host: &SqliteHost,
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

    async fn open_and_connect(host: &SqliteHost, state: &Arc<Mutex<StubCtxState>>) -> Value {
        let db = call(host, state, "open", vec![]).await.unwrap();
        let db = ok_resource(db);
        let conn = call(host, state, "[method]database.connect", vec![db.clone()])
            .await
            .unwrap();
        ok_resource(conn)
    }

    #[tokio::test]
    async fn open_returns_database_resource() {
        let (host, state) = build();
        let out = call(&host, &state, "open", vec![]).await.unwrap();
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Resource { .. } => {}
                other => panic!("expected resource, got {other:?}"),
            },
            other => panic!("expected result::ok, got {other:?}"),
        }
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
    async fn execute_create_table() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let out = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn,
                Value::String("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        // Ok(execution-result { rows-affected: 0, last-insert-id: None })
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Record(fields) => {
                    let rows_affected = fields
                        .iter()
                        .find(|(k, _)| k == "rows-affected")
                        .map(|(_, v)| v.clone());
                    assert!(matches!(rows_affected, Some(Value::U64(0))));
                }
                other => panic!("expected record, got {other:?}"),
            },
            other => panic!("expected ok, got {other:?}"),
        }
    }

    async fn make_users_table(host: &SqliteHost, state: &Arc<Mutex<StubCtxState>>) -> Value {
        let conn = open_and_connect(host, state).await;
        let _ = call(
            host,
            state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String(
                    "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT UNIQUE)".into(),
                ),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        conn
    }

    #[tokio::test]
    async fn insert_reports_rows_and_last_id() {
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        let out = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn,
                Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                Value::List(vec![DataValue::String("a@x".into()).to_value()]),
            ],
        )
        .await
        .unwrap();
        match out {
            Value::Result(Ok(Some(payload))) => match *payload {
                Value::Record(fields) => {
                    let rows = fields.iter().find(|(k, _)| k == "rows-affected");
                    let last = fields.iter().find(|(k, _)| k == "last-insert-id");
                    assert!(matches!(rows.map(|(_, v)| v.clone()), Some(Value::U64(1))));
                    match last.map(|(_, v)| v.clone()) {
                        Some(Value::Option(Some(inner))) => {
                            assert!(matches!(*inner, Value::S64(1)));
                        }
                        other => panic!("expected some(1), got {other:?}"),
                    }
                }
                other => panic!("record, got {other:?}"),
            },
            other => panic!("ok, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn query_returns_result_set_and_streams_batches() {
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        for email in ["a@x", "b@x", "c@x"] {
            let _ = call(
                &host,
                &state,
                "[method]connection.execute",
                vec![
                    conn.clone(),
                    Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                    Value::List(vec![DataValue::String(email.into()).to_value()]),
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
                    Value::String("SELECT id, email FROM users ORDER BY id".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );

        // schema()
        let schema_val = call(&host, &state, "[method]result-set.schema", vec![rs.clone()])
            .await
            .unwrap();
        let schema = Schema::from_value(schema_val).unwrap();
        assert_eq!(schema.columns.len(), 2);
        assert_eq!(schema.columns[0].name, "id");
        assert_eq!(schema.columns[1].name, "email");

        // next-batch() → some(batch { 3 rows })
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
                    assert_eq!(batch.columns.len(), 2);
                }
                other => panic!("expected some(batch), got {other:?}"),
            },
            other => panic!("expected ok(some(batch)), got {other:?}"),
        }

        // Second call → none (end of stream)
        let second = call(
            &host,
            &state,
            "[method]result-set.next-batch",
            vec![rs.clone()],
        )
        .await
        .unwrap();
        assert!(
            matches!(
                &second,
                Value::Result(Ok(Some(inner))) if matches!(&**inner, Value::Option(None))
            ),
            "expected ok(none), got {second:?}"
        );

        // Third call → still none (idempotent-exhausted §13).
        let third = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        assert!(matches!(
            third,
            Value::Result(Ok(Some(ref inner))) if matches!(&**inner, Value::Option(None))
        ));
    }

    #[tokio::test]
    async fn prepared_statement_execute_and_schema() {
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        let stmt = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.prepare",
                vec![
                    conn,
                    Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                ],
            )
            .await
            .unwrap(),
        );
        // parameter-count
        let pc = call(
            &host,
            &state,
            "[method]statement.parameter-count",
            vec![stmt.clone()],
        )
        .await
        .unwrap();
        assert!(matches!(pc, Value::U32(1)));
        // schema — INSERT has no result columns → None.
        let sch = call(
            &host,
            &state,
            "[method]statement.schema",
            vec![stmt.clone()],
        )
        .await
        .unwrap();
        assert!(matches!(sch, Value::Option(None)));
        // execute the prepared statement
        let out = call(
            &host,
            &state,
            "[method]statement.execute",
            vec![
                stmt,
                Value::List(vec![DataValue::String("d@x".into()).to_value()]),
            ],
        )
        .await
        .unwrap();
        assert!(matches!(out, Value::Result(Ok(Some(_)))));
    }

    #[tokio::test]
    async fn transaction_commit_persists_changes() {
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        let txn = ok_resource(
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
                txn.clone(),
                Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                Value::List(vec![DataValue::String("z@x".into()).to_value()]),
            ],
        )
        .await
        .unwrap();
        let commit = call(&host, &state, "[method]transaction.commit", vec![txn])
            .await
            .unwrap();
        assert!(matches!(commit, Value::Result(Ok(None))));
        // Row is visible after commit.
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT count(*) FROM users".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let batch_val = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        let count = match batch_val {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let b = Batch::from_value(*bv).unwrap();
                    match &b.columns[0].values[0] {
                        Some(DataValue::S64(n)) => *n,
                        other => panic!("count column shape unexpected: {other:?}"),
                    }
                }
                other => panic!("expected some(batch), got {other:?}"),
            },
            other => panic!("expected ok, got {other:?}"),
        };
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn transaction_rollback_discards_changes() {
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        let txn = ok_resource(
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
                txn.clone(),
                Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                Value::List(vec![DataValue::String("r@x".into()).to_value()]),
            ],
        )
        .await
        .unwrap();
        let rollback = call(
            &host,
            &state,
            "[method]transaction.rollback",
            vec![txn.clone()],
        )
        .await
        .unwrap();
        assert!(matches!(rollback, Value::Result(Ok(None))));
        // Commit after rollback → invalid-state.
        let commit_after = call(&host, &state, "[method]transaction.commit", vec![txn])
            .await
            .unwrap();
        match commit_after {
            Value::Result(Err(Some(payload))) => {
                let err = DatabaseError::from_value(*payload).unwrap();
                assert_eq!(err.category, ErrorCategory::InvalidState);
            }
            other => panic!("expected err, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn transaction_drop_rolls_back_active_txn() {
        // Design §22: dropping an active transaction rolls back.
        let (host, state) = build();
        let conn = make_users_table(&host, &state).await;
        // Bail out of the drop path via the SqliteHost's on_resource_drop directly:
        // begin, insert, do NOT commit.
        let txn_val = ok_resource(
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
                txn_val.clone(),
                Value::String("INSERT INTO users (email) VALUES (?1)".into()),
                Value::List(vec![DataValue::String("d@x".into()).to_value()]),
            ],
        )
        .await
        .unwrap();
        // Recover the rep and trigger the runtime destructor hook.
        let txn_rep = with_ctx(&state, |ctx| ctx.resource_rep(&txn_val).unwrap());
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        host.on_resource_drop(&mut ctx, RESOURCE_TRANSACTION, txn_rep)
            .await
            .unwrap();
        // The rollback should have discarded the insert.
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn,
                    Value::String("SELECT count(*) FROM users".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let batch_val = call(&host, &state, "[method]result-set.next-batch", vec![rs])
            .await
            .unwrap();
        let count = match batch_val {
            Value::Result(Ok(Some(inner))) => match *inner {
                Value::Option(Some(bv)) => {
                    let b = Batch::from_value(*bv).unwrap();
                    match &b.columns[0].values[0] {
                        Some(DataValue::S64(n)) => *n,
                        other => panic!("shape: {other:?}"),
                    }
                }
                other => panic!("some(batch), got {other:?}"),
            },
            other => panic!("ok, got {other:?}"),
        };
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn drop_connection_cascades_to_children() {
        // Design §7: WIT resources determine guest-visible lifetime.
        // Dropping a connection finalises its statements + txns + result-sets.
        let (host, state) = build();
        let conn_val = open_and_connect(&host, &state).await;
        // Open a couple of children.
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn_val.clone(),
                Value::String("CREATE TABLE t (n INTEGER)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        let stmt = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.prepare",
                vec![conn_val.clone(), Value::String("SELECT n FROM t".into())],
            )
            .await
            .unwrap(),
        );
        let txn = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.begin",
                vec![conn_val.clone(), Value::Enum("deferred".into())],
            )
            .await
            .unwrap(),
        );
        let stmt_rep = with_ctx(&state, |ctx| ctx.resource_rep(&stmt).unwrap());
        let txn_rep = with_ctx(&state, |ctx| ctx.resource_rep(&txn).unwrap());
        let conn_rep = with_ctx(&state, |ctx| ctx.resource_rep(&conn_val).unwrap());
        // Sanity: children live before drop.
        assert!(host.get_stmt(stmt_rep).is_some());
        assert!(host.get_txn(txn_rep).is_some());
        assert!(host.get_conn(conn_rep).is_some());
        // Drop the connection.
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        host.on_resource_drop(&mut ctx, RESOURCE_CONNECTION, conn_rep)
            .await
            .unwrap();
        // Everything gone.
        assert!(host.get_conn(conn_rep).is_none());
        assert!(host.get_stmt(stmt_rep).is_none());
        assert!(host.get_txn(txn_rep).is_none());
    }

    #[tokio::test]
    async fn error_categorised_syntax() {
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let out = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn,
                Value::String("SELCT bogus".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        match out {
            Value::Result(Err(Some(payload))) => {
                let err = DatabaseError::from_value(*payload).unwrap();
                assert_eq!(err.category, ErrorCategory::Syntax);
            }
            other => panic!("expected err, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn streaming_multi_batch_yields_correct_row_count() {
        // Slice B.3.b: > STREAM_BATCH_SIZE rows produce multiple
        // batches from next-batch(); the total row count across all
        // batches matches the insert count.
        let (host, state) = build();
        let conn = open_and_connect(&host, &state).await;
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("CREATE TABLE big (n INTEGER)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        // Insert 2500 rows — spans three streamed batches
        // (1024 + 1024 + 452).
        let total_rows: i64 = 2500;
        for n in 0..total_rows {
            let _ = call(
                &host,
                &state,
                "[method]connection.execute",
                vec![
                    conn.clone(),
                    Value::String("INSERT INTO big VALUES (?1)".into()),
                    Value::List(vec![DataValue::S64(n).to_value()]),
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
                    Value::String("SELECT n FROM big ORDER BY n".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let mut observed_rows = 0u64;
        let mut batch_count = 0;
        loop {
            let out = call(
                &host,
                &state,
                "[method]result-set.next-batch",
                vec![rs.clone()],
            )
            .await
            .unwrap();
            match out {
                Value::Result(Ok(Some(inner))) => match *inner {
                    Value::Option(Some(batch_val)) => {
                        let batch = Batch::from_value(*batch_val).unwrap();
                        observed_rows += batch.row_count;
                        batch_count += 1;
                        assert!(
                            batch.row_count <= STREAM_BATCH_SIZE as u64,
                            "batch {batch_count} carries {} rows, exceeds cap {}",
                            batch.row_count,
                            STREAM_BATCH_SIZE
                        );
                    }
                    Value::Option(None) => break,
                    other => panic!("some|none expected, got {other:?}"),
                },
                other => panic!("ok expected, got {other:?}"),
            }
        }
        assert_eq!(observed_rows, total_rows as u64);
        assert!(
            batch_count >= 3,
            "expected 2500 rows to span at least 3 batches, got {batch_count}"
        );
    }

    #[tokio::test]
    async fn streaming_drop_before_exhaustion_releases_worker() {
        // If the guest drops the result-set before consuming all
        // batches, the worker exits cleanly and the connection lock
        // is released. Verify by running a follow-up query on the
        // same connection.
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
        for n in 0..3000i64 {
            let _ = call(
                &host,
                &state,
                "[method]connection.execute",
                vec![
                    conn.clone(),
                    Value::String("INSERT INTO t VALUES (?1)".into()),
                    Value::List(vec![DataValue::S64(n).to_value()]),
                ],
            )
            .await
            .unwrap();
        }
        // Kick off streaming, but only consume the first batch, then drop.
        let rs = ok_resource(
            call(
                &host,
                &state,
                "[method]connection.query",
                vec![
                    conn.clone(),
                    Value::String("SELECT n FROM t".into()),
                    Value::List(vec![]),
                ],
            )
            .await
            .unwrap(),
        );
        let _first = call(
            &host,
            &state,
            "[method]result-set.next-batch",
            vec![rs.clone()],
        )
        .await
        .unwrap();
        // Trigger the drop — the runtime destructor path.
        let rs_rep = with_ctx(&state, |ctx| ctx.resource_rep(&rs).unwrap());
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        host.on_resource_drop(&mut ctx, RESOURCE_RESULT_SET, rs_rep)
            .await
            .unwrap();
        // Follow-up query on the same conn must not deadlock.
        let out = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn,
                Value::String("INSERT INTO t VALUES (99999)".into()),
                Value::List(vec![]),
            ],
        )
        .await
        .unwrap();
        assert!(matches!(out, Value::Result(Ok(Some(_)))));
    }

    #[tokio::test]
    async fn unknown_method_errors_cleanly() {
        let (host, state) = build();
        let mut stub = StubCtx {
            state: Arc::clone(&state),
        };
        let mut ctx = HostCallContext::new(&mut stub);
        let err = host.call(&mut ctx, "bogus", vec![]).await.unwrap_err();
        assert!(err.to_string().contains("unknown method \"bogus\""));
    }

    #[test]
    fn service_bind_installs_handler_under_both_interfaces() {
        let backend = SqliteBackend::open(&SqliteConfig::in_memory()).unwrap();
        let svc = crate::SqliteService::new(Arc::new(backend));
        let registry = ServiceRegistry::new().register(svc);
        let mut ctx =
            wasmos_runtime_api::ExecutionContext::new().with_host_imports(HostImports::new());
        registry.bind_all(&mut ctx).unwrap();
        assert!(ctx.host_imports.get(INTERFACE_NAME).is_some());
        assert!(ctx.host_imports.get(RESULT_SET_INTERFACE_NAME).is_some());
    }
}
