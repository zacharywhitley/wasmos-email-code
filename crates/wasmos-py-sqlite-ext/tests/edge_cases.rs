//! Checkpoint D edge-case independent suite.
//!
//! Runs `python/tests/edge_cases.py` inside pylon.wasm and asserts every
//! sub-test line printed to stdout has `"ok": true`. Independent of the
//! 9/9 Sapera release gate: these cases exercise generator correctness
//! properties the acceptance suite does not individually isolate (empty
//! collections, boundary integers, invalid variant tags, missing record
//! fields, lifecycle after close, idempotent close).

use std::path::PathBuf;

use anyhow::Context;
use bytes::Bytes;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, Preopen, Runtime, RuntimeConfig, ServiceRegistry,
    WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;
use wasmos_sqlite::{SqliteConfig, SqliteService};

fn pylon_wasm_path() -> PathBuf {
    PathBuf::from(
        std::env::var_os("WASMOS_PY_SQLITE_PYLON_WASM").unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/py-sqlite-core/wasmos-py-sqlite-core.wasm")
                .into_os_string()
        }),
    )
}

fn test_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("python/tests/edge_cases.py")
}

fn cpython_root() -> PathBuf {
    PathBuf::from("/Users/zacharywhitley/git/sapera/deps/cpython-3.14")
}

fn skip_if_missing(path: &std::path::Path, hint: &str) -> bool {
    if !path.exists() {
        eprintln!("[skip] {} not present — {}", path.display(), hint);
        return true;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_case_suite() {
    let pylon = pylon_wasm_path();
    if skip_if_missing(
        &pylon,
        "pylon.wasm missing — build via `make python-composed PROFILE=default` in ~/git/sapera",
    ) {
        return;
    }
    let script = test_script_path();
    if skip_if_missing(&script, "edge_cases.py missing") {
        return;
    }

    let python_root = script
        .parent()
        .and_then(|p| p.parent())
        .expect("python root path")
        .to_owned();

    let runtime = SelectedRuntime::new(RuntimeConfig::default()).expect("runtime");
    let bytes = Bytes::from(std::fs::read(&pylon).expect("read pylon"));
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes,
                name: Some("pylon".into()),
            },
            Default::default(),
        )
        .await
        .expect("compile pylon");

    let service = SqliteService::open(&SqliteConfig::in_memory())
        .context("open sqlite")
        .expect("sqlite open");
    let registry = ServiceRegistry::new().register(service);

    let (wasi, stdout_cap) = WasiEnvironment::sandboxed()
        .with_preopen(Preopen::read_only(cpython_root(), "/"))
        .with_preopen(Preopen::read_only(python_root.clone(), "/pytests"))
        .with_env(
            "PYTHONPATH",
            "/pytests:/Lib:/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-3.14",
        )
        .with_env("PYTHONDONTWRITEBYTECODE", "1")
        .with_arg("python")
        .with_arg("/pytests/tests/edge_cases.py")
        .with_stdout_capture();
    let (wasi, stderr_cap) = wasi.with_stderr_capture();

    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_services(&registry)
        .expect("bind services");

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .expect("instantiate pylon");

    let _rv = match instance.call_export("wasi:cli/run@0.2.0#run", &[]).await {
        Ok(v) => v,
        Err(e) => {
            let s = format!("{e}");
            if s.contains("wasi exit: 0") || s.contains("exit: 0)") {
                Vec::new()
            } else {
                let stdout = String::from_utf8_lossy(&stdout_cap.lock().unwrap()).to_string();
                let stderr = String::from_utf8_lossy(&stderr_cap.lock().unwrap()).to_string();
                panic!(
                    "edge_cases.py wasi:cli/run#run failed: {s}\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
                );
            }
        }
    };

    let stdout = stdout_cap.lock().unwrap().clone();
    let stderr = stderr_cap.lock().unwrap().clone();
    let stdout_text = String::from_utf8_lossy(&stdout).to_string();
    let stderr_text = String::from_utf8_lossy(&stderr).to_string();

    let mut failures: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for line in stdout_text.lines() {
        let trimmed = line.trim();
        if !(trimmed.starts_with('{') && trimmed.contains("\"ok\"") && trimmed.contains("\"name\""))
        {
            continue;
        }
        let v: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let name = v["name"].as_str().unwrap_or("?").to_string();
        seen.push(name.clone());
        if v["ok"] != serde_json::Value::Bool(true) {
            let detail = v["detail"].as_str().unwrap_or("");
            failures.push(format!("{name}: {detail}"));
        }
    }

    let expected = [
        "empty_params",
        "empty_result_set",
        "boundary_integers",
        "large_list",
        "null_value",
        "string_params",
        "use_after_close",
        "idempotent_close",
        "executemany_sum",
        "invalid_variant_tag",
        "missing_record_field",
        "variant_cleanup_after_mid_conversion_failure",
        "typed_resource_classes_exposed",
        "typed_resource_no_direct_construction",
        "typed_resource_identity_and_methods",
        "typed_resource_idempotent_close",
        "typed_resource_use_after_close",
        "typed_resource_context_manager",
        "typed_resource_cross_type_rejection",
        "typed_resource_ownership_transfer",
        "typed_resource_dealloc_exactly_once",
        "typed_resource_dealloc_skips_closed",
        "typed_resource_many_dealloc_no_leak",
        "typed_resource_int_handle_backcompat",
    ];
    for name in expected.iter() {
        if !seen.iter().any(|s| s == name) {
            failures.push(format!("{name}: NOT REPORTED (test never ran)"));
        }
    }

    if !failures.is_empty() {
        panic!(
            "edge-case failures:\n{}\n--- STDOUT ---\n{stdout_text}\n--- STDERR ---\n{stderr_text}",
            failures.join("\n")
        );
    }

    // Per-sub-test pass line (always printed; cargo shows this
    // under -- --nocapture). Makes individual sub-test results
    // visible to test-log auditing.
    for name in expected.iter() {
        println!("[edge_case_suite] {name}: ok");
    }
    println!("[edge_case_suite] 24/24 sub-tests passed");
}
