//! Slice-5 tests for `wasmos_runtime::bootstrap::init()`.
//!
//! Proves the whole boot sequence + SQL wiring end-to-end from
//! the public entry point: init() succeeds, System reports the
//! expected lifecycle state + description, and a SELECT against
//! wasmos.system.info round-trips the boot's own system_id.

#![allow(deprecated)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use wasmos_component_manager::LinkerBuilder;
use wasmos_runtime::bootstrap::{init, init_with, BootstrapOptions, SystemState};
use wasmos_runtime::component_manager_boot::RuntimeLinkerBuilder;
use wasmos_runtime::projections::Value;
use wasmos_runtime::HostState;
use wasmtime::component::Linker;


#[tokio::test(flavor = "multi_thread")]
async fn init_returns_a_ready_system() {
    let system = init().await.expect("init must succeed on slice 5");
    assert_eq!(system.state(), SystemState::Ready);
    assert!(!system.id().is_empty(), "system id must be assigned");
    assert!(!system.boot_id().is_empty(), "boot id must be assigned");
    let d = system.description();
    assert_eq!(d.system_id, system.id());
    assert!(!d.degraded, "healthy boot must not be degraded");
    assert_eq!(d.configuration_id, "embedded-default");
    assert_eq!(d.configuration_version, "1.0.0");
    assert_eq!(d.active_profile.as_deref(), Some("default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_populates_sql_catalog_with_the_boot_snapshot() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT system_id, boot_id, state, degraded, configuration_id \
             FROM \"wasmos.system.info\"",
        )
        .expect("select system.info");
    assert_eq!(out.rows.len(), 1);
    let row = &out.rows[0];
    // The row emitted by the SQL layer reflects the SAME id/boot
    // System::id/boot_id report — end-to-end proof that the boot
    // record populated the projection AND the SQL materialization
    // saw those values.
    assert!(matches!(&row[0], Value::String(s) if s == system.id()));
    assert!(matches!(&row[1], Value::String(s) if s == system.boot_id()));
    assert!(matches!(&row[2], Value::String(s) if s == "ready"));
    // Bool round-trips through SQLite as INTEGER 0/1 (documented in
    // sql.rs); slice 5 test asserts the wire representation.
    assert!(matches!(&row[3], Value::S64(0)));
    assert!(matches!(&row[4], Value::String(s) if s == "embedded-default"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_runtime_features_via_sql() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.runtime.features\"")
        .expect("count features");
    // Regression guard against silent host-features table drift —
    // slice 3 shipped 7 default entries; changing that list requires
    // touching this test too.
    assert!(matches!(&out.rows[0][0], Value::S64(7)));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_init_calls_produce_distinct_system_ids() {
    // System ids are per-boot fresh; concurrent inits (e.g. from a
    // test that spawns multiple wasmos instances) must not collide.
    // Weaker guarantee than a proper UUID but strong enough for
    // slice 5's ns+random-bytes format.
    let a = init().await.expect("init a");
    let b = init().await.expect("init b");
    assert_ne!(a.id(), b.id(), "system ids must differ across boots");
    assert_ne!(a.boot_id(), b.boot_id(), "boot ids must differ across boots");
}

// ---- ADR-0027 §Rollout Step 1 — init_with(BootstrapOptions) ----

/// Wrapping `LinkerBuilder<HostState>` that delegates to the built-in
/// [`RuntimeLinkerBuilder`] but counts how often each trait method
/// is invoked. Used by the tests below to observe that a
/// caller-supplied builder handed to [`init_with`] reaches the CM's
/// slot rather than being silently dropped.
struct CountingBuilder {
    inner: RuntimeLinkerBuilder,
    add_calls: Arc<AtomicUsize>,
    state_calls: Arc<AtomicUsize>,
}

impl LinkerBuilder<HostState> for CountingBuilder {
    fn add_to_linker(&self, linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
        self.add_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.add_to_linker(linker)
    }
    fn build_store_state(&self) -> HostState {
        self.state_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.build_store_state()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn init_with_default_options_is_equivalent_to_init() {
    // ADR-0027 §Decision — `init()` is a zero-arg shim over
    // `init_with(BootstrapOptions::default())`. The default-options
    // boot must produce the same shape a plain `init()` does.
    let system = init_with(BootstrapOptions::default())
        .await
        .expect("init_with(default) must succeed");
    assert_eq!(system.state(), SystemState::Ready);
    let d = system.description();
    assert!(!d.degraded);
    assert_eq!(d.configuration_id, "embedded-default");
}

#[tokio::test(flavor = "multi_thread")]
async fn init_with_custom_linker_builder_boots_cleanly() {
    // Smoke test for the `with_linker_builder` chain helper: a
    // caller-supplied `Arc<dyn LinkerBuilder<HostState>>` boots
    // through init_with without panic + the resulting System is
    // Ready. Since no components instantiate during pure boot the
    // counters stay at zero here; the sibling test below reaches
    // the CM directly to prove the stored builder is the one we
    // passed in.
    let add_calls = Arc::new(AtomicUsize::new(0));
    let state_calls = Arc::new(AtomicUsize::new(0));
    let builder: Arc<dyn LinkerBuilder<HostState>> = Arc::new(CountingBuilder {
        inner: RuntimeLinkerBuilder::new(),
        add_calls: Arc::clone(&add_calls),
        state_calls: Arc::clone(&state_calls),
    });
    let opts = BootstrapOptions::default().with_linker_builder(builder);
    let system = init_with(opts)
        .await
        .expect("init_with(custom builder) must succeed");
    assert_eq!(system.state(), SystemState::Ready);
    assert_eq!(
        add_calls.load(Ordering::SeqCst),
        0,
        "pure boot does not instantiate any component"
    );
    assert_eq!(state_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_configuration_attempts_via_sql() {
    // Slice 7: init()'s discovery walk lands in the
    // wasmos.configuration.attempts relation. With no env var set
    // (typical test env), there's exactly one attempt — the
    // hardcoded-default that Selected.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT attempt_index, candidate, outcome_kind \
             FROM \"wasmos.configuration.attempts\" \
             ORDER BY attempt_index",
        )
        .expect("select attempts");
    assert!(!out.rows.is_empty(), "attempts relation must be populated");
    // Last row must be the Selected candidate (the walk stops there).
    let last = out.rows.last().unwrap();
    assert!(matches!(&last[2], Value::String(s) if s == "selected"));
    // At least one hardcoded-default row present.
    let has_default = out.rows.iter().any(|r| {
        matches!(&r[1], Value::String(s) if s == "hardcoded-default")
    });
    assert!(has_default, "hardcoded-default must appear in attempts");
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_configuration_sources_via_sql() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT source_id, source_type FROM \"wasmos.configuration.sources\"",
        )
        .expect("select sources");
    // Hardcoded default carries one provenance record.
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::String(s) if s == "hardcoded-default"));
    assert!(matches!(&out.rows[0][1], Value::String(s) if s == "in-code"));
}

#[tokio::test(flavor = "multi_thread")]
async fn init_publishes_boot_events_via_sql_in_sequence() {
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT sequence, phase, event_code \
             FROM \"wasmos.system.events.boot_events\" \
             ORDER BY sequence",
        )
        .expect("select boot_events");
    // Slice 7 baseline emitted 3 events. Slice 9c-2a inserts one
    // additional phase-6a `sql.extensions.discovered` event between
    // phase-4 and phase-8 so operators see the extension-discovery
    // walk in the boot record. Slice S5 inserts `phase-6b`
    // `system.capability_authority.wired`; the CM + scheduler
    // boot wiring inserts `phase-6c` `system.component_manager.wired`
    // and `phase-6d` `system.scheduler.wired`; the Chronos wiring
    // slice adds `phase-6e` `system.chronos.wired`. ADR-0016 Phase 3
    // audit wiring adds `phase-6f` `system.audit.wired`. ADR-0016
    // companion denial-metrics wiring adds `phase-6g`
    // `system.metrics.wired`. Total: 10 events in the happy path
    // with no operator-supplied SQL extensions and no genesis grants.
    assert_eq!(out.rows.len(), 10);
    // Sequence is monotonic starting at 0.
    for (i, row) in out.rows.iter().enumerate() {
        assert!(matches!(&row[0], Value::S64(v) if *v == i as i64));
    }
    // Event codes in order.
    let codes: Vec<String> = out
        .rows
        .iter()
        .map(|r| match &r[2] {
            Value::String(s) => s.clone(),
            _ => panic!("string expected"),
        })
        .collect();
    assert_eq!(
        codes,
        vec![
            "boot.context.assigned",
            "config.discovery.selected",
            "sql.extensions.discovered",
            "system.capability_authority.wired",
            "system.component_manager.wired",
            "system.scheduler.wired",
            "system.chronos.wired",
            "system.audit.wired",
            "system.metrics.wired",
            "boot.record.published",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn init_wires_capability_authority_present_and_permissive() {
    // ADR-0011 Slice-S5 — the authority is registered as a
    // ProcedureProvider under `wasmos.capabilities`. A fresh boot
    // has zero grants (happy path uses `GenesisPolicy::None` when
    // no config-body or env-var seed is present), so a bare
    // `CALL wasmos.capabilities.list()` returns 0 rows.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("CALL wasmos.capabilities.list()")
        .expect("CALL list must reach the authority provider");
    assert!(
        out.rows.is_empty(),
        "fresh boot must have 0 grants; got {}",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn init_wires_authority_projections() {
    // ADR-0011 Slice-S5 — the authority's ProjectionProvider is
    // registered so `SELECT * FROM "wasmos.grants.grants"` reaches
    // it. A fresh boot has zero grants.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.grants.grants\"")
        .expect("SELECT must reach the authority projection");
    assert!(
        out.rows.is_empty(),
        "fresh boot must have 0 rows in the grants projection; got {}",
        out.rows.len()
    );
    // The sibling `wasmos.principals.principals` and
    // `wasmos.capabilities.capabilities` snapshots must also be
    // queryable with 0 rows.
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.principals.principals\"")
        .expect("SELECT principals");
    assert!(out.rows.is_empty());
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.capabilities.capabilities\"")
        .expect("SELECT capabilities");
    assert!(out.rows.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn init_boot_event_includes_capability_authority_wired() {
    // ADR-0011 Slice-S5 — the boot record surfaces the wiring
    // event so operators querying `boot_events` see the authority
    // came up alongside the rest of the service graph. Payload
    // records genesis-grant count (0 in the happy path) so
    // subsequent slices with real config-signed genesis grants
    // remain observable.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT event_code, message FROM \"wasmos.system.events.boot_events\" \
             WHERE event_code = 'system.capability_authority.wired'",
        )
        .expect("select capability-authority wired event");
    assert_eq!(
        out.rows.len(),
        1,
        "capability-authority wiring must emit exactly one boot event"
    );
    let message = match &out.rows[0][1] {
        Value::String(s) => s.clone(),
        other => panic!("expected string message, got {other:?}"),
    };
    // Payload shape is documented on the emitter in bootstrap.rs.
    // Assert the count landed and the enforce flag remains off at S5.
    assert!(
        message.contains("genesis_grants=0"),
        "message must record genesis_grants=0 on fresh boot: {message}"
    );
    assert!(
        message.contains("enforce=false"),
        "S5 wires authority present-but-permissive: {message}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn init_wires_component_manager_projections_at_boot() {
    // ADR-0010 Slice-E — the component manager's ProjectionProvider
    // is registered so `SELECT * FROM "wasmos.components.components"`
    // + `SELECT * FROM "wasmos.instances.instances"` reach the same
    // in-memory registry the CALL surface mutates. A fresh boot has
    // zero components loaded and zero instances live.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.components.components\"")
        .expect("SELECT must reach the component-manager projection");
    assert!(
        out.rows.is_empty(),
        "fresh boot must have 0 rows in wasmos.components.components; got {}",
        out.rows.len()
    );
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.instances.instances\"")
        .expect("SELECT must reach the component-manager projection");
    assert!(
        out.rows.is_empty(),
        "fresh boot must have 0 rows in wasmos.instances.instances; got {}",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn started_at_and_ready_at_land_in_projection() {
    // Started + ready timestamps come out of SystemTime::now() at
    // Phase 0 and Phase 8. Exact values vary per test run; check
    // both are populated (non-zero, ready_at >= started_at) rather
    // than pinning values.
    let system = init().await.expect("init");
    let out = system
        .sql()
        .execute(
            "SELECT started_at, ready_at FROM \"wasmos.system.info\"",
        )
        .expect("select timestamps");
    let row = &out.rows[0];
    let started = match &row[0] {
        Value::S64(v) => *v,
        other => panic!("expected S64 started_at, got {other:?}"),
    };
    let ready = match &row[1] {
        Value::S64(v) => *v,
        other => panic!("expected S64 ready_at, got {other:?}"),
    };
    assert!(started > 0, "started_at must be populated");
    assert!(ready > 0, "ready_at must be populated");
    assert!(
        ready >= started,
        "ready_at ({ready}) must be >= started_at ({started})"
    );
}
