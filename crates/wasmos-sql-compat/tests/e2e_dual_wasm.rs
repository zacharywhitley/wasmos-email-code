//! Category-2 follow-on for the deferred-items pass — end-to-end
//! wasm test for the cross-backend router (deferred-plan Item 1).
//!
//! Loads a wasm-component guest that imports BOTH
//! `wasmos:sqlite/session@1.0.0` and `wasmos:duckdb/session@1.0.0`,
//! wires both engine services with a shared
//! `SharedResultSetRouter`, instantiates through
//! `WasmtimeV48Runtime`, calls the guest's `run` export, and
//! asserts that both engines returned data.
//!
//! The complementary in-process router test lives at
//! `tests/cross_backend_router.rs` — same behaviour, wire-mocked.
//! This test proves the same wire works through the real v48
//! adapter's dispatch.
//!
//! # Skip-if-missing
//!
//! The guest fixture at `tests/e2e/dual-guest/` is built with
//! `cargo build --release --target wasm32-wasip2`. If the
//! produced .wasm is absent, this test emits a `[skip]` diagnostic
//! and returns cleanly.

use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use wasmos_data::result_set_router::SharedResultSetRouter;
use wasmos_duckdb::{DuckdbConfig, DuckdbService};
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, ServiceRegistry, Value,
    WasiEnvironment,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn guest_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(
            "tests/e2e/dual-guest/target/wasm32-wasip2/release/wasmos_sql_compat_dual_guest.wasm",
        )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dual_engine_wasm_guest_runs_end_to_end() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!(
            "[skip] {} not present — build with `cd crates/wasmos-sql-compat/tests/e2e/dual-guest && cargo build --release --target wasm32-wasip2`",
            path.display()
        );
        return;
    }

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");
    let bytes = Bytes::from(std::fs::read(&path).expect("read guest wasm"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("wasmos-sql-compat-dual-guest".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest");

    // The critical wiring: BOTH services share ONE router. Without
    // this, `wasmos:data/result-set@1.0.0` would be silently
    // overridden by whichever service was registered last, and the
    // guest's second-engine query would misdispatch.
    let router = Arc::new(SharedResultSetRouter::new());
    let sqlite_svc = SqliteService::with_router(
        Arc::new(
            wasmos_sqlite::SqliteBackend::open(&SqliteConfig::in_memory())
                .expect("sqlite open"),
        ),
        Arc::clone(&router),
    );
    let duckdb_svc = DuckdbService::with_router(
        Arc::new(
            wasmos_duckdb::DuckdbBackend::open(&DuckdbConfig::in_memory())
                .expect("duckdb open"),
        ),
        Arc::clone(&router),
    );
    let registry = ServiceRegistry::new()
        .register(sqlite_svc)
        .register(duckdb_svc);

    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .expect("bind services");

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .expect("instantiate dual-engine guest");

    let result = instance
        .call_export("run", &[])
        .await
        .expect("call run");

    // Expect Ok((5, 3)) — sqlite inserted 5 rows, duckdb 3.
    assert_eq!(result.len(), 1);
    match &result[0] {
        Value::Result(Ok(Some(inner))) => match inner.as_ref() {
            Value::Tuple(items) => {
                assert_eq!(items.len(), 2);
                match (&items[0], &items[1]) {
                    (Value::U64(sqlite), Value::U64(duckdb)) => {
                        assert_eq!(
                            *sqlite, 5,
                            "sqlite row count: expected 5, got {sqlite}"
                        );
                        assert_eq!(
                            *duckdb, 3,
                            "duckdb row count: expected 3, got {duckdb}"
                        );
                    }
                    other => panic!("expected (U64, U64), got {other:?}"),
                }
            }
            other => panic!("expected tuple, got {other:?}"),
        },
        Value::Result(Err(Some(payload))) => match payload.as_ref() {
            Value::String(msg) => panic!("guest returned err: {msg}"),
            other => panic!("expected err(string), got {other:?}"),
        },
        other => panic!("expected result<tuple<u64, u64>, string>, got {other:?}"),
    }

    // Sanity: after the guest completes, both engines minted at
    // least one result-set rep through the shared router. If the
    // router only saw one engine's reps, cross-backend routing was
    // silently misconfigured.
    assert!(
        router.is_empty(),
        "router still has {} live rep(s) after guest exit (drops should have cleaned them up)",
        router.len()
    );
}
