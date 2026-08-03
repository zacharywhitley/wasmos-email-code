//! ADR-0011 §Rollout S7 migration-runway — the shadow denial layer
//! in `SqlService::execute_call`.
//!
//! With `enforce_capabilities = false, shadow_enforce_capabilities =
//! true` (the runtime default) and an authority attached, every
//! `Decision::Deny` returned from `check_capability` must:
//!
//! - Bump the shared shadow counter with a `DenialKey.kind` carrying
//!   the `SHADOW_KIND_PREFIX` (so the projection projects `mode =
//!   'shadow'`).
//! - Emit a distinct `wasmos.sql-service.call.shadow-denied` audit
//!   event (so operators can query the migration inventory apart
//!   from live-enforcement denials).
//! - INFO-log with `[shadow]` prefix (not directly asserted here — the
//!   log subscriber isn't wired in these test binaries).
//! - **Let the CALL through** — enforce=false stays permissive.
//!
//! With `shadow_enforce_capabilities = false` OR `enforce_capabilities
//! = true` OR no authority attached, the shadow layer is inert (no
//! bumps, no shadow-denied audit events).
//!
//! With a matching grant seeded, the check returns Permit and no
//! shadow observation lands even though the shadow layer is on —
//! only actual denials populate the inventory.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditId, AuditSink};
use wasmos_capability_authority::{
    install, CapabilityAuthority, CapabilityId, GenesisPolicy, Grant, GrantStore,
    Principal, PrincipalKind, SqliteGrantStore,
};
use wasmos_metrics::{
    DenialCounter, DenialSnapshotProvider, InMemoryDenialCounter, MODE_SHADOW,
    SHADOW_KIND_PREFIX,
};
use wasmos_runtime::procedures::{
    ExecutionClass, InvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult,
};
use wasmos_runtime::projections::Value;
use wasmos_runtime::sql::SqlService;

/// Test sink capturing every recorded [`AuditEvent`]. Mirrors the
/// shape `sql_service_audit.rs` uses for the live-denial assertions;
/// the shadow-denial tests read the same list to distinguish live vs
/// shadow events by `kind`.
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

    fn kinds(&self) -> Vec<String> {
        self.events().into_iter().map(|e| e.kind).collect()
    }
}

/// Provider that always succeeds — the "shadow-denied but CALL still
/// went through" invariant requires an invocation site the shadow
/// layer can observe without failing on invoke().
struct AlwaysOkProvider;

impl ProcedureProvider for AlwaysOkProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![ProcedureDefinition {
            schema_name: "wasmos.test".into(),
            procedure_name: "ok".into(),
            parameters: Vec::new(),
            returns: None,
            required_capability: "wasmos:test/ok".into(),
            execution_class: ExecutionClass::Atomic,
        }]
    }

    fn invoke(
        &self,
        _procedure: &str,
        _arguments: &[Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        Ok(ProcedureResult::Void)
    }
}

/// Wire up a SqlService with a shared shadow counter, a real
/// authority (empty grant store), a recording audit sink, and the
/// always-ok provider registered. Returns handles so tests can flip
/// the enforce/shadow flags per scenario without rebuilding.
fn build() -> (
    SqlService,
    Arc<CapabilityAuthority>,
    Arc<InMemoryDenialCounter>,
    Arc<RecorderSink>,
) {
    let counter = Arc::new(InMemoryDenialCounter::new());
    let recorder = Arc::new(RecorderSink::default());
    let sink: Arc<dyn AuditSink> = Arc::clone(&recorder) as Arc<dyn AuditSink>;

    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc = SqlService::new()
        .expect("open SqlService")
        .with_audit(sink)
        .with_shadow_metrics(
            Arc::clone(&counter) as Arc<dyn DenialCounter>,
            "acme-test",
        );
    svc.register_procedure_provider(Arc::new(AlwaysOkProvider));
    // Also register the authority provider so `wasmos.capabilities.*`
    // CALLs resolve — some scenarios below invoke the authority CALL
    // surface as an additional shadow-observation trigger.
    svc.register_procedure_provider(install(authority.clone()));
    (svc, authority, counter, recorder)
}

fn count_shadow_rows(counter: &InMemoryDenialCounter) -> u64 {
    counter
        .snapshot()
        .into_iter()
        .filter(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .map(|(_, c)| c)
        .sum()
}

// ---------------------------------------------------------------------
// The migration-runway happy path.
// ---------------------------------------------------------------------

#[test]
fn enforce_false_shadow_true_records_deny_and_lets_call_through() {
    let (mut svc, authority, counter, recorder) = build();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());
    // Defaults are enforce=false + shadow=true, but pin explicitly so
    // the test intent is documented and future default drifts don't
    // silently invalidate it.
    svc.set_enforce_capabilities(false);
    svc.set_shadow_enforce_capabilities(true);

    // No grant for user:mallory on wasmos:test/ok → the check WOULD
    // deny under enforce=true. Under shadow mode the CALL succeeds
    // AND the observation is recorded.
    svc.execute("CALL wasmos.test.ok()")
        .expect("permissive-mode CALL must succeed under enforce=false");

    // Shadow counter bumped exactly once with the shadow kind.
    let snap = counter.snapshot();
    let shadow_rows: Vec<_> = snap
        .iter()
        .filter(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .collect();
    assert_eq!(
        shadow_rows.len(),
        1,
        "one shadow observation ⇒ one row; got {snap:?}"
    );
    let (key, count) = &shadow_rows[0];
    assert_eq!(*count, 1);
    assert_eq!(
        key.kind,
        format!("{SHADOW_KIND_PREFIX}wasmos.sql-service.call.denied")
    );
    assert_eq!(key.tenant, "acme-test");
    assert_eq!(key.capability, "wasmos:test/ok");
    assert_eq!(key.subject_kind.as_deref(), Some("user"));

    // Distinct shadow-denied audit event — NOT the live-denied kind.
    let events = recorder.events();
    assert_eq!(events.len(), 1, "one CALL ⇒ one shadow audit event; got {events:?}");
    let e = &events[0];
    assert_eq!(e.kind, "wasmos.sql-service.call.shadow-denied");
    assert_eq!(e.action, "shadow-check-capability");
    assert_eq!(e.subject.as_deref(), Some("user:mallory"));
    assert_eq!(e.resource.as_deref(), Some("call:wasmos.test.ok"));
    let cap = e
        .fields
        .iter()
        .find(|f| f.key == "required-capability")
        .expect("required-capability field");
    assert_eq!(cap.value, "wasmos:test/ok");
    let reason = e
        .fields
        .iter()
        .find(|f| f.key == "deny-reason")
        .expect("deny-reason field");
    assert!(!reason.value.is_empty());
}

#[test]
fn shadow_denial_repeated_bumps_accumulate_on_same_key() {
    let (mut svc, authority, counter, _recorder) = build();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());

    for _ in 0..3 {
        svc.execute("CALL wasmos.test.ok()").expect("permissive success");
    }
    let snap = counter.snapshot();
    let shadow: Vec<_> = snap
        .iter()
        .filter(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .collect();
    assert_eq!(shadow.len(), 1, "same (kind,tenant,cap,subject) ⇒ one row");
    assert_eq!(shadow[0].1, 3);
}

// ---------------------------------------------------------------------
// Inert postures.
// ---------------------------------------------------------------------

#[test]
fn enforce_true_makes_shadow_inert_only_live_events_emit() {
    let (mut svc, authority, counter, recorder) = build();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());
    svc.set_enforce_capabilities(true);
    // Shadow=true is ignored under enforce=true — no shadow bump.
    svc.set_shadow_enforce_capabilities(true);

    let _ = svc
        .execute("CALL wasmos.test.ok()")
        .expect_err("enforce=true → PermissionDenied");

    // No shadow rows; the counter should carry either zero rows or
    // only non-shadow kinds (the authority itself has its own
    // `check` counter but that fires against a different counter
    // instance — the shadow counter here should be untouched).
    assert_eq!(
        count_shadow_rows(&counter),
        0,
        "shadow layer must not fire under enforce=true",
    );
    // Live audit event should carry the LIVE kind, not shadow.
    let kinds = recorder.kinds();
    assert!(
        kinds.iter().all(|k| k != "wasmos.sql-service.call.shadow-denied"),
        "no shadow audit under enforce=true; got kinds {kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| k == "wasmos.sql-service.call.denied"),
        "live-denied event should have emitted; got kinds {kinds:?}"
    );
}

#[test]
fn shadow_enforce_false_opt_out_records_nothing() {
    let (mut svc, authority, counter, recorder) = build();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());
    svc.set_enforce_capabilities(false);
    // Explicit opt-out — no shadow observations even though the check
    // would return Deny.
    svc.set_shadow_enforce_capabilities(false);

    svc.execute("CALL wasmos.test.ok()").expect("permissive success");

    assert_eq!(count_shadow_rows(&counter), 0);
    assert!(recorder.events().is_empty(), "opt-out ⇒ no audit events");
}

#[test]
fn shadow_layer_inert_when_no_authority_attached() {
    // Even with shadow_enforce=true, a SqlService with no authority
    // attached must NOT record every CALL as "would-deny (no
    // authority)" — that's fail-closed noise, not an actionable
    // inventory row. Matches the guard in `SqlService::shadow_check`.
    let (mut svc, _authority, counter, recorder) = build();
    // Deliberately DO NOT attach_authority.
    svc.set_principal("user:mallory".to_string());
    svc.set_enforce_capabilities(false);
    svc.set_shadow_enforce_capabilities(true);

    svc.execute("CALL wasmos.test.ok()").expect("permissive success");

    assert_eq!(count_shadow_rows(&counter), 0);
    assert!(recorder.events().is_empty());
}

#[test]
fn matching_grant_permits_and_records_no_shadow() {
    // Seed a matching grant so the check returns Permit. Under
    // shadow mode this should be a no-op — only Deny paths bump.
    let counter = Arc::new(InMemoryDenialCounter::new());
    let recorder = Arc::new(RecorderSink::default());
    let sink: Arc<dyn AuditSink> = Arc::clone(&recorder) as Arc<dyn AuditSink>;

    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let cap = CapabilityId::new("wasmos:test/ok").expect("well-formed cap");
    let principal = Principal::new(PrincipalKind::User, "alice");
    store
        .put(&Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: principal.clone(),
            capability: cap,
            constraints: Vec::new(),
            expires_at: None,
            granted_by: Principal::new(PrincipalKind::Boot, "test-seed"),
            granted_at: 0,
            revoked_at: None,
            provenance: Some("test-seed".into()),
        })
        .expect("seed grant");
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc = SqlService::new()
        .expect("open SqlService")
        .with_audit(sink)
        .with_shadow_metrics(
            Arc::clone(&counter) as Arc<dyn DenialCounter>,
            "acme-test",
        );
    svc.register_procedure_provider(Arc::new(AlwaysOkProvider));
    svc.attach_authority(authority);
    svc.set_principal("user:alice".to_string());
    svc.set_enforce_capabilities(false);
    svc.set_shadow_enforce_capabilities(true);

    svc.execute("CALL wasmos.test.ok()")
        .expect("matching grant permits");

    assert_eq!(
        count_shadow_rows(&counter),
        0,
        "Permit ⇒ no shadow observation; only Deny paths bump",
    );
    assert!(recorder.events().is_empty(), "Permit ⇒ no audit emission");
}

// ---------------------------------------------------------------------
// Projection round-trip smoke — the shadow counter data lands in the
// projection surface as `mode = 'shadow'`.
// ---------------------------------------------------------------------

#[test]
fn shadow_snapshot_projects_mode_shadow() {
    // Bump one shadow row via a CALL, then read the shared counter
    // through the projection-shaped snapshot and confirm the `mode`
    // classifier reports `shadow`.
    let (mut svc, authority, counter, _recorder) = build();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());
    svc.execute("CALL wasmos.test.ok()").expect("permissive success");

    let snap = counter.snapshot();
    let shadow_row = snap
        .iter()
        .find(|(k, _)| k.kind.starts_with(SHADOW_KIND_PREFIX))
        .expect("one shadow row must land after a shadow-denied CALL");
    let mode = wasmos_metrics::denial_mode_for_kind(&shadow_row.0.kind);
    assert_eq!(mode, MODE_SHADOW);
}
