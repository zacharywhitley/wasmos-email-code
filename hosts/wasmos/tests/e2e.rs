//! End-to-end test for [`WasmosComponentRuntime`] Session 1
//! (Phase 6.8.a).
//!
//! Compiles an inline WAT component with a nullary scalar
//! export, drives it through the wasmos-backed provider using
//! a real `wasmos-runtime-wasmtime-v48` runtime, and asserts
//! the produced [`ComponentValue`] matches the guest's
//! return.
//!
//! Correctness claims exercised:
//!
//! * `WasmosComponentRuntime::from_runtime(rt)` constructs
//!   cleanly with a real wasmos v48 runtime.
//! * `describe()` returns the expected `ProviderInfo`.
//! * `compile` accepts CM binary bytes.
//! * `instantiate` with an empty ImportBag succeeds.
//! * `instantiate` with a non-empty ImportBag returns
//!   `Unsupported` per the Session-1 stub.
//! * `call_export_by_name` (Session-1 escape hatch) round-
//!   trips a scalar return through the api ↔ wasmos value
//!   translation.
//! * `get_export` + `call` still stub to Unsupported.

#![forbid(unsafe_code)]

use std::sync::Arc;

use wasmcm_host_wasmos::{WasmosComponentRuntime, WasmosError};
use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};

use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Simple component: exports `answer() -> u32` that returns 42.
/// Small enough to hand-write in WAT; big enough to exercise
/// compile → instantiate → call end-to-end.
fn answer_component_wat() -> &'static str {
    r#"
(component
  (core module $m
    (func (export "answer") (result i32)
      i32.const 42))
  (core instance $mi (instantiate $m))
  (func (export "answer") (result u32)
    (canon lift (core func $mi "answer"))))
    "#
}

fn make_provider() -> WasmosComponentRuntime {
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("construct v48 runtime");
    // Box as Arc<dyn Runtime> then hand to the provider.
    let rt_arc: Arc<dyn Runtime> = Arc::new(rt);
    WasmosComponentRuntime::new(rt_arc).expect("construct provider")
}

#[test]
fn describe_returns_wasmos_provider_info() {
    let provider = make_provider();
    let info: ProviderInfo = provider.describe();
    assert_eq!(info.name, "wasmos");
    assert_eq!(info.kind, ProviderKind::Native);
    assert_eq!(info.core_runtime, None);
    assert_eq!(info.wit_version, COMPONENT_RUNTIME_WIT_VERSION);
}

#[test]
fn compile_accepts_valid_component_bytes() {
    let provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let handle = provider.compile(&wasm).expect("compile");
    // Handle-shape check: opaque per ADR-014, but internally
    // it's a 0-based index into the provider's vec — the
    // first compile returns handle 0.
    let _ = handle; // handle is opaque; we don't inspect it further here
}

#[test]
fn compile_rejects_malformed_bytes() {
    let provider = make_provider();
    let err = provider.compile(&[0u8; 8]).expect_err("bad bytes should fail");
    match err {
        WasmosError::Compile(_) => {}
        other => panic!("expected Compile error; got {other:?}"),
    }
}

#[test]
fn instantiate_with_empty_import_bag_succeeds() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let _inst = provider.instantiate(&comp, &ImportBag::new()).expect("instantiate");
}

#[test]
fn instantiate_with_nonempty_import_bag_stubs_to_unsupported() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    // ImportBag with one value entry — the shape doesn't
    // matter, only that it's non-empty. Session-2 lands the
    // ImportBag → HostImports translation.
    let mut bag = ImportBag::new();
    bag.add_value_import("something", ComponentValue::U32(1));
    let err = provider.instantiate(&comp, &bag).expect_err("non-empty bag should fail");
    match err {
        WasmosError::Unsupported(msg) => {
            assert!(msg.contains("ImportBag"), "message should mention ImportBag: {msg}");
        }
        other => panic!("expected Unsupported; got {other:?}"),
    }
}

#[test]
fn call_export_by_name_round_trips_a_u32_return() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let inst = provider.instantiate(&comp, &ImportBag::new()).expect("instantiate");

    let out = provider
        .call_export_by_name(&inst, "answer", &[])
        .expect("call answer");
    assert_eq!(out.len(), 1, "answer returns exactly one value; got {out:?}");
    match &out[0] {
        ComponentValue::U32(42) => {}
        other => panic!("expected U32(42); got {other:?}"),
    }
}

#[test]
fn get_export_returns_a_func_handle_and_call_invokes_it() {
    // Session 2a: get_export + call are the primary path.
    // Verify the round-trip works end-to-end via the trait
    // methods directly (no call_export_by_name).
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let inst = provider.instantiate(&comp, &ImportBag::new()).expect("instantiate");

    let handle = provider.get_export(&inst, "answer").expect("get_export");
    let out = provider.call(&handle, &[]).expect("call");
    assert_eq!(out.len(), 1);
    match &out[0] {
        ComponentValue::U32(42) => {}
        other => panic!("expected U32(42); got {other:?}"),
    }
}

#[test]
fn get_export_returns_a_missing_export_error_for_unknown_name() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let inst = provider.instantiate(&comp, &ImportBag::new()).expect("instantiate");

    // wasmos-side get_export surfaces MissingImport via
    // RuntimeError; the provider maps it to Instantiate
    // (semantic: instance can't produce this export handle).
    // Either way, `provider.get_export` returns Err.
    let err = provider.get_export(&inst, "does-not-exist").expect_err("unknown");
    // The specific WasmosError variant is documented via the
    // instantiate mapping; assertion just verifies the message
    // names the missing export.
    let msg = err.to_string();
    assert!(
        msg.contains("does-not-exist") || msg.contains("get_export"),
        "message should identify the missing export; got: {msg}"
    );
}

#[test]
fn get_export_cache_returns_same_handle_shape_across_calls() {
    // Sanity: two get_export calls on the same instance +
    // name resolve to something usable (cache hit doesn't
    // break the handle). Can't compare handle identity
    // because ExportHandle is Arc-wrapped and doesn't expose
    // its inner ptr; we prove usability by calling both.
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let inst = provider.instantiate(&comp, &ImportBag::new()).expect("instantiate");

    let h1 = provider.get_export(&inst, "answer").expect("first get_export");
    let h2 = provider.get_export(&inst, "answer").expect("second get_export");
    // Both call successfully with the same return value.
    let out1 = provider.call(&h1, &[]).expect("call h1");
    let out2 = provider.call(&h2, &[]).expect("call h2");
    assert_eq!(out1, out2);
}

#[test]
fn invalid_component_handle_returns_invalid_handle_error() {
    let mut provider = make_provider();
    // Never compiled anything — any handle we fake up should
    // fail with InvalidHandle. Since WasmosComponentHandle's
    // field is private, use the standard flow: compile with
    // provider_a, feed to provider_b.
    let provider_a = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let handle_from_a = provider_a.compile(&wasm).expect("compile A");
    let err = provider.instantiate(&handle_from_a, &ImportBag::new()).expect_err(
        "handle from a different provider must not resolve",
    );
    match err {
        WasmosError::InvalidHandle(msg) => {
            assert!(msg.contains("component handle"), "message should name the handle: {msg}");
        }
        other => panic!("expected InvalidHandle; got {other:?}"),
    }
}
