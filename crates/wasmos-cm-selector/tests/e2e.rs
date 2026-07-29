//! End-to-end integration tests for `run_bootstrap_with_cm`.
//!
//! The three test scenarios below map onto the ADR-014 Phase-8
//! (WasmOS integration) selection matrix documented in `src/lib.rs`:
//!
//! * `wasmtime-native` feature on → `Auto` mode picks Native.
//! * only `wasmtime-core` feature on → `Auto` mode falls back to
//!   Portable.
//! * neither feature on → selection returns a diagnostic
//!   `InitError::ProviderInstantiationFailure` at
//!   `InitState::Instantiating`.
//!
//! Every scenario also confirms that when `component-model` is
//! *not* in the resolved graph (e.g. an operator asks only for
//! `wasi.filesystem`), the Phase-8 hook is a clean no-op — the
//! boot still lands at `InitState::Running` and both
//! `selection` / `info` come back `None`.

// This entire file exercises the DEPRECATED
// `run_bootstrap_with_cm` / `BootstrapWithCm` compatibility shim, so
// it only builds under the `compat-shim` feature (which the
// `wasmtime-core` / `wasmtime-native` provider features also
// auto-enable). The promoted API is covered by the new
// `run_bootstrap_populates_*` / `run_bootstrap_leaves_cm_selection_none_*`
// tests in `wasmos-init/src/lib.rs`.
#![cfg(feature = "compat-shim")]
// Some helpers / imports are only exercised under specific feature
// combinations; suppress the dead-code lint at the crate level so
// every gated combination compiles cleanly without an inner
// `#[allow]` on each helper.
#![allow(dead_code, unused_imports)]
// Suppress deprecation warnings for the duration of the compat cycle.
#![allow(deprecated)]

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry, Requirement,
    RequirementClass,
};
use wasmos_cm_selector::{
    render_component_model_selection, run_bootstrap_with_cm, ProviderKind, SelectionMode,
};
use wasmos_init::{InitConfig, InitErrorCause, InitState};
use wasmos_machine::{BootstrapCapabilities, StaticProbeSource, WasmFeature};

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).unwrap()
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id).unwrap()
}

/// Builds the smallest InitConfig that requests the
/// `component-model` capability, so the resolver will bind it and
/// the Phase-8 hook actually runs.
fn config_requesting_cm() -> InitConfig {
    let mut cfg = InitConfig::default();
    cfg.desired_system.push(Requirement {
        capability: cap("component-model"),
        class: RequirementClass::Required,
        policy: std::collections::BTreeMap::new(),
    });
    cfg
}

fn cm_provider_registry() -> ProviderRegistry {
    let mut reg = ProviderRegistry::new();
    reg.register(Provider::new(
        pid("wasmtime-native-cm"),
        cap("component-model"),
        ProviderProvenance::RuntimeNative,
    ));
    reg
}

fn probe_with_native_cm() -> StaticProbeSource {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.push(WasmFeature::CoreWasm);
    caps.core_wasm_features
        .push(WasmFeature::NativeComponentModel);
    StaticProbeSource::new(caps)
}

fn probe_without_native_cm() -> StaticProbeSource {
    let mut caps = BootstrapCapabilities::empty();
    caps.core_wasm_features.push(WasmFeature::CoreWasm);
    StaticProbeSource::new(caps)
}

// ----- No CM requested — Phase-8 hook is a clean no-op ---------------

#[test]
fn no_cm_requirement_skips_selector_gracefully() {
    let cfg = InitConfig::default(); // desired_system empty
    let providers = ProviderRegistry::new();
    let result = run_bootstrap_with_cm(
        cfg,
        &probe_with_native_cm(),
        "wasmtime-test",
        providers,
        None,
        None,
    )
    .expect("empty desired_system must reach RUNNING");
    assert_eq!(result.boot.state, InitState::Running);
    assert!(result.selection.is_none());
    assert!(result.info.is_none());

    let rendered = render_component_model_selection(result.info.as_ref());
    assert!(rendered.contains("provider: (unbound)"));

    // The skip is logged for operator introspection.
    let msgs: Vec<&str> = result
        .boot
        .log
        .events()
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("skipping selector")),
        "expected selector-skipped log line; got {msgs:?}"
    );
}

// ----- wasmtime-native feature on ------------------------------------

#[cfg(feature = "wasmtime-native")]
#[test]
fn run_bootstrap_with_cm_selects_wasmtime_native_when_feature_on() {
    let result = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None, // default mode: Auto (via select_from_machine_default)
        None, // no name-pin
    )
    .expect("bootstrap with wasmtime-native must succeed");

    assert_eq!(result.boot.state, InitState::Running);
    assert!(result.selection.is_some(), "selection must be populated");
    let info = result.info.expect("info must be populated");
    assert_eq!(info.name, "wasmtime-native");
    assert_eq!(info.kind, ProviderKind::Native);
    assert!(info.core_runtime.is_none());

    let rendered = render_component_model_selection(Some(&info));
    assert!(rendered.contains("provider: wasmtime-native"));
    assert!(!rendered.contains("core-runtime"));

    // Selection event lands in the log.
    let msgs: Vec<&str> = result
        .boot
        .log
        .events()
        .iter()
        .map(|e| e.message.as_str())
        .collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("selected provider = wasmtime-native")),
        "expected selection log line; got {msgs:?}"
    );
}

// ----- only wasmtime-core feature on ---------------------------------

#[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
#[test]
fn run_bootstrap_with_cm_falls_back_to_wasmtime_core_when_only_core_feature_on() {
    // Even with the machine advertising NCM, a build carrying only
    // `wasmtime-core` has no Native provider to reach for; Auto
    // falls back to Portable and the operator sees wasmtime-core.
    let result = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,
        None,
    )
    .expect("bootstrap with wasmtime-core fallback must succeed");

    assert_eq!(result.boot.state, InitState::Running);
    let info = result.info.expect("info populated");
    assert_eq!(info.name, "wasmtime-core");
    assert_eq!(info.kind, ProviderKind::Portable);
    assert_eq!(info.core_runtime, Some("wasmtime"));

    let rendered = render_component_model_selection(Some(&info));
    assert!(rendered.contains("provider: wasmtime-core"));
    assert!(rendered.contains("core-runtime: wasmtime"));
}

// The same test — but for the "machine says no native CM" path, we
// STILL succeed on wasmtime-core because Portable selection is
// content with whatever Core-Wasm surface Wasmtime exposes.
#[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
#[test]
fn run_bootstrap_with_cm_portable_mode_when_machine_lacks_native_cm() {
    let result = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_without_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,
        None,
    )
    .expect("Portable selection over wasmtime-core must succeed");
    let info = result.info.expect("info populated");
    assert_eq!(info.name, "wasmtime-core");
    assert_eq!(info.kind, ProviderKind::Portable);
}

// ----- no providers at all -------------------------------------------

#[cfg(not(any(feature = "wasmtime-core", feature = "wasmtime-native")))]
#[test]
fn run_bootstrap_with_cm_errors_when_no_providers_compiled_in() {
    let err = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,
        None,
    )
    .expect_err("no providers → selector must fail");
    assert_eq!(err.phase, InitState::Instantiating);
    assert_eq!(err.cause, InitErrorCause::ProviderInstantiationFailure);
    assert_eq!(err.subsystem.as_deref(), Some("component-model"));
    // The InitError explanation carries the selector's diagnostic.
    let msg = format!("{err}");
    assert!(
        msg.contains("component-model selection failed"),
        "expected wrapped selector message, got: {msg}"
    );
}

// The "no providers" build additionally proves that a component-model
// request whose desired_system field is empty still succeeds — we
// must not fail the bootstrap just because no provider is compiled
// in unless the operator actually asked for CM.
#[cfg(not(any(feature = "wasmtime-core", feature = "wasmtime-native")))]
#[test]
fn no_providers_but_no_cm_request_still_reaches_running() {
    let result = run_bootstrap_with_cm(
        InitConfig::default(),
        &probe_with_native_cm(),
        "wasmtime-test",
        ProviderRegistry::new(),
        None,
        None,
    )
    .expect("empty request must succeed even with no providers");
    assert_eq!(result.boot.state, InitState::Running);
    assert!(result.info.is_none());
}

// ----- operator mode override ----------------------------------------

// When the operator passes `Some(SelectionMode::Native)` explicitly
// on a build carrying only the Portable provider, the selector must
// refuse (not silently fall back). This exercises the ADR-014
// Decision > Provider selection invariant ("explicit mode is
// stricter than auto") end-to-end through wasmos-init.
#[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
#[test]
fn operator_forced_native_mode_errors_when_only_portable_available() {
    let err = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        Some(SelectionMode::Native),
        None,
    )
    .expect_err("Native mode with only Portable available must fail");
    assert_eq!(err.phase, InitState::Instantiating);
    assert_eq!(err.cause, InitErrorCause::ProviderInstantiationFailure);
}

// ---------------------------------------------------------------------
// 2026-07-28 ADR-014 Phase-8 promotion — equivalence + inspect
// round-trip
// ---------------------------------------------------------------------

// The deprecated `run_bootstrap_with_cm(None, None)` compat shim must
// return the same state / selection shape as calling
// `wasmos_init::run_bootstrap` directly. Guards the deprecation
// window: any drift between the two entry points would trip this
// test before the shim is removed.
#[cfg(feature = "wasmtime-core")]
#[test]
fn run_bootstrap_and_run_bootstrap_with_cm_return_equivalent_state() {
    use wasmos_init::run_bootstrap;

    let direct = run_bootstrap(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
    )
    .expect("direct run_bootstrap must succeed");

    let via_shim = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,
        None,
    )
    .expect("shim run_bootstrap_with_cm must succeed");

    // Both paths land at RUNNING with a populated selection.
    assert_eq!(direct.state, via_shim.boot.state);
    assert!(direct.cm_selection.is_some());
    assert!(via_shim.selection.is_some());
    // The descriptor is the load-bearing observable — it comes from
    // `SelectionResult::describe`, so both entry points must produce
    // structurally identical `ProviderInfo`s.
    let d_info = direct.cm_info.as_ref().expect("direct cm_info populated");
    let s_info = via_shim.info.as_ref().expect("shim info populated");
    assert_eq!(d_info.name, s_info.name);
    assert_eq!(d_info.kind, s_info.kind);
    assert_eq!(d_info.core_runtime, s_info.core_runtime);
    assert_eq!(d_info.wit_version, s_info.wit_version);
}

// The promoted `BootResult.cm_info` must flow through `wasmos-inspect`
// unchanged — the operator-UX renderer reads it from the same
// descriptor whether the caller went through the compat shim or the
// direct entry point. Guards the "promotion doesn't lose data on the
// way to inspect" invariant end-to-end.
#[cfg(feature = "wasmtime-core")]
#[test]
fn bootresult_cm_selection_survives_inspect_round_trip() {
    use wasmos_graph::{DesiredGraph, GraphSet, RunningGraph};
    use wasmos_init::run_bootstrap;
    use wasmos_inspect::{render, Inspect};

    let boot = run_bootstrap(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
    )
    .expect("bootstrap must succeed under wasmtime-core");

    let info = boot.cm_info.expect("cm_info populated");

    // Build a minimal GraphSet so we can construct an Inspect — the
    // Phase-8 selection lives outside the resolver graphs, so a stub
    // GraphSet is enough.
    let running = RunningGraph::from_resolved_stub(&boot.resolved);
    let graphs = GraphSet::new(
        DesiredGraph::new(),
        boot.machine.clone(),
        boot.resolved.clone(),
        running,
    );

    let insp = Inspect::new(&graphs, &boot.providers)
        .with_component_model_selection(Some(info));
    let sel = insp
        .component_model_selection()
        .expect("inspect surfaces the selection");
    assert_eq!(sel.name, info.name);
    assert_eq!(sel.core_runtime.as_deref(), info.core_runtime);

    let rendered = render::render_component_model_selection(Some(&sel));
    assert!(
        rendered.contains(&format!("provider: {}", info.name)),
        "rendered output must name the promoted provider; got: {rendered}"
    );
}

// ---------------------------------------------------------------------
// prefer-by-name pin (ADR-014 Decision > Provider selection —
// "Consumers may pin native, portable, or auto")
// ---------------------------------------------------------------------

// Passing `prefer = Some("wasmtime-core")` on a build carrying the
// Portable provider pins the selector to that name — the shim
// re-runs `select()` with a `SelectionConfig::with_preference` even
// when `mode` is left `None`. Verifies both branches of the "override
// wins" path: `prefer.is_some()` alone triggers the re-run.
#[cfg(feature = "wasmtime-core")]
#[test]
fn run_bootstrap_with_cm_pins_provider_by_name_via_prefer() {
    let result = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,                    // no mode override
        Some("wasmtime-core"),   // pin by name
    )
    .expect("prefer=wasmtime-core must select the Portable provider");

    assert_eq!(result.boot.state, InitState::Running);
    let info = result.info.expect("info populated");
    assert_eq!(info.name, "wasmtime-core");
    assert_eq!(info.kind, ProviderKind::Portable);
    assert_eq!(info.core_runtime, Some("wasmtime"));
}

// prefer=<unknown-name> must surface as `PreferredProviderMissing`
// wrapped in `InitError::ProviderInstantiationFailure` at
// `InitState::Instantiating` — same failure taxonomy as an
// unavailable-mode override.
#[cfg(feature = "wasmtime-core")]
#[test]
fn run_bootstrap_with_cm_errors_when_prefer_names_missing_provider() {
    let err = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        None,
        Some("does-not-exist"),
    )
    .expect_err("unknown prefer name must fail cleanly");
    assert_eq!(err.phase, InitState::Instantiating);
    assert_eq!(err.cause, InitErrorCause::ProviderInstantiationFailure);
    assert_eq!(err.subsystem.as_deref(), Some("component-model"));
}
