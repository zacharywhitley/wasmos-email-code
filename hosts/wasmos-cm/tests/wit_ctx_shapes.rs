//! Phase 6.12 Session 3c — merged `ExternBinding` / `ExternImport`
//! + `CoreValue::Funcref(Option<Resource<Function>>)` round-trip
//! tests. All three CM-host modeling gaps now closed at the
//! type level; consumers use one shape each, not sibling pairs.
//!
//! The previous sibling shapes (`ExternBindingCtx`,
//! `ExternImportCtx`) were removed as part of Session 3c —
//! this file's coverage moved onto the merged primaries.
//!
//! Session 3c also extended the `#[host_iface]` classifier to
//! prefer `WitBridgeCtx` for `Vec<T>` / `Option<T>` / `Custom`
//! arg + return paths, so a `Vec<ExternImport>` arg on
//! `instantiate` (see `e2e_core_engine.rs`) marshals through
//! the ctx-mediated path end-to-end.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, Resource, RuntimeError, RuntimeResult, Value, WitBridgeCtx,
};

use wasmcm_cmhost_wasmos::{
    CoreValType, CoreValue, ExternBinding, ExternImport, FuncBinding, FuncType, Function, Global,
    ImportKey, Memory, Table,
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
        s.creations
            .push((interface.to_string(), resource_name.to_string(), rep));
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id = 0xC0DEu64;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource {
            store_id,
            handle_id,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.shared.inner.lock().unwrap();
        s.reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| {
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
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx {
        shared: shared.clone(),
    }));
    HostCallContext::new(boxed)
}

// ─── ExternBinding (merged) round-trips ──────────────────────

#[test]
fn extern_binding_function_arm_round_trips() {
    let b = ExternBinding::Function(FuncBinding {
        func_type: FuncType {
            params: vec![CoreValType::I32],
            results: vec![CoreValType::I64],
        },
        callback_id: 0xDEAD_BEEF_u64,
    });
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = b.to_value_ctx(&mut ctx).expect("to_value_ctx");
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    let back = ExternBinding::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    match back {
        ExternBinding::Function(fb) => {
            assert_eq!(fb.callback_id, 0xDEAD_BEEF_u64);
        }
        other => panic!("expected Function, got {other:?}"),
    }
}

#[test]
fn extern_binding_memory_arm_marshals_resource_via_ctx() {
    let b = ExternBinding::Memory(Resource::<Memory>::from_raw(0xAAAA, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = b.to_value_ctx(&mut ctx).expect("to_value_ctx");
    match &wire {
        Value::Variant {
            discriminant,
            payload: Some(boxed),
        } => {
            assert_eq!(discriminant, "memory");
            assert!(matches!(boxed.as_ref(), Value::Resource { .. }));
        }
        other => panic!("expected Variant with Resource payload, got {other:?}"),
    }
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations.len(), 1);
    assert_eq!(
        creations[0],
        ("wasmcm:host/core-engine".into(), "memory".into(), 0xAAAA)
    );
    let back = ExternBinding::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    match back {
        ExternBinding::Memory(h) => assert_eq!(h.handle(), 0xAAAA),
        other => panic!("expected Memory, got {other:?}"),
    }
}

#[test]
fn extern_binding_table_arm_uses_correct_wit_name() {
    let b = ExternBinding::Table(Resource::<Table>::from_raw(0xBBBB, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let _ = b.to_value_ctx(&mut ctx).unwrap();
    assert_eq!(shared.inner.lock().unwrap().creations[0].1, "table");
}

#[test]
fn extern_binding_global_arm_uses_correct_wit_name() {
    let b = ExternBinding::Global(Resource::<Global>::from_raw(0xCCCC, true));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let _ = b.to_value_ctx(&mut ctx).unwrap();
    assert_eq!(shared.inner.lock().unwrap().creations[0].1, "global");
}

// ─── ExternImport (merged) composition ───────────────────────

#[test]
fn extern_import_with_resource_binding_composes_end_to_end() {
    let imp = ExternImport {
        key: ImportKey {
            module: "env".into(),
            name: "table".into(),
        },
        binding: ExternBinding::Table(Resource::<Table>::from_raw(9999, true)),
    };
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = imp.to_value_ctx(&mut ctx).expect("to_value_ctx");

    match &wire {
        Value::Record(pairs) => {
            assert_eq!(pairs.len(), 2);
            assert_eq!(pairs[0].0, "key");
            assert!(matches!(pairs[0].1, Value::Record(_)));
            assert_eq!(pairs[1].0, "binding");
            match &pairs[1].1 {
                Value::Variant {
                    discriminant,
                    payload: Some(boxed),
                } => {
                    assert_eq!(discriminant, "table");
                    assert!(matches!(boxed.as_ref(), Value::Resource { .. }));
                }
                other => panic!("expected binding Variant, got {other:?}"),
            }
        }
        other => panic!("expected Record, got {other:?}"),
    }

    assert_eq!(shared.inner.lock().unwrap().creations.len(), 1);

    let back = ExternImport::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(back.key.module, "env");
    match back.binding {
        ExternBinding::Table(h) => assert_eq!(h.handle(), 9999),
        other => panic!("expected Table binding, got {other:?}"),
    }
}

#[test]
fn extern_import_with_function_binding_no_ctx_allocation() {
    let imp = ExternImport {
        key: ImportKey {
            module: "wasi".into(),
            name: "sum".into(),
        },
        binding: ExternBinding::Function(FuncBinding {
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
    let back = ExternImport::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(back.key.name, "sum");
    match back.binding {
        ExternBinding::Function(fb) => assert_eq!(fb.callback_id, 42),
        other => panic!("expected Function, got {other:?}"),
    }
}

// ─── CoreValue::Funcref(Option<Resource<Function>>) — the third gap ─

#[test]
fn core_value_funcref_some_marshals_via_ctx() {
    let v = CoreValue::Funcref(Some(Resource::<Function>::from_raw(1234, true)));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = v.to_value_ctx(&mut ctx).expect("to_value_ctx");
    // Wire shape: Variant("funcref", payload=Option(Some(Resource)))
    match &wire {
        Value::Variant {
            discriminant,
            payload: Some(boxed),
        } => {
            assert_eq!(discriminant, "funcref");
            match boxed.as_ref() {
                Value::Option(Some(inner)) => {
                    assert!(matches!(inner.as_ref(), Value::Resource { .. }));
                }
                other => panic!("expected inner Option(Some(Resource)), got {other:?}"),
            }
        }
        other => panic!("expected Variant, got {other:?}"),
    }
    // Ctx recorded one function-resource creation.
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations.len(), 1);
    assert_eq!(
        creations[0],
        ("wasmcm:host/core-engine".into(), "function".into(), 1234)
    );
    // Round-trip preserves the rep.
    let back = CoreValue::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    match back {
        CoreValue::Funcref(Some(h)) => assert_eq!(h.handle(), 1234),
        other => panic!("expected Funcref(Some), got {other:?}"),
    }
}

#[test]
fn core_value_funcref_none_short_circuits() {
    let v = CoreValue::Funcref(None);
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = v.to_value_ctx(&mut ctx).unwrap();
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    let back = CoreValue::from_value_ctx(wire, &mut ctx).unwrap();
    assert!(matches!(back, CoreValue::Funcref(None)));
}

#[test]
fn core_value_externref_still_option_u64() {
    // externref stays as Option<u64> — matches the WIT
    // `externref(option<u64>)` shape verbatim, not a resource.
    let v = CoreValue::Externref(Some(0xDEAD_BEEF_CAFE_BABE_u64));
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = v.to_value_ctx(&mut ctx).unwrap();
    // No ctx allocations — u64 is a primitive.
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    let back = CoreValue::from_value_ctx(wire, &mut ctx).unwrap();
    match back {
        CoreValue::Externref(Some(v)) => assert_eq!(v, 0xDEAD_BEEF_CAFE_BABE_u64),
        other => panic!("expected Externref(Some), got {other:?}"),
    }
}

// ─── Session 3c goal — Vec<ExternImport> arg works via classifier ─

#[test]
fn vec_of_extern_import_marshals_via_wit_bridge_ctx() {
    // The Phase 6.12 Session 3c classifier extension routes
    // Vec<T: WitBridgeCtx> through the ctx path — so a
    // Vec<ExternImport> arg on `instantiate` (see
    // e2e_core_engine.rs::instantiate_round_trips_component_...
    // etc.) works end-to-end. This test proves the wire round-
    // trip standalone via the container ctx impl.
    let imports = vec![
        ExternImport {
            key: ImportKey {
                module: "env".into(),
                name: "m".into(),
            },
            binding: ExternBinding::Memory(Resource::<Memory>::from_raw(1, true)),
        },
        ExternImport {
            key: ImportKey {
                module: "env".into(),
                name: "t".into(),
            },
            binding: ExternBinding::Table(Resource::<Table>::from_raw(2, true)),
        },
    ];
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = imports.to_value_ctx(&mut ctx).unwrap();
    match &wire {
        Value::List(items) => assert_eq!(items.len(), 2),
        other => panic!("expected List, got {other:?}"),
    }
    // Two resource creations (Memory + Table).
    assert_eq!(shared.inner.lock().unwrap().creations.len(), 2);
    let back: Vec<ExternImport> = <Vec<ExternImport>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back.len(), 2);
    match &back[0].binding {
        ExternBinding::Memory(h) => assert_eq!(h.handle(), 1),
        _ => panic!("wrong binding [0]"),
    }
    match &back[1].binding {
        ExternBinding::Table(h) => assert_eq!(h.handle(), 2),
        _ => panic!("wrong binding [1]"),
    }
}
