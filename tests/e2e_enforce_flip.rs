//! ADR-0011 Slice-S7 end-to-end integration tests for the
//! `capability_authority.enforce = true` flip.
//!
//! Boots `wasmos-runtime` via [`wasmos_runtime::bootstrap::init`]
//! with the enforcement flag on and the audit's genesis-seed grants
//! wired via the fallback env vars
//! (`WASMOS_CAPABILITY_AUTHORITY_ENFORCE=true` and
//! `WASMOS_CAPABILITY_AUTHORITY_GENESIS_JSON=[<Grant>, ...]` — same
//! shape [`wasmos_runtime::capability_authority_boot::parse_genesis_from_env`]
//! parses). Then exercises each boot-wired provider's CALL surface
//! (`wasmos.capabilities.*`, `wasmos.components.*`, `wasmos.scheduler.*`,
//! `wasmos.chronos.*`) to prove:
//!
//! - Success path: with the operator's genesis-seed grants in place,
//!   each surface's representative CALL lands cleanly under enforce=true.
//! - Denial path: without a matching grant (`chronos.create-job` when
//!   only the `read` cap is seeded), the central check returns
//!   [`SqlError::PermissionDenied`] before dispatch.
//! - Intrinsic bypass: `wasmos.system.refresh` short-circuits BEFORE
//!   the central check and still succeeds under enforce=true even
//!   without any grant (H-1 of the S7 audit).
//!
//! # Env-var serialization
//!
//! The two env vars this test reads are process-global. Each test
//! acquires a file-scoped [`std::sync::Mutex`] before mutating them
//! and releases only after [`init`] returns + the assertions run.
//! `serial_test` isn't in the workspace, so a plain mutex + a guard
//! that clears on drop covers both the parallel-test-threads case
//! and the panic-mid-test case.
//!
//! # Principal choice
//!
//! [`wasmos_runtime::sql::SqlService`] pins its default principal to
//! the bare string `"wasmos-runtime"`, which the central check
//! parses as `Principal::Service("wasmos-runtime")` — the well-
//! known bootstrap-paradox principal that
//! [`wasmos_capability_authority::CapabilityAuthority::check`]
//! blanket-permits for anything under `wasmos:capability-authority/`
//! (see [`wasmos_capability_authority::CAP_AUTHORITY_PREFIX`]).
//! Consequently every genesis grant we seed for this principal on
//! caps INSIDE the CA prefix is documentation-only (the paradox is
//! what actually permits the CALL), while grants on caps OUTSIDE
//! the CA prefix (component-manager / scheduler / chronos) are what
//! the central check actually consults.
//!
//! The denial-on-CA-cap test
//! (`capabilities_check_returns_unauthorized_without_read_grant`)
//! therefore CANNOT run through `init()` alone: `wasmos-runtime`
//! always paradox-permits any CA-namespace cap, so a fresh `init()`
//! boot cannot observe a Deny on `wasmos.capabilities.check`. That
//! test constructs a [`SqlService`] directly (mirrors the pattern in
//! `tests/authority_enforce_flip.rs`) so it can call
//! [`SqlService::set_principal`] with a non-runtime identity. See
//! the commit body for the proposed [`wasmos_runtime::bootstrap::System`]
//! helper that would let the whole file go through `init()`.

// std::env::{set,remove}_var (2024-edition unsafe wrappers) for env
// setup. See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

use std::sync::{Mutex, MutexGuard};

use uuid::Uuid;
use wasmos_capability_authority::{
    install, CapabilityAuthority, CapabilityId, GenesisPolicy, Grant, GrantStore,
    Principal, PrincipalKind, SqliteGrantStore,
};
use wasmos_runtime::bootstrap::{init, System, SystemState};
use wasmos_runtime::sql::{SqlError, SqlService};

// ---------------------------------------------------------------------
// Env-var + serialization plumbing
// ---------------------------------------------------------------------

/// Serializes access to the two env vars every test in this file
/// mutates. `#[tokio::test]` runs each test on its own runtime but
/// tests still race across the shared process env; the guard held
/// through the test body prevents one boot from reading another
/// boot's config.
static ENV_LOCK: Mutex<()> = Mutex::new(());

const ENFORCE_ENV: &str = "WASMOS_CAPABILITY_AUTHORITY_ENFORCE";
const GENESIS_ENV: &str = "WASMOS_CAPABILITY_AUTHORITY_GENESIS_JSON";

/// RAII guard that holds the `ENV_LOCK` for the duration of a test
/// and clears both env vars on drop (panic-safe). Setters are
/// helper methods so the mutation site is explicit in each test.
struct EnvGuard {
    // Held for the guard's lifetime; the compiler thinks it's unused
    // but the `Drop` order of struct fields is top-down so this
    // releases AFTER the vars are cleared below.
    _lock: MutexGuard<'static, ()>,
}

impl EnvGuard {
    fn acquire() -> Self {
        // Recover from a poisoned lock (a previous test's panic mid-
        // mutation) — poisoning here would otherwise nuke every
        // subsequent test in the same binary.
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        // Clear on entry too — belt-and-braces against a prior test
        // that somehow bypassed the Drop unset (shouldn't happen,
        // but the cost is a single syscall pair).
        Self::clear();
        Self { _lock: lock }
    }

    fn clear() {
        // std::env::set_var/remove_var are `unsafe` under edition 2024
        // and warn under edition 2021 on recent toolchains. Match
        // the pattern used in `tests/bootstrap_discovery.rs` and
        // `tests/sql_extensions_boot.rs`.
        unsafe {
            std::env::remove_var(ENFORCE_ENV);
            std::env::remove_var(GENESIS_ENV);
        }
    }

    fn set_enforce_on(&self) {
        unsafe {
            std::env::set_var(ENFORCE_ENV, "true");
        }
    }

    fn set_genesis(&self, grants: &[Grant]) {
        let json =
            serde_json::to_string(grants).expect("grants serialize to JSON");
        unsafe {
            std::env::set_var(GENESIS_ENV, json);
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        Self::clear();
    }
}

// ---------------------------------------------------------------------
// Grant + principal helpers
// ---------------------------------------------------------------------

/// Matches `SqlService::new()`'s default principal
/// (`principal: "wasmos-runtime".into()`) after
/// `parse_principal_wire`'s fallback lands on
/// `Principal::Service("wasmos-runtime")`. Every genesis grant this
/// test seeds is keyed on this principal so the boot-time CALLs
/// (which run as the SqlService default) either hit the paradox
/// short-circuit (CA-prefix caps) or find their grant here.
fn runtime_service_principal() -> Principal {
    Principal::new(PrincipalKind::Service, "wasmos-runtime")
}

/// Build a well-formed [`Grant`] for `principal` on `capability`.
/// Constraints are always empty here (the CALL path doesn't yet
/// thread per-invocation constraints through — see
/// `SqlService::check_capability` doc-comment) and no expiry so
/// the grant is unconditional.
fn make_grant(principal: Principal, capability: &str) -> Grant {
    Grant {
        grant_id: Uuid::now_v7(),
        principal,
        capability: CapabilityId::new(capability).expect("well-formed cap"),
        constraints: Vec::new(),
        expires_at: None,
        granted_by: Principal::new(
            PrincipalKind::Boot,
            "configuration://e2e-enforce-flip-test",
        ),
        granted_at: 0,
        revoked_at: None,
        provenance: Some("e2e-enforce-flip-test".into()),
    }
}

/// Full audit-recommended operator seed (docs/design/s7-capability-audit.md
/// §Genesis-seed recommendations). Keyed on `principal` so callers
/// can either seed the wasmos-runtime service principal (the default
/// under which every CALL through `System::sql().execute()` fires)
/// or a bespoke identity when direct SqlService construction sets a
/// non-runtime principal.
fn operator_grants(principal: Principal) -> Vec<Grant> {
    let caps = [
        // capability-authority — paradox-permitted for wasmos-runtime,
        // but seeded here for the audit trail per §Genesis-seed.
        "wasmos:capability-authority/admin",
        "wasmos:capability-authority/read",
        // component-manager — all six actions the operator needs.
        "wasmos:component-manager/read",
        "wasmos:component-manager/load",
        "wasmos:component-manager/unload",
        "wasmos:component-manager/instantiate",
        "wasmos:component-manager/stop",
        "wasmos:component-manager/start",
        // scheduler — admin + read.
        "wasmos:scheduler/admin",
        "wasmos:scheduler/read",
        // chronos — admin + read.
        "wasmos:chronos/admin",
        "wasmos:chronos/read",
    ];
    caps.iter()
        .map(|c| make_grant(principal.clone(), c))
        .collect()
}

/// Boot a `System` under enforce=true with the given genesis grants
/// wired via env-var fallback. Callers must hold an [`EnvGuard`]
/// before invoking so the env-var mutation is serialized.
async fn boot_with_grants(guard: &EnvGuard, grants: &[Grant]) -> System {
    guard.set_genesis(grants);
    guard.set_enforce_on();
    init().await.expect("init must succeed under enforce=true with genesis grants")
}

// ---------------------------------------------------------------------
// Tests — success + denial paths across every boot-wired provider.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn enforce_true_boots_ready_and_flag_is_observably_on() {
    // The primary E2E boot check: enforce=true propagates from the
    // env var, through `load_enforce_flag`, into
    // `SqlService::set_enforce_capabilities(true)`, and the boot
    // still lands in `SystemState::Ready`. If this test fails, every
    // downstream success/denial test in this file is meaningless.
    let guard = EnvGuard::acquire();
    guard.set_enforce_on();
    let system = init().await.expect("init with enforce=true");
    assert_eq!(system.state(), SystemState::Ready, "healthy boot expected");
    assert!(
        system.sql().enforce_capabilities(),
        "enforce flag must observably be on after boot"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn capabilities_check_call_succeeds_with_authority_read_grant() {
    // `wasmos.capabilities.check` requires
    // `wasmos:capability-authority/read`. Under the default
    // wasmos-runtime service principal the paradox short-circuits
    // this cap unconditionally (see file-level doc); the seeded
    // grant is documentation-only per the audit's operator seed. The
    // load-bearing assertion is that the CALL rides through the
    // enforce=true check surface and lands a Rows result — proving
    // the wiring end-to-end from env var → load_enforce_flag →
    // SqlService::enforce_capabilities → central check → provider
    // dispatch → CA `handle_check` → Rows(bool).
    let guard = EnvGuard::acquire();
    let grants = operator_grants(runtime_service_principal());
    let system = boot_with_grants(&guard, &grants).await;

    let out = system
        .sql()
        .execute(
            "CALL wasmos.capabilities.check('user:alice', \
             'wasmos:component-manager/read', '')",
        )
        .expect("check must permit under enforce=true (paradox + seed grant)");
    // handle_check always returns exactly one boolean row.
    assert_eq!(out.rows.len(), 1, "check returns one Bool row");
}

#[tokio::test(flavor = "multi_thread")]
async fn components_list_call_succeeds_with_component_manager_read_grant() {
    // `wasmos.components.list` requires
    // `wasmos:component-manager/read`. This cap is OUTSIDE the CA
    // prefix, so the paradox short-circuit does NOT apply — the
    // seeded grant is what the central check actually consults.
    // Fresh boot has zero loaded components; the CALL returns 0
    // rows but does NOT deny.
    let guard = EnvGuard::acquire();
    let grants = operator_grants(runtime_service_principal());
    let system = boot_with_grants(&guard, &grants).await;

    let out = system
        .sql()
        .execute("CALL wasmos.components.list()")
        .expect(
            "components.list must permit under enforce=true with \
             wasmos:component-manager/read grant",
        );
    // Empty registry on fresh boot; the assertion is presence-of-Ok,
    // not row count — count is regression-guarded by the CM crate's
    // own tests.
    assert!(
        out.rows.is_empty(),
        "fresh boot has zero components; got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduler_list_call_succeeds_with_scheduler_read_grant() {
    // `wasmos.scheduler.list` requires `wasmos:scheduler/read` (also
    // OUTSIDE the CA prefix — real grant lookup). Fresh boot has an
    // empty scheduler catalog.
    let guard = EnvGuard::acquire();
    let grants = operator_grants(runtime_service_principal());
    let system = boot_with_grants(&guard, &grants).await;

    let out = system
        .sql()
        .execute("CALL wasmos.scheduler.list()")
        .expect(
            "scheduler.list must permit under enforce=true with \
             wasmos:scheduler/read grant",
        );
    assert!(
        out.rows.is_empty(),
        "fresh boot has zero scheduler jobs; got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chronos_list_jobs_call_succeeds_with_chronos_read_grant() {
    // `wasmos.chronos.list-jobs` requires `wasmos:chronos/read`
    // (also OUTSIDE the CA prefix). Fresh boot has an empty Chronos
    // job store — the CALL must land through the central check and
    // return 0 rows.
    let guard = EnvGuard::acquire();
    let grants = operator_grants(runtime_service_principal());
    let system = boot_with_grants(&guard, &grants).await;

    let out = system
        .sql()
        .execute("CALL wasmos.chronos.list-jobs()")
        .expect(
            "chronos.list-jobs must permit under enforce=true with \
             wasmos:chronos/read grant",
        );
    assert!(
        out.rows.is_empty(),
        "fresh boot has zero chronos jobs; got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chronos_create_job_returns_unauthorized_without_admin_grant() {
    // Genesis-seed ONLY `wasmos:chronos/read` for the runtime service
    // principal — deliberately omitting the `/admin` grant that
    // `create-job` requires. The central check runs BEFORE
    // ChronosProcedureProvider::invoke_create_job, so the CALL
    // returns PermissionDenied without exercising spec-json parsing.
    // wasmos:chronos/* sits outside the CA paradox prefix, so
    // "runtime principal without grant" genuinely denies here (this
    // is the shape the operator-facing enforce=true posture takes).
    let guard = EnvGuard::acquire();
    let grants = vec![make_grant(
        runtime_service_principal(),
        "wasmos:chronos/read",
    )];
    let system = boot_with_grants(&guard, &grants).await;

    // Empty JSON object for spec-json — the value parses as a
    // string literal in `parse_call_args`; would fail `create-job`'s
    // spec validation only if we got that far, which we won't.
    let err = system
        .sql()
        .execute("CALL wasmos.chronos.create-job('{}')")
        .expect_err("no /admin grant → central check must deny");
    match err {
        SqlError::PermissionDenied(reason) => {
            assert!(
                reason.contains("chronos/admin") || reason.contains("no grants"),
                "deny reason should name the missing cap or 'no grants', got: {reason}"
            );
        }
        other => {
            panic!("expected PermissionDenied, got: {other:?}")
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn system_refresh_intrinsic_bypasses_the_flip() {
    // ADR-0011 §H-1 — intrinsic `wasmos.system.*` procedures short-
    // circuit in `SqlService::execute_call` BEFORE the central
    // check runs. Under enforce=true with ZERO genesis grants, a
    // caller with no cap on `wasmos:system/admin` still gets Ok
    // from `wasmos.system.refresh()`. If this test starts failing
    // it means the intrinsic short-circuit moved to AFTER the check
    // — a behavior change worth surfacing.
    let guard = EnvGuard::acquire();
    guard.set_enforce_on();
    // No genesis grants at all — proves the bypass isn't leaning on
    // the paradox seed either (refresh's `wasmos:system/admin` is
    // NOT under the CA prefix).
    let system = init().await.expect("init");
    assert!(system.sql().enforce_capabilities());

    let out = system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("intrinsic must bypass the central check under enforce=true");
    assert!(
        out.rows.is_empty(),
        "refresh is void-shaped; got {} rows",
        out.rows.len()
    );
}

// ---------------------------------------------------------------------
// Direct-construction test — the one denial scenario `init()` can't
// reproduce because the wasmos-runtime paradox seed permits every
// CA-namespace cap unconditionally.
// ---------------------------------------------------------------------

#[test]
fn capabilities_check_returns_unauthorized_without_read_grant() {
    // See file-level doc §Principal choice: `SqlService::set_principal`
    // is `&mut`, and `System::sql()` returns `&SqlService`, so
    // exercising a non-runtime principal against a booted System is
    // not currently possible. Direct construction here mirrors the
    // pattern in `tests/authority_enforce_flip.rs::
    // enforce_true_denies_call_without_grant_for_principal`, just
    // targeting `wasmos.capabilities.check` (requires the /read cap)
    // to match this file's naming.
    //
    // The wiring below is the SAME shape `build_service_graph`
    // assembles for the CA surface — SqliteGrantStore in memory,
    // fresh CapabilityAuthority with GenesisPolicy::None, install()
    // for the CALL surface, attach + enforce=true — just without
    // the sibling providers we don't need for this one CALL.
    let store: std::sync::Arc<dyn GrantStore> = std::sync::Arc::new(
        SqliteGrantStore::open_in_memory().expect("open store"),
    );
    let authority = std::sync::Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None)
            .expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    svc.attach_authority(authority);
    // Non-runtime principal — NOT paradox-permitted for CA caps.
    svc.set_principal("user:mallory");
    svc.set_enforce_capabilities(true);

    let err = svc
        .execute(
            "CALL wasmos.capabilities.check('user:alice', \
             'wasmos:component-manager/read', '')",
        )
        .expect_err(
            "user:mallory has no grants → check requires \
             wasmos:capability-authority/read → central check denies",
        );
    match err {
        SqlError::PermissionDenied(reason) => {
            assert!(
                reason.contains("mallory")
                    || reason.contains("capability-authority/read")
                    || reason.contains("no grants"),
                "deny reason should mention the principal, missing cap, or \
                 'no grants', got: {reason}"
            );
        }
        other => panic!("expected PermissionDenied, got: {other:?}"),
    }
}
