//! End-to-end integration tests for `run_bootstrap_with_cm`.
//!
//! The three test scenarios below map onto the ADR-014 §10 Phase-8
//! selection matrix documented in `src/lib.rs`:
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

// Some helpers / imports are only exercised under specific feature
// combinations; suppress the dead-code lint at the crate level so
// every gated combination compiles cleanly without an inner
// `#[allow]` on each helper.
#![allow(dead_code, unused_imports)]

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
    )
    .expect("empty request must succeed even with no providers");
    assert_eq!(result.boot.state, InitState::Running);
    assert!(result.info.is_none());
}

// ----- operator mode override ----------------------------------------

// When the operator passes `Some(SelectionMode::Native)` explicitly
// on a build carrying only the Portable provider, the selector must
// refuse (not silently fall back). This exercises the ADR-014 §9
// "explicit mode is stricter than auto" invariant end-to-end through
// wasmos-init.
#[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
#[test]
fn operator_forced_native_mode_errors_when_only_portable_available() {
    let err = run_bootstrap_with_cm(
        config_requesting_cm(),
        &probe_with_native_cm(),
        "wasmtime-test",
        cm_provider_registry(),
        Some(SelectionMode::Native),
    )
    .expect_err("Native mode with only Portable available must fail");
    assert_eq!(err.phase, InitState::Instantiating);
    assert_eq!(err.cause, InitErrorCause::ProviderInstantiationFailure);
}
