//! Integration tests for `WamrRuntimeProvider` — Phase 11's second real
//! provision-mode backend (ADR-0006 §11, ADR-011). Parallels the shape
//! of the wasmtime tests inside `src/lib.rs`.
//!
//! Test surface:
//!
//! * `default_declared_shape` — pure-Rust smoke test on the declared
//!   snapshot. Gated behind `--features wamr` only because the whole
//!   `WamrRuntimeProvider` type is; the assertions do not touch the SDK.
//! * `build_config_accepts_supported_features` — pure-Rust exercise of
//!   the validator's accept path. No FFI.
//! * `build_config_rejects_native_component_model` — WAMR has no native
//!   CM, must return `InvalidRequirements`.
//! * `build_config_rejects_gc_exceptions_tailcalls_memory64` — reject
//!   every feature the type-doc table calls out.
//! * `build_config_rejects_other_feature` — vendor-unknown `Other(_)`
//!   variant must be rejected.
//! * `build_config_parses_exec_mode_extras` — all four `wamr.exec-mode`
//!   values round-trip; unknown values reject.
//! * `build_config_parses_heap_and_stack_bytes` — decimal parses,
//!   unparseable values reject.
//! * `build_config_rejects_inverted_memory_bounds` — mirrors the
//!   wasmtime test for the same shape.
//! * `provision_returns_wamr_handle` — SDK-live: builds a WAMR runtime
//!   and asserts the handle discriminant. Behind `#[cfg(feature = "wamr")]`.

#![cfg(feature = "wamr")]

use wasmos_machine::WasmFeature;
use wasmos_runtime_provider::{
    MemoryLimits, ProviderError, RuntimeHandle, RuntimeProvider, RuntimeRequirements, WamrExecMode,
    WamrRuntimeProvider,
};

#[test]
fn default_declared_shape() {
    let p = WamrRuntimeProvider::default_declared();
    assert_eq!(p.name(), "wamr");
    assert!(p.can_provision(), "wamr is provision-mode by construction");
    let snap = p.inspect().expect("declared snapshot must inspect cleanly");
    assert_eq!(snap.runtime_name, "wamr");
    assert_eq!(snap.runtime_version.as_deref(), Some("1.0.0"));
    // Baseline feature must be present…
    assert!(snap.has_feature(&WasmFeature::CoreWasm));
    // …and native-CM must NOT — WAMR is the architectural non-CM engine
    // (ADR-011 pass-through). Regression guard: if some future default
    // list absent-mindedly adds CM here, the whole point of the split
    // between the wasmtime and wamr providers evaporates.
    assert!(!snap.has_feature(&WasmFeature::NativeComponentModel));
}

#[test]
fn build_config_accepts_supported_features() {
    let req = RuntimeRequirements::new()
        .with_feature(WasmFeature::CoreWasm)
        .with_feature(WasmFeature::BulkMemory)
        .with_feature(WasmFeature::MultiValue)
        .with_feature(WasmFeature::ReferenceTypes)
        .with_feature(WasmFeature::Simd)
        .with_feature(WasmFeature::Threads);
    let cfg =
        WamrRuntimeProvider::build_config(&req).expect("supported features must translate cleanly");
    // Defaults on the extras axis when none are set.
    assert_eq!(cfg.exec_mode, WamrExecMode::Interpreter);
    assert_eq!(cfg.heap_bytes, None);
    assert_eq!(cfg.stack_bytes, None);
}

#[test]
fn build_config_rejects_native_component_model() {
    let req = RuntimeRequirements::new().with_feature(WasmFeature::NativeComponentModel);
    let err = WamrRuntimeProvider::build_config(&req)
        .expect_err("native-component-model MUST be rejected by wamr provider");
    match err {
        ProviderError::InvalidRequirements(msg) => {
            assert!(
                msg.contains("component-model") || msg.contains("CM"),
                "diagnostic should mention component-model, got: {msg}"
            );
        }
        other => panic!("expected InvalidRequirements, got {other:?}"),
    }
}

#[test]
fn build_config_rejects_gc_exceptions_tailcalls_memory64() {
    // Every feature in the rejected column of the type-doc table must
    // return `InvalidRequirements` — the whole point of listing them
    // separately from the accepted set.
    for f in [
        WasmFeature::Gc,
        WasmFeature::Exceptions,
        WasmFeature::TailCalls,
        WasmFeature::Memory64,
    ] {
        let req = RuntimeRequirements::new().with_feature(f.clone());
        let result = WamrRuntimeProvider::build_config(&req);
        assert!(
            matches!(result, Err(ProviderError::InvalidRequirements(_))),
            "{f:?}: expected InvalidRequirements, got {result:?}"
        );
    }
}

#[test]
fn build_config_rejects_other_feature() {
    let req =
        RuntimeRequirements::new().with_feature(WasmFeature::Other(String::from("relaxed-simd")));
    let err = WamrRuntimeProvider::build_config(&req)
        .expect_err("Other(_) must be rejected — mirrors wasmtime provider");
    assert!(matches!(err, ProviderError::InvalidRequirements(_)));
}

#[test]
fn build_config_parses_exec_mode_extras() {
    for (raw, want) in [
        ("interpreter", WamrExecMode::Interpreter),
        ("fast-interp", WamrExecMode::FastInterp),
        ("aot", WamrExecMode::Aot),
        ("jit", WamrExecMode::Jit),
    ] {
        let mut req = RuntimeRequirements::new().with_feature(WasmFeature::CoreWasm);
        req.set_extra("wamr.exec-mode", raw);
        let cfg = WamrRuntimeProvider::build_config(&req)
            .unwrap_or_else(|e| panic!("exec-mode {raw:?}: {e}"));
        assert_eq!(cfg.exec_mode, want, "exec-mode {raw:?}");
    }
    // Unknown value → reject with diagnostic.
    let mut req = RuntimeRequirements::new().with_feature(WasmFeature::CoreWasm);
    req.set_extra("wamr.exec-mode", "cranelift");
    let err = WamrRuntimeProvider::build_config(&req).expect_err("unknown exec-mode must reject");
    assert!(matches!(err, ProviderError::InvalidRequirements(_)));
}

#[test]
fn build_config_parses_heap_and_stack_bytes() {
    let mut req = RuntimeRequirements::new().with_feature(WasmFeature::CoreWasm);
    req.set_extra("wamr.heap-bytes", "1048576");
    req.set_extra("wamr.stack-bytes", "65536");
    let cfg = WamrRuntimeProvider::build_config(&req).expect("valid decimals parse");
    assert_eq!(cfg.heap_bytes, Some(1_048_576));
    assert_eq!(cfg.stack_bytes, Some(65_536));

    // Unparseable value on either key → reject.
    let mut req = RuntimeRequirements::new();
    req.set_extra("wamr.heap-bytes", "not-a-number");
    let err = WamrRuntimeProvider::build_config(&req).expect_err("garbage decimal must reject");
    match err {
        ProviderError::InvalidRequirements(msg) => {
            assert!(
                msg.contains("wamr.heap-bytes"),
                "diag should name the key: {msg}"
            );
        }
        other => panic!("expected InvalidRequirements, got {other:?}"),
    }
}

#[test]
fn build_config_rejects_inverted_memory_bounds() {
    let req = RuntimeRequirements::new().with_memory_limits(MemoryLimits {
        min_pages: Some(64),
        max_pages: Some(8),
    });
    let err = WamrRuntimeProvider::build_config(&req).expect_err("min > max must reject");
    assert!(matches!(err, ProviderError::InvalidRequirements(_)));
}

/// SDK-live smoke: build a runtime and assert we got a WAMR-flavoured
/// handle back. Deliberately uses the interpreter mode with no heap /
/// stack overrides — the least-configurable path so the test doesn't
/// depend on WAMR compile flags beyond the SDK's defaults.
///
/// WAMR's runtime is a process singleton (see `host-wamr` module doc);
/// running this test alongside others in the same process is safe
/// because `runtime_new` idempotently returns the already-initialised
/// runtime after the first call.
#[test]
fn provision_returns_wamr_handle() {
    let p = WamrRuntimeProvider::default_declared();
    let req = RuntimeRequirements::new()
        .with_feature(WasmFeature::CoreWasm)
        .with_feature(WasmFeature::BulkMemory);
    let handle = p
        .provision(&req)
        .expect("wamr provision must succeed on baseline requirements");
    assert!(matches!(handle, RuntimeHandle::Wamr(_)));
}
