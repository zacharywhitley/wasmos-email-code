//! ADR-0011 §Rollout S7 migration-runway — end-to-end shadow-denial
//! observability at boot.
//!
//! Boots the runtime through the public `init()` entry point with the
//! defaults (enforce=false, shadow_enforce=true), makes a CALL whose
//! declared `required_capability` won't match any grant, and asserts:
//!
//! - The CALL succeeded (permissive-mode preserved).
//! - The `wasmos.system.metrics.denials` projection surfaces a
//!   `mode = 'shadow'` row for the observation, distinct from any
//!   live-enforcement row shape.
//!
//! Second test: the `system.capability_authority.wired` boot event
//! records the resolved `shadow_enforce` posture in its payload, so
//! operators can audit the boot record for the migration-runway
//! wiring without a live CALL.
//!
//! Third test: the projection's schema exposes the leading `mode`
//! column so `WHERE mode = 'shadow'` filter queries work.

use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn shadow_denied_call_lands_row_in_denials_projection_with_mode_shadow() {
    let mut system = init().await.expect("init must succeed");

    // Under the default happy-path boot: enforce=false,
    // shadow_enforce=true. Confirm both.
    assert!(
        !system.sql().enforce_capabilities(),
        "happy-path boot must be enforce=false"
    );
    assert!(
        system.sql().shadow_enforce_capabilities(),
        "happy-path boot must be shadow_enforce=true"
    );

    // Switch the caller principal to a user with no grants. The
    // service:wasmos-runtime bootstrap-paradox seed permits every
    // `wasmos:capability-authority/*` cap, so we'd never see a
    // shadow row from the default principal — flip to `user:mallory`.
    system.sql_mut().set_principal("user:mallory".to_string());

    // CALL wasmos.capabilities.list requires
    // `wasmos:capability-authority/admin` — mallory has no grant, so
    // the shadow layer records the "would deny" observation. Under
    // enforce=false + shadow=true the CALL STILL SUCCEEDS.
    let out = system
        .sql()
        .execute("CALL wasmos.capabilities.list()")
        .expect(
            "permissive-mode CALL must succeed under enforce=false, \
             even when the shadow layer records a would-deny observation",
        );
    // list returns an empty rows table for the zero-grant baseline.
    assert_eq!(out.rows.len(), 0);

    // Re-materialize the projection so the counter bump lands in the
    // queryable :memory: table. Same pattern
    // `bootstrap_denial_metrics.rs::authority_check_deny_lands_row_in_denials_projection`
    // uses after driving a `check` bump.
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh after shadow bump");

    // Assert exactly one shadow row for the observed denial. The
    // filter guards against the bootstrap-paradox path emitting any
    // additional counters during boot itself (it doesn't, by
    // construction — the paradox seed returns Permit — but the
    // WHERE clause pins the assertion to the row this test
    // produced).
    let out = system
        .sql()
        .execute(
            "SELECT mode, kind, tenant, capability, subject_kind, count \
             FROM \"wasmos.system.metrics.denials\" \
             WHERE mode = 'shadow'",
        )
        .expect("select shadow denials");
    assert_eq!(
        out.rows.len(),
        1,
        "one CALL that would deny ⇒ one shadow row; got {:?}",
        out.rows,
    );
    let row = &out.rows[0];
    assert!(matches!(&row[0], Value::String(s) if s == "shadow"));
    assert!(
        matches!(&row[1], Value::String(s)
            if s == "shadow.wasmos.sql-service.call.denied"),
        "shadow rows must carry the SHADOW_KIND_PREFIX'd kind; got {:?}",
        row[1],
    );
    // tenant matches the boot-resolved default per audit-boot.
    assert!(
        matches!(&row[2], Value::String(s) if s == "default"),
        "tenant should be the hardcoded-config default; got {:?}",
        row[2],
    );
    assert!(
        matches!(&row[3], Value::String(s) if s == "wasmos:capability-authority/admin"),
        "capability = the one the shadow check refused; got {:?}",
        row[3],
    );
    assert!(
        matches!(&row[4], Value::String(s) if s == "user"),
        "subject_kind = 'user' for user:mallory; got {:?}",
        row[4],
    );
    match &row[5] {
        Value::S64(n) => assert_eq!(*n, 1i64, "one shadow bump ⇒ count = 1"),
        other => panic!("count column must be S64, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn boot_event_records_shadow_enforce_posture() {
    // The `system.capability_authority.wired` event's payload must
    // include the resolved shadow_enforce flag so operators can query
    // the boot record for the migration-runway wiring without
    // spinning up a live CALL.
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute(
            "SELECT message FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.capability_authority.wired'",
        )
        .expect("select wired event");
    assert_eq!(out.rows.len(), 1);
    let msg = match &out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    // Default happy-path boot: shadow_enforce=true.
    assert!(
        msg.contains("shadow_enforce=true"),
        "wired event must record the shadow_enforce flag; got {msg}"
    );
    // enforce=false is the pre-flip default; still present alongside
    // the new shadow key.
    assert!(
        msg.contains("enforce=false"),
        "wired event must still record the enforce flag; got {msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn shadow_enforce_projection_starts_with_mode_column() {
    // Regression guard on the schema shape — the projection's
    // relation-definition now carries a `mode` column (leading).
    // Query it by name to confirm the SqlService materialized the
    // relation with the new column and in the expected order.
    let system = init().await.expect("init must succeed");
    system
        .sql()
        .execute("CALL wasmos.system.refresh()")
        .expect("refresh");
    // PRAGMA table_info returns one row per column with the column
    // name in position 1. Uses sqlite dot-separated dialect since
    // wasmos.* schemas materialize into SQLite.
    let out = system
        .sql()
        .execute("PRAGMA table_info(\"wasmos.system.metrics.denials\")")
        .expect("pragma table_info");
    let col_names: Vec<String> = out
        .rows
        .iter()
        .filter_map(|r| match r.get(1) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        col_names,
        vec![
            "mode".to_string(),
            "kind".to_string(),
            "tenant".to_string(),
            "capability".to_string(),
            "subject_kind".to_string(),
            "count".to_string(),
        ],
        "denials projection must expose the mode column as the leading position",
    );
}
