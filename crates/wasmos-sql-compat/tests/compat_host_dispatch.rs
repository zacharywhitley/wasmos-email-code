//! Deferred-plan Item 3 — end-to-end test for the
//! `WasmosSqlCompatHost`. Constructs a Router with an in-memory
//! SQLite backend, wraps in the compat service, and dispatches
//! open → execute (DDL) → execute (INSERT) → execute (SELECT) →
//! close directly through `HostCall::call`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, Value,
};
use wasmos_sql_compat::conversion::{sql_value_from_wire, sql_value_to_wire, SqlRow, SqlValue};
use wasmos_sql_compat::host::WasmosSqlCompatHost;
use wasmos_sql_compat::{Engine, Router, SchemaRouter};
use wasmos_sqlite::{SqliteBackend, SqliteConfig};

#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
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
        s.reps.insert((0xF00F, handle_id), rep);
        Ok(Value::Resource {
            store_id: 0xF00F,
            handle_id,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg("stub: expected Value::Resource"));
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

async fn call(
    host: &WasmosSqlCompatHost,
    state: &Arc<Mutex<StubCtxState>>,
    method: &str,
    args: Vec<Value>,
) -> Value {
    let mut stub = StubCtx {
        state: Arc::clone(state),
    };
    let mut ctx = HostCallContext::new(&mut stub);
    let mut out = host.call(&mut ctx, method, args).await.unwrap();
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
async fn compat_host_open_execute_select_close_flow() {
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let router = Arc::new(
        Router::new(SchemaRouter::new(Engine::Sqlite)).with_sqlite(backend),
    );
    let host = WasmosSqlCompatHost::new(router);
    let state = Arc::new(Mutex::new(StubCtxState::default()));

    // open → connection
    let conn = ok_resource(call(&host, &state, "open", vec![]).await);

    // DDL — CREATE TABLE. No schema qualifier → default sqlite.
    let ddl = call(
        &host,
        &state,
        "[method]connection.execute",
        vec![
            conn.clone(),
            Value::String("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER)".into()),
            Value::List(vec![]),
        ],
    )
    .await;
    match ddl {
        Value::Result(Ok(Some(_))) => {}
        other => panic!("DDL expected ok, got {other:?}"),
    }

    // INSERT three rows with parameters.
    for n in [10i32, 20, 30] {
        let ins = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("INSERT INTO t (n) VALUES (?1)".into()),
                Value::List(vec![sql_value_to_wire(&SqlValue::S32(n))]),
            ],
        )
        .await;
        match &ins {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Record(fields) => {
                    let ra = fields
                        .iter()
                        .find(|(k, _)| k == "rows-affected")
                        .map(|(_, v)| v.clone());
                    assert!(matches!(ra, Some(Value::U64(1))));
                }
                other => panic!("expected record, got {other:?}"),
            },
            other => panic!("expected ok, got {other:?}"),
        }
    }

    // SELECT — materialised query-result.
    let sel = call(
        &host,
        &state,
        "[method]connection.execute",
        vec![
            conn.clone(),
            Value::String("SELECT id, n FROM t ORDER BY id".into()),
            Value::List(vec![]),
        ],
    )
    .await;
    let record = match sel {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Record(fields) => fields,
            other => panic!("expected record, got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    };
    let names = record.iter().find(|(k, _)| k == "column-names").unwrap();
    let rows = record.iter().find(|(k, _)| k == "rows").unwrap();
    match &names.1 {
        Value::List(items) => {
            let names: Vec<String> = items
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    _ => panic!("expected string name"),
                })
                .collect();
            assert_eq!(names, vec!["id", "n"]);
        }
        other => panic!("expected column-names list, got {other:?}"),
    }
    let rows_out: Vec<SqlRow> = match &rows.1 {
        Value::List(items) => items
            .iter()
            .map(|row_val| match row_val {
                Value::Record(fields) => {
                    let values = fields.iter().find(|(k, _)| k == "values").unwrap();
                    match &values.1 {
                        Value::List(vals) => SqlRow {
                            values: vals
                                .iter()
                                .map(|v| sql_value_from_wire(v).unwrap())
                                .collect(),
                        },
                        other => panic!("expected values list, got {other:?}"),
                    }
                }
                other => panic!("expected row record, got {other:?}"),
            })
            .collect(),
        other => panic!("expected rows list, got {other:?}"),
    };
    assert_eq!(rows_out.len(), 3);
    // Rows: id=1 n=10, id=2 n=20, id=3 n=30.
    for (i, row) in rows_out.iter().enumerate() {
        assert_eq!(row.values.len(), 2);
        assert_eq!(row.values[0], SqlValue::S64((i + 1) as i64));
        assert_eq!(row.values[1], SqlValue::S64(((i + 1) * 10) as i64));
    }

    // close (returns Value::Unit)
    let closed = call(&host, &state, "[method]connection.close", vec![conn]).await;
    assert!(matches!(closed, Value::Unit));
}

#[tokio::test]
async fn compat_host_reports_syntax_errors() {
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let router = Arc::new(
        Router::new(SchemaRouter::new(Engine::Sqlite)).with_sqlite(backend),
    );
    let host = WasmosSqlCompatHost::new(router);
    let state = Arc::new(Mutex::new(StubCtxState::default()));

    let conn = ok_resource(call(&host, &state, "open", vec![]).await);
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
    .await;
    match out {
        Value::Result(Err(Some(payload))) => match *payload {
            Value::Variant { discriminant, .. } => {
                assert_eq!(discriminant, "syntax");
            }
            other => panic!("expected sql-error variant, got {other:?}"),
        },
        other => panic!("expected err, got {other:?}"),
    }
}

#[tokio::test]
async fn compat_host_prepare_and_statement_execute_flow() {
    // Category-2 follow-on #5 — prepared-statement wiring landed.
    // The previous "prepare returns internal" test is superseded
    // by real prepare + execute.
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let router = Arc::new(
        Router::new(SchemaRouter::new(Engine::Sqlite)).with_sqlite(backend),
    );
    let host = WasmosSqlCompatHost::new(router);
    let state = Arc::new(Mutex::new(StubCtxState::default()));

    let conn = ok_resource(call(&host, &state, "open", vec![]).await);
    // DDL first — table must exist for the prepare probe.
    let _ = call(
        &host,
        &state,
        "[method]connection.execute",
        vec![
            conn.clone(),
            Value::String("CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER)".into()),
            Value::List(vec![]),
        ],
    )
    .await;
    for n in [10i32, 20, 30] {
        let _ = call(
            &host,
            &state,
            "[method]connection.execute",
            vec![
                conn.clone(),
                Value::String("INSERT INTO t (n) VALUES (?1)".into()),
                Value::List(vec![sql_value_to_wire(&SqlValue::S32(n))]),
            ],
        )
        .await;
    }
    let stmt = ok_resource(
        call(
            &host,
            &state,
            "[method]connection.prepare",
            vec![
                conn,
                Value::String("SELECT id, n FROM t WHERE n > ?1 ORDER BY id".into()),
            ],
        )
        .await,
    );

    // Execute the prepared statement with a param value.
    let out = call(
        &host,
        &state,
        "[method]statement.execute",
        vec![
            stmt.clone(),
            Value::List(vec![sql_value_to_wire(&SqlValue::S32(15))]),
        ],
    )
    .await;
    let record = match out {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Record(fields) => fields,
            other => panic!("expected record, got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    };
    let rows = record.iter().find(|(k, _)| k == "rows").unwrap();
    let rows_out: Vec<SqlRow> = match &rows.1 {
        Value::List(items) => items
            .iter()
            .map(|row_val| match row_val {
                Value::Record(fields) => {
                    let values = fields.iter().find(|(k, _)| k == "values").unwrap();
                    match &values.1 {
                        Value::List(vals) => SqlRow {
                            values: vals
                                .iter()
                                .map(|v| sql_value_from_wire(v).unwrap())
                                .collect(),
                        },
                        other => panic!("expected values list, got {other:?}"),
                    }
                }
                other => panic!("expected row record, got {other:?}"),
            })
            .collect(),
        other => panic!("expected rows list, got {other:?}"),
    };
    // Two rows match n > 15 (n = 20 and n = 30).
    assert_eq!(rows_out.len(), 2);
    assert_eq!(rows_out[0].values[1], SqlValue::S64(20));
    assert_eq!(rows_out[1].values[1], SqlValue::S64(30));

    // Re-execute with a different param value.
    let out2 = call(
        &host,
        &state,
        "[method]statement.execute",
        vec![
            stmt.clone(),
            Value::List(vec![sql_value_to_wire(&SqlValue::S32(25))]),
        ],
    )
    .await;
    match out2 {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Record(fields) => {
                let rows = fields.iter().find(|(k, _)| k == "rows").unwrap();
                match &rows.1 {
                    Value::List(items) => assert_eq!(items.len(), 1),
                    other => panic!("expected list, got {other:?}"),
                }
            }
            other => panic!("expected record, got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    }

    // Close the statement.
    let closed = call(&host, &state, "[method]statement.close", vec![stmt]).await;
    assert!(matches!(closed, Value::Unit));
}

#[tokio::test]
async fn compat_host_statement_fails_over_when_bound_engine_detached() {
    // Tier-2 landing — engine failover. Prepare a statement while
    // both engines are attached; detach the bound engine; execute
    // and observe the statement re-bind to the surviving engine.
    use std::sync::Arc;
    use wasmos_duckdb::{DuckdbBackend, DuckdbConfig};
    use wasmos_sql_compat::Router;

    let sqlite = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let duckdb = Arc::new(DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap());
    // Router defaults to Sqlite; add both backends so both prepare
    // + failover paths succeed.
    let router = Arc::new(
        Router::new(SchemaRouter::new(Engine::Sqlite))
            .with_sqlite(Arc::clone(&sqlite))
            .with_duckdb(Arc::clone(&duckdb)),
    );
    let host = WasmosSqlCompatHost::new(Arc::clone(&router));
    let state = Arc::new(Mutex::new(StubCtxState::default()));

    let conn = ok_resource(call(&host, &state, "open", vec![]).await);
    // Create the same table on BOTH engines so the failover query
    // returns identical results.
    sqlite
        .execute("CREATE TABLE t (n INTEGER)", &[])
        .unwrap();
    sqlite
        .execute(
            "INSERT INTO t VALUES (?1)",
            &[wasmos_data::Value::S64(11)],
        )
        .unwrap();
    duckdb
        .execute("CREATE TABLE t (n INTEGER)", &[])
        .unwrap();
    duckdb
        .execute(
            "INSERT INTO t VALUES (?)",
            &[wasmos_data::Value::S32(11)],
        )
        .unwrap();

    // Prepare — routes to Sqlite (SchemaRouter's default).
    let stmt = ok_resource(
        call(
            &host,
            &state,
            "[method]connection.prepare",
            vec![conn.clone(), Value::String("SELECT n FROM t".into())],
        )
        .await,
    );

    // Sanity — first execute runs against Sqlite successfully.
    let out1 = call(
        &host,
        &state,
        "[method]statement.execute",
        vec![stmt.clone(), Value::List(vec![])],
    )
    .await;
    assert!(matches!(out1, Value::Result(Ok(Some(_)))));

    // Take Sqlite offline — statement is now bound to an
    // unavailable engine.
    router.detach_engine(Engine::Sqlite);

    // Execute again — the compat host should observe the missing
    // Sqlite backend, fail over to DuckDB, and return results.
    let out2 = call(
        &host,
        &state,
        "[method]statement.execute",
        vec![stmt, Value::List(vec![])],
    )
    .await;
    match out2 {
        Value::Result(Ok(Some(inner))) => match *inner {
            Value::Record(_) => {} // query-result — good
            other => panic!("expected record, got {other:?}"),
        },
        other => panic!("expected ok, got {other:?}"),
    }
}

#[tokio::test]
async fn compat_host_prepare_defers_syntax_errors_to_execute() {
    // The compat prepare stashes SQL text + bound engine without
    // an upfront parse (see the note in dispatch_prepare). Syntax
    // errors surface at statement.execute time.
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).unwrap());
    let router = Arc::new(
        Router::new(SchemaRouter::new(Engine::Sqlite)).with_sqlite(backend),
    );
    let host = WasmosSqlCompatHost::new(router);
    let state = Arc::new(Mutex::new(StubCtxState::default()));
    let conn = ok_resource(call(&host, &state, "open", vec![]).await);
    // Prepare succeeds (no compile).
    let stmt = ok_resource(
        call(
            &host,
            &state,
            "[method]connection.prepare",
            vec![conn, Value::String("SELCT bogus".into())],
        )
        .await,
    );
    // Execute surfaces the syntax error.
    let out = call(
        &host,
        &state,
        "[method]statement.execute",
        vec![stmt, Value::List(vec![])],
    )
    .await;
    match out {
        Value::Result(Err(Some(payload))) => match *payload {
            Value::Variant { discriminant, .. } => {
                assert_eq!(discriminant, "syntax");
            }
            other => panic!("expected err variant, got {other:?}"),
        },
        other => panic!("expected err, got {other:?}"),
    }
}

