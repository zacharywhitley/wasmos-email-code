//! ADR-0011 §Rollout S7 migration-runway — component-manager
//! shadow-denial coverage.
//!
//! # The gap this closes
//!
//! `crates/wasmos-component-manager/src/procedures.rs` carries a
//! `TODO(audit-denial-emission)` on every failure emission site
//! (`handle_load`, `handle_unload`, `handle_instantiate`,
//! `handle_stop`). Each site's `Outcome::Denied` arm is wired but
//! unreachable in production today: no handler-internal code path
//! surfaces `ProcedureError::Unauthorized` yet, and the S7 central
//! enforcement flip has not landed. Without a test, the arm is
//! covered by inspection only.
//!
//! What IS reachable today under the runtime default
//! (`enforce_capabilities = false, shadow_enforce_capabilities =
//! true`) is the SqlService-layer `shadow_check` — every CALL runs
//! `authority.check(...)` for its observability value and, on
//! `Decision::Deny`, records a
//! `wasmos.sql-service.call.shadow-denied` audit event plus a
//! shadow-prefixed denial counter row, WITHOUT failing the CALL.
//!
//! # What this file asserts
//!
//! Two coordinated observations for a `CALL wasmos.components.list`
//! made under a principal that holds no
//! `wasmos:component-manager/read` grant:
//!
//! 1. **Central-check shadow-denied audit event fires** targeting
//!    the cm procedure. Resource is `call:wasmos.components.list`;
//!    required-capability field is
//!    `wasmos:component-manager/read`.
//! 2. **Denial-metrics counter has a shadow row** keyed on the
//!    same required capability, tenant threads unchanged.
//! 3. **The CALL still succeeds** — permissive-mode is preserved
//!    per the shadow-runway contract.
//!
//! # Why this ended up SqlService-layer, not cm-internal
//!
//! Original framing pointed at the cm handler's Denied arm.
//! Grepping `loader::load` confirmed no code path there returns
//! `Unauthorized` today — every `LoaderError` maps through
//! `loader_err` to `InvalidArgument`. So `handle_load`'s Denied
//! arm is unreachable through invoke() even under shadow mode.
//!
//! The SqlService-layer emission IS reachable today and IS the
//! layer operators query first when inventorying migrations.
//! Targeting the CALL at a cm procedure keeps this test named
//! meaningfully — the shadow row that lands here is what an
//! operator would see for "component-manager CALLs that would
//! deny under enforce=true".
//!
//! The dead-code-today cm-internal `Denied` arm is covered by
//! `crates/wasmos-component-manager/src/procedures.rs`'s
//! `emit_load_failure_denied_outcome_routes_to_denied_and_bumps`
//! unit test — the wiring is verified against a synthesized
//! `Unauthorized` today so a future refactor cannot break it
//! silently before handler-internal enforcement lands.
//! See `docs/design/enforce-migration.md` §Step 3 for the
//! two-layer distinction from an operator's perspective.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditId, AuditSink};
use wasmos_capability_authority::{
    install as install_authority, CapabilityAuthority, GenesisPolicy, GrantStore,
    SqliteGrantStore,
};
use wasmos_component_manager::{install as install_component_manager, ComponentManager};
use wasmos_metrics::{
    DenialCounter, DenialSnapshotProvider, InMemoryDenialCounter, SHADOW_KIND_PREFIX,
};
use wasmos_runtime::sql::SqlService;

/// Recording audit sink — same shape used across
/// `tests/sql_service_audit.rs`, `tests/sql_service_shadow_denial.rs`,
/// and the cm crate's own audit tests. Kept private-per-file so the
/// pattern is legible at a glance without a shared test-fixture crate.
#[derive(Debug, Default)]
struct RecorderSink(Mutex<Vec<AuditEvent>>);

impl AuditSink for RecorderSink {
    fn record(&self, event: AuditEvent) -> AuditId {
        self.0.lock().unwrap().push(event);
        vec![0u8; 32]
    }
}

impl RecorderSink {
    fn events(&self) -> Vec<AuditEvent> {
        self.0.lock().unwrap().clone()
    }
}

/// Build a SqlService with:
///
/// - The `ComponentManager` provider registered under
///   `wasmos.components` (so CALLs there route through
///   `execute_call`'s central-check path).
/// - A real `CapabilityAuthority` on an empty in-memory grant store
///   (so every check returns `Decision::Deny`).
/// - A `RecorderSink` audit sink on the SqlService (so shadow-
///   denied emissions land somewhere the test can read).
/// - A shared `InMemoryDenialCounter` wired via `with_shadow_metrics`
///   under a distinctive tenant string.
///
/// Defaults are `enforce_capabilities = false` +
/// `shadow_enforce_capabilities = true`, matching the runtime's
/// default posture. Tests can flip via `set_*` if they need to
/// exercise other postures.
fn build() -> (SqlService, Arc<InMemoryDenialCounter>, Arc<RecorderSink>) {
    let recorder = Arc::new(RecorderSink::default());
    let counter = Arc::new(InMemoryDenialCounter::new());
    let sink: Arc<dyn AuditSink> = Arc::clone(&recorder) as Arc<dyn AuditSink>;

    // Empty grant store ⇒ every check() denies. Perfect for
    // exercising the shadow path against every CALL.
    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None)
            .expect("open authority"),
    );

    let manager = Arc::new(ComponentManager::default());

    let mut svc = SqlService::new()
        .expect("open SqlService")
        .with_audit(sink)
        .with_shadow_metrics(
            Arc::clone(&counter) as Arc<dyn DenialCounter>,
            "acme-shadow-cm",
        );
    // Register the cm provider FIRST — the CALL routing depends on
    // it being in `procedure_providers`. Authority is registered so
    // its `wasmos.capabilities.*` CALLs also resolve if a test wants
    // them (unused today; kept for symmetry with the sibling
    // `sql_service_shadow_denial.rs::build`).
    svc.register_procedure_provider(install_component_manager(manager));
    svc.register_procedure_provider(install_authority(authority.clone()));
    svc.attach_authority(authority);

    (svc, counter, recorder)
}

#[test]
fn shadow_denied_cm_list_records_audit_event_and_metric_row() {
    let (mut svc, counter, recorder) = build();
    // Pick a principal with NO grants. Any `user:*` principal
    // works — the authority's paradox seed permits
    // `wasmos:capability-authority/*` only.
    svc.set_principal("user:mallory".to_string());
    // Pin the defaults explicitly so a future default drift does not
    // silently invalidate this test — the load-bearing invariant is
    // enforce=false + shadow=true.
    svc.set_enforce_capabilities(false);
    svc.set_shadow_enforce_capabilities(true);

    // The CALL. Under shadow mode this MUST succeed even though
    // mallory holds no `wasmos:component-manager/read` grant.
    // `list()` on a fresh manager returns zero rows.
    let out = svc
        .execute("CALL wasmos.components.list()")
        .expect(
            "shadow mode: CALL wasmos.components.list must succeed under \
             enforce=false even without the required grant",
        );
    assert_eq!(
        out.rows.len(),
        0,
        "fresh cm has zero components; got: {:?}",
        out.rows,
    );

    // 1. Audit-side assertion — one shadow-denied event landed at
    //    the SqlService layer, targeting the cm procedure.
    let events = recorder.events();
    let shadow_events: Vec<&AuditEvent> = events
        .iter()
        .filter(|e| e.kind == "wasmos.sql-service.call.shadow-denied")
        .collect();
    assert_eq!(
        shadow_events.len(),
        1,
        "one shadow-denied CALL ⇒ one shadow audit event; got: {events:?}",
    );
    let e = shadow_events[0];
    assert_eq!(e.action, "shadow-check-capability");
    assert_eq!(
        e.subject.as_deref(),
        Some("user:mallory"),
        "audit subject must be the CALL principal",
    );
    assert_eq!(
        e.resource.as_deref(),
        Some("call:wasmos.components.list"),
        "resource must name the cm CALL that would have been denied",
    );
    let required = e
        .fields
        .iter()
        .find(|f| f.key == "required-capability")
        .expect("shadow event must carry required-capability field");
    assert_eq!(
        required.value, "wasmos:component-manager/read",
        "required-capability names the cap the check refused",
    );
    let reason = e
        .fields
        .iter()
        .find(|f| f.key == "deny-reason")
        .expect("shadow event must carry deny-reason field");
    assert!(!reason.value.is_empty(), "deny-reason must not be blank");
    // No live-denied event fired (regression guard on the layer
    // classification — a shadow observation MUST NOT emit under the
    // live-path kind).
    assert!(
        events
            .iter()
            .all(|e| e.kind != "wasmos.sql-service.call.denied"),
        "no live-path denied event should fire under enforce=false; got {events:?}",
    );

    // 2. Metrics-side assertion — a shadow row lands on the shared
    //    counter keyed on the cm required-capability, tenant threads
    //    through unchanged.
    let snap = counter.snapshot();
    let shadow_rows: Vec<_> = snap
        .iter()
        .filter(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .collect();
    assert_eq!(
        shadow_rows.len(),
        1,
        "one shadow observation ⇒ one shadow row; got {snap:?}",
    );
    let (key, count) = shadow_rows[0];
    assert_eq!(*count, 1, "one CALL ⇒ count = 1");
    assert_eq!(
        key.kind,
        format!("{SHADOW_KIND_PREFIX}wasmos.sql-service.call.denied"),
        "shadow kind must carry the SHADOW_KIND_PREFIX so the projection \
         materializes `mode = 'shadow'` for this row",
    );
    assert_eq!(key.tenant, "acme-shadow-cm");
    assert_eq!(
        key.capability, "wasmos:component-manager/read",
        "metric row keyed on the cm cap that would have refused the CALL",
    );
    assert_eq!(
        key.subject_kind.as_deref(),
        Some("user"),
        "user:mallory ⇒ subject_kind = 'user'",
    );
}

#[test]
fn shadow_denials_accumulate_across_multiple_cm_procedures() {
    // Reconciliation-workflow smoke — several DIFFERENT cm procedures
    // deny under the same principal, each landing a separate row
    // keyed on its own required-capability. Confirms an operator
    // walking `WHERE mode = 'shadow'` sees per-procedure resolution,
    // not a collapsed aggregate.
    let (mut svc, counter, recorder) = build();
    svc.set_principal("user:mallory".to_string());

    // Two cm reads share `wasmos:component-manager/read` — they
    // aggregate into ONE counter row (identical key). A stop CALL
    // uses `wasmos:component-manager/stop` — separate row.
    svc.execute("CALL wasmos.components.list()")
        .expect("permissive success");
    svc.execute("CALL wasmos.components.instances()")
        .expect("permissive success");
    // The stop CALL against an unknown instance surfaces a
    // handler-side `NotFound` — that's a system failure from the
    // registry, not a policy denial from central-check. Load-bearing
    // invariant here is the SHADOW OBSERVATION firing before the
    // handler runs; the handler's own failure is irrelevant to what
    // this test asserts on.
    let stop_err = svc
        .execute(
            "CALL wasmos.components.stop('01912a4f-6b2e-7f3c-8ab5-8f12d0a3c1de')",
        )
        .expect_err("stop on unknown instance is a handler NotFound");
    assert!(
        matches!(&stop_err, wasmos_runtime::sql::SqlError::NotFound(_)),
        "stop must fail as handler NotFound, NOT PermissionDenied \
         (proves the shadow path ran but did NOT enforce): got {stop_err:?}",
    );

    let snap = counter.snapshot();
    let shadow_rows: Vec<_> = snap
        .iter()
        .filter(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .collect();
    // Two distinct required-capability values ⇒ two rows. The two
    // read-CALLs merge into one row with count = 2.
    let by_cap: std::collections::BTreeMap<_, _> = shadow_rows
        .iter()
        .map(|(k, c)| (k.capability.as_str(), *c))
        .collect();
    assert_eq!(
        by_cap.get("wasmos:component-manager/read").copied(),
        Some(2),
        "two read-shape CALLs ⇒ merged row with count=2; got {by_cap:?}",
    );
    assert_eq!(
        by_cap.get("wasmos:component-manager/stop").copied(),
        Some(1),
        "one stop CALL ⇒ own row with count=1; got {by_cap:?}",
    );

    // Audit stream carries one shadow-denied event per CALL —
    // three shadow rows total. The stop CALL's own component-manager
    // failure event ALSO lands (`wasmos.components.instance.stop`,
    // Outcome::Failure via NotFound on the bogus instance id), so
    // filter to only the sql-service shadow-denied events.
    let events = recorder.events();
    let shadow_events: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "wasmos.sql-service.call.shadow-denied")
        .collect();
    assert_eq!(
        shadow_events.len(),
        3,
        "three shadow-denied CALLs ⇒ three audit events; got {events:?}",
    );
}
