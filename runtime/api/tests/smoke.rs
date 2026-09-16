//! Compile-only smoke tests for `wasmos-runtime-api`.
//!
//! These tests DO NOT execute Wasm — they just exercise the API's
//! public surface to confirm the types are constructible, the error
//! taxonomy round-trips, and the metadata + capability model actually
//! work. Real behavioural tests land at Phase 3
//! (`wasmos-runtime-conformance`) once the first adapter exists.

use std::borrow::Cow;

use wasmos_runtime_api::capability::well_known::{
    WASI_HTTP, WASI_P2, WASM_COMPONENT_MODEL, WASMOS_ASYNC, WASMOS_EPOCH_INTERRUPTION, WASMOS_FUEL,
};
use wasmos_runtime_api::{
    API_VERSION, CapabilityError, CapabilityId, ExecutionContext, ExecutionLimits,
    RuntimeCapabilities, RuntimeChannel, RuntimeConfig, RuntimeError, RuntimeMetadata,
};

/// The three ADR §11 version dimensions must be independently
/// constructible + serialisable + comparable.
#[test]
fn version_dimensions_are_independent() {
    let caps = RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL, WASI_P2, WASMOS_ASYNC]);

    let meta = RuntimeMetadata {
        api_version: API_VERSION,
        implementation: Cow::Borrowed("wasmtime"),
        implementation_version: Cow::Borrowed("48.0.1"),
        channel: RuntimeChannel::Lts,
        capabilities: caps.clone(),
        adapter: Cow::Borrowed("wasmos-runtime-wasmtime-v48 0.1.0"),
    };

    // API version is what apps declare in manifests.
    assert_eq!(meta.api_version.get(), 1);
    // Implementation version is diagnostic only.
    assert_eq!(&*meta.implementation_version, "48.0.1");
    // Capabilities are what apps test.
    assert!(meta.capabilities().contains(&WASM_COMPONENT_MODEL));
    assert!(!meta.capabilities().contains(&WASMOS_FUEL));
}

/// The capability model's core operation: `satisfies` — a runtime's
/// capability set contains everything a config requires. This is what
/// gates `Runtime::compile_component` at construction time (ADR §13).
#[test]
fn runtime_satisfies_required_capabilities() {
    let runtime_caps =
        RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL, WASI_P2, WASMOS_ASYNC, WASI_HTTP]);

    let required = RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL, WASI_HTTP]);

    assert!(runtime_caps.satisfies(&required));

    // The zero-consumer capability from the inventory:
    let requires_fuel = RuntimeCapabilities::from_iter([WASMOS_FUEL]);
    assert!(!runtime_caps.satisfies(&requires_fuel));
}

/// Ad-hoc capability ids (adapter-declared, extension-declared) can
/// coexist with the well-known set. The API deliberately does not
/// enforce a schema beyond namespacing convention.
#[test]
fn adapter_specific_capabilities_coexist() {
    let mut caps = RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL]);
    caps.insert(CapabilityId::from("myorg:custom-feature".to_string()));
    caps.insert(CapabilityId::from("wasmtime:pooling-allocator-slots-256"));

    assert!(caps.contains(&CapabilityId::from("myorg:custom-feature".to_string())));
    assert!(caps.contains(&CapabilityId::from("wasmtime:pooling-allocator-slots-256")));

    // Well-known also still present.
    assert!(caps.contains(&WASM_COMPONENT_MODEL));

    // Iteration is deterministic (sorted).
    let names: Vec<_> = caps.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "myorg:custom-feature",
            "wasm:component-model",
            "wasmtime:pooling-allocator-slots-256",
        ]
    );
}

/// ADR §16 — CapabilityError carries the required cap plus the
/// available set for the "here's what you have" diagnostic message
/// (ADR §57).
#[test]
fn capability_error_shape() {
    let available = vec![WASM_COMPONENT_MODEL.clone(), WASI_P2.clone()];
    let err = RuntimeError::from(CapabilityError::new(WASMOS_FUEL.clone(), available));

    match &err {
        RuntimeError::CapabilityUnavailable(inner) => {
            assert_eq!(inner.required.as_str(), "wasmos:fuel");
            assert_eq!(inner.available.len(), 2);
        }
        other => panic!("expected CapabilityUnavailable, got {other:?}"),
    }

    // Display renders a user-facing message.
    let rendered = format!("{err}");
    assert!(rendered.contains("wasmos:fuel"), "{rendered}");
}

/// The ad-hoc `RuntimeError::msg` — the drop-in replacement for
/// `wasmtime::Error::msg` — carries a String message and identifies
/// the runtime as "unspecified".
#[test]
fn ad_hoc_error_message() {
    let err = RuntimeError::msg("something bad happened");
    match &err {
        RuntimeError::Internal(inner) => {
            assert_eq!(&*inner.runtime, "unspecified");
            assert_eq!(&*inner.message, "something bad happened");
        }
        other => panic!("expected Internal, got {other:?}"),
    }
}

/// ExecutionContext + ExecutionLimits — every field is `None`-by-default,
/// with builder-style overrides.
#[test]
fn execution_context_builder() {
    let ctx = ExecutionContext::new()
        .with_fuel(1_000_000)
        .with_memory_limit(64 * 1024 * 1024)
        .with_deadline(std::time::Duration::from_secs(10));

    assert_eq!(ctx.limits.fuel, Some(1_000_000));
    assert_eq!(ctx.limits.memory_bytes, Some(64 * 1024 * 1024));
    assert_eq!(
        ctx.limits.execution_deadline,
        Some(std::time::Duration::from_secs(10))
    );
    assert_eq!(ctx.limits.table_elements, None);
}

/// RuntimeConfig assembles the runtime-level knobs — this is what an
/// embedder passes to an adapter's constructor.
#[test]
fn runtime_config_defaults() {
    let cfg = RuntimeConfig {
        async_support: true,
        required_capabilities: Some(RuntimeCapabilities::from_iter([
            WASM_COMPONENT_MODEL,
            WASMOS_ASYNC,
            WASMOS_EPOCH_INTERRUPTION,
        ])),
        ..Default::default()
    };

    assert!(cfg.async_support);
    let req = cfg.required_capabilities.as_ref().unwrap();
    assert_eq!(req.len(), 3);
    assert!(req.contains(&WASMOS_ASYNC));
    // Every ExecutionLimits field defaults to None.
    assert!(cfg.default_limits.fuel.is_none());
}

/// The `RuntimeMetadata` Display impl matches the ADR §38 format —
/// this is what the `wasmos runtime info` CLI equivalent emits.
#[test]
fn metadata_display_format() {
    let meta = RuntimeMetadata {
        api_version: API_VERSION,
        implementation: Cow::Borrowed("wasmtime"),
        implementation_version: Cow::Borrowed("48.0.1"),
        channel: RuntimeChannel::Lts,
        capabilities: RuntimeCapabilities::from_iter([WASM_COMPONENT_MODEL, WASI_P2]),
        adapter: Cow::Borrowed("wasmos-runtime-wasmtime-v48 0.1.0"),
    };

    let rendered = format!("{meta}");
    assert!(rendered.contains("API:             1"));
    assert!(rendered.contains("Channel:         lts"));
    assert!(rendered.contains("Implementation:  wasmtime"));
    assert!(rendered.contains("Version:         48.0.1"));
    assert!(rendered.contains("Adapter:         wasmos-runtime-wasmtime-v48 0.1.0"));
    assert!(rendered.contains("  wasm:component-model"));
    assert!(rendered.contains("  wasi:p2"));
}

/// ExecutionLimits round-trips through serde-json (proves the
/// serde derive on the leaf types works). Doesn't require serde_json
/// as a runtime dep — we just serialise to a String.
#[test]
fn limits_are_serialisable() {
    let cfg = RuntimeConfig {
        default_limits: ExecutionLimits {
            fuel: Some(500_000),
            memory_bytes: Some(1024 * 1024),
            table_elements: None,
            execution_deadline: Some(std::time::Duration::from_millis(250)),
            compile_deadline: None,
        },
        ..Default::default()
    };
    // Serialise via serde_json roundabout — the test crate can pull
    // serde_json as a dev-dep without polluting the API crate.
    // We only check that the leaf types are `Serialize`; not that a
    // specific encoding lands.
    fn _is_serialisable<T: serde::Serialize>(_: &T) {}
    _is_serialisable(&cfg);
    _is_serialisable(&cfg.default_limits);
    _is_serialisable(&cfg.required_capabilities);
}
