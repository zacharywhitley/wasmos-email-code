//! ADR-0011 Slice-S7 — env-var enforcement flip at boot.
//!
//! Lives in its own integration-test file (separate cargo test
//! binary → separate process) so the `WASMOS_CAPABILITY_AUTHORITY_ENFORCE`
//! env var this test sets does not bleed into a concurrent
//! `bootstrap_init` test binary observing `enforce=false`.

use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn init_with_enforce_flag_flips_svc() {
    // Scoped env-var guard — Drop clears the var even on panic so
    // subsequent test runs in this same process (rare, but possible
    // under `cargo nextest` re-runs) start clean.
    struct EnvGuard;
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            std::env::remove_var("WASMOS_CAPABILITY_AUTHORITY_ENFORCE");
        }
    }
    let _guard = EnvGuard;
    std::env::set_var("WASMOS_CAPABILITY_AUTHORITY_ENFORCE", "true");

    let system = init().await.expect("init with enforce=true");
    assert!(
        system.sql().enforce_capabilities(),
        "enforce flag must flip svc.enforce_capabilities() to true when \
         WASMOS_CAPABILITY_AUTHORITY_ENFORCE=true is set at boot"
    );

    // The wiring event's payload records the resolved enforce flag,
    // so the boot record surfaces the posture even without querying
    // the SqlService directly.
    let out = system
        .sql()
        .execute(
            "SELECT message FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.capability_authority.wired'",
        )
        .expect("select wired event");
    let msg = match &out.rows[0][0] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    assert!(
        msg.contains("enforce=true"),
        "wired event must record enforce=true when the flag flips: {msg}"
    );

    // The flip also emits a distinct `enforce_flipped` event so
    // operators see it as a discrete boot-record entry — bumps the
    // happy-path 7-event count to 8 for this boot.
    let out = system
        .sql()
        .execute(
            "SELECT event_code FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.capability_authority.enforce_flipped'",
        )
        .expect("select flipped event");
    assert_eq!(
        out.rows.len(),
        1,
        "enforce=true must emit exactly one enforce_flipped event"
    );

    // Boot-event total is exactly one more than the happy path.
    // Happy-path baseline is 10 (see bootstrap_init.rs — the
    // ADR-0016 companion denial-metrics wiring added
    // `system.metrics.wired` alongside the existing phases);
    // enforce=true bumps to 11 by adding the `enforce_flipped`
    // event.
    let out = system
        .sql()
        .execute(
            "SELECT COUNT(*) FROM \"wasmos.system.events.boot_events\"",
        )
        .expect("count boot events");
    assert!(
        matches!(&out.rows[0][0], Value::S64(11)),
        "enforce=true must bump boot-event count to 11, got {:?}",
        out.rows[0][0]
    );
}
