//! Integration test — drive the capability authority's four
//! `wasmos.capabilities.*` procedures through a live
//! `wasmos_runtime::sql::SqlService` `CALL` pipeline.
//!
//! Same shape as `wasmos-component-manager`'s integration test:
//! constructs a [`CapabilityAuthority`], upcasts through
//! [`install`], registers with the SqlService, drives
//! `SqlService::execute("CALL wasmos.capabilities.*")`, and asserts
//! the CALL surface behaves per ADR-0011 §The four procedures.
//!
//! Slice-S1 seeded four assertions (registration, grant+list, revoke,
//! permissive-check). Slice-S3 keeps the first three (they cover the
//! CALL surface's atomic + idempotent shapes) and replaces the
//! permissive-check assertion with a real-matching suite:
//!
//! 1. **Registration path works.** The four procedures show up in
//!    `svc.procedures()` alongside the intrinsic
//!    `wasmos.system.refresh` and follow the ADR-0012 grammar.
//! 2. **grant + list round-trip.** A `CALL … .grant(...)` returns a
//!    UUIDv7 handle, `CALL … .list()` echoes it.
//! 3. **revoke is soft.** After `CALL … .revoke(<id>)` the row
//!    stays visible in `list()` with `revoked_at` stamped.
//! 4. **check honours grants, revocation, expiry, constraints.**
//!    Slice-S3 flips `check` from the S1 always-true stub to real
//!    matching:
//!    - true when a matching live grant exists
//!    - false without a grant
//!    - false after revoke
//!    - false when a test clock advances past `expires_at`
//!    - false when constraints don't equal grant constraints; true
//!      when they do
//!
//!    The S1 test `call_check_is_permissive_regardless_of_grants`
//!    was removed — its assertion (`check` returns true for any
//!    request even with zero grants) is the exact opposite of the S3
//!    contract. Nothing else in the suite exercised that behaviour,
//!    so there is no need for a "should-still-be-permissive" bridge.
//!
//! Does NOT touch the future bootstrap wiring — Slice-S3 is still
//! opt-in for the same reasons as CM Slice-A.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use wasmos_capability_authority::{
    install, CapabilityAuthority, Clock, GenesisPolicy, GrantStore, SqliteGrantStore,
};
use wasmos_runtime::sql::SqlService;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::value::Value as SqlValue;

/// Deterministic clock used by the expiry test — advances only when
/// the test body flips it, so a `CALL … .check(...)` after a `set(...)`
/// observes the new time immediately.
#[derive(Debug, Default)]
struct TestClock(AtomicU64);

impl TestClock {
    fn arc(t: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(t)))
    }
    fn set(&self, t: u64) {
        self.0.store(t, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_unix(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Build an `SqlService` with a `CapabilityAuthority` provider
/// registered under `wasmos.capabilities`. Uses the default
/// [`wasmos_capability_authority::SystemClock`] — expiry tests use
/// [`service_with_clock`] instead.
fn service_with_authority() -> (SqlService, Arc<CapabilityAuthority>) {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    (svc, authority)
}

/// Same shape as [`service_with_authority`] but with an injected
/// [`TestClock`]. Handed back to the caller so the test body can
/// advance the clock between CALLs.
fn service_with_clock(
    clock: Arc<TestClock>,
) -> (SqlService, Arc<CapabilityAuthority>) {
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open in-mem store"));
    let authority = Arc::new(
        CapabilityAuthority::open_with_clock(
            store,
            GenesisPolicy::None,
            clock,
        )
        .expect("open authority"),
    );
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(install(authority.clone()));
    (svc, authority)
}

#[test]
fn five_procedures_enumerated_alongside_intrinsics() {
    // S1 shipped 4 procedures; S8 adds `sweep-expired` for the TTL
    // sweep. This test tracks the CALL-surface count directly so
    // future slices notice the count changing.
    let (svc, _auth) = service_with_authority();
    let procs = svc.procedures();
    let ours: Vec<String> = procs
        .iter()
        .filter(|p| p.schema_name == "wasmos.capabilities")
        .map(|p| p.procedure_name.clone())
        .collect();
    assert_eq!(ours.len(), 5, "got: {ours:?}");
    for expected in ["grant", "revoke", "list", "check", "sweep-expired"] {
        assert!(
            ours.iter().any(|n| n == expected),
            "missing procedure: {expected} in {ours:?}"
        );
    }
    // Intrinsic still there.
    assert!(procs
        .iter()
        .any(|p| p.schema_name == "wasmos.system" && p.procedure_name == "refresh"));
}

#[test]
fn required_capabilities_use_adr_0012_grammar() {
    let (svc, _auth) = service_with_authority();
    let procs = svc.procedures();
    let cap = |name: &str| -> String {
        procs
            .iter()
            .find(|p| {
                p.schema_name == "wasmos.capabilities" && p.procedure_name == name
            })
            .unwrap_or_else(|| panic!("procedure not found: {name}"))
            .required_capability
            .clone()
    };
    assert_eq!(cap("grant"), "wasmos:capability-authority/admin");
    assert_eq!(cap("revoke"), "wasmos:capability-authority/admin");
    assert_eq!(cap("list"), "wasmos:capability-authority/admin");
    assert_eq!(cap("check"), "wasmos:capability-authority/read");
    // S8: sweep-expired uses the same admin gate as revoke — the
    // CALL soft-revokes existing grants (mass-revoke semantics).
    assert_eq!(cap("sweep-expired"), "wasmos:capability-authority/admin");
}

#[test]
fn call_grant_then_list_sees_uuidv7_handle() {
    let (svc, _auth) = service_with_authority();
    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
        )
        .expect("CALL grant");
    assert_eq!(out.rows.len(), 1);
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected string handle, got {other:?}"),
    };
    let uuid = uuid::Uuid::parse_str(&handle).expect("uuid parses");
    assert_eq!(uuid.get_version_num(), 7);

    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list");
    assert_eq!(listed.rows.len(), 1);
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected json/string row, got {other:?}"),
    };
    assert!(
        row.contains(&handle),
        "list row must reference fabricated handle {handle}: {row}"
    );
    assert!(
        row.contains("\"kind\":\"user\""),
        "list row must include principal kind: {row}"
    );
    assert!(
        row.contains("wasmos:component-manager/load"),
        "list row must include capability: {row}"
    );
}

#[test]
fn call_revoke_soft_deletes_and_list_still_shows_row() {
    let (svc, _auth) = service_with_authority();

    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:bob', 'wasmos:capability-authority/read', 'null')",
        )
        .expect("CALL grant");
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };

    let revoke_sql = format!("CALL wasmos.capabilities.revoke('{handle}')");
    let revoke = svc.execute(&revoke_sql).expect("CALL revoke");
    // Void surfaces as an empty result — no columns, no rows.
    assert!(revoke.column_names.is_empty());
    assert!(revoke.rows.is_empty());

    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list post-revoke");
    assert_eq!(
        listed.rows.len(),
        1,
        "soft-revoke keeps the row visible in list()"
    );
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected json/string row, got {other:?}"),
    };
    assert!(
        row.contains(&handle),
        "list row must still reference revoked grant {handle}: {row}"
    );
    assert!(
        !row.contains("\"revoked_at\":null"),
        "revoked_at must be stamped after revoke: {row}"
    );
}

// ---- Slice-S3 check semantics -------------------------------------

fn check_bool(svc: &SqlService, principal: &str, cap: &str, constraints: &str) -> bool {
    let sql = format!(
        "CALL wasmos.capabilities.check('{principal}', '{cap}', '{constraints}')"
    );
    let out = svc.execute(&sql).expect("CALL check");
    assert_eq!(out.column_names, vec!["result"]);
    assert_eq!(out.rows.len(), 1);
    match &out.rows[0][0] {
        wasmos_runtime::projections::Value::Bool(b) => *b,
        other => panic!("check must return a bool, got {other:?}"),
    }
}

#[test]
fn check_returns_true_when_grant_exists() {
    let (svc, _auth) = service_with_authority();
    svc.execute(
        "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
    )
    .expect("CALL grant");
    assert!(check_bool(
        &svc,
        "user:alice",
        "wasmos:component-manager/load",
        "[]"
    ));
}

#[test]
fn check_returns_false_when_no_grant() {
    let (svc, _auth) = service_with_authority();
    // Same principal + capability that other tests grant against —
    // authoritatively no grant here.
    assert!(!check_bool(
        &svc,
        "user:nobody",
        "wasmos:component-manager/load",
        "[]"
    ));
}

#[test]
fn check_returns_false_after_revoke() {
    let (svc, _auth) = service_with_authority();
    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:bob', 'wasmos:capability-authority/read', '[]')",
        )
        .expect("CALL grant");
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };
    // Live grant → true.
    assert!(check_bool(
        &svc,
        "user:bob",
        "wasmos:capability-authority/read",
        "[]"
    ));
    // Revoke and re-check → false.
    svc.execute(&format!("CALL wasmos.capabilities.revoke('{handle}')"))
        .expect("CALL revoke");
    assert!(!check_bool(
        &svc,
        "user:bob",
        "wasmos:capability-authority/read",
        "[]"
    ));
}

#[test]
fn check_respects_expiry_via_test_clock() {
    // Clock starts at t=50 ns. Grant with ttl_secs=1 → expires_at =
    // 50 + 1e9 ns; still live at t=50. Advance clock past the expiry
    // and check must flip to false.
    let clock = TestClock::arc(50);
    let (svc, _auth) = service_with_clock(clock.clone());
    svc.execute(
        "CALL wasmos.capabilities.grant('user:carol', 'wasmos:scheduler/read', '[]', 1)",
    )
    .expect("CALL grant with ttl");
    assert!(check_bool(
        &svc,
        "user:carol",
        "wasmos:scheduler/read",
        "[]"
    ));

    // Jump past the expiry (add >1e9 ns; use 2e9 for headroom).
    clock.set(2_000_000_100);
    assert!(!check_bool(
        &svc,
        "user:carol",
        "wasmos:scheduler/read",
        "[]"
    ));
}

/// Same shape as `service_with_authority()` but keeps the authority
/// reachable for direct `invoke(...)` calls that bypass the Slice-11
/// CALL parser. Needed for tests whose argument strings contain
/// commas (e.g. constraint JSON literals) — the current parser
/// splits on `,` without honouring string quoting. Scheduler S1
/// hit the same limitation for multi-field triggers.
fn direct_ctx() -> InvocationContext {
    InvocationContext {
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "corr-int".into(),
        operation_id: None,
        cancel: Default::default(),
    }
}

fn direct_check(auth: &CapabilityAuthority, principal: &str, cap: &str, constraints: &str) -> bool {
    let out = auth
        .invoke(
            "check",
            &[
                SqlValue::String(principal.into()),
                SqlValue::String(cap.into()),
                SqlValue::String(constraints.into()),
            ],
            &direct_ctx(),
        )
        .expect("direct check");
    match out {
        ProcedureResult::Rows(rows) if rows.len() == 1 => match &rows[0] {
            SqlValue::Bool(b) => *b,
            other => panic!("check must return Bool, got {other:?}"),
        },
        other => panic!("expected Rows[1], got {other:?}"),
    }
}

#[test]
fn check_denies_when_constraints_dont_match_then_permits_when_they_do() {
    // Bypass Slice-11 CALL parser: constraint JSON literals contain
    // commas, which the current parser splits on without honouring
    // string quoting. Registration + surface enumeration are
    // already covered by the CALL-level tests above; this test
    // exercises the check() semantics themselves.
    let (_svc, auth) = service_with_authority();

    // Grant with a single {env: prod} constraint via direct invoke.
    let constraints_json =
        serde_json::json!([{"key":"env","value":"prod"}]).to_string();
    auth.invoke(
        "grant",
        &[
            SqlValue::String("user:dave".into()),
            SqlValue::String("wasmos:component-manager/instantiate".into()),
            SqlValue::String(constraints_json),
        ],
        &direct_ctx(),
    )
    .expect("direct grant");

    // Ask with staging → false.
    let stag = serde_json::json!([{"key":"env","value":"staging"}]).to_string();
    assert!(!direct_check(
        &auth,
        "user:dave",
        "wasmos:component-manager/instantiate",
        &stag
    ));

    // Ask with prod → true.
    let prod = serde_json::json!([{"key":"env","value":"prod"}]).to_string();
    assert!(direct_check(
        &auth,
        "user:dave",
        "wasmos:component-manager/instantiate",
        &prod
    ));
}

#[test]
fn call_unknown_capability_procedure_returns_not_found() {
    let (svc, _auth) = service_with_authority();
    let err = svc
        .execute("CALL wasmos.capabilities.nope()")
        .expect_err("unknown must not-found");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::NotFound(_)),
        "got {err:?}"
    );
}

// ---- Slice-S8 sweep-expired CALL surface ---------------------------

#[test]
fn call_sweep_expired_from_sql() {
    // Drive `CALL wasmos.capabilities.sweep-expired()` through the
    // live SqlService pipeline. Use a test clock so the pass is
    // deterministic: grant a 60s-TTL cap at t=0, jump the clock past
    // the TTL, invoke the sweep CALL, assert the row shape (scalar
    // S64 count) and the projection-visible revoked_at stamp.
    let clock = TestClock::arc(0);
    let (svc, _auth) = service_with_clock(clock.clone());

    // Grant + TTL through the CALL path (ttl_secs=1 → 1e9 ns).
    let out = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:tara', 'wasmos:scheduler/read', '[]', 1)",
        )
        .expect("CALL grant with ttl");
    let handle = match &out.rows[0][0] {
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("string handle expected, got {other:?}"),
    };

    // Advance past the TTL and sweep via the CALL surface.
    clock.set(2_000_000_100);
    let sweep = svc
        .execute("CALL wasmos.capabilities.sweep-expired()")
        .expect("CALL sweep-expired");
    // Scalar row shape (matches other single-value-returning CALLs).
    assert_eq!(sweep.column_names, vec!["result"]);
    assert_eq!(sweep.rows.len(), 1);
    match &sweep.rows[0][0] {
        wasmos_runtime::projections::Value::S64(n) => {
            assert_eq!(*n, 1, "one grant should have been swept");
        }
        other => panic!("sweep count must be S64, got {other:?}"),
    }

    // Projection agrees — list() now shows the row with revoked_at
    // stamped at the sweep clock (2_000_000_100).
    let listed = svc
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list post-sweep");
    assert_eq!(listed.rows.len(), 1);
    let row = match &listed.rows[0][0] {
        wasmos_runtime::projections::Value::Json(s) => s.clone(),
        wasmos_runtime::projections::Value::String(s) => s.clone(),
        other => panic!("expected json/string, got {other:?}"),
    };
    assert!(row.contains(&handle), "list row must include swept handle {handle}: {row}");
    assert!(
        !row.contains("\"revoked_at\":null"),
        "sweep must stamp revoked_at: {row}"
    );
    assert!(
        row.contains("2000000100"),
        "revoked_at must match sweep clock: {row}"
    );

    // A second sweep at the same clock is a no-op — the row is
    // already revoked, so list_expired excludes it.
    let sweep2 = svc
        .execute("CALL wasmos.capabilities.sweep-expired()")
        .expect("second CALL sweep-expired");
    match &sweep2.rows[0][0] {
        wasmos_runtime::projections::Value::S64(n) => {
            assert_eq!(*n, 0, "second sweep must be a no-op");
        }
        other => panic!("sweep count must be S64, got {other:?}"),
    }
}

#[test]
fn call_sweep_expired_rejects_extra_arguments() {
    let (svc, _auth) = service_with_authority();
    let err = svc
        .execute("CALL wasmos.capabilities.sweep-expired('extra')")
        .expect_err("must reject non-empty arg list");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::InvalidArgument(_)),
        "got {err:?}"
    );
}

#[test]
fn call_grant_rejects_bad_capability_grammar() {
    let (svc, _auth) = service_with_authority();
    let err = svc
        .execute(
            "CALL wasmos.capabilities.grant('user:alice', 'no whitespace allowed', '[]')",
        )
        .expect_err("must reject whitespace in capability id");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::InvalidArgument(_)),
        "got {err:?}"
    );
}
