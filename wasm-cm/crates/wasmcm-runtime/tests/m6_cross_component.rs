//! Milestone 6 — cross-component transfer + borrow-scope enforcement.
//!
//! Extends the single-component slice validated by [`m6_resources.rs`]
//! with the semantics the CM spec's §Handle Tables prescribes when a
//! resource handle crosses a component-instance boundary:
//!
//! * `own<T>` transfer removes the handle from the source instance's
//!   table and mints a fresh one in the destination's, stamping the
//!   destination's [`wasmcm_resources::InstanceOwner`] on the new
//!   entry. Any subsequent access from the source instance surfaces
//!   as [`wasmcm_resources::ResourceError::StaleHandle`] (generation
//!   bump wins the check) or [`wasmcm_resources::ResourceError::WrongOwner`]
//!   (once the source explicitly re-uses the handle bit-pattern).
//! * `borrow<T>` bumps the source entry's `num_lends`. A drop while a
//!   lease is outstanding surfaces
//!   [`wasmcm_resources::ResourceError::OutstandingBorrows`]. After
//!   the lease closes via [`RuntimeInstance::end_borrow`], the drop
//!   succeeds.
//! * A `(dtor F)` on a defined resource type fires automatically on
//!   [`RuntimeInstance::drop_resource`], BEFORE the slot is reclaimed
//!   and with the entry's rep as the sole arg.
//!
//! # What this file cannot test at M6
//!
//! Full E2E cross-component invocation (guest A canon-lowers an
//! `own<T>` into a call on guest B, and B canon-lifts it back) needs
//! the wasmtime-core adapter's dispatcher-callback wiring that the M7
//! deferred list still owns. The tests here exercise the runtime-
//! layer semantics through the host-driven public API surface
//! (`RuntimeInstance::transfer_own_to`, `begin_borrow` / `end_borrow`,
//! `drop_resource`), which is what the eventual guest-driven path
//! will route through under the hood.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::TypeIdx;
use wasmcm_resources::ResourceError;
use wasmcm_runtime::{Runtime, RuntimeError};

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("wasmcm-runtime crate dir")
        .parent()
        .expect("crates/ parent")
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

/// Both 12-counter-resource and 14-counter-dtor introduce the
/// resource type at typeidx 0. Pinned explicit so the reader does
/// not have to re-derive it from the wire.
const COUNTER_TYPE_IDX: TypeIdx = TypeIdx(0);

fn instantiate_counter(
    rt: &mut Runtime<WasmtimeCoreEngine>,
    fix: &str,
) -> wasmcm_runtime::RuntimeInstance {
    let bytes = std::fs::read(fixture_path(fix)).unwrap_or_else(|e| panic!("read {fix}: {e}"));
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    rt.instantiate(Arc::new(component)).expect("instantiate")
}

// ------------------------------------------------------------------
// 1. `own<T>` cross-instance transfer.
// ------------------------------------------------------------------

/// Two independently-instantiated copies of the 12-counter fixture
/// have distinct [`wasmcm_resources::InstanceOwner`]s (they were
/// minted from the parent [`Runtime`]'s monotonic counter). A
/// handle minted in instance A carries A's owner; instance B
/// cannot drop it directly.
#[test]
fn own_handle_minted_in_a_cannot_be_dropped_by_b() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst_a = instantiate_counter(&mut rt, "12-counter-resource");
    let mut inst_b = instantiate_counter(&mut rt, "12-counter-resource");

    let results = inst_a
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(1)],
        )
        .expect("constructor in A");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("expected own, got {other:?}"),
    };

    // B does not own the handle; it cannot drop it. The runtime
    // routes through the table's `owning_instance_of` check.
    // NOTE: B's table is a different table (different InstanceOwner
    // AND different slot generation state) so the ownership check
    // conflates with a stale-handle check — the slot is out-of-bounds
    // in B's brand-new empty table. Both are legitimate rejections
    // ("this handle didn't come from me"); assert on the umbrella
    // Resource error rather than a specific arm.
    let err = inst_b
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("cross-instance drop must fail");
    assert!(
        matches!(err, RuntimeError::Resource(_)),
        "expected a Resource error (either WrongOwner or SlotOutOfBounds), got {err:?}"
    );

    // A can still drop it.
    let _ = inst_a
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("A can drop its own handle");
}

/// Explicit transfer: A → B. The handle vanishes from A (source
/// slot bumped and reclaimed) and reappears in B (fresh slot,
/// same rep, B's owner stamped on it).
#[test]
fn transfer_own_moves_handle_between_instances() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst_a = instantiate_counter(&mut rt, "12-counter-resource");
    let mut inst_b = instantiate_counter(&mut rt, "12-counter-resource");

    let results = inst_a
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(42)],
        )
        .expect("ctor in A");
    let handle_in_a = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    let rep_in_a = inst_a
        .resource_rep(COUNTER_TYPE_IDX, handle_in_a)
        .expect("rep before transfer");

    assert_eq!(inst_a.resource_live_count(COUNTER_TYPE_IDX).expect("A"), 1);
    assert_eq!(inst_b.resource_live_count(COUNTER_TYPE_IDX).expect("B"), 0);

    let handle_in_b = inst_a
        .transfer_own_to(&mut inst_b, COUNTER_TYPE_IDX, COUNTER_TYPE_IDX, handle_in_a)
        .expect("A→B transfer");

    assert_eq!(inst_a.resource_live_count(COUNTER_TYPE_IDX).expect("A"), 0);
    assert_eq!(inst_b.resource_live_count(COUNTER_TYPE_IDX).expect("B"), 1);
    assert_eq!(
        inst_b
            .resource_rep(COUNTER_TYPE_IDX, handle_in_b)
            .expect("rep after transfer"),
        rep_in_a,
        "transfer preserves the underlying rep",
    );

    // Post-transfer, A's copy of the handle is stale — generation
    // bump on the source slot.
    let err = inst_a
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle_in_a)
        .expect_err("post-transfer drop on A must fail");
    assert!(
        matches!(
            err,
            RuntimeError::Resource(ResourceError::StaleHandle { .. })
        ),
        "expected StaleHandle after transfer, got {err:?}"
    );

    // B can drop it cleanly.
    let _ = inst_b
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle_in_b)
        .expect("B drops the transferred handle");
}

/// Transferring an `own<T>` while a `borrow<T>` lease is
/// outstanding is rejected — the receiving instance cannot uphold
/// the borrow-scope guarantee the sender's lender relies on.
#[test]
fn transfer_own_while_borrowed_rejects() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst_a = instantiate_counter(&mut rt, "12-counter-resource");
    let mut inst_b = instantiate_counter(&mut rt, "12-counter-resource");

    let results = inst_a
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(1)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    let _rep = inst_a
        .begin_borrow(COUNTER_TYPE_IDX, handle)
        .expect("begin_borrow");
    let err = inst_a
        .transfer_own_to(&mut inst_b, COUNTER_TYPE_IDX, COUNTER_TYPE_IDX, handle)
        .expect_err("transfer while borrowed must fail");
    assert!(
        matches!(
            err,
            RuntimeError::Resource(ResourceError::OutstandingBorrows { .. })
        ),
        "expected OutstandingBorrows, got {err:?}"
    );
    // Handle must still be live in A after the failed transfer.
    assert_eq!(inst_a.resource_live_count(COUNTER_TYPE_IDX).expect("A"), 1);
    assert_eq!(inst_b.resource_live_count(COUNTER_TYPE_IDX).expect("B"), 0);
    // Cleanup: release the borrow so the fixture terminates cleanly.
    inst_a
        .end_borrow(COUNTER_TYPE_IDX, handle)
        .expect("end_borrow cleanup");
}

// ------------------------------------------------------------------
// 2. `borrow<T>` lease tracking.
// ------------------------------------------------------------------

#[test]
fn drop_while_borrowed_rejects_and_release_reallows_drop() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = instantiate_counter(&mut rt, "12-counter-resource");
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    // Two nested borrows: num_lends becomes 2.
    let _ = inst
        .begin_borrow(COUNTER_TYPE_IDX, handle)
        .expect("lend #1");
    let _ = inst
        .begin_borrow(COUNTER_TYPE_IDX, handle)
        .expect("lend #2");

    // Drop while borrowed → OutstandingBorrows.
    let err = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("drop while borrowed must fail");
    match err {
        RuntimeError::Resource(ResourceError::OutstandingBorrows { lends: 2, .. }) => {}
        other => panic!("expected OutstandingBorrows(lends=2), got {other:?}"),
    }

    // Release the first lease — still one outstanding.
    inst.end_borrow(COUNTER_TYPE_IDX, handle)
        .expect("release #1");
    let err = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("still borrowed");
    assert!(matches!(
        err,
        RuntimeError::Resource(ResourceError::OutstandingBorrows { lends: 1, .. })
    ));

    // Release the last lease — drop now succeeds.
    inst.end_borrow(COUNTER_TYPE_IDX, handle)
        .expect("release #2");
    let _ = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop after all leases released");
}

#[test]
fn end_borrow_underflow_surfaces_borrow_underflow() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = instantiate_counter(&mut rt, "12-counter-resource");
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    let err = inst
        .end_borrow(COUNTER_TYPE_IDX, handle)
        .expect_err("end_borrow with no active lease must fail");
    assert!(
        matches!(
            err,
            RuntimeError::Resource(ResourceError::BorrowUnderflow { .. })
        ),
        "got {err:?}"
    );
    // Cleanup.
    let _ = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop cleanup");
}

#[test]
fn begin_borrow_wrong_owner_rejects() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst_a = instantiate_counter(&mut rt, "12-counter-resource");
    let mut inst_b = instantiate_counter(&mut rt, "12-counter-resource");

    let results = inst_a
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    // B tries to lend A's handle; either WrongOwner or a
    // stale-slot rejection is acceptable — both correctly refuse
    // the cross-instance access. Assert on the Resource umbrella.
    let err = inst_b
        .begin_borrow(COUNTER_TYPE_IDX, handle)
        .expect_err("cross-instance begin_borrow must fail");
    assert!(matches!(err, RuntimeError::Resource(_)));
    // Cleanup on A.
    let _ = inst_a
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("cleanup drop");
}

// ------------------------------------------------------------------
// 3. Automatic dtor invocation on `drop_resource`.
// ------------------------------------------------------------------

/// The 14-counter-dtor fixture's resource carries a `(dtor F)`
/// whose guest core body bumps a "dtor invocation count" cell in
/// linear memory. Calling `drop_resource` on a live handle must
/// fire the dtor before reclaiming the slot; the fixture's
/// `dtor-count()` export lets the test observe that the counter
/// bumped.
#[test]
fn drop_resource_invokes_dtor_before_reclaiming_slot() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = instantiate_counter(&mut rt, "14-counter-dtor");

    // Baseline: no dtor invocations yet.
    let baseline = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("dtor-count baseline");
    assert_eq!(baseline, vec![ComponentValue::U32(0)]);

    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };

    // Drop → dtor fires → slot reclaimed.
    let _ = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop with dtor");
    assert_eq!(inst.resource_live_count(COUNTER_TYPE_IDX).expect("live"), 0);

    // Observed: dtor-count now reads 1.
    let after = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("dtor-count after");
    assert_eq!(
        after,
        vec![ComponentValue::U32(1)],
        "dtor must have fired exactly once on the drop path",
    );
}

/// Dtor does NOT fire on a rejected drop — a stale handle bounces
/// at the ownership/generation check before ever reaching the
/// dtor call path.
#[test]
fn stale_drop_does_not_fire_dtor() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = instantiate_counter(&mut rt, "14-counter-dtor");

    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    // First drop fires the dtor (verified in the sibling test).
    let _ = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("first drop");
    let after_first = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("count");
    assert_eq!(after_first, vec![ComponentValue::U32(1)]);

    // Second drop of the same handle: stale — dtor must NOT fire.
    let err = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("double drop");
    assert!(matches!(
        err,
        RuntimeError::Resource(ResourceError::StaleHandle { .. })
    ));
    let after_second = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("count");
    assert_eq!(
        after_second,
        vec![ComponentValue::U32(1)],
        "stale drop must not fire the dtor",
    );
}

/// Dtor does NOT fire while a borrow is outstanding — the drop is
/// refused at the borrow-scope check, before the dtor call site.
#[test]
fn borrowed_drop_does_not_fire_dtor() {
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = instantiate_counter(&mut rt, "14-counter-dtor");

    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("ctor");
    let handle = match &results[0] {
        ComponentValue::Own(h) => *h,
        other => panic!("{other:?}"),
    };
    let _ = inst.begin_borrow(COUNTER_TYPE_IDX, handle).expect("lend");
    let err = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("drop while borrowed");
    assert!(matches!(
        err,
        RuntimeError::Resource(ResourceError::OutstandingBorrows { .. })
    ));
    let after = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("count");
    assert_eq!(
        after,
        vec![ComponentValue::U32(0)],
        "borrow-refused drop must not fire the dtor",
    );
    // Cleanup: release + drop → dtor fires now.
    inst.end_borrow(COUNTER_TYPE_IDX, handle).expect("release");
    let _ = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop after release");
    let final_count = inst
        .call_export(rt.engine_mut(), "dtor-count", &[])
        .expect("count");
    assert_eq!(final_count, vec![ComponentValue::U32(1)]);
}
