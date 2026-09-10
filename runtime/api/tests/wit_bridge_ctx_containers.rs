//! ADR-0029 §Phase 6.12 Session 3b — integration tests for the
//! container-level `WitBridgeCtx` impls that were unblocked by the
//! trait-hierarchy restructure.
//!
//! Before Session 3b: `impl<T: WitBridge> WitBridgeCtx for T`
//! blanket + no container ctx impls meant `Option<Resource<T>>`
//! and `Vec<Resource<T>>` couldn't marshal — the blanket
//! swallowed all forwarding paths, and adding
//! `impl<T: WitBridgeCtx> WitBridgeCtx for Option<T>` would
//! coherence-conflict.
//!
//! Session 3b removed the blanket + made every WitBridge type
//! also emit a WitBridgeCtx forwarder, opening the door to
//! generic ctx impls on the containers. This test file locks in
//! the two most-wanted shapes:
//!
//!   * `Option<Resource<T>>`   ← wasmcm:host/core-engine funcref
//!   * `Vec<Resource<T>>`      ← general resource-list shape
//!   * `Result<Resource<T>, WitBridge-error>` ← Ok-arm resources
//!   * `(Resource<A>, Resource<B>)` ← tuple mixing
//!
//! All four resolve via the new WitBridgeCtx container impls
//! (`impl<T: WitBridgeCtx> WitBridgeCtx for Option<T>` etc.).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, HostResourceType, Resource, RuntimeError, RuntimeResult,
    Value, WitBridgeCtx,
};

// ─── Ctx stub ─────────────────────────────────────────────────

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
        let store_id = 0xF00Du64;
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
fn ctx_of(s: &SharedStubCtxState) -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx { shared: s.clone() }));
    HostCallContext::new(boxed)
}

// ─── Resource markers ─────────────────────────────────────────

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "test:ctx-containers/api", name = "handle")]
struct Handle;

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "test:ctx-containers/api", name = "other")]
struct Other;

// ─── Option<Resource<T>> ──────────────────────────────────────

#[test]
fn option_of_resource_some_round_trips() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let h: Option<Resource<Handle>> = Some(Resource::<Handle>::from_raw(42, true));
    let wire = h.to_value_ctx(&mut ctx).expect("to_value_ctx");
    match &wire {
        Value::Option(Some(boxed)) => {
            assert!(matches!(boxed.as_ref(), Value::Resource { .. }));
        }
        other => panic!("expected Option(Some(Resource)), got {other:?}"),
    }
    let back: Option<Resource<Handle>> =
        <Option<Resource<Handle>>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back.unwrap().handle(), 42);
    // Exactly one ctx creation.
    assert_eq!(shared.inner.lock().unwrap().creations.len(), 1);
}

#[test]
fn option_of_resource_none_short_circuits() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let h: Option<Resource<Handle>> = None;
    let wire = h.to_value_ctx(&mut ctx).unwrap();
    assert_eq!(wire, Value::Option(None));
    // No ctx allocation on None.
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    let back: Option<Resource<Handle>> =
        <Option<Resource<Handle>>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert!(back.is_none());
}

// ─── Vec<Resource<T>> ─────────────────────────────────────────

#[test]
fn vec_of_resource_round_trips_preserving_reps() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let v: Vec<Resource<Handle>> = vec![
        Resource::<Handle>::from_raw(10, true),
        Resource::<Handle>::from_raw(20, true),
        Resource::<Handle>::from_raw(30, true),
    ];
    let wire = v.to_value_ctx(&mut ctx).unwrap();
    match &wire {
        Value::List(items) => {
            assert_eq!(items.len(), 3);
            for item in items {
                assert!(matches!(item, Value::Resource { .. }));
            }
        }
        other => panic!("expected List, got {other:?}"),
    }
    let back: Vec<Resource<Handle>> =
        <Vec<Resource<Handle>>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back.len(), 3);
    assert_eq!(back[0].handle(), 10);
    assert_eq!(back[1].handle(), 20);
    assert_eq!(back[2].handle(), 30);
    // Three ctx creations.
    assert_eq!(shared.inner.lock().unwrap().creations.len(), 3);
}

#[test]
fn empty_vec_of_resource_round_trips() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let v: Vec<Resource<Handle>> = vec![];
    let wire = v.to_value_ctx(&mut ctx).unwrap();
    assert_eq!(wire, Value::List(vec![]));
    let back: Vec<Resource<Handle>> =
        <Vec<Resource<Handle>>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert!(back.is_empty());
    assert!(shared.inner.lock().unwrap().creations.is_empty());
}

// ─── Result<Resource<T>, _> ────────────────────────────────────

#[test]
fn result_ok_carries_resource_via_ctx() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let r: Result<Resource<Handle>, String> = Ok(Resource::<Handle>::from_raw(777, true));
    let wire = r.to_value_ctx(&mut ctx).unwrap();
    let back: Result<Resource<Handle>, String> =
        <Result<Resource<Handle>, String>>::from_value_ctx(wire, &mut ctx).unwrap();
    match back {
        Ok(h) => assert_eq!(h.handle(), 777),
        Err(e) => panic!("expected Ok, got Err({e})"),
    }
}

#[test]
fn result_err_pure_value_no_ctx_allocation() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let r: Result<Resource<Handle>, String> = Err("nope".into());
    let wire = r.to_value_ctx(&mut ctx).unwrap();
    // Err arm doesn't touch resource path.
    assert!(shared.inner.lock().unwrap().creations.is_empty());
    let back: Result<Resource<Handle>, String> =
        <Result<Resource<Handle>, String>>::from_value_ctx(wire, &mut ctx).unwrap();
    match back {
        Err(e) => assert_eq!(e, "nope"),
        Ok(h) => panic!("expected Err, got Ok(rep={})", h.handle()),
    }
}

// ─── Tuples mixing resource types ────────────────────────────

#[test]
fn tuple_of_two_different_resource_types_round_trips() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let t: (Resource<Handle>, Resource<Other>) = (
        Resource::<Handle>::from_raw(100, true),
        Resource::<Other>::from_raw(200, true),
    );
    let wire = t.to_value_ctx(&mut ctx).unwrap();
    match &wire {
        Value::Tuple(items) => {
            assert_eq!(items.len(), 2);
            assert!(matches!(items[0], Value::Resource { .. }));
            assert!(matches!(items[1], Value::Resource { .. }));
        }
        other => panic!("expected Tuple, got {other:?}"),
    }
    // Two ctx creations, one per resource — the second uses the
    // "other" wit-name.
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations.len(), 2);
    assert_eq!(creations[0].1, "handle");
    assert_eq!(creations[1].1, "other");
    // Round-trip preserves both reps.
    let back: (Resource<Handle>, Resource<Other>) =
        <(Resource<Handle>, Resource<Other>)>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back.0.handle(), 100);
    assert_eq!(back.1.handle(), 200);
}

// ─── Nesting the containers ────────────────────────────────────

#[test]
fn vec_of_option_of_resource_composes() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let v: Vec<Option<Resource<Handle>>> = vec![
        Some(Resource::<Handle>::from_raw(1, true)),
        None,
        Some(Resource::<Handle>::from_raw(3, true)),
    ];
    let wire = v.to_value_ctx(&mut ctx).unwrap();
    let back: Vec<Option<Resource<Handle>>> =
        <Vec<Option<Resource<Handle>>>>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back.len(), 3);
    assert_eq!(back[0].as_ref().unwrap().handle(), 1);
    assert!(back[1].is_none());
    assert_eq!(back[2].as_ref().unwrap().handle(), 3);
    // Two creations (the Nones don't allocate).
    assert_eq!(shared.inner.lock().unwrap().creations.len(), 2);
}

// ─── Guard: pure-value blanket-forwarding still works via WitBridge ─

#[test]
fn pure_value_types_still_reach_wit_bridge_ctx_via_supertrait() {
    // Before Session 3b: `String: WitBridgeCtx` came from the
    // blanket `impl<T: WitBridge> WitBridgeCtx for T`.
    // After Session 3b: `String: WitBridgeCtx` comes from the
    // hand-written companion impl inside impl_wit_bridge_primitive!
    // The consumer-visible behaviour is identical.
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let s = String::from("hello");
    let wire = <String as WitBridgeCtx>::to_value_ctx(&s, &mut ctx).unwrap();
    assert_eq!(wire, Value::String("hello".into()));
    let back = <String as WitBridgeCtx>::from_value_ctx(wire, &mut ctx).unwrap();
    assert_eq!(back, "hello");
    assert!(shared.inner.lock().unwrap().creations.is_empty());
}
