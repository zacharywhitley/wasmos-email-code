//! M12b — Futures tier A "resolve-then-read" invariant.
//!
//! End-to-end integration cover for the public
//! [`RuntimeInstance::future_new_pair`] /
//! [`RuntimeInstance::future_resolve`] /
//! [`RuntimeInstance::future_take_ready`] /
//! [`RuntimeInstance::future_drop_reader`] /
//! [`RuntimeInstance::future_drop_writer`] surface. The per-op state-
//! machine invariants are pinned by the internal
//! `#[cfg(test)]` unit tests inside `lib.rs`; this file exercises the
//! same behaviours through the lock+delegate wrapper the outer runtime
//! exposes to hosts, so a regression in the `Arc<spin::Mutex<…>>`
//! discipline surfaces here rather than only in the state-machine
//! layer.
//!
//! Fixture is a truly minimal empty component — no imports, no
//! exports, no core modules, no canons. That's enough to reach an
//! instantiated [`RuntimeInstance`] whose shared registry carries a
//! fresh [`wasmcm_runtime::FutureTable`], which is all the tier-A
//! public API needs.
//!
//! Cross-cutting notes on scope:
//! - `future.read` from the guest-side trampoline still traps in
//!   tier A (documented at `synthesize_future_read_trampoline`); the
//!   host-driven `future_take_ready` used here is the tier-A
//!   observation path.
//! - Cancel is a state-only no-op returning DONE synchronously; the
//!   trampoline behaviour is covered by the internal state-machine
//!   test `m12b_cancel_is_a_no_op_on_any_live_slot`.

use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::{Component, TypeIdx};
use wasmcm_runtime::{Runtime, RuntimeError};

/// A component with no imports, exports, canons, or core modules is
/// still a valid instantiation target — the runtime just runs the
/// import-check + refuse-set loop, then materialises an empty
/// [`RuntimeInstance`] whose shared registry we can drive through the
/// public futures API.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

#[test]
fn m12b_resolve_then_read_round_trip_via_public_api() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt
        .instantiate(empty_component())
        .expect("empty instantiate");

    let (r, w) = inst.future_new_pair(TypeIdx(0));
    assert_eq!(inst.future_live_count(), 1);

    inst.future_resolve(w, ComponentValue::U32(0xDEAD_BEEF))
        .expect("first host-side resolve is single-shot ok");
    let out = inst
        .future_take_ready(r)
        .expect("resolved slot takes clean");
    assert!(matches!(out, ComponentValue::U32(0xDEAD_BEEF)));

    // Consumed — subsequent take fails.
    let err = inst
        .future_take_ready(r)
        .expect_err("post-consume take must fail");
    assert!(matches!(err, RuntimeError::Unsupported(_)));

    // Drop both ends — live count drops to zero.
    inst.future_drop_reader(r).expect("drop reader ok");
    inst.future_drop_writer(w).expect("drop writer ok");
    assert_eq!(inst.future_live_count(), 0);
}

#[test]
fn m12b_read_on_pending_traps_and_slot_stays_live() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.future_new_pair(TypeIdx(0));
    // No resolve — pending.
    let err = inst
        .future_take_ready(r)
        .expect_err("pending take must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("resolve-then-read invariant"),
                "diagnostic must anchor on the tier-A invariant, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    // Slot still live — a subsequent resolve + take succeeds.
    assert_eq!(inst.future_live_count(), 1);
    inst.future_resolve(w, ComponentValue::S64(-42))
        .expect("post-failed-take resolve ok");
    let out = inst.future_take_ready(r).expect("post-resolve take ok");
    assert!(matches!(out, ComponentValue::S64(-42)));
}

#[test]
fn m12b_double_write_traps_already_resolved() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (_r, w) = inst.future_new_pair(TypeIdx(0));
    inst.future_resolve(w, ComponentValue::Bool(true))
        .expect("first resolve ok");
    let err = inst
        .future_resolve(w, ComponentValue::Bool(false))
        .expect_err("second resolve must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("single-shot"),
                "diagnostic must anchor on single-shot, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn m12b_double_drop_of_the_same_end_traps_and_stale_handle_fires() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.future_new_pair(TypeIdx(0));
    inst.future_drop_reader(r).expect("first reader drop ok");
    // Second reader drop must fail — either as EndAlreadyDropped
    // (slot still live because writer is alive) or as StaleHandle
    // (if the writer side had also gone).
    let err = inst
        .future_drop_reader(r)
        .expect_err("second reader drop must fail");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
    // Now retire the whole slot.
    inst.future_drop_writer(w)
        .expect("writer drop retires slot");
    assert_eq!(inst.future_live_count(), 0);
    // Any handle referring to the retired slot now trips
    // `StaleHandle` cleanly rather than aliasing a re-mint (tier A
    // is grow-only — no ordinal reuse).
    let err = inst
        .future_drop_writer(w)
        .expect_err("post-retire writer drop must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("released slot") || msg.contains("already dropped"),
                "diagnostic must point at the retired slot, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn m12b_multiple_slots_carry_independent_state() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r0, w0) = inst.future_new_pair(TypeIdx(0));
    let (r1, w1) = inst.future_new_pair(TypeIdx(0));
    let (r2, w2) = inst.future_new_pair(TypeIdx(0));
    assert_eq!(inst.future_live_count(), 3);

    // Resolve only slot 1.
    inst.future_resolve(w1, ComponentValue::U8(7)).unwrap();

    // Slot 0 stays pending; take fails.
    assert!(inst.future_take_ready(r0).is_err());
    // Slot 1 takes clean.
    assert!(matches!(
        inst.future_take_ready(r1).unwrap(),
        ComponentValue::U8(7),
    ));
    // Slot 2 also still pending.
    assert!(inst.future_take_ready(r2).is_err());

    // Drop everything.
    for h in [r0, r1, r2] {
        let _ = inst.future_drop_reader(h);
    }
    for h in [w0, w1, w2] {
        let _ = inst.future_drop_writer(h);
    }
    assert_eq!(inst.future_live_count(), 0);
}
