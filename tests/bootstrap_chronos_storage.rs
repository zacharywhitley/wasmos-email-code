//! Tests for the Chronos boot wiring — `system.chronos.wired` boot
//! event + store selection.
//!
//! Test B (chronos_storage_path_config_uses_sqlite_when_present) is
//! deliberately deferred: exercising the sqlite branch through the
//! public `init()` entry point requires a componentized
//! `wasmos:configuration/provider` that returns a body carrying
//! `chronos.storage_path` — the discovery walk has no shorter path
//! into the body-parse code from an integration test. The parser
//! itself (`chronos_boot::load_chronos_storage_path`) is covered by
//! the unit tests in that module; the boot wiring's fallback
//! branch is exercised here via the "path absent → in-memory"
//! case, which is the shape a fresh boot with no configuration
//! override lands on.

use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn chronos_boot_event_present() {
    let system = init().await.expect("init must succeed");

    // The boot record must carry exactly one `system.chronos.wired`
    // event — mirrors the shape the sibling scheduler / component-
    // manager / capability-authority wiring events take. Absent
    // event means bootstrap regressed on the chronos wiring emit.
    let out = system
        .sql()
        .execute(
            "SELECT phase, event_code, message \
             FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.chronos.wired'",
        )
        .expect("select chronos wired event");
    assert_eq!(
        out.rows.len(),
        1,
        "chronos wiring must emit exactly one boot event"
    );
    // Phase letter should be 6e (adjacent to the scheduler's 6d).
    assert!(
        matches!(&out.rows[0][0], Value::String(s) if s == "phase-6e"),
        "expected phase-6e, got {:?}",
        out.rows[0][0]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chronos_storage_path_absent_uses_in_memory() {
    // Fresh boot with no operator configuration override lands on
    // the hardcoded-default configuration body, which carries no
    // `chronos.storage_path`. The wiring event's payload records
    // the selected store kind — `store=in-memory` is the "not
    // configured" shape.
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute(
            "SELECT message FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.chronos.wired'",
        )
        .expect("select chronos wired event");
    let msg = match &out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    assert!(
        msg.contains("store=in-memory"),
        "absent chronos.storage_path must land on in-memory store: {msg}"
    );
    assert!(
        msg.contains("driver=spawned"),
        "wiring payload must record driver=spawned: {msg}"
    );
    assert!(
        msg.contains("dispatcher=stub"),
        "wiring payload must record dispatcher=stub (pre-swap): {msg}"
    );
}
