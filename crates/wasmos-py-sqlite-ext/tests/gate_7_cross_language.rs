//! Phase 4 Gate 7 — CAPSTONE: Sapera and Mohabi against the SAME
//! WasmOS SqliteService + database.
//!
//! Approach: file-backed SqliteService shared across both runtimes.
//! 1. This test, via `PySqliteHost`, loads the e2e guest (which is
//!    shaped like what the full Sapera `pylon.wasm` will look like
//!    once rebuilt — same WIT world, same import contract). It
//!    CREATEs a table and INSERTs 10, 20, 30.
//! 2. The test spawns a Node subprocess running
//!    `mohabi-gate7-select-only.mjs`. That subprocess uses the SAME
//!    `mohabi-sqlite-bridge` binary from the Mohabi slice, now with
//!    the `--db-file` flag pointing at the SAME file. A fresh
//!    SqliteService inside the bridge opens that file, so both
//!    runtimes observe one database.
//! 3. Mohabi JS runs SELECT and reports the rows it sees. The test
//!    asserts `[10, 20, 30]`.
//!
//! What this proves:
//!   * One WasmOS `SqliteService` can serve more than one language
//!     runtime through a single WIT contract.
//!   * Data inserted by one runtime is visible to another in the
//!     same database.
//!   * No shared Rust state between the two runtimes beyond the
//!     SQLite file — the WIT boundary is the only coupling.
//!
//! Coverage qualification (recorded in the project memory):
//!   * This test proves "same database"; the two SqliteService
//!     Rust-struct instances share state through the file, not
//!     through an Arc. A stricter in-process "same service
//!     instance" test (both runtimes bound to one `Arc<dyn Service>`)
//!     is a follow-on arc: it requires moving the Mohabi dispatch
//!     path into this process.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;
use wasmos_py_sqlite_ext::PySqliteHost;
use wasmos_runtime_api::Value;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn guest_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasmos-sqlite/tests/e2e/guest/target/wasm32-wasip2/release/wasmos_sqlite_e2e_guest.wasm")
}

fn mohabi_root() -> PathBuf {
    PathBuf::from("/Users/zacharywhitley/git/mohabi-wasm/browser-shim-host")
}

fn gate7_js_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-demo/mohabi-gate7-select-only.mjs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_7_sapera_shaped_then_mohabi_see_same_rows() {
    // ------------------------------------------------------------------
    // Preflight: all moving parts available?
    // ------------------------------------------------------------------
    let guest = guest_wasm_path();
    let gate7_js = gate7_js_path();
    let mroot = mohabi_root();
    let bridge_bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-bridge/target/release/mohabi-sqlite-bridge");
    for (label, present) in [
        ("e2e guest wasm", guest.exists()),
        ("mohabi-gate7 JS", gate7_js.exists()),
        ("mohabi browser-shim-host", mroot.exists()),
        ("mohabi-sqlite-bridge binary", bridge_bin.exists()),
    ] {
        if !present {
            eprintln!("[skip] {label} not present — see test module docs for build commands");
            return;
        }
    }

    // ------------------------------------------------------------------
    // Step 1: file-backed SqliteService. The Sapera-shaped guest and
    // the Mohabi bridge subprocess both point at this file.
    // ------------------------------------------------------------------
    let tmpdir = tempdir_in_scratch();
    let db_path = tmpdir.join("gate7-shared.db");

    // Phase A: Sapera-shaped guest INSERT.
    {
        let service =
            SqliteService::open(&SqliteConfig::file(&db_path)).expect("open file-backed sqlite");
        let host = PySqliteHost::new(service).await.expect("py host");
        let mut inst = host
            .instantiate_from_path(&guest)
            .await
            .expect("instantiate sapera-shaped guest");
        let rv = inst.call_export("run", &[]).await.expect("sapera run");
        match &rv[0] {
            Value::Result(Ok(Some(inner))) => match inner.as_ref() {
                Value::U64(n) => assert_eq!(*n, 3, "sapera-shaped guest expected 3 rows"),
                other => panic!("expected U64, got {other:?}"),
            },
            other => panic!("sapera-shaped guest run() failed: {other:?}"),
        }
        // host + instance drop here; the file persists with CREATE + 10,20,30.
    }

    // ------------------------------------------------------------------
    // Step 2: Mohabi subprocess reads the SAME file.
    // ------------------------------------------------------------------
    let mut cmd = Command::new("node");
    cmd.arg(&gate7_js)
        .arg(&db_path)
        .current_dir(mohabi_root())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn node subprocess");
    let mut stdout = child.stdout.take().expect("child stdout");
    let mut stderr = child.stderr.take().expect("child stderr");

    // 120s hard timeout — Mohabi boot + 1 Node load + SELECT round
    // trips should finish well under this.
    let out = timeout(Duration::from_secs(120), async move {
        let mut stdout_buf = Vec::new();
        let mut stderr_buf = Vec::new();
        let _ = tokio::join!(
            stdout.read_to_end(&mut stdout_buf),
            stderr.read_to_end(&mut stderr_buf),
        );
        let status = child.wait().await.expect("child wait");
        (status, stdout_buf, stderr_buf)
    })
    .await
    .expect("gate 7 timed out");

    let (status, stdout_bytes, stderr_bytes) = out;
    let stdout_text = String::from_utf8_lossy(&stdout_bytes);
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    assert!(
        status.success(),
        "mohabi subprocess failed: status={status:?}\nstdout={stdout_text}\nstderr={stderr_text}"
    );

    // The gate 7 JS writes exactly one JSON line on success:
    //   {"ok":true,"values":[10,20,30]}
    // (plus some wit-js-bindgen diagnostic chatter — ignore those).
    let json_line = stdout_text
        .lines()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!(
            "no JSON line in mohabi output:\nSTDOUT:\n{stdout_text}\nSTDERR:\n{stderr_text}"
        ));
    let parsed: serde_json::Value = serde_json::from_str(json_line).expect("parse JSON");
    assert_eq!(parsed["ok"], serde_json::Value::Bool(true));
    let values = parsed["values"]
        .as_array()
        .expect("values array")
        .iter()
        .map(|v| v.as_i64().expect("i64"))
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        vec![10, 20, 30],
        "Mohabi expected to see rows inserted by Sapera-shaped guest",
    );
}

fn tempdir_in_scratch() -> PathBuf {
    let base = std::env::temp_dir().join(format!("wasmos-gate7-{}", std::process::id()));
    std::fs::create_dir_all(&base).expect("create tmpdir");
    base
}
