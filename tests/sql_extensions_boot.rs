//! Slice 9c-2a/b — integration tests for the WASM-authored DuckDB
//! extension SCAFFOLDING and boot-time discovery walk.
//!
//! Stage 9c-2a/b intentionally do NOT load or invoke any real wasm
//! component — the demo `.wasm` build lands in Stage 9c-2c. These
//! tests exercise the surface that stage will ride on:
//!
//! - `SqlService::with_extensions(vec![])` boots clean and the
//!   existing catalog projections still respond to SELECT.
//! - `SqlService::with_extensions(vec![one_placeholder_ext])` runs
//!   the install-once stub, tracks the extension in the service, and
//!   still keeps SELECT working.
//! - `WASMOS_SQL_EXTENSIONS_PATH` env-var discovery lands entries as
//!   `sql.extensions.discovered` boot events, visible via
//!   `SELECT * FROM "wasmos.system.events.boot_events"`.
//! - Stage 9c-2b: the configuration-provider JSON body's
//!   `sql_extensions[]` array parses into `SqlExtensionSpec`s, each
//!   `spec.config` map flows through
//!   `ExtensionInstance::load(path, ExtensionConfig{config_map, …})`
//!   into `SqlHostServices::get_string` end-to-end.
//! - Stage 9c-2b: the `sql.extensions.discovered` boot event carries
//!   a `config_keys=N` payload aggregating configured keys across
//!   loaded extensions.
//!
//! Env-mutating tests take a per-file mutex to serialize concurrent
//! test runs, following the shape `tests/bootstrap_discovery.rs`
//! established for CONFIG_PROVIDER_ENV_VAR.

// std::env::{set,remove}_var (2024-edition unsafe wrappers) for env
// setup. See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

use std::path::PathBuf;

use wasmos_runtime::bootstrap::{init, SystemState};
use wasmos_runtime::configuration::BootContext;
use wasmos_runtime::projections::Value;
use wasmos_runtime::sql::SqlService;
use wasmos_runtime::sql_extensions::{
    discover_sql_extensions, parse_sql_extensions_from_body, ConfigError,
    ConfigValue, DiscoveredExtension, ExtensionConfig, ExtensionInstance,
    ExtensionServices, SqlExtensionSpec, EXTENSIONS_ENV_VAR,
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
    // Phase 4.3.a: SqlService now holds `Vec<Arc<dyn SqlExtensionLifecycle>>`
    // (wasmos-sql's portable trait); ExtensionInstance impls it.
    let svc = SqlService::with_extensions(vec![
        std::sync::Arc::new(inst) as std::sync::Arc<dyn wasmos_sql::SqlExtensionLifecycle>,
    ])
    .expect("open sql service");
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
    // Phase 4.3.a: register_extension takes Arc<dyn SqlExtensionLifecycle>.
    svc.register_extension(
        std::sync::Arc::new(inst) as std::sync::Arc<dyn wasmos_sql::SqlExtensionLifecycle>,
    );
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

// ---------------------------------------------------------------------
// 4. Stage 9c-2b — configuration-provider → ExtensionInstance load →
//    SqlHostServices getter, end-to-end.
// ---------------------------------------------------------------------

fn probe_ctx() -> BootContext {
    BootContext {
        system_id: "sys-9c2b-integration".into(),
        environment_hints: Vec::new(),
    }
}

#[test]
fn config_provider_body_flows_into_sqlhostservices_getters() {
    // The whole 9c-2b acceptance test in one function:
    //
    //   1. Build a configuration-provider-shaped JSON body with a
    //      sql_extensions[] entry naming a real .wasm on disk and
    //      declaring both a string config value and a typed one.
    //   2. Parse it via `parse_sql_extensions_from_body` — same call
    //      bootstrap::init() makes at phase-6a.
    //   3. Feed the specs to `discover_sql_extensions(ctx, &specs)`
    //      — same call bootstrap::init() makes.
    //   4. Grab the loaded ExtensionInstance, call `.services()` to
    //      materialize the SqlHostServices sink Stage 9c-2c will
    //      hand to wasmtime.
    //   5. Assert `get_string`, `get_bool`, `get_i64` all return the
    //      values the config-provider declared, proving the config
    //      flowed through every layer.
    //
    // Guards against regressions where any layer silently drops the
    // config map (the whole point of Stage 9c-2b).
    let path = write_stub_wasm("wasmos-9c2b-integration.wasm");
    let path_str = path.to_string_lossy().into_owned();
    // JSON-escape the path (Unix paths have no special chars, but
    // guard against Windows backslashes if the test ever runs there).
    let escaped_path = path_str.replace('\\', "\\\\");
    let body = format!(
        r#"{{
            "metadata": {{"profile":"default"}},
            "sql_extensions": [{{
                "name": "integration-ext",
                "path": "{escaped_path}",
                "config": {{
                    "greeting": "hello-9c2b",
                    "strict": true,
                    "max_len": 1024,
                    "hosts": "a,b,c"
                }}
            }}]
        }}"#,
    );
    let specs = parse_sql_extensions_from_body(body.as_bytes(), "application/json");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "integration-ext");
    assert_eq!(specs[0].config.len(), 4);

    let discovered = with_env(EXTENSIONS_ENV_VAR, None, || {
        discover_sql_extensions(&probe_ctx(), &specs)
    });
    let _ = std::fs::remove_file(&path);
    assert_eq!(discovered.len(), 1);
    let inst = match &discovered[0] {
        DiscoveredExtension::Loaded(i) => i,
        other => panic!("expected Loaded, got {other:?}"),
    };
    // Name from the spec, NOT derived from the file stem.
    assert_eq!(inst.name(), "integration-ext");
    assert_eq!(inst.config().key_count(), 4);

    // Materialize the sink Stage 9c-2c will hand wasmtime — every
    // getter must see the config-provider-supplied value.
    let mut svc = inst.services();
    assert_eq!(
        svc.get_string("greeting").expect("get_string"),
        Some("hello-9c2b".to_string()),
    );
    assert_eq!(
        svc.get_bool("strict").expect("get_bool"),
        Some(true),
    );
    assert_eq!(
        svc.get_i64("max_len").expect("get_i64"),
        Some(1024),
    );
    assert_eq!(
        svc.get_string_list("hosts").expect("get_string_list"),
        Some(vec!["a".to_string(), "b".to_string(), "c".to_string()]),
    );
    // list_keys returns sorted keys.
    assert_eq!(
        svc.list_keys(None).expect("list_keys"),
        vec!["greeting", "hosts", "max_len", "strict"],
    );
    // Unknown key → Ok(None), not an error.
    assert_eq!(svc.get_string("no-such-key").expect("get_string"), None);
}

#[test]
fn boot_event_records_config_keys_from_env_slot_as_zero() {
    // Stage 9c-2b payload contract: `config_keys=N` counts across
    // every loaded extension. An env-var-only boot lands 0 keys
    // because the env-var shape has no key/value expression.
    let ext_path = write_stub_wasm("wasmos-9c2b-boot-event-cfgkeys.wasm");
    let path_str = ext_path.to_string_lossy().into_owned();
    let system = init_with_env(Some(&path_str));
    let _ = std::fs::remove_file(&ext_path);
    assert_eq!(system.state(), SystemState::Ready);

    let out = system
        .sql()
        .execute(
            "SELECT message FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'sql.extensions.discovered'",
        )
        .expect("select boot_events");
    assert_eq!(out.rows.len(), 1);
    let msg = match &out.rows[0][0] {
        Value::String(s) => s.clone(),
        _ => panic!("message column must be string"),
    };
    assert!(msg.contains("loaded=1"), "message was: {msg}");
    assert!(
        msg.contains("config_keys=0"),
        "expected config_keys=0 in env-var-only boot; message was: {msg}",
    );
}

// ---------------------------------------------------------------------
// 5. Stage 9c-3 Part B — mixed typed + string cells end-to-end. Proves
//    the JSON parser types each cell at load time, `SqlHostServices`
//    pattern-matches typed cells directly, `ConfigValue::String` cells
//    still parse-on-fallback for env-var-shaped inputs, and asking for
//    the wrong type on a typed cell surfaces TypeMismatch.
// ---------------------------------------------------------------------

#[test]
fn typed_config_values_flow_end_to_end_through_services() {
    let path = write_stub_wasm("wasmos-9c3-typed-integration.wasm");
    let path_str = path.to_string_lossy().into_owned();
    let escaped_path = path_str.replace('\\', "\\\\");
    // JSON mixes: a typed bool, a typed integer, a typed string, and
    // a typed list. Nothing here is a string-encoded number/bool —
    // every cell is a distinct JSON type that must land as the
    // matching ConfigValue variant.
    let body = format!(
        r#"{{
            "metadata": {{"profile":"default"}},
            "sql_extensions": [{{
                "name": "typed-ext",
                "path": "{escaped_path}",
                "config": {{
                    "strict": true,
                    "port": 5432,
                    "greeting": "hi",
                    "hosts": ["a","b","c"]
                }}
            }}]
        }}"#,
    );
    let specs = parse_sql_extensions_from_body(body.as_bytes(), "application/json");
    assert_eq!(specs.len(), 1);
    // The spec map already carries typed variants — we don't need to
    // wait for the sink to prove parse-at-load fired.
    assert_eq!(
        specs[0].config.get("strict"),
        Some(&ConfigValue::Bool(true)),
    );
    assert_eq!(
        specs[0].config.get("port"),
        Some(&ConfigValue::I64(5432)),
    );
    assert_eq!(
        specs[0].config.get("hosts"),
        Some(&ConfigValue::List(vec!["a".into(), "b".into(), "c".into()])),
    );

    let discovered = with_env(EXTENSIONS_ENV_VAR, None, || {
        discover_sql_extensions(&probe_ctx(), &specs)
    });
    let _ = std::fs::remove_file(&path);
    assert_eq!(discovered.len(), 1);
    let inst = match &discovered[0] {
        DiscoveredExtension::Loaded(i) => i,
        other => panic!("expected Loaded, got {other:?}"),
    };
    let mut svc = inst.services();
    // Typed getters short-circuit the parse pass and hit the variant.
    assert_eq!(svc.get_bool("strict").expect("bool"), Some(true));
    assert_eq!(svc.get_i64("port").expect("i64"), Some(5432));
    assert_eq!(
        svc.get_string("greeting").expect("string"),
        Some("hi".to_string()),
    );
    assert_eq!(
        svc.get_string_list("hosts").expect("list"),
        Some(vec!["a".into(), "b".into(), "c".into()]),
    );

    // Asking for the wrong type on a typed cell surfaces
    // TypeMismatch — no silent stringification of the integer.
    assert!(matches!(
        svc.get_string("port"),
        Err(ConfigError::TypeMismatch(_)),
    ));
    assert!(matches!(
        svc.get_i64("strict"),
        Err(ConfigError::TypeMismatch(_)),
    ));
}

#[test]
fn discover_walk_totals_config_keys_across_loaded_extensions() {
    // Prove the aggregate `config_keys=N` really sums across the
    // full loaded set — two extensions with 2 + 3 keys → 5 total.
    let a = write_stub_wasm("wasmos-9c2b-agg-a.wasm");
    let b = write_stub_wasm("wasmos-9c2b-agg-b.wasm");
    let mut cfg_a = std::collections::HashMap::new();
    cfg_a.insert("k1".to_string(), ConfigValue::String("v1".to_string()));
    cfg_a.insert("k2".to_string(), ConfigValue::String("v2".to_string()));
    let mut cfg_b = std::collections::HashMap::new();
    cfg_b.insert("j1".to_string(), ConfigValue::String("w1".to_string()));
    cfg_b.insert("j2".to_string(), ConfigValue::String("w2".to_string()));
    cfg_b.insert("j3".to_string(), ConfigValue::String("w3".to_string()));
    let specs = vec![
        SqlExtensionSpec {
            name: "ext-a".into(),
            path: a.clone(),
            config: cfg_a,
        },
        SqlExtensionSpec {
            name: "ext-b".into(),
            path: b.clone(),
            config: cfg_b,
        },
    ];
    let discovered = with_env(EXTENSIONS_ENV_VAR, None, || {
        discover_sql_extensions(&probe_ctx(), &specs)
    });
    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
    assert_eq!(discovered.len(), 2);
    let total: usize = discovered
        .iter()
        .map(|d| match d {
            DiscoveredExtension::Loaded(inst) => inst.config().key_count(),
            DiscoveredExtension::Failed { .. } => 0,
        })
        .sum();
    assert_eq!(total, 5);
}
