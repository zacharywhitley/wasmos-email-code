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
    ComponentRuntime, ComponentValue, HostCallbackError, HostProviderId, ImportBag, ProviderInfo,
    ProviderKind, COMPONENT_RUNTIME_WIT_VERSION,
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
    let err = provider
        .compile(&[0u8; 8])
        .expect_err("bad bytes should fail");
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
    let _inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");
}

#[test]
fn instantiate_with_value_typed_import_stubs_to_unsupported() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let mut bag = ImportBag::new();
    bag.add_value_import("something", ComponentValue::U32(1));
    let err = provider
        .instantiate(&comp, &bag)
        .expect_err("value-typed imports unsupported");
    match err {
        WasmosError::Unsupported(msg) => {
            assert!(
                msg.contains("value-typed"),
                "message should identify the value-typed gap: {msg}"
            );
        }
        other => panic!("expected Unsupported; got {other:?}"),
    }
}

#[test]
fn call_export_by_name_round_trips_a_u32_return() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(answer_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");

    let out = provider
        .call_export_by_name(&inst, "answer", &[])
        .expect("call answer");
    assert_eq!(
        out.len(),
        1,
        "answer returns exactly one value; got {out:?}"
    );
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
    let inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");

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
    let inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");

    // wasmos-side get_export surfaces MissingImport via
    // RuntimeError; the provider maps it to Instantiate
    // (semantic: instance can't produce this export handle).
    // Either way, `provider.get_export` returns Err.
    let err = provider
        .get_export(&inst, "does-not-exist")
        .expect_err("unknown");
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
    let inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");

    let h1 = provider
        .get_export(&inst, "answer")
        .expect("first get_export");
    let h2 = provider
        .get_export(&inst, "answer")
        .expect("second get_export");
    // Both call successfully with the same return value.
    let out1 = provider.call(&h1, &[]).expect("call h1");
    let out2 = provider.call(&h2, &[]).expect("call h2");
    assert_eq!(out1, out2);
}

// ---------------------------------------------------------------------------
// Session 2b — ImportBag → HostImports translation tests.
// ---------------------------------------------------------------------------

/// A component that imports `demo:test/api` with a single
/// `add(a: u32, b: u32) -> u32` method and exports `run(a,
/// b) -> u32` that just forwards to the import. Used to
/// exercise the HostCallback → wasmos HostCall bridge.
fn import_add_component_wat() -> &'static str {
    r#"
(component
  (import "demo:test/api" (instance $api
    (export "add" (func (param "a" u32) (param "b" u32) (result u32)))))
  (core module $m
    (import "" "add" (func $add (param i32 i32) (result i32)))
    (func (export "run") (param $a i32) (param $b i32) (result i32)
      local.get $a
      local.get $b
      call $add))
  (core func $add_lowered (canon lower (func $api "add")))
  (core instance $mi (instantiate $m
    (with "" (instance
      (export "add" (func $add_lowered))))))
  (func (export "run") (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $mi "run"))))
    "#
}

/// A HostCallbackDispatch that implements `add(u32, u32) -> u32`
/// for func_idx=0. Any other func_idx panics — the wasm-cm
/// dispatch shape puts func-idx validation on the closure.
fn add_dispatch() -> wasmcm_runtime_api::HostCallbackDispatch {
    std::sync::Arc::new(|func_idx: u32, args: &[ComponentValue]| {
        assert_eq!(func_idx, 0, "test dispatch only handles func_idx 0 (add)");
        let (ComponentValue::U32(a), ComponentValue::U32(b)) = (&args[0], &args[1]) else {
            return Err(HostCallbackError(format!(
                "expected two U32 args; got {args:?}"
            )));
        };
        Ok(vec![ComponentValue::U32(a.wrapping_add(*b))])
    })
}

#[test]
fn host_callback_bridges_via_registered_method_list_end_to_end() {
    let mut provider = make_provider();
    // Register the interface's method list so the bridge can
    // resolve method_name → func_idx.
    provider.register_interface_methods("demo:test/api", vec!["add".to_string()]);

    let wasm = wat::parse_str(import_add_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let mut bag = ImportBag::new();
    bag.add_host_callback("demo:test/api", HostProviderId(0), 1, add_dispatch());

    let inst = provider
        .instantiate(&comp, &bag)
        .expect("instantiate with HostCallback");
    let out = provider
        .call_export_by_name(
            &inst,
            "run",
            &[ComponentValue::U32(7), ComponentValue::U32(35)],
        )
        .expect("call run");
    assert_eq!(out, vec![ComponentValue::U32(42)]);
}

#[test]
fn host_callback_without_registered_methods_stubs_to_unsupported() {
    let mut provider = make_provider();
    // Intentionally SKIP register_interface_methods — the
    // translation should refuse with a specific diagnostic.
    let wasm = wat::parse_str(import_add_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let mut bag = ImportBag::new();
    bag.add_host_callback("demo:test/api", HostProviderId(0), 1, add_dispatch());

    let err = provider
        .instantiate(&comp, &bag)
        .expect_err("no method-list registered");
    match err {
        WasmosError::Unsupported(msg) => {
            assert!(
                msg.contains("register_interface_methods"),
                "message should point at the fix: {msg}"
            );
        }
        other => panic!("expected Unsupported; got {other:?}"),
    }
}

#[test]
fn runtime_instance_import_stubs_to_unsupported() {
    let mut provider = make_provider();
    let wasm = wat::parse_str(import_add_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    let mut bag = ImportBag::new();
    // RuntimeInstance points at an opaque per-provider
    // instance-ref; the wasmos provider deliberately doesn't
    // model cross-provider instance linking. InstanceRef(0)
    // is arbitrary — the arm just needs to trip the match.
    bag.add_instance_import("demo:test/api", wasmcm_runtime_api::InstanceRef(0));
    let err = provider
        .instantiate(&comp, &bag)
        .expect_err("RuntimeInstance unsupported");
    match err {
        WasmosError::Unsupported(msg) => {
            assert!(
                msg.contains("RuntimeInstance"),
                "message should identify the RuntimeInstance gap: {msg}"
            );
        }
        other => panic!("expected Unsupported; got {other:?}"),
    }
}

/// register_host_imports escape hatch — the caller wires
/// wasmos-native HostImports directly. Since the ImportBag is
/// empty in this test, the merge doesn't collide; the
/// provider's stored HostImports satisfies the import.
///
/// Uses a wasmos-native `HostCall` impl (bypassing the
/// wasm-cm HostCallback shape entirely).
#[test]
fn register_host_imports_escape_hatch_wires_wasmos_native_imports() {
    use std::sync::Arc;
    use wasmos_runtime_api::{HostCall, HostCallContext, HostImports, RuntimeResult, Value};

    struct NativeAdd;
    #[async_trait::async_trait]
    impl HostCall for NativeAdd {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            method: &str,
            args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            assert_eq!(method, "add");
            let (Value::U32(a), Value::U32(b)) = (&args[0], &args[1]) else {
                panic!("expected two U32 args");
            };
            Ok(vec![Value::U32(a.wrapping_add(*b))])
        }
    }

    let mut provider = make_provider();
    let imports = HostImports::new().register("demo:test/api", Arc::new(NativeAdd));
    provider.register_host_imports(imports);

    let wasm = wat::parse_str(import_add_component_wat()).expect("wat");
    let comp = provider.compile(&wasm).expect("compile");
    // Empty ImportBag — the provider's registered HostImports
    // satisfies the import.
    let inst = provider
        .instantiate(&comp, &ImportBag::new())
        .expect("instantiate");
    let out = provider
        .call_export_by_name(
            &inst,
            "run",
            &[ComponentValue::U32(11), ComponentValue::U32(31)],
        )
        .expect("call");
    assert_eq!(out, vec![ComponentValue::U32(42)]);
}

// ---------------------------------------------------------------------------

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
    let err = provider
        .instantiate(&handle_from_a, &ImportBag::new())
        .expect_err("handle from a different provider must not resolve");
    match err {
        WasmosError::InvalidHandle(msg) => {
            assert!(
                msg.contains("component handle"),
                "message should name the handle: {msg}"
            );
        }
        other => panic!("expected InvalidHandle; got {other:?}"),
    }
}
