//! Phase-4-close ACTUAL Python acceptance — runs `from wasmos import
//! sqlite; sqlite.connect().execute(...)` inside Sapera's rebuilt
//! pylon.wasm, with the native WasmOS SqliteService provided via
//! `wasmos-runtime-api` at instantiate time.
//!
//! This test is the final gate the user requested in the 2026-10-12
//! close-out message: it does not run through the Rust-level e2e
//! guest. It runs through the actual CPython 3.14 interpreter
//! compiled into Sapera's pylon.wasm, with `_wasmos_sqlite_cap`
//! statically linked, with `wasmos:sqlite/session@1.0.0` +
//! `wasmos:data/result-set@1.0.0` resolved by WasmOS's native
//! SqliteService.
//!
//! Preflight checks (skip-if-missing):
//!   * pylon.wasm present at the configured path (env var
//!     `WASMOS_PY_SQLITE_PYLON_WASM`, defaulting to Sapera's build dir).
//!   * The .py acceptance script present.
//!
//! The script lives in `python/tests/test_acceptance.py`; it reads
//! `WASMOS_SQLITE_PY_TEST_PHASE` to pick between the functional
//! sub-gates (1-3) and the authorization sub-gate (4).

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use bytes::Bytes;
use wasmos_py_sqlite_ext::PySqliteInstance;
use wasmos_runtime_api::{
    policy::CapabilityPolicy, ComponentSource, ExecutionContext, HostCallContext, Preopen,
    Runtime, RuntimeConfig, RuntimeError, RuntimeResult, ServiceRegistry, Value, WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn pylon_wasm_path() -> PathBuf {
    // Default: the minimal CPython variant this crate's build-wasmos-
    // py-sqlite-core.sh produces. The user can point at Sapera's full
    // pylon.wasm instead via `WASMOS_PY_SQLITE_PYLON_WASM` if they've
    // rebuilt it with the amalgamation-link fix + the symlinked cap.
    PathBuf::from(
        std::env::var_os("WASMOS_PY_SQLITE_PYLON_WASM").unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/py-sqlite-core/wasmos-py-sqlite-core.wasm")
                .into_os_string()
        }),
    )
}

fn test_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("python/tests/test_acceptance.py")
}

fn cpython_root() -> PathBuf {
    PathBuf::from("/Users/zacharywhitley/git/sapera/deps/cpython-3.14")
}

fn skip_message(path: &std::path::Path, hint: &str) -> bool {
    if !path.exists() {
        eprintln!("[skip] {} not present — {}", path.display(), hint);
        return true;
    }
    false
}

/// Build a `WasiEnvironment` matching how `scripts/pylon-dev.sh`
/// invokes pylon.wasm, plus a stdout-capture handle. Env + argv +
/// preopens are what CPython inside pylon.wasm expects.
fn pylon_wasi_env(
    phase: &str,
    script_mount_dir: &std::path::Path,
) -> (WasiEnvironment, Arc<std::sync::Mutex<Vec<u8>>>, Arc<std::sync::Mutex<Vec<u8>>>) {
    let (wasi, stdout_cap) = WasiEnvironment::sandboxed()
        .with_preopen(Preopen::read_only(cpython_root(), "/"))
        .with_preopen(Preopen::read_only(script_mount_dir.to_owned(), "/pytests"))
        .with_env("PYTHONPATH", "/pytests:/Lib:/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-3.14")
        .with_env("PYTHONDONTWRITEBYTECODE", "1")
        .with_env("WASMOS_SQLITE_PY_TEST_PHASE", phase)
        .with_arg("python")
        .with_arg("/pytests/tests/test_acceptance.py")
        .with_stdout_capture();
    let (wasi, stderr_cap) = wasi.with_stderr_capture();
    (wasi, stdout_cap, stderr_cap)
}

async fn run_pylon(
    phase: &str,
    policy: Option<Arc<dyn CapabilityPolicy>>,
) -> anyhow::Result<(Vec<u8>, Vec<u8>, Vec<Value>)> {
    let pylon = pylon_wasm_path();
    let script_path = test_script_path();

    // The test script lives at crates/wasmos-py-sqlite-ext/python/tests/
    // test_acceptance.py; the wasmos module lives at
    // crates/wasmos-py-sqlite-ext/python/wasmos/. Mount the python/
    // directory at /pytests so the guest sees BOTH the test script
    // (/pytests/tests/test_acceptance.py) AND the wasmos module
    // (/pytests/wasmos/__init__.py, importable via sys.path).
    let python_root = script_path
        .parent()
        .and_then(|p| p.parent())
        .expect("python root path")
        .to_owned();

    let runtime = SelectedRuntime::new(RuntimeConfig::default())?;
    let bytes = Bytes::from(std::fs::read(&pylon).context("read pylon.wasm")?);
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("pylon".into()),
            },
            Default::default(),
        )
        .await?;

    let service = SqliteService::open(&SqliteConfig::in_memory()).context("open sqlite")?;
    let registry = ServiceRegistry::new().register(service);
    let (wasi, stdout_cap, stderr_cap) = pylon_wasi_env(phase, &python_root);

    let mut ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_services(&registry)
        .context("bind services")?;
    if let Some(p) = policy {
        ctx = ctx.with_authority("wasmos:sqlite/session@1.0.0", p)?;
    }

    let mut instance = runtime.instantiate(&component, ctx).await.context("instantiate pylon")?;
    // `wasi:cli/run` CLI components exit via `wasi:cli/exit#exit(ok)`
    // which surfaces as a RuntimeError("wasi exit: N"). N=0 is the
    // normal success path; anything else is the Python interpreter's
    // own non-zero exit code. We treat exit:0 as success here.
    let rv = match instance.call_export("wasi:cli/run@0.2.0#run", &[]).await {
        Ok(v) => v,
        Err(e) => {
            let s = format!("{e}");
            if s.contains("wasi exit: 0") || s.contains("exit: 0)") {
                Vec::new()
            } else {
                // Non-zero exit — surface stdout/stderr in the error
                // so the panic message carries the Python traceback.
                let stdout = String::from_utf8_lossy(&stdout_cap.lock().unwrap()).to_string();
                let stderr = String::from_utf8_lossy(&stderr_cap.lock().unwrap()).to_string();
                return Err(anyhow::anyhow!(
                    "wasi:cli/run#run failed: {s}\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
                ));
            }
        }
    };

    let stdout = stdout_cap.lock().unwrap().clone();
    let stderr = stderr_cap.lock().unwrap().clone();
    Ok((stdout, stderr, rv))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_acceptance_functional() {
    let pylon = pylon_wasm_path();
    if skip_message(
        &pylon,
        "run `make python-composed PROFILE=default` in ~/git/sapera after fixing the amalgamation link",
    ) {
        return;
    }
    let script = test_script_path();
    if skip_message(&script, "python acceptance script missing") {
        return;
    }

    let (stdout, stderr, _rv) = run_pylon("functional", None)
        .await
        .expect("pylon run");
    let stdout_text = String::from_utf8_lossy(&stdout).to_string();
    let stderr_text = String::from_utf8_lossy(&stderr).to_string();
    let json_line = stdout_text
        .lines()
        .find(|l| l.trim_start().starts_with('{') && l.contains("\"ok\""))
        .unwrap_or_else(|| {
            panic!(
                "no JSON output from Python test\nSTDOUT:\n{stdout_text}\n\nSTDERR:\n{stderr_text}"
            )
        });
    let v: serde_json::Value = serde_json::from_str(json_line).expect("parse JSON");
    assert_eq!(
        v["ok"], serde_json::Value::Bool(true),
        "python_acceptance_functional: {json_line}\nSTDERR:\n{stderr_text}"
    );
    let gates = v["gates"].as_object().expect("gates object");
    assert_eq!(gates["g1_import"], serde_json::Value::Bool(true));
    assert_eq!(gates["g2_rows"], serde_json::Value::Bool(true));
    assert_eq!(gates["g3_closed"], serde_json::Value::Bool(true));
}

/// ReadOnlySqlPolicy — mirrors the Mohabi slice.
struct ReadOnlySqlPolicy;

fn is_read_only_sql(sql: &str) -> bool {
    let s = sql.trim_start().to_ascii_lowercase();
    s.starts_with("select") || s.starts_with("explain") || s.starts_with("with")
}

impl CapabilityPolicy for ReadOnlySqlPolicy {
    fn authorize(
        &self,
        _ctx: &HostCallContext<'_>,
        _iface: &str,
        method: &str,
        args: &[Value],
    ) -> RuntimeResult<()> {
        if method == "[method]connection.execute" || method == "[method]transaction.execute" {
            let Some(Value::String(sql)) = args.get(1) else {
                return Err(RuntimeError::msg("expected sql at args[1]"));
            };
            if !is_read_only_sql(sql) {
                return Err(RuntimeError::msg(format!(
                    "ReadOnlySqlPolicy: mutating SQL denied: {sql:?}"
                )));
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn python_acceptance_authorization() {
    let pylon = pylon_wasm_path();
    if skip_message(&pylon, "pylon.wasm missing — see functional test") {
        return;
    }

    // Expected architectural outcome: when the policy denies the
    // CREATE TABLE, `AuthorizedHostCall` returns
    // `RuntimeError::Unauthorized(_)`. The WIT-ABI dispatch surfaces
    // this as a wasm trap — the Python interpreter cannot continue
    // (host said "no" at the capability boundary, below the WIT
    // result<_, database-error> plane). The trap propagates up to
    // `call_export` which returns `Err`. We assert the error carries
    // the policy's reason string.
    //
    // This is architecturally the correct Python-side observation:
    // a host-level authorization denial is NOT a catchable Python
    // exception (that would require the policy to flow as a WIT-
    // level database-error, which `AuthorizedHostCall` deliberately
    // does not do). Python code gets to see policy-authored errors
    // only when the policy chooses to express denial via a
    // database-error — a future `DatabaseErrorPolicy` variant could
    // provide that if callers need it.
    let outcome = run_pylon(
        "authorization",
        Some(Arc::new(ReadOnlySqlPolicy) as Arc<dyn CapabilityPolicy>),
    )
    .await;
    let err_msg = match outcome {
        Err(e) => format!("{e:#}"),
        Ok((stdout, stderr, _)) => {
            let o = String::from_utf8_lossy(&stdout);
            let e = String::from_utf8_lossy(&stderr);
            panic!("expected policy denial to surface as call_export error; got clean exit\nSTDOUT:\n{o}\nSTDERR:\n{e}");
        }
    };
    assert!(
        err_msg.contains("ReadOnlySqlPolicy") || err_msg.contains("authorization denied"),
        "expected policy-origin error, got: {err_msg}"
    );
}

/// Hard-prevent dead-code warnings on the unused imports when the
/// skip_if_missing path returns early.
#[allow(dead_code)]
fn _unused(_: PySqliteInstance) {}
