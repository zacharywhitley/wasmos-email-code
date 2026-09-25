//! Slice B.7 — the definition-of-done end-to-end evidence for the
//! Phase 5 database-API work (see `docs/design/database-api/plan.md`).
//!
//! Loads a real wasm-component guest that imports
//! `wasmos:sqlite/session@1.0.0` and `wasmos:data/result-set@1.0.0`,
//! wires the [`wasmos_sqlite::SqliteService`] through the ADR-0029
//! v48 adapter, instantiates the guest, calls its exported `run`
//! function, and asserts the returned row count.
//!
//! # The claim this closes
//!
//! Design §33 Phase 2 success criterion — extended to Phase 4 SQLite —
//! reads:
//!
//! > A simple component can be instantiated with a WasmOS service
//! > without application code touching `Store` or `Linker`.
//!
//! This test's harness reaches for `WasmtimeV48Runtime`,
//! `ExecutionContext::with_services`, and the shipped
//! `SqliteService`. There is no `wasmtime::Linker`, no
//! `wasmtime::Store`, no wasmtime-owned type crossing the caller's
//! boundary. Only the adapter package + wasmos-native types.
//!
//! # Skip-if-missing
//!
//! The guest fixture lives in an isolated cargo workspace (see the
//! top-level `Cargo.toml`'s `[workspace].exclude` entry) and is
//! built via `cargo build --release --target wasm32-wasip2` from
//! `crates/wasmos-sqlite/tests/e2e/guest/`. If the produced .wasm
//! is missing, this test emits a `[skip]` diagnostic and returns —
//! same pattern as `runtime/wasmtime/v48/tests/host_resource_creation.rs`.
//!
//! To build the fixture:
//!
//! ```text
//! cd crates/wasmos-sqlite/tests/e2e/guest
//! cargo build --release --target wasm32-wasip2
//! ```

use std::path::PathBuf;

use bytes::Bytes;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, ServiceRegistry, Value,
    WasiEnvironment,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn guest_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/e2e/guest/target/wasm32-wasip2/release/wasmos_sqlite_e2e_guest.wasm")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wasm_guest_runs_sqlite_end_to_end() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!(
            "[skip] {} not present — build with `cd crates/wasmos-sqlite/tests/e2e/guest && \
             cargo build --release --target wasm32-wasip2`",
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
                name: Some("wasmos-sqlite-e2e-guest".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile guest component");

    // Wire the SqliteService — one line of "give this instance the
    // SQLite service" per design invariant §2.4. No wasmtime
    // Linker / Store shape crosses the caller's boundary.
    let registry = ServiceRegistry::new()
        .register(SqliteService::open(&SqliteConfig::in_memory()).expect("open backend"));
    // `WasiEnvironment::sandboxed()` satisfies every `wasi:*` import
    // the guest transitively pulls in; the ServiceRegistry supplies
    // the `wasmos:sqlite/session` + `wasmos:data/result-set` imports.
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .expect("bind services");

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .expect("instantiate");

    let result = instance
        .call_export("run", &[])
        .await
        .expect("call_export succeeds");

    // `run: func() -> result<u64, string>` — expect Ok(3).
    assert_eq!(result.len(), 1);
    match &result[0] {
        Value::Result(Ok(Some(inner))) => match inner.as_ref() {
            Value::U64(n) => assert_eq!(*n, 3, "guest reported {} rows, expected 3", n),
            other => panic!("expected Value::U64, got {other:?}"),
        },
        Value::Result(Err(Some(payload))) => match payload.as_ref() {
            Value::String(msg) => {
                panic!("guest run() returned Err(\"{msg}\") — SQLite dispatch broke")
            }
            other => panic!("expected err(string), got {other:?}"),
        },
        other => panic!("expected result<u64, string>, got {other:?}"),
    }
}
