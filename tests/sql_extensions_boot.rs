//! Slice 9c-2a — integration tests for the WASM-authored DuckDB
//! extension SCAFFOLDING and boot-time discovery walk.
//!
//! Stage 9c-2a intentionally does NOT load or invoke any real wasm
//! component — the demo `.wasm` build lands in Stage 9c-2c. These
//! tests exercise the surface that Stage will ride on:
//!
//! - `SqlService::with_extensions(vec![])` boots clean and the
//!   existing catalog projections still respond to SELECT.
//! - `SqlService::with_extensions(vec![one_placeholder_ext])` runs
//!   the install-once stub, tracks the extension in the service, and
//!   still keeps SELECT working.
//! - `WASMOS_SQL_EXTENSIONS_PATH` env-var discovery lands entries as
//!   `sql.extensions.discovered` boot events, visible via
//!   `SELECT * FROM "wasmos.system.events.boot_events"`.
//!
//! Env-mutating tests take a per-file mutex to serialize concurrent
//! test runs, following the shape `tests/bootstrap_discovery.rs`
//! established for CONFIG_PROVIDER_ENV_VAR.

use std::path::PathBuf;

use wasmos_runtime::bootstrap::{init, SystemState};
use wasmos_runtime::projections::Value;
use wasmos_runtime::sql::SqlService;
use wasmos_runtime::sql_extensions::{
    ExtensionConfig, ExtensionInstance, EXTENSIONS_ENV_VAR,
};

// ---------------------------------------------------------------------
// Env-var serialization — same pattern as tests/bootstrap_discovery.rs.
// ---------------------------------------------------------------------

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_env<F, R>(key: &str, val: Option<&str>, f: F) -> R
where
    F: FnOnce() -> R,
{
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var(key).ok();
    // SAFETY: env mutation is inherently unsafe in a multi-threaded
    // process; the mutex above serializes with sibling tests here.
    match val {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
    let out = f();
    match prev {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
    out
}

fn init_with_env(env_value: Option<&str>) -> wasmos_runtime::bootstrap::System {
    with_env(EXTENSIONS_ENV_VAR, env_value, || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(init()).expect("init")
    })
}

fn write_stub_wasm(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(name);
    // Placeholder bytes — Stage 9c-2a doesn't parse them; Stage 9c-2b
    // will start rejecting non-components at `load_component`.
    std::fs::write(&path, b"\x00asm\x01\x00\x00\x00placeholder-for-9c-2a").unwrap();
    path
}

// ---------------------------------------------------------------------
// 1. Empty extension set still boots + still runs SELECT.
// ---------------------------------------------------------------------

#[test]
fn boot_with_empty_extensions_smoke() {
    // The empty-set path is the recovery-mode contract + the default
    // "no operator config" contract. Both funnel through
    // `SqlService::with_extensions(vec![])`.
    let svc = SqlService::with_extensions(Vec::new()).expect("open sql service");
    assert_eq!(svc.extensions_len(), 0);
    // The existing DuckDB engine still answers a scalar-expression
    // SELECT — proves `with_extensions(vec![])` didn't accidentally
    // interfere with the base engine open.
    let out = svc.execute("SELECT 1 + 1 AS n").expect("select 1+1");
    assert_eq!(out.column_names, vec!["n"]);
    // DuckDB integer arithmetic surfaces as an S32 through
    // duckdb_to_value's `Int` arm.
    assert!(
        matches!(&out.rows[0][0], Value::S32(2) | Value::S64(2)),
        "expected 2, got {:?}",
        out.rows[0][0]
    );
}

// ---------------------------------------------------------------------
// 2. Non-empty extension set runs the stub install exactly once.
// ---------------------------------------------------------------------

#[test]
fn boot_with_one_placeholder_extension_tracks_it() {
    let ext_path = write_stub_wasm("wasmos-9c2a-boot-one.wasm");
    let inst = ExtensionInstance::load(&ext_path, ExtensionConfig::default())
        .expect("load placeholder");
    let svc = SqlService::with_extensions(vec![inst]).expect("open sql service");
    let _ = std::fs::remove_file(&ext_path);

    assert_eq!(svc.extensions_len(), 1);
    let names: Vec<String> = svc.extensions().map(|e| e.name().to_string()).collect();
    assert_eq!(names, vec!["wasmos-9c2a-boot-one"]);

    // Re-invoking install_extensions() manually is a no-op — the
    // Once guard held at the tail of with_extensions() has already
    // fired.
    svc.install_extensions().expect("re-install is a no-op");

    // Base engine still functions after the (stubbed) install pass.
    let out = svc.execute("SELECT 42 AS x").expect("select 42");
    assert!(matches!(&out.rows[0][0], Value::S32(42) | Value::S64(42)));
}

#[test]
fn register_extension_and_install_lands_the_same_way() {
    let ext_path = write_stub_wasm("wasmos-9c2a-register.wasm");
    let inst = ExtensionInstance::load(&ext_path, ExtensionConfig::default())
        .expect("load placeholder");
    let mut svc = SqlService::new().expect("open sql service");
    svc.register_extension(inst);
    assert_eq!(svc.extensions_len(), 1);
    svc.install_extensions().expect("install stub");
    let _ = std::fs::remove_file(&ext_path);
}

// ---------------------------------------------------------------------
// 3. End-to-end boot: env-var → discovered → surfaced in
//    wasmos.system.events.boot_events.
// ---------------------------------------------------------------------

#[test]
fn boot_event_emitted_when_no_extensions_configured() {
    // No env var — expect the discovery event to fire with
    // loaded=0 failed=0.
    let system = init_with_env(None);
    assert_eq!(system.state(), SystemState::Ready);
    let out = system
        .sql()
        .execute(
            "SELECT phase, event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'sql.extensions.discovered'",
        )
        .expect("select boot_events");
    assert_eq!(out.rows.len(), 1, "expected one discovered event");
    let msg = match &out.rows[0][2] {
        Value::String(s) => s.clone(),
        _ => panic!("message column must be string"),
    };
    assert!(msg.contains("loaded=0"), "message was: {msg}");
    assert!(msg.contains("failed=0"), "message was: {msg}");
}

#[test]
fn boot_event_records_env_path_discovered_extension() {
    let ext_path = write_stub_wasm("wasmos-9c2a-boot-event.wasm");
    let path_str = ext_path.to_string_lossy().into_owned();
    let system = init_with_env(Some(&path_str));
    let _ = std::fs::remove_file(&ext_path);
    assert_eq!(system.state(), SystemState::Ready);

    let out = system
        .sql()
        .execute(
            "SELECT phase, event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'sql.extensions.discovered'",
        )
        .expect("select boot_events");
    assert_eq!(out.rows.len(), 1);
    let msg = match &out.rows[0][2] {
        Value::String(s) => s.clone(),
        _ => panic!("message column must be string"),
    };
    assert!(msg.contains("loaded=1"), "message was: {msg}");
    assert!(
        msg.contains("wasmos-9c2a-boot-event.wasm"),
        "message did not include the path: {msg}",
    );
}

#[test]
fn boot_event_records_missing_env_path_as_discovery_failure() {
    let missing = "/definitely/not/a/wasm/wasmos-9c2a-missing.wasm";
    let system = init_with_env(Some(missing));
    assert_eq!(system.state(), SystemState::Ready);

    let out = system
        .sql()
        .execute(
            "SELECT event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code LIKE 'sql.extensions.%'",
        )
        .expect("select boot_events");
    // Expect at least two entries: the aggregate 'discovered' event
    // (loaded=0 failed=1) and a per-failure 'discovery_failed' event.
    assert!(
        out.rows.len() >= 2,
        "expected >=2 sql.extensions.* events, got {}",
        out.rows.len(),
    );
    let events: Vec<(String, String)> = out
        .rows
        .iter()
        .map(|r| {
            let code = match &r[0] {
                Value::String(s) => s.clone(),
                _ => panic!("event_code must be string"),
            };
            let msg = match &r[1] {
                Value::String(s) => s.clone(),
                _ => panic!("message must be string"),
            };
            (code, msg)
        })
        .collect();
    assert!(events.iter().any(|(c, m)| c == "sql.extensions.discovered"
        && m.contains("failed=1")));
    assert!(events
        .iter()
        .any(|(c, m)| c == "sql.extensions.discovery_failed" && m.contains(missing)));
}
