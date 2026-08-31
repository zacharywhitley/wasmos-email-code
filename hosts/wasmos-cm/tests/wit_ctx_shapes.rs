//! Phase 6.12 Session 3 — ctx-aware sibling types
//! (`ExternBindingCtx`, `ExternImportCtx`) round-trip via
//! `WitBridgeCtx`.
//!
//! These types coexist with the original u32-proxy shapes
//! (`ExternBinding`, `ExternImport`) that flow through
//! `instantiate` today. They close two of the three CM-host-side
//! modeling gaps documented in `core_engine.rs`:
//!
//!   * `ExternBinding::{Memory,Table,Global}(u32)` → `Resource<T>`
//!
//! The third gap (`CoreValue::Funcref(Option<u32>)`,
//! `Externref(Option<u64>)`) stays put — it needs
//! `Option<T: WitBridgeCtx>: WitBridgeCtx` support upstream,
//! which the current wasmos blanket architecture doesn't allow
//! without a trait-hierarchy restructure (deferred to a properly-
//! scoped session).
//!
//! End-to-end wiring through `instantiate`'s `Vec<ExternImport>`
//! arg is ALSO deferred: the `#[host_iface]` classifier's
//! `Vec<T: WitBridge>` codepath doesn't cover the new WitBridgeCtx-
//! only types. Session 3b extends the classifier so a consumer
//! can wire `Vec<ExternImportCtx>` directly.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, Resource, RuntimeError, RuntimeResult, Value, WitBridgeCtx,
};

use wasmcm_cmhost_wasmos::{
    ExternBindingCtx, ExternImportCtx, FuncBinding, FuncType, ImportKey, Memory, Table,
    CoreValType, Global,
};

// ─── Ctx stub — tracks reps + creations ──────────────────────

#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    creations: Vec<(String, String, u32)>,
    next_handle: u64,
}

#[derive(Clone, Default)]
struct SharedStubCtxState {
    inner: Arc<Mutex<StubCtxState>>,
}

struct StubCtx {
    shared: SharedStubCtxState,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.shared.inner.lock().unwrap();
        s.creations.push((interface.to_string(), resource_name.to_string(), rep));
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id = 0xC0DEu64;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource { store_id, handle_id })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource { store_id, handle_id } = value else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.shared.inner.lock().unwrap();
        s.reps.get(&(*store_id, *handle_id)).copied().ok_or_else(|| {
            RuntimeError::msg(format!(
                "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
            ))
        })
    }
}

fn shared_state() -> SharedStubCtxState {
    SharedStubCtxState::default()
}
fn ctx_of(shared: &SharedStubCtxState) -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx { shared: shared.clone() }));
    HostCallContext::new(boxed)
}

// ─── ExternBindingCtx round-trips ─────────────────────────────

#[test]
fn extern_binding_ctx_function_arm_round_trips() {
    let b = ExternBindingCtx::Function(FuncBinding {
        func_type: FuncType {
            params: vec![CoreValType::I32],
            results: vec![CoreValType::I64],
        },
        callback_id: 0xDEAD_BEEF_u64,
    });
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = b.to_value_ctx(&mut ctx).expect("to_value_ctx");
    // Function arm doesn't allocate resources → no ctx creations.
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    // Round-trip back.
    let back = ExternBindingCtx::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    match back {
        ExternBindingCtx::Function(fb) => {
            assert_eq!(fb.callback_id, 0xDEAD_BEEF_u64);
            assert_eq!(fb.func_type.params, vec![CoreValType::I32]);
            assert_eq!(fb.func_type.results, vec![CoreValType::I64]);
        }
        other => panic!("expected Function, got {other:?}"),
    }
}

#[test]
fn extern_binding_ctx_memory_arm_marshals_resource_via_ctx() {
    let b = ExternBindingCtx::Memory(Resource::<Memory>::from_raw(0xAAAA, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = b.to_value_ctx(&mut ctx).expect("to_value_ctx");
    match &wire {
        Value::Variant { discriminant, payload: Some(boxed) } => {
            assert_eq!(discriminant, "memory");
            assert!(matches!(boxed.as_ref(), Value::Resource { .. }));
        }
        other => panic!("expected Variant with Resource payload, got {other:?}"),
    }
    // Ctx recorded one creation on the right (interface, name, rep).
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations.len(), 1);
    assert_eq!(creations[0], ("wasmcm:host/core-engine".into(), "memory".into(), 0xAAAA));
    // Round-trip lift preserves the rep.
    let back = ExternBindingCtx::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    match back {
        ExternBindingCtx::Memory(h) => assert_eq!(h.handle(), 0xAAAA),
        other => panic!("expected Memory, got {other:?}"),
    }
}

#[test]
fn extern_binding_ctx_table_arm_uses_correct_wit_name() {
    let b = ExternBindingCtx::Table(Resource::<Table>::from_raw(0xBBBB, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let _ = b.to_value_ctx(&mut ctx).unwrap();
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations[0].1, "table");
}

#[test]
fn extern_binding_ctx_global_arm_uses_correct_wit_name() {
    let b = ExternBindingCtx::Global(Resource::<Global>::from_raw(0xCCCC, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let _ = b.to_value_ctx(&mut ctx).unwrap();
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations[0].1, "global");
}

// ─── ExternImportCtx composition ─────────────────────────────

#[test]
fn extern_import_ctx_with_resource_binding_composes_end_to_end() {
    let imp = ExternImportCtx {
        key: ImportKey { module: "env".into(), name: "table".into() },
        binding: ExternBindingCtx::Table(Resource::<Table>::from_raw(9999, true)),
    };
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = imp.to_value_ctx(&mut ctx).expect("to_value_ctx");

    // Wire shape: Value::Record with `key` (Record) + `binding`
    // (Variant with Resource payload).
    match &wire {
        Value::Record(pairs) => {
            assert_eq!(pairs.len(), 2);
            // Field order tracks struct declaration.
            assert_eq!(pairs[0].0, "key");
            assert!(matches!(pairs[0].1, Value::Record(_)));
            assert_eq!(pairs[1].0, "binding");
            match &pairs[1].1 {
                Value::Variant { discriminant, payload: Some(boxed) } => {
                    assert_eq!(discriminant, "table");
                    assert!(matches!(boxed.as_ref(), Value::Resource { .. }));
                }
                other => panic!("expected binding Variant, got {other:?}"),
            }
        }
        other => panic!("expected Record, got {other:?}"),
    }

    // One creation from the inner resource.
    assert_eq!(shared.inner.lock().unwrap().creations.len(), 1);

    // Full round-trip.
    let back = ExternImportCtx::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(back.key.module, "env");
    match back.binding {
        ExternBindingCtx::Table(h) => assert_eq!(h.handle(), 9999),
        other => panic!("expected Table binding, got {other:?}"),
    }
}

#[test]
fn extern_import_ctx_with_function_binding_no_ctx_allocation() {
    // Function arm doesn't need ctx — creations stay empty even
    // through the WitRecord (ExternImportCtx) → WitVariant
    // (ExternBindingCtx) → WitRecord (FuncBinding) chain.
    let imp = ExternImportCtx {
        key: ImportKey { module: "wasi".into(), name: "sum".into() },
        binding: ExternBindingCtx::Function(FuncBinding {
            func_type: FuncType {
                params: vec![CoreValType::I32, CoreValType::I32],
                results: vec![CoreValType::I32],
            },
            callback_id: 42,
        }),
    };
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = imp.to_value_ctx(&mut ctx).expect("to_value_ctx");
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    // Round-trip.
    let back = ExternImportCtx::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(back.key.name, "sum");
    match back.binding {
        ExternBindingCtx::Function(fb) => assert_eq!(fb.callback_id, 42),
        other => panic!("expected Function, got {other:?}"),
    }
}

// ─── Coexistence with the u32-proxy originals ────────────────

#[test]
fn u32_proxy_extern_binding_still_works_via_wit_bridge() {
    // Guardrail: the original ExternBinding (u32 proxies, no
    // #[wit_ctx]) must keep working through the historical
    // WitBridge path — this is what flows through `instantiate`
    // today.
    use wasmos_runtime_api::WitBridge;
    let b = wasmcm_cmhost_wasmos::ExternBinding::Memory(0x11_22_33_44);
    let wire = b.to_value();
    let back = wasmcm_cmhost_wasmos::ExternBinding::from_value(wire).unwrap();
    assert_eq!(back, wasmcm_cmhost_wasmos::ExternBinding::Memory(0x11_22_33_44));
}
