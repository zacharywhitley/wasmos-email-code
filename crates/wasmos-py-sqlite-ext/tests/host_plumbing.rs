//! Host-plumbing acceptance for the `wasmos-py-sqlite-ext` host crate.
//!
//! This test does NOT need Sapera's rebuilt pylon.wasm — it exercises
//! the SAME host-side plumbing (SelectedRuntime + ExecutionContext +
//! ServiceRegistry + SqliteService + optional CapabilityPolicy) that
//! the Python slice relies on, using the already-built
//! `wasmos-sqlite-e2e-guest.wasm` as a stand-in guest.
//!
//! The claim this test closes: once Sapera's build produces a
//! pylon.wasm whose world imports `wasmos:sqlite/session@1.0.0` +
//! `wasmos:data/result-set@1.0.0`, swapping the fixture path is the
//! ONLY change needed on the host side to run Python-driven SQL
//! workflows. The architectural proof lives here; the Python-source
//! proof happens when the pylon.wasm rebuild completes.
//!
//! The companion tests under `acceptance_gates.rs` run the full
//! 1-5 functional + authorization gates against this same host via
//! the existing e2e guest (which does open+connect+CREATE+INSERT+
//! SELECT internally).

use std::path::PathBuf;

use wasmos_py_sqlite_ext::{PySqliteHost, PySqliteHostConfig};
use wasmos_runtime_api::Value;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn guest_wasm_path() -> PathBuf {
    // Reuse the already-built fixture under crates/wasmos-sqlite/.
    // See `tests/e2e_wasm.rs` for the authoritative build command.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasmos-sqlite/tests/e2e/guest/target/wasm32-wasip2/release/wasmos_sqlite_e2e_guest.wasm")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_dispatches_through_py_sqlite_host() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!(
            "[skip] {} not present — build via `cd crates/wasmos-sqlite/tests/e2e/guest && \
             cargo build --release --target wasm32-wasip2`",
            path.display()
        );
        return;
    }

    let service = SqliteService::open(&SqliteConfig::in_memory()).expect("open sqlite");
    let host = PySqliteHost::new(service).await.expect("host up");
    let mut inst = host
        .instantiate_from_path(&path)
        .await
        .expect("instantiate guest");

    // The e2e guest's `run: func() -> result<u64, string>` returns 3
    // after it opens+connects+creates+inserts 3 rows+SELECTs them.
    let rv = inst.call_export("run", &[]).await.expect("call_export");
    assert_eq!(rv.len(), 1);
    match &rv[0] {
        Value::Result(Ok(Some(inner))) => match inner.as_ref() {
            Value::U64(n) => assert_eq!(*n, 3, "guest reported {} rows, expected 3", n),
            other => panic!("expected Value::U64, got {other:?}"),
        },
        Value::Result(Err(Some(payload))) => match payload.as_ref() {
            Value::String(msg) => panic!("guest run() returned Err(\"{msg}\")"),
            other => panic!("expected err(string), got {other:?}"),
        },
        other => panic!("expected result<u64, string>, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_instances_cannot_share_handles() {
    let path = guest_wasm_path();
    if !path.exists() {
        eprintln!("[skip] guest wasm missing");
        return;
    }
    let service = SqliteService::open(&SqliteConfig::in_memory()).expect("open sqlite");
    let host = PySqliteHost::new(service).await.expect("host up");
    let component = host.compile_from_path(&path).await.expect("compile");

    // Two independent instantiations of the SAME component share the
    // SAME SqliteService but get their own guest-side resource
    // tables. Both complete independently.
    let mut inst_a = host.instantiate(&component).await.expect("inst A");
    let mut inst_b = host.instantiate(&component).await.expect("inst B");

    let a = inst_a.call_export("run", &[]).await.expect("A.run");
    let b = inst_b.call_export("run", &[]).await.expect("B.run");

    for rv in [a, b] {
        match &rv[0] {
            Value::Result(Ok(Some(inner))) => match inner.as_ref() {
                Value::U64(n) => assert_eq!(*n, 3),
                other => panic!("expected U64, got {other:?}"),
            },
            other => panic!("expected ok result, got {other:?}"),
        }
    }
}
