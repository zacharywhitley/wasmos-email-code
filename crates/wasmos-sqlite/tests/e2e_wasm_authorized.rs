//! Authority arc Phase 1 — proves the generic WasmOS
//! `AuthorizedHostCall` decorator enforces a read-only policy at the
//! SHARED `HostCall` boundary, through the existing Rust component
//! guest (`crates/wasmos-sqlite/tests/e2e/guest`).
//!
//! Two tests on the same guest.wasm:
//!
//! | Test                                | Policy        | Expected                               |
//! |-------------------------------------|---------------|----------------------------------------|
//! | `allow_full_read_write`             | AllowAll      | Guest `run` returns `Ok(3)` (3 rows).  |
//! | `deny_write_leaves_db_untouched`    | ReadOnlySql   | Guest `run` returns `Err`; the shared  |
//! |                                     |               | SqliteBackend's state has NO `t` table |
//! |                                     |               | — denial produced no mutation.         |
//!
//! No service code changed. No Mohabi involvement. No native-driver
//! glue. The decorator is installed via the generic
//! `ExecutionContext::with_authority(iface, policy)` path on
//! `wasmos-runtime-api`.

use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use wasmos_runtime_api::{
    policy::CapabilityPolicy, ComponentSource, ExecutionContext, HostCallContext, Runtime,
    RuntimeConfig, RuntimeError, RuntimeResult, ServiceRegistry, Value, WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;
use wasmos_sqlite::{SqliteBackend, SqliteConfig, SqliteService};

const SQLITE_IFACE: &str = "wasmos:sqlite/session@1.0.0";

fn guest_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/e2e/guest/target/wasm32-wasip2/release/wasmos_sqlite_e2e_guest.wasm")
}

// ---- Policies -------------------------------------------------------

/// Allows every call. Used to prove the dispatch path itself is
/// unchanged under a policy that never denies.
struct AllowAll;
impl CapabilityPolicy for AllowAll {
    fn authorize(
        &self,
        _ctx: &HostCallContext<'_>,
        _iface: &str,
        _method: &str,
        _args: &[Value],
    ) -> RuntimeResult<()> {
        Ok(())
    }
}

/// Denies any `connection.execute` / `transaction.execute` /
/// `statement.execute` whose SQL text is not a read.
///
/// Simple-heuristic implementation: the SQL text must start (after
/// trimming whitespace, case-insensitive) with `SELECT` or
/// `EXPLAIN` or `WITH` for a `WITH ... SELECT ...` form. Any other
/// prefix is treated as mutating. Deliberately shallow — real policy
/// authors inject a proper SQL analyzer; the point here is that the
/// decorator SURFACES the args-aware classification without the
/// generic WasmOS layer needing to know SQL.
struct ReadOnlySql;

fn is_read_only_sql(sql: &str) -> bool {
    let s = sql.trim_start().to_ascii_lowercase();
    s.starts_with("select") || s.starts_with("explain") || s.starts_with("with")
}

impl CapabilityPolicy for ReadOnlySql {
    fn authorize(
        &self,
        _ctx: &HostCallContext<'_>,
        _iface: &str,
        method: &str,
        args: &[Value],
    ) -> RuntimeResult<()> {
        match method {
            // Three execute paths (connection, prepared statement,
            // transaction). Each takes an SQL string as arg[0] (or
            // the statement path takes params only, where the SQL
            // was fixed at `prepare` time — see note below).
            "[method]connection.execute" | "[method]transaction.execute" => {
                // WIT resource methods: args[0] is the resource
                // handle (self), args[1] is the SQL string, args[2]
                // is the parameter list. See `wit/deps/wasmos-sqlite/
                // sqlite.wit` `[method]connection.execute`.
                let Some(Value::String(sql)) = args.get(1) else {
                    return Err(RuntimeError::msg(
                        "ReadOnlySql: expected string sql arg at index 1 (after resource self)",
                    ));
                };
                if !is_read_only_sql(sql) {
                    return Err(RuntimeError::msg(format!(
                        "ReadOnlySql: mutating SQL denied: {sql:?}"
                    )));
                }
                Ok(())
            }
            // Prepared statement execute: SQL was fixed at prepare
            // time. For the Phase 1 proof we don't track prepared
            // SQL by resource; we deny every prepared-statement
            // execute (sufficient because the test guest doesn't
            // exercise prepare-based writes — a production policy
            // would either reject `prepare` for mutating SQL at
            // prepare time, or track `(prepared-rep → sql)`).
            "[method]statement.execute" => Err(RuntimeError::msg(
                "ReadOnlySql: statement.execute denied — Phase 1 heuristic",
            )),
            // Everything else (open, connect, prepare, query,
            // next-batch, begin/commit/rollback transaction, resource
            // drops) passes through. Note: begin + commit/rollback
            // of a transaction are allowed because a transaction
            // over read-only operations is itself a read activity;
            // actual writes inside the tx would be denied at their
            // execute() call.
            _ => Ok(()),
        }
    }
}

// ---- Shared setup helpers -------------------------------------------

async fn compile_guest(runtime: &Arc<SelectedRuntime>) -> wasmos_runtime_api::CompiledComponent {
    let bytes = Bytes::from(std::fs::read(guest_wasm_path()).expect("read guest wasm"));
    runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("wasmos-sqlite-e2e-guest-authorized".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest component")
}

// ---- The two tests --------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_full_read_write() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!("[skip] {} not present", path.display());
        return;
    }
    let runtime = Arc::new(SelectedRuntime::new(RuntimeConfig::default()).expect("engine"));
    let component = compile_guest(&runtime).await;

    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).expect("open backend"));

    // Policy allows everything — proves the decorator does NOT
    // break the dispatch path when it never denies.
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .expect("bind services")
        .with_authority(SQLITE_IFACE, Arc::new(AllowAll))
        .expect("install authority");

    let mut instance = runtime.instantiate(&component, ctx).await.expect("instantiate");
    let result = instance
        .call_export("run", &[])
        .await
        .expect("call_export didn't trap");
    // Guest's `run` returns `result<u64, string>`.
    // Shape: Value::Result(Ok(Some(Box<Value::U64(3)>))).
    match result.into_iter().next() {
        Some(Value::Result(Ok(Some(boxed)))) => match *boxed {
            Value::U64(n) => assert_eq!(n, 3, "guest reported wrong row count"),
            other => panic!("expected U64 row count, got {other:?}"),
        },
        other => panic!("expected Ok(Some(U64)), got {other:?}"),
    }
    eprintln!("ALLOW: guest run returned Ok(3) — decorator transparent under AllowAll");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deny_write_leaves_db_untouched() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!("[skip] {} not present", path.display());
        return;
    }
    let runtime = Arc::new(SelectedRuntime::new(RuntimeConfig::default()).expect("engine"));
    let component = compile_guest(&runtime).await;

    // Share one backend between the protected ExecutionContext and
    // a fresh connection used to assert "no mutation occurred".
    let backend = Arc::new(SqliteBackend::open(&SqliteConfig::in_memory()).expect("open backend"));

    let registry = ServiceRegistry::new().register(SqliteService::new(backend.clone()));

    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .expect("bind services")
        .with_authority(SQLITE_IFACE, Arc::new(ReadOnlySql))
        .expect("install authority");

    let mut instance = runtime.instantiate(&component, ctx).await.expect("instantiate");
    let result = instance.call_export("run", &[]).await;

    // Guest hit CREATE TABLE (first write) → ReadOnlySql denied →
    // the guest's `run` returned a `result::Err` carrying the
    // policy's deny message. Shape: Value::Result(Err(Some(String))).
    match result {
        Ok(vals) => match vals.into_iter().next() {
            Some(Value::Result(Err(Some(boxed)))) => match *boxed {
                Value::String(s) => {
                    assert!(
                        s.contains("denied") || s.contains("authorization"),
                        "unexpected deny message: {s}"
                    );
                    eprintln!("DENY (guest-visible error): {s}");
                }
                other => panic!("expected string err, got {other:?}"),
            },
            Some(Value::Result(Ok(_))) => panic!("guest unexpectedly succeeded under ReadOnlySql"),
            other => panic!("expected Result(Err(_)), got {other:?}"),
        },
        Err(e) => eprintln!("DENY (trap/host error): {e}"),
    }

    // No mutation: open a fresh connection via the SAME backend and
    // check sqlite_master directly. If CREATE TABLE had sneaked
    // through, we'd see `t` here.
    let query_result = backend
        .query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name='t'",
            &[],
        )
        .expect("query sqlite_master");
    assert_eq!(
        query_result.row_count(),
        0,
        "ReadOnlySql denial still left a `t` table — authority was bypassed"
    );
    eprintln!("NO MUTATION: sqlite_master has no `t` table — denial produced no provider-side mutation");
}
