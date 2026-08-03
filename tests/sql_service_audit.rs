//! ADR-0016 Phase 5 tests — `SqlService::execute_call` emits a
//! single `Outcome::Denied` audit event at the central capability-
//! authority deny site, and stays silent on every other CALL path
//! (permit / procedure-not-found / …).
//!
//! Design decision codified by these tests: emit ONLY for auth
//! denials at the central-check boundary. Successful CALLs are
//! covered by the individual provider's own success events
//! (`chronos.job.create`, `capabilities.grant.create`,
//! `components.component.load`, …), and double-emitting would
//! produce duplicate audit rows. Procedure-not-found is a
//! configuration bug, not evidentiary. See the audit-field doc on
//! `SqlService` for the full list of deliberately-not-emitted paths.
//!
//! The `successful_call_emits_zero_audit_events_from_sql_service_layer`
//! test is a regression guard against a future accidental
//! over-emission — the day someone adds a "just log success too"
//! change, this test fails and forces the ADR discussion.

use std::sync::{Arc, Mutex};

use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome};
use wasmos_capability_authority::{
    install, CapabilityAuthority, GenesisPolicy, GrantStore, SqliteGrantStore,
};
use wasmos_runtime::procedures::{
    ExecutionClass, InvocationContext, ProcedureDefinition, ProcedureError,
    ProcedureProvider, ProcedureResult,
};
use wasmos_runtime::projections::Value;
use wasmos_runtime::sql::SqlService;

/// Test sink that captures every recorded [`AuditEvent`] in a
/// Mutex-guarded Vec. Mirrors the shape used by the Chronos +
/// capability-authority audit tests (per the S7 audit integration
/// pattern) so the emitted-event assertions read the same way across
/// the three consumer crates.
#[derive(Debug, Default)]
struct RecorderSink(Mutex<Vec<AuditEvent>>);

impl AuditSink for RecorderSink {
    fn record(&self, event: AuditEvent) -> AuditId {
        self.0.lock().unwrap().push(event);
        // Test sinks return the same 32-zero-byte shape a real backend
        // returns width-wise. Callers propagating the id downstream
        // don't width-check surprise on a RecorderSink deployment.
        vec![0u8; 32]
    }
}

impl RecorderSink {
    fn events(&self) -> Vec<AuditEvent> {
        self.0.lock().unwrap().clone()
    }
}

/// Trivial ProcedureProvider that always succeeds — the success
/// path under `execute_call`. Registered under a real `wasmos:*`
/// capability so the check() branch has something to grant on.
struct AlwaysOkProvider;

impl ProcedureProvider for AlwaysOkProvider {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        vec![ProcedureDefinition {
            schema_name: "wasmos.test".into(),
            procedure_name: "ok".into(),
            parameters: Vec::new(),
            returns: None,
            // Any well-formed ADR-0012 cap; the enforce path never
            // reaches this in the permit-under-enforce=false tests.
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

/// Standard build of a SqlService wired with the recorder sink, a
/// real `CapabilityAuthority` (so `check_capability` has a live
/// target under enforce=true), and one always-ok external procedure
/// provider registered.
fn build_svc_with_recorder() -> (SqlService, Arc<CapabilityAuthority>, Arc<RecorderSink>)
{
    let recorder = Arc::new(RecorderSink::default());
    let sink: Arc<dyn AuditSink> = Arc::clone(&recorder) as Arc<dyn AuditSink>;

    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc = SqlService::new().expect("open SqlService").with_audit(sink);
    // Register the authority so `wasmos.capabilities.list` resolves
    // (a test denial exercise below uses a `wasmos.test.ok` provider
    // instead — the authority is here for the enforce plumbing).
    svc.register_procedure_provider(install(authority.clone()));
    svc.register_procedure_provider(Arc::new(AlwaysOkProvider));
    (svc, authority, recorder)
}

// ---------------------------------------------------------------------
// Denial emits exactly one Outcome::Denied event with the ADR-0016
// §Field conventions shape.
// ---------------------------------------------------------------------

#[test]
fn central_check_deny_emits_exactly_one_denied_audit_event_with_expected_shape() {
    let (mut svc, authority, recorder) = build_svc_with_recorder();
    svc.attach_authority(authority);
    svc.set_principal("user:mallory".to_string());
    svc.set_enforce_capabilities(true);

    // No grant seeded for user:mallory — check_capability returns
    // Decision::Deny and execute_call MUST emit exactly one event.
    let err = svc
        .execute("CALL wasmos.test.ok()")
        .expect_err("enforce=true + no grant → PermissionDenied");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::PermissionDenied(_)),
        "expected PermissionDenied, got {err:?}"
    );

    let events = recorder.events();
    assert_eq!(
        events.len(),
        1,
        "central-check deny must emit exactly one audit event; got {events:?}"
    );
    let e = &events[0];

    // kind / action per ADR-0016 §Field conventions.
    assert_eq!(e.kind, "wasmos.sql-service.call.denied");
    assert_eq!(e.action, "check-capability");
    // Denied — the deny came from policy, not from the caller-side
    // attempt failing to complete.
    assert_eq!(e.outcome, Outcome::Denied);
    // Subject = the app-level principal on whose behalf the CALL was
    // dispatched (the same string a downstream projection would show
    // for the caller identity).
    assert_eq!(e.subject.as_deref(), Some("user:mallory"));
    // Resource = `call:<schema>.<procedure>` — stable identifier the
    // authority pivots on for the deny.
    assert_eq!(e.resource.as_deref(), Some("call:wasmos.test.ok"));

    // required-capability field carries the ADR-0012 cap string the
    // authority checked against.
    let cap = e
        .fields
        .iter()
        .find(|f| f.key == "required-capability")
        .expect("required-capability field is required");
    assert_eq!(cap.value, "wasmos:test/ok");

    // deny-reason field carries the operator-facing string
    // check_capability produced (MUST NOT be programmatically parsed —
    // the test just verifies non-empty).
    let reason = e
        .fields
        .iter()
        .find(|f| f.key == "deny-reason")
        .expect("deny-reason field is required");
    assert!(!reason.value.is_empty(), "deny-reason must not be empty");
}

// ---------------------------------------------------------------------
// Successful CALLs emit ZERO audit events from the SqlService layer.
// Providers own their own success events — this test guards the
// design decision against future accidental over-emission.
// ---------------------------------------------------------------------

#[test]
fn successful_call_emits_zero_audit_events_from_sql_service_layer() {
    // Two flavors of "successful CALL" to lock in the invariant:
    //
    // 1. enforce=false (default) — pre-S7 permit-all. No check runs
    //    at all; the SqlService layer must stay silent.
    // 2. enforce=true + matching grant seeded — the check permits
    //    and dispatch proceeds; still zero events from the
    //    SqlService layer (the provider owns any success emission of
    //    its own).
    //
    // Both scenarios use the same recorder sink so the invariant
    // holds across the two enforce postures.

    // ---- (1) enforce=false path ------------------------------------
    let (svc, _authority, recorder) = build_svc_with_recorder();
    svc.execute("CALL wasmos.test.ok()")
        .expect("permissive default permits");
    let events_permissive = recorder.events();
    assert!(
        events_permissive.is_empty(),
        "successful CALL under enforce=false must not emit any \
         audit events from the SqlService layer; got {events_permissive:?}"
    );

    // ---- (2) enforce=true + matching grant path --------------------
    use wasmos_capability_authority::{
        CapabilityId, Grant, Principal, PrincipalKind,
    };
    let recorder2 = Arc::new(RecorderSink::default());
    let sink2: Arc<dyn AuditSink> = Arc::clone(&recorder2) as Arc<dyn AuditSink>;

    let store: Arc<dyn GrantStore> =
        Arc::new(SqliteGrantStore::open_in_memory().expect("open store"));
    // Seed a matching grant BEFORE opening the authority so the index
    // picks it up. Same pattern authority_enforce_flip.rs uses for the
    // bypass-the-paradox path.
    let cap = CapabilityId::new("wasmos:test/ok").expect("well-formed cap");
    let principal = Principal::new(PrincipalKind::User, "alice");
    let granted_by = Principal::new(PrincipalKind::Boot, "test-seed");
    store
        .put(&Grant {
            grant_id: uuid::Uuid::now_v7(),
            principal: principal.clone(),
            capability: cap,
            constraints: Vec::new(),
            expires_at: None,
            granted_by,
            granted_at: 0,
            revoked_at: None,
            provenance: Some("test-seed".into()),
        })
        .expect("seed grant");
    let authority = Arc::new(
        CapabilityAuthority::open(store, GenesisPolicy::None).expect("open authority"),
    );

    let mut svc2 =
        SqlService::new().expect("open SqlService").with_audit(sink2);
    svc2.register_procedure_provider(Arc::new(AlwaysOkProvider));
    svc2.attach_authority(authority);
    svc2.set_principal("user:alice".to_string());
    svc2.set_enforce_capabilities(true);
    svc2.execute("CALL wasmos.test.ok()")
        .expect("enforce=true + matching grant permits");

    let events_enforced = recorder2.events();
    assert!(
        events_enforced.is_empty(),
        "successful CALL under enforce=true + matching grant must \
         not emit any audit events from the SqlService layer \
         (provider-side success events belong to the provider); \
         got {events_enforced:?}"
    );
}

// ---------------------------------------------------------------------
// Procedure-not-found emits ZERO audit events. A missing procedure is
// a configuration bug, not evidentiary of a policy decision — the
// central-check boundary never ran, so there's nothing to record.
// ---------------------------------------------------------------------

#[test]
fn procedure_not_found_emits_zero_audit_events_from_sql_service_layer() {
    let (svc, _authority, recorder) = build_svc_with_recorder();
    let err = svc
        .execute("CALL wasmos.nonexistent.method()")
        .expect_err("unknown procedure must error");
    assert!(
        matches!(err, wasmos_runtime::sql::SqlError::NotFound(_)),
        "expected NotFound, got {err:?}"
    );
    let events = recorder.events();
    assert!(
        events.is_empty(),
        "procedure-not-found path must not emit any audit events \
         from the SqlService layer; got {events:?}"
    );
}
