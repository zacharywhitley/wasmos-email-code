//! Tests for the audit-sink boot wiring — ADR-0016 Phase 3.
//!
//! Exercises the boot path through the public `init()` entry point:
//! - The `system.audit.wired` event lands in the boot_events
//!   projection with the expected phase + label payload.
//! - The two scoped-sink accessors (`System::chronos_audit_sink`,
//!   `System::authority_audit_sink`) return live handles that
//!   accept `record(...)` calls (backed by NullAuditSink today, so
//!   no assertion on the audit substrate itself).
//!
//! The env-var / config-body path parsing is unit-tested inside
//! `audit_boot`; this file covers only the boot-emit + handle-
//! exposure shape a Phase 4/5 consumer will rely on.

use wasmos_audit::{AuditEvent, Outcome};
use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn audit_boot_event_present() {
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute(
            "SELECT phase, event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.audit.wired'",
        )
        .expect("select audit wired event");
    assert_eq!(
        out.rows.len(),
        1,
        "audit wiring must emit exactly one boot event"
    );
    // Phase letter should be 6f (adjacent to chronos's 6e).
    assert!(
        matches!(&out.rows[0][0], Value::String(s) if s == "phase-6f"),
        "expected phase-6f, got {:?}",
        out.rows[0][0]
    );
    let msg = match &out.rows[0][2] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    // Fresh boot with no operator overrides → NullNoConfig.
    assert!(
        msg.contains("sink=null-no-config"),
        "hardcoded-default boot must land on null-no-config sink: {msg}"
    );
    assert!(
        msg.contains("tenant=default"),
        "hardcoded-default boot must land on the default tenant: {msg}"
    );
    assert!(
        msg.contains("storage_path=<none>"),
        "hardcoded-default boot must record storage_path=<none>: {msg}"
    );
    assert!(
        msg.contains("consumers=chronos,capability-authority"),
        "audit wiring must record the consumer set: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scoped_sinks_exposed_via_system_accessors() {
    let system = init().await.expect("init must succeed");
    let chronos_sink = system.chronos_audit_sink();
    let authority_sink = system.authority_audit_sink();
    // Both handles are live and accept records (NullAuditSink under
    // the hood — the returned id is 32 zero bytes).
    let id_a = chronos_sink.record(AuditEvent::new(
        "wasmos.chronos.job.create",
        "create-job",
        Outcome::Success,
    ));
    let id_b = authority_sink.record(AuditEvent::new(
        "wasmos.capabilities.grant",
        "grant",
        Outcome::Success,
    ));
    assert_eq!(id_a, vec![0u8; 32]);
    assert_eq!(id_b, vec![0u8; 32]);
}
