//! F5 integration — env-driven platform-crate discovery from the
//! daemon boot flow.
//!
//! The test drives [`wasmos_daemon::platform::discover_platform_providers`]
//! directly with different env shapes. That's cheaper than spinning
//! the full `bootstrap::init` runtime (which the sibling
//! `tests/audit.rs` + `tests/procedures.rs` files already exercise) and
//! it isolates the assertion to the observable F5 axis: "given env X,
//! did the two platform crates emit the row set I expected?".
//!
//! ## Env serialization
//!
//! Every test in this file mutates process env vars and must run
//! sequentially — cargo's parallel test harness would otherwise race
//! `WASMOS_CF_R2_BINDING` etc. across siblings. `ENV_LOCK` follows
//! the same `std::sync::Mutex<()>` shape the sibling `tests/audit.rs`
//! uses (see the `ENV_LOCK is grabbed for the whole` note there);
//! poisoning is fatal.

// std::env::{set,remove}_var (2024-edition unsafe wrappers) for env
// setup. See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

use std::sync::Mutex;

use wasmos_daemon::platform::discover_platform_providers;
use wasmos_platform_cloudflare::{
    DO_BINDING_ENV, DO_PROVIDER_ID, KV_BINDING_ENV, KV_PROVIDER_ID, R2_BINDING_ENV, R2_PROVIDER_ID,
    WORKER_URL_ENV,
};
use wasmos_platform_fly::{
    API_TOKEN_ENV, APP_NAME_ENV, FLY_API_TOKEN_ENV, FLY_APP_NAME_ENV, MACHINES_PROVIDER_ID,
    VOLUMES_ENV, VOLUME_PROVIDER_ID,
};

/// Serialize every env-var-mutating test in this file so cargo's
/// parallel harness doesn't race them. Same shape as
/// `tests/audit.rs::ENV_LOCK`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Snapshot every env var this file touches so a test that panics
/// mid-mutation still restores the pre-test env for its siblings.
struct EnvSnapshot {
    entries: Vec<(&'static str, Option<String>)>,
}

impl EnvSnapshot {
    fn capture(vars: &[&'static str]) -> Self {
        let entries = vars.iter().map(|v| (*v, std::env::var(v).ok())).collect();
        Self { entries }
    }
}

impl Drop for EnvSnapshot {
    fn drop(&mut self) {
        for (var, previous) in &self.entries {
            // SAFETY: guarded by ENV_LOCK — no sibling test in this
            // file mutates these vars while we hold the mutex.
            unsafe {
                match previous {
                    Some(v) => std::env::set_var(var, v),
                    None => std::env::remove_var(var),
                }
            }
        }
    }
}

/// Clear every platform-related env var this file touches so a test
/// starts from a known state regardless of what leaked in from the
/// operator's shell or from CI's env-injection.
fn clear_platform_env() {
    for var in [
        WORKER_URL_ENV,
        R2_BINDING_ENV,
        KV_BINDING_ENV,
        DO_BINDING_ENV,
        API_TOKEN_ENV,
        FLY_API_TOKEN_ENV,
        APP_NAME_ENV,
        FLY_APP_NAME_ENV,
        VOLUMES_ENV,
    ] {
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var(var);
        }
    }
}

const ALL_TOUCHED_VARS: &[&str] = &[
    WORKER_URL_ENV,
    R2_BINDING_ENV,
    KV_BINDING_ENV,
    DO_BINDING_ENV,
    API_TOKEN_ENV,
    FLY_API_TOKEN_ENV,
    APP_NAME_ENV,
    FLY_APP_NAME_ENV,
    VOLUMES_ENV,
];

#[test]
fn no_platform_env_produces_no_platform_rows() {
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();

    let rows = discover_platform_providers();
    assert!(
        rows.is_empty(),
        "no platform env should produce no rows; got {:?}",
        rows.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
    );
}

#[test]
fn cloudflare_worker_url_alone_does_not_emit_rows() {
    // WASMOS_CF_WORKER_URL only describes where to reach the sibling
    // Worker; it does not describe which bindings the operator wired.
    // No R2/KV/DO env → no rows. Matches the `discover_providers_from_env`
    // docstring's rule of emission.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
    }

    let rows = discover_platform_providers();
    assert!(
        rows.is_empty(),
        "worker URL alone should not emit rows; got {:?}",
        rows.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
    );
}

#[test]
fn cloudflare_bindings_produce_platform_cloudflare_rows() {
    // Setting all three CF binding env vars must produce the full
    // trio of `platform-cloudflare-*` rows. Order is stable — R2, KV,
    // DO — per the sibling crate's `discover_providers` doc.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "MY_BUCKET");
        std::env::set_var(KV_BINDING_ENV, "MY_KV");
        std::env::set_var(DO_BINDING_ENV, "MY_DO");
    }

    let rows = discover_platform_providers();
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![R2_PROVIDER_ID, KV_PROVIDER_ID, DO_PROVIDER_ID],
        "expected CF rows in stable order; got {ids:?}",
    );
}

#[test]
fn cloudflare_partial_bindings_produce_partial_rows() {
    // Only R2 wired — only R2 row emitted. Matches the sibling
    // `wasmos-platform-cloudflare` crate's "row per configured
    // binding" rule.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "ONLY_BUCKET");
    }

    let rows = discover_platform_providers();
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![R2_PROVIDER_ID],
        "only R2 should emit; got {ids:?}"
    );
}

#[test]
fn fly_app_and_token_produce_platform_fly_machines_row() {
    // Both env vars must resolve for the machines row to appear.
    // Volumes stay off (no /proc/mounts on macOS, no VOLUMES_ENV set).
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(APP_NAME_ENV, "test-app");
        std::env::set_var(API_TOKEN_ENV, "test-token");
    }

    let rows = discover_platform_providers();
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    // On Linux CI the runner's /proc/mounts may surface entries the
    // Fly volume parser accepts — we scope the assertion to
    // presence-of-machines-row rather than full equality so the test
    // stays portable across dev macOS and Linux CI.
    assert!(
        ids.contains(&MACHINES_PROVIDER_ID),
        "expected platform-fly-machines row; got {ids:?}",
    );
}

#[test]
fn fly_app_token_via_standard_env_fallback_still_produces_machines_row() {
    // Fly's runtime stamps FLY_APP_NAME + FLY_API_TOKEN directly; the
    // sibling `wasmos-platform-fly::resolve_env` falls back to those
    // when the WASMOS_FLY_* aliases are absent. Same row-emission
    // result.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(FLY_APP_NAME_ENV, "test-app");
        std::env::set_var(FLY_API_TOKEN_ENV, "test-token");
    }

    let rows = discover_platform_providers();
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    assert!(
        ids.contains(&MACHINES_PROVIDER_ID),
        "expected platform-fly-machines row via FLY_* fallback; got {ids:?}",
    );
}

#[test]
fn fly_volumes_manifest_produces_volume_rows() {
    // Explicit WASMOS_FLY_VOLUMES manifest wins over /proc/mounts
    // (per `FlyVolumeCatalog::from_env`), so this test is
    // OS-independent.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(VOLUMES_ENV, "state:/var/lib/wasmos");
    }

    let rows = discover_platform_providers();
    let volume_rows: Vec<&str> = rows
        .iter()
        .filter(|p| p.id.as_str() == VOLUME_PROVIDER_ID)
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(
        volume_rows.len(),
        1,
        "expected exactly one volume row from manifest; got {:?}",
        rows.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
    );
}

#[test]
fn combined_cf_and_fly_env_produces_union_of_rows() {
    // Both platform crates fire, both contribute rows. Deterministic
    // order: CF first (R2, KV, DO), then Fly (volumes then machines).
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "MY_BUCKET");
        std::env::set_var(APP_NAME_ENV, "test-app");
        std::env::set_var(API_TOKEN_ENV, "test-token");
        std::env::set_var(VOLUMES_ENV, "state:/var/lib/wasmos");
    }

    let rows = discover_platform_providers();
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    // CF row appears at least once and comes before every Fly row.
    let cf_pos = ids.iter().position(|id| *id == R2_PROVIDER_ID);
    let fly_pos = ids
        .iter()
        .position(|id| *id == MACHINES_PROVIDER_ID || *id == VOLUME_PROVIDER_ID);
    assert!(cf_pos.is_some(), "expected R2 row; got {ids:?}");
    assert!(fly_pos.is_some(), "expected Fly row; got {ids:?}");
    assert!(
        cf_pos.unwrap() < fly_pos.unwrap(),
        "CF rows must come before Fly rows; got {ids:?}",
    );
}

#[test]
fn repeat_calls_are_idempotent_no_row_accumulation() {
    // The daemon may re-enter the boot path during dev iteration; a
    // repeat call must not double-count. Both underlying
    // `discover_providers_from_env` functions are pure over env, so
    // this is a discipline-check.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "MY_BUCKET");
        std::env::set_var(KV_BINDING_ENV, "MY_KV");
    }

    let first = discover_platform_providers();
    let second = discover_platform_providers();
    let third = discover_platform_providers();
    assert_eq!(first.len(), second.len());
    assert_eq!(second.len(), third.len());
    assert_eq!(first.len(), 2, "expected two CF rows across every call");
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_boot_registers_platform_providers_into_runtime_registry() {
    // Task #21 — end-to-end proof of the daemon's F5 wiring:
    // set the CF env vars, boot the runtime via `bootstrap::init`,
    // register the discovered rows via `System::register_providers`
    // (matching what `wasmos_daemon::server::serve` does), then
    // assert both the shared registry and the SQL projection reflect
    // the row set.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "MY_BUCKET");
        std::env::set_var(KV_BINDING_ENV, "MY_KV");
    }

    // Full boot — mirror what `serve` does with the platform
    // discovery + register_providers call.
    let system = wasmos_runtime::bootstrap::init()
        .await
        .expect("bootstrap init must succeed");
    let rows = discover_platform_providers();
    assert!(
        !rows.is_empty(),
        "CF env set → expected discovery to return rows; got {}",
        rows.len(),
    );
    let count = system.register_providers(rows.clone());
    assert_eq!(
        count,
        rows.len(),
        "register_providers must return row count"
    );

    // The runtime registry now holds the CF rows.
    let reg = system.provider_registry();
    let guard = reg.lock().expect("registry mutex");
    assert!(
        guard.len() > 0,
        "provider registry post-count must be > 0; got {}",
        guard.len(),
    );
    assert_eq!(
        guard.len(),
        rows.len(),
        "registry length must match discovered row count exactly",
    );
    drop(guard);

    // Refresh materialization + SELECT via the runtime SqlService —
    // confirms the projection surface is queryable end-to-end.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh must succeed");
    let out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.providers.discovered\"")
        .expect("SELECT COUNT must reach the discovered-providers projection");
    // COUNT(*) returns exactly one row with one S64 column.
    assert_eq!(out.rows.len(), 1);
    match &out.rows[0][0] {
        wasmos_sql_types::Value::S64(n) => assert_eq!(
            *n as usize,
            rows.len(),
            "projected row count must match the discovered row count",
        ),
        other => panic!("expected S64 count, got {other:?}"),
    }
}

#[test]
fn empty_env_values_are_treated_as_unset() {
    // A shell `export WASMOS_CF_R2_BINDING=` yields a set-but-empty
    // env var. The platform crates' `platform_config_from_env` /
    // `resolve_env` must treat these as "not set" — otherwise
    // `Provider::with_configuration("binding", "")` would produce a
    // legal-but-nonsensical row.
    let _guard = ENV_LOCK.lock().expect("ENV_LOCK poisoned");
    let _snapshot = EnvSnapshot::capture(ALL_TOUCHED_VARS);
    clear_platform_env();
    // SAFETY: guarded by ENV_LOCK.
    unsafe {
        std::env::set_var(WORKER_URL_ENV, "http://mock:8787");
        std::env::set_var(R2_BINDING_ENV, "");
        std::env::set_var(KV_BINDING_ENV, "   ");
    }

    let rows = discover_platform_providers();
    assert!(
        rows.is_empty(),
        "blank env values must not emit rows; got {:?}",
        rows.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
    );
}
