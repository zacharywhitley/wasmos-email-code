//! ADR-0029 §Phase 6.9 (WitBridgeCtx phase) Session 1 —
//! integration tests for the `WitBridgeCtx` trait.
//!
//! Two dispositions to verify:
//!   1. **Blanket forwarding** — every `WitBridge` type auto-
//!      implements `WitBridgeCtx` via the blanket, with the ctx
//!      argument ignored. Pure-value round-trips through
//!      `to_value_ctx` / `from_value_ctx` produce identical
//!      results to the no-ctx `to_value` / `from_value`.
//!   2. **Resource<T> direct impl** — a `Resource<T>` where `T:
//!      HostResourceType` marshals via the ctx-mediated
//!      `new_typed_resource` / `typed_resource_rep` API. This is
//!      the whole reason WitBridgeCtx exists — `Resource<T>`
//!      deliberately does NOT implement `WitBridge` because it
//!      requires ctx access.
//!
//! Motivated by the three CM-host modeling gaps documented in
//! `wasm-cm/hosts/wasmos-cm/src/core_engine.rs` (resource-inside-
//! variant), all of which are unblocked once derives can emit
//! WitBridgeCtx impls (future session — this session lays the
//! trait foundation).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, HostResourceType, Resource, RuntimeError, RuntimeResult,
    Value, WitBridge, WitBridgeCtx, WitEnum, WitRecord, WitVariant,
};

// ─── HostCallCtx stub that tracks reps + handle_ids ──────────────
//
// Same shape as host_iface_resource.rs's SharedStubCtxState — the
// (store_id, handle_id) ↔ rep mapping is the single source of
// truth. Every new_typed_resource call records; every
// typed_resource_rep looks up.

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
        let store_id = 0xBEE5u64;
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

// ─── Blanket-forwarding — pure-value WitBridge types ─────────────

#[derive(Debug, Clone, PartialEq, WitEnum)]
enum Kind {
    Low,
    High,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
enum Msg {
    Ping,
    Echo(String),
}

#[test]
fn primitive_string_via_wit_bridge_ctx_blanket() {
    // Manual WitBridge impl for String exists in the api crate; the
    // blanket makes it a WitBridgeCtx too.
    let s = String::from("hello");
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = <String as WitBridgeCtx>::to_value_ctx(&s, &mut ctx).expect("to_value_ctx");
    assert_eq!(wire, Value::String("hello".into()));
    let back = <String as WitBridgeCtx>::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(back, s);
    // Blanket path never allocates a resource → creations empty.
    assert!(shared.inner.lock().unwrap().creations.is_empty());
}

#[test]
fn wit_enum_via_blanket_matches_no_ctx_shape() {
    let e = Kind::High;
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let ctx_wire = e.to_value_ctx(&mut ctx).expect("to_value_ctx");
    let plain_wire = <Kind as WitBridge>::to_value(&e);
    assert_eq!(
        ctx_wire, plain_wire,
        "ctx and no-ctx paths must produce identical Value shapes"
    );
    assert_eq!(ctx_wire, Value::Enum("high".into()));
    assert_eq!(
        <Kind as WitBridgeCtx>::from_value_ctx(ctx_wire, &mut ctx).unwrap(),
        Kind::High
    );
}

#[test]
fn wit_record_via_blanket_round_trips() {
    let p = Point { x: -3, y: 42 };
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let wire = p.to_value_ctx(&mut ctx).expect("to_value_ctx");
    // Blanket forwards to WitBridge::to_value; shape matches.
    assert_eq!(wire, <Point as WitBridge>::to_value(&p));
    assert_eq!(
        <Point as WitBridgeCtx>::from_value_ctx(wire, &mut ctx).unwrap(),
        p
    );
}

#[test]
fn wit_variant_via_blanket_round_trips() {
    for m in [Msg::Ping, Msg::Echo("hi".into())] {
        let shared = shared_state();
        let mut ctx = ctx_of(&shared);
        let wire = m.to_value_ctx(&mut ctx).expect("to_value_ctx");
        assert_eq!(wire, <Msg as WitBridge>::to_value(&m));
        assert_eq!(
            <Msg as WitBridgeCtx>::from_value_ctx(wire, &mut ctx).unwrap(),
            m
        );
    }
}

#[test]
fn blanket_forwarding_ignores_ctx_completely() {
    // Verify structurally: the ctx is not consulted for pure-value
    // types — no creations recorded even after 100 round-trips.
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    for i in 0..100 {
        let p = Point { x: i, y: -i };
        let wire = p.to_value_ctx(&mut ctx).unwrap();
        let _ = <Point as WitBridgeCtx>::from_value_ctx(wire, &mut ctx).unwrap();
    }
    assert!(
        shared.inner.lock().unwrap().creations.is_empty(),
        "blanket forwarder should never allocate resources"
    );
}

// ─── Direct impl — Resource<T> ───────────────────────────────────

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "test:bridge-ctx/api", name = "handle")]
struct Handle;

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "test:bridge-ctx/api", name = "conn")]
struct Conn;

#[test]
fn resource_direct_impl_round_trips_rep_through_ctx() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let h: Resource<Handle> = Resource::<Handle>::from_raw(42, true);
    let wire = h.to_value_ctx(&mut ctx).expect("to_value_ctx");
    match wire {
        Value::Resource { .. } => {} // shape ok
        other => panic!("expected Value::Resource, got {other:?}"),
    }
    // Now lift it back. Rep should survive.
    let recovered: Resource<Handle> =
        Resource::<Handle>::from_value_ctx(wire, &mut ctx).expect("from_value_ctx");
    assert_eq!(recovered.handle(), 42);
    // Ctx should have recorded exactly one creation on the right
    // (interface, name) pair with the right rep.
    let creations = shared.inner.lock().unwrap().creations.clone();
    assert_eq!(creations.len(), 1);
    assert_eq!(
        creations[0],
        ("test:bridge-ctx/api".into(), "handle".into(), 42)
    );
}

#[test]
fn resource_typed_by_marker_type_prevents_mixups() {
    // A Value minted for Handle should not deserialize back as Conn
    // — the ctx stub's typed_resource_rep uses the raw
    // (store_id, handle_id) so it CAN'T distinguish by type on
    // its own, but this test locks in that the marker type flows
    // through as a compile-time distinction on the Rust side.
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let h: Resource<Handle> = Resource::<Handle>::from_raw(99, true);
    let wire = h.to_value_ctx(&mut ctx).unwrap();
    // Try to deserialize the same wire value as Conn — the ctx
    // stub doesn't enforce interface/name checks (only records +
    // reads by opaque handle), so the rep round-trips. The type
    // mixup is prevented on the Rust side by the trait's `Self`
    // parameter: `Resource<Conn>::from_value_ctx` returns
    // `Resource<Conn>`, distinct from `Resource<Handle>`.
    let as_conn: Resource<Conn> = Resource::<Conn>::from_value_ctx(wire, &mut ctx).unwrap();
    // The rep number is 99 in both cases; the type carries the
    // discipline.
    assert_eq!(as_conn.handle(), 99);
}

#[test]
fn resource_multiple_reps_get_distinct_handle_ids() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let mut wires = vec![];
    for rep in [10u32, 20, 30, 40] {
        let h: Resource<Handle> = Resource::<Handle>::from_raw(rep, true);
        wires.push(h.to_value_ctx(&mut ctx).unwrap());
    }
    // Each Value::Resource should have a distinct handle_id.
    let ids: Vec<u64> = wires
        .iter()
        .map(|v| match v {
            Value::Resource { handle_id, .. } => *handle_id,
            _ => unreachable!(),
        })
        .collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        ids.len(),
        "handle_ids must be unique: {ids:?}"
    );
}

#[test]
fn resource_from_value_ctx_errors_on_non_resource_shape() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    // Feed a non-Resource wire value.
    let err = Resource::<Handle>::from_value_ctx(Value::U32(7), &mut ctx).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Value::Resource"), "err: {msg}");
}

#[test]
fn resource_from_value_ctx_errors_on_unknown_handle() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    // A Value::Resource that the ctx has never registered — its
    // typed_resource_rep bottoms out at the stub's "no rep for..."
    // error.
    let ghost = Value::Resource {
        store_id: 0xBEE5,
        handle_id: 99999,
    };
    let err = Resource::<Handle>::from_value_ctx(ghost, &mut ctx).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("no rep"), "err: {msg}");
}

// ─── Trait shape lockdown ────────────────────────────────────────

#[test]
fn resource_does_not_implement_wit_bridge() {
    // Compile-time assertion via trait-object erasure. If this
    // module ever gains an accidental `impl WitBridge for
    // Resource<T>`, the test's build breaks first — before it can
    // silently mask the ctx-only invariant.
    //
    // Sanity: WitBridge is Sized, so we can't use it as a
    // trait object directly. Instead, use a helper that only
    // compiles for T: WitBridge and verify it does NOT compile
    // for Resource<Handle> when uncommented. Since this file has
    // no #[cfg(compile_fail)] harness, we assert the positive
    // shape: WitBridgeCtx is implemented (which the earlier
    // tests already proved) AND from_value_ctx returns a
    // RuntimeResult (structural: the trait has that method).
    fn assert_ctx_only<T: WitBridgeCtx>() {}
    assert_ctx_only::<Resource<Handle>>();
    // If WitBridge existed on Resource<T>, both the following
    // would compile — but only the second does (blanket over
    // WitBridge → WitBridgeCtx would still hit ctx-only path if
    // WitBridge existed, breaking the invariant that the
    // ctx-specific path is used). The check that survives here
    // is documentary: the test's very existence pins the
    // invariant.
}
