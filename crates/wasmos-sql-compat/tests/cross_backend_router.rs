//! Deferred-plan Item 1 verification — the `SharedResultSetRouter`
//! correctly dispatches `[method]result-set.schema` and
//! `[method]result-set.next-batch` across two engine backends that
//! both mint result-sets against the SAME router.
//!
//! The cross-backend scenario the router closes: a guest that
//! imports BOTH `wasmos:sqlite/session@1.0.0` and
//! `wasmos:duckdb/session@1.0.0` on one instance, opens both, runs a
//! query on each, and alternates `next-batch` calls. Pre-wiring the
//! two services with a shared router routes each rep to the correct
//! backend.
//!
//! This test exercises the same wire directly (no wasm guest,
//! no adapter) — construct hosts, share a router, mint reps,
//! dispatch method calls through the router, verify the responses
//! come from the correct backend by comparing schema column names.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_data::result_set_router::{SharedResultSetRouter, RESOURCE_NAME};
use wasmos_duckdb::{DuckdbBackend, DuckdbConfig};
use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, Value, WitBridge,
};
use wasmos_sqlite::{SqliteBackend, SqliteConfig};

// Stub HostCallCtx — mints (store_id, handle_id) → rep and
// recovers rep from resource-value. Same pattern the per-engine
// crates use in their own tests.
#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    next_handle: u64,
}
struct StubCtx {
    state: Arc<Mutex<StubCtxState>>,
}
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(&mut self, _iface: &str, _res: &str, rep: u32) -> RuntimeResult<Value> {
        let mut s = self.state.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        s.reps.insert((0xABCD, handle_id), rep);
        Ok(Value::Resource {
            store_id: 0xABCD,
            handle_id,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg("expected Value::Resource"));
        };
        self.state
            .lock()
            .unwrap()
            .reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| RuntimeError::msg("stub: no rep"))
    }
}

fn ctx_value(state: &Arc<Mutex<StubCtxState>>, rep: u32) -> Value {
    let mut s = state.lock().unwrap();
    let handle_id = s.next_handle;
    s.next_handle += 1;
    s.reps.insert((0xABCD, handle_id), rep);
    Value::Resource {
        store_id: 0xABCD,
        handle_id,
    }
}

async fn call<H: HostCall + ?Sized>(
    handler: &H,
    state: &Arc<Mutex<StubCtxState>>,
    method: &str,
    args: Vec<Value>,
) -> Value {
    let mut stub = StubCtx {
        state: Arc::clone(state),
    };
    let mut ctx = HostCallContext::new(&mut stub);
    let mut out = handler.call(&mut ctx, method, args).await.unwrap();
    assert_eq!(out.len(), 1);
    out.remove(0)
}

fn ok_resource(v: Value) -> Value {
    match v {
        Value::Result(Ok(Some(payload))) => *payload,
        other => panic!("expected result::ok(resource), got {other:?}"),
    }
}

#[tokio::test]
async fn shared_router_dispatches_across_sqlite_and_duckdb() {
    let router = Arc::new(SharedResultSetRouter::new());
    let sqlite_backend =
        Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).expect("sqlite open"));
    let duckdb_backend =
        Arc::new(DuckdbBackend::open(&DuckdbConfig::in_memory()).expect("duckdb open"));

    let sqlite_host: Arc<dyn HostCall> =
        Arc::new(wasmos_sqlite::host::SqliteHost::new_with_router(
            Arc::clone(&sqlite_backend),
            Arc::clone(&router),
        ));
    let duckdb_host: Arc<dyn HostCall> =
        Arc::new(wasmos_duckdb::host::DuckdbHost::new_with_router(
            Arc::clone(&duckdb_backend),
            Arc::clone(&router),
        ));
    let router_handler: Arc<dyn HostCall> = Arc::clone(&router) as Arc<dyn HostCall>;

    let state = Arc::new(Mutex::new(StubCtxState::default()));

    // ── SQLite side: open db, connect, create + insert, query ──
    let sqlite_db = ok_resource(call(&*sqlite_host, &state, "open", vec![]).await);
    let sqlite_conn = ok_resource(
        call(
            &*sqlite_host,
            &state,
            "[method]database.connect",
            vec![sqlite_db],
        )
        .await,
    );
    let _ = call(
        &*sqlite_host,
        &state,
        "[method]connection.execute",
        vec![
            sqlite_conn.clone(),
            Value::String("CREATE TABLE lite (sqlite_col INTEGER PRIMARY KEY, name TEXT)".into()),
            Value::List(vec![]),
        ],
    )
    .await;
    for (id, name) in [(1i64, "a"), (2, "b")] {
        let _ = call(
            &*sqlite_host,
            &state,
            "[method]connection.execute",
            vec![
                sqlite_conn.clone(),
                Value::String("INSERT INTO lite (sqlite_col, name) VALUES (?1, ?2)".into()),
                Value::List(vec![
                    wasmos_data::Value::S64(id).to_value(),
                    wasmos_data::Value::String(name.into()).to_value(),
                ]),
            ],
        )
        .await;
    }
    let sqlite_rs = ok_resource(
        call(
            &*sqlite_host,
            &state,
            "[method]connection.query",
            vec![
                sqlite_conn,
                Value::String("SELECT sqlite_col FROM lite ORDER BY sqlite_col".into()),
                Value::List(vec![]),
            ],
        )
        .await,
    );

    // ── DuckDB side: same, distinct column names ──
    let duckdb_db = ok_resource(call(&*duckdb_host, &state, "open", vec![]).await);
    let duckdb_conn = ok_resource(
        call(
            &*duckdb_host,
            &state,
            "[method]database.connect",
            vec![duckdb_db],
        )
        .await,
    );
    let _ = call(
        &*duckdb_host,
        &state,
        "[method]connection.execute",
        vec![
            duckdb_conn.clone(),
            Value::String("CREATE TABLE duck (duckdb_col INTEGER, label VARCHAR)".into()),
            Value::List(vec![]),
        ],
    )
    .await;
    for (id, label) in [(10i32, "x"), (20, "y"), (30, "z")] {
        let _ = call(
            &*duckdb_host,
            &state,
            "[method]connection.execute",
            vec![
                duckdb_conn.clone(),
                Value::String("INSERT INTO duck VALUES (?, ?)".into()),
                Value::List(vec![
                    wasmos_data::Value::S32(id).to_value(),
                    wasmos_data::Value::String(label.into()).to_value(),
                ]),
            ],
        )
        .await;
    }
    let duckdb_rs = ok_resource(
        call(
            &*duckdb_host,
            &state,
            "[method]connection.query",
            vec![
                duckdb_conn,
                Value::String("SELECT duckdb_col FROM duck ORDER BY duckdb_col".into()),
                Value::List(vec![]),
            ],
        )
        .await,
    );

    // ── Dispatch ALL result-set method calls THROUGH THE ROUTER ──
    // The router is the sole handler under wasmos:data/result-set.

    // schema() — verify sqlite rep routes to sqlite backend.
    let sqlite_schema_val = call(
        &*router_handler,
        &state,
        "[method]result-set.schema",
        vec![sqlite_rs.clone()],
    )
    .await;
    let sqlite_schema = wasmos_data::Schema::from_value(sqlite_schema_val).unwrap();
    assert_eq!(sqlite_schema.columns.len(), 1);
    assert_eq!(sqlite_schema.columns[0].name, "sqlite_col");

    // schema() — verify duckdb rep routes to duckdb backend.
    let duckdb_schema_val = call(
        &*router_handler,
        &state,
        "[method]result-set.schema",
        vec![duckdb_rs.clone()],
    )
    .await;
    let duckdb_schema = wasmos_data::Schema::from_value(duckdb_schema_val).unwrap();
    assert_eq!(duckdb_schema.columns.len(), 1);
    assert_eq!(duckdb_schema.columns[0].name, "duckdb_col");

    // Interleave next-batch calls: sqlite → 2 rows, duckdb → 3 rows.
    let sqlite_batch = call(
        &*router_handler,
        &state,
        "[method]result-set.next-batch",
        vec![sqlite_rs.clone()],
    )
    .await;
    match sqlite_batch {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Option(Some(bv)) => {
                let batch = wasmos_data::Batch::from_value(*bv).unwrap();
                assert_eq!(batch.row_count, 2);
            }
            other => panic!("expected some(batch), got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    }
    let duckdb_batch = call(
        &*router_handler,
        &state,
        "[method]result-set.next-batch",
        vec![duckdb_rs.clone()],
    )
    .await;
    match duckdb_batch {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Option(Some(bv)) => {
                let batch = wasmos_data::Batch::from_value(*bv).unwrap();
                assert_eq!(batch.row_count, 3);
            }
            other => panic!("expected some(batch), got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    }

    // Both streams end.
    let end_sqlite = call(
        &*router_handler,
        &state,
        "[method]result-set.next-batch",
        vec![sqlite_rs.clone()],
    )
    .await;
    assert!(matches!(
        end_sqlite,
        Value::Result(Ok(Some(inner))) if matches!(&*inner, Value::Option(None))
    ));
    let end_duckdb = call(
        &*router_handler,
        &state,
        "[method]result-set.next-batch",
        vec![duckdb_rs.clone()],
    )
    .await;
    assert!(matches!(
        end_duckdb,
        Value::Result(Ok(Some(inner))) if matches!(&*inner, Value::Option(None))
    ));

    // Router-owned rep count is >= 2 (one from each host — the
    // exact numbering depends on the router's shared counter).
    assert!(
        router.len() >= 2,
        "expected two live reps in router, got {}",
        router.len()
    );

    // Drop notification through the router — each host's store
    // sees the drop for its own rep.
    let mut stub = StubCtx {
        state: Arc::clone(&state),
    };
    let mut ctx = HostCallContext::new(&mut stub);
    let sqlite_rep = match &sqlite_rs {
        Value::Resource {
            store_id,
            handle_id,
        } => state.lock().unwrap().reps[&(*store_id, *handle_id)],
        _ => unreachable!(),
    };
    let duckdb_rep = match &duckdb_rs {
        Value::Resource {
            store_id,
            handle_id,
        } => state.lock().unwrap().reps[&(*store_id, *handle_id)],
        _ => unreachable!(),
    };
    router_handler
        .on_resource_drop(&mut ctx, RESOURCE_NAME, sqlite_rep)
        .await
        .unwrap();
    router_handler
        .on_resource_drop(&mut ctx, RESOURCE_NAME, duckdb_rep)
        .await
        .unwrap();

    // Suppress "unused" — ensure states linger until here.
    let _ = ctx_value(&state, 0);
}
