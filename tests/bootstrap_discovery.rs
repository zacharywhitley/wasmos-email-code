//! Slice-6 tests for the configuration-provider discovery walk and
//! recovery mode.
//!
//! Env-var tests run serially (they mutate the process-global
//! environment); a shared parking_lot Mutex serializes access, and
//! poison-recovery lets one panicking test not cascade into the
//! rest. Each test builds its own single-runtime tokio to avoid
//! nesting under #[tokio::test]'s runtime.

// std::env::{set,remove}_var (2024-edition unsafe wrappers) for env
// setup. See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

use std::path::PathBuf;

use wasmos_runtime::bootstrap::{
    init, DiscoveryAttemptOutcome, SystemState, CONFIG_PROVIDER_ENV_VAR,
};
use wasmos_runtime::projections::Value;

fn built_provider_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("target/wasm32-wasip1/release/guest_config_provider_embedded.wasm");
    p
}

// A shared mutex serializes env-var mutations across tests in this
// file. Poison recovery via `into_inner()` on the guard so a
// panicking earlier test doesn't cascade — the mutex just guards
// serialization, not any invariant that a panic could corrupt.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_env<F, R>(key: &str, val: Option<&str>, f: F) -> R
where
    F: FnOnce() -> R,
{
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var(key).ok();
    // Safety: env mutation is inherently unsafe in a multi-threaded
    // process. The mutex serializes with sibling tests in THIS
    // file, but a parallel test elsewhere reading the same key
    // could observe torn state. In practice CONFIG_PROVIDER_ENV_VAR
    // is only touched here, so this is safe within the invariant we
    // control.
    match val {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
    let out = f();
    // Restore even on panic — the guard drops here on the happy
    // path; a panic in `f()` still unwinds through and unblocks
    // sibling tests (though it leaves the env var stale until the
    // next test overwrites it).
    match prev {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
    out
}

fn init_with_env(env_value: Option<&str>) -> wasmos_runtime::bootstrap::System {
    with_env(CONFIG_PROVIDER_ENV_VAR, env_value, || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(init()).expect("init")
    })
}

// ---------------------------------------------------------------------
// Discovery — env-var slot uses a real componentized provider.
// ---------------------------------------------------------------------

#[test]
fn env_path_provider_wins_when_set_and_valid() {
    let path = built_provider_path();
    if !path.exists() {
        eprintln!(
            "SKIP env_path_provider_wins_when_set_and_valid: \
             {} not found. Build via:\n  \
             cargo component build --release \
             --package guest-config-provider-embedded",
            path.display()
        );
        return;
    }
    let path_str = path.to_string_lossy().into_owned();

    let system = init_with_env(Some(&path_str));

    // First attempt was env-path AND it Selected — no hardcoded
    // default in the record.
    let discovery = system.discovery();
    assert_eq!(discovery.len(), 1);
    assert_eq!(discovery[0].candidate, "env-path");
    assert!(matches!(
        discovery[0].outcome,
        DiscoveryAttemptOutcome::Selected
    ));

    // guest-config-provider-embedded ships with configuration_id =
    // "embedded-default". Matches both the system description and
    // the SQL row.
    assert_eq!(system.description().configuration_id, "embedded-default");
    let out = system
        .sql()
        .execute("SELECT configuration_id FROM \"wasmos.system.info\"")
        .expect("select");
    let sql_id = match &out.rows[0][0] {
        Value::String(s) => s.clone(),
        _ => panic!("string expected"),
    };
    assert_eq!(sql_id, "embedded-default");
    assert!(!system.id().is_empty());
}

#[test]
fn env_path_nonexistent_falls_through_to_hardcoded_default() {
    let missing = "/definitely/does/not/exist/wasmos-config.wasm";
    let system = init_with_env(Some(missing));

    let discovery = system.discovery();
    assert_eq!(discovery.len(), 2);
    assert_eq!(discovery[0].candidate, "env-path");
    assert!(matches!(
        discovery[0].outcome,
        DiscoveryAttemptOutcome::Skipped(_)
    ));
    assert_eq!(discovery[1].candidate, "hardcoded-default");
    assert!(matches!(
        discovery[1].outcome,
        DiscoveryAttemptOutcome::Selected
    ));

    // System still boots Ready — fallback worked.
    assert_eq!(system.state(), SystemState::Ready);
    assert_eq!(system.description().configuration_id, "embedded-default");
    assert!(!system.description().degraded);
}

#[test]
fn env_path_garbage_bytes_falls_through_with_failed_attempt() {
    // Point env-var at a file that exists but isn't a component —
    // resolver rejects with ProviderInstantiate, the walk records
    // Failed and moves on.
    let tmp = std::env::temp_dir();
    let garbage_path = tmp.join("wasmos-slice6-garbage.wasm");
    std::fs::write(&garbage_path, b"\x00asm\x01\x00\x00\x00not-a-component")
        .expect("write garbage");

    let path_str = garbage_path.to_string_lossy().into_owned();
    let system = init_with_env(Some(&path_str));

    let _ = std::fs::remove_file(&garbage_path);

    let discovery = system.discovery();
    assert_eq!(discovery.len(), 2);
    assert_eq!(discovery[0].candidate, "env-path");
    assert!(matches!(
        discovery[0].outcome,
        DiscoveryAttemptOutcome::Failed(_)
    ));
    assert_eq!(discovery[1].candidate, "hardcoded-default");
    assert!(matches!(
        discovery[1].outcome,
        DiscoveryAttemptOutcome::Selected
    ));

    // Fallback still gets us to Ready.
    assert_eq!(system.state(), SystemState::Ready);
}

// ---------------------------------------------------------------------
// Default path — no env var, hardcoded-default wins.
// ---------------------------------------------------------------------

#[test]
fn no_env_var_uses_hardcoded_default_as_first_and_only_attempt() {
    let system = init_with_env(None);

    // Only one attempt — env-path slot skipped entirely because
    // enumerate() didn't include it when the var was unset.
    let discovery = system.discovery();
    assert_eq!(discovery.len(), 1);
    assert_eq!(discovery[0].candidate, "hardcoded-default");
    assert!(matches!(
        discovery[0].outcome,
        DiscoveryAttemptOutcome::Selected
    ));

    assert_eq!(system.state(), SystemState::Ready);
    assert_eq!(system.description().configuration_id, "embedded-default");
    assert_eq!(
        system.description().active_profile.as_deref(),
        Some("default")
    );
}
