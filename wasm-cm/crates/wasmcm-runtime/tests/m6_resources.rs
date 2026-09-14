//! Milestone 6 — resource type identity and per-instance tables.
//!
//! Discharges the plan §Milestone 6 exit criterion for the
//! foundational subset: one component-defined resource type flows
//! end-to-end through constructor / method / drop, and a stale
//! handle after drop surfaces the generational-safety guarantee as
//! a clean [`wasmcm_resources::ResourceError::StaleHandle`] arm.
//!
//! Concretely:
//!
//! 1. Parse the 12-counter-resource fixture; instantiate.
//! 2. Call `counter-new(5)` and receive a
//!    [`ComponentValue::Own`] wrapping the runtime-allocated handle.
//! 3. Call `counter-inc(borrow<counter>)` three times using that
//!    handle. Each call goes through the runtime-side handle -> rep
//!    translation implemented in `crate::marshal`.
//! 4. Call `counter-val(borrow<counter>)` and assert `= 5 + 3 = 8`.
//! 5. Drop the handle via `RuntimeInstance::drop_resource`.
//! 6. Verify that the drop bumped the live-handle counter to 0.
//! 7. Attempt to call `counter-val` with the stale handle and
//!    assert that the runtime surfaces [`RuntimeError::Resource`]
//!    wrapping the stale-handle arm (rather than reaching the
//!    guest core func with garbage state).

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::{ComponentValue, ResourceHandle};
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

fn expect_own(value: &ComponentValue) -> ResourceHandle {
    match value {
        ComponentValue::Own(h) => *h,
        other => panic!("expected an own<counter> handle, got {other:?}"),
    }
}

/// TypeIdx of the resource in the fixture. `wasm-tools print`
/// (see the fixture's `component.wasm`) shows the resource being
/// introduced at component typeidx 0 — the first `type` entry the
/// component declares. Kept explicit so the reader does not have to
/// re-derive it from the wire.
const COUNTER_TYPE_IDX: TypeIdx = TypeIdx(0);

#[test]
fn resource_end_to_end_constructor_increment_value_drop() {
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 12-counter-resource");

    // Sanity: no live handles before the first constructor call.
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX)
            .expect("live-count"),
        0,
        "instance starts with an empty counter table"
    );

    // constructor(5) -> own<counter>
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(5)],
        )
        .expect("counter-new(5)");
    assert_eq!(results.len(), 1);
    let handle = expect_own(&results[0]);
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX)
            .expect("live-count"),
        1,
        "one live handle after constructor"
    );

    // Three increments through borrow<counter>.
    for i in 0..3 {
        let _ = inst
            .call_export(
                rt.engine_mut(),
                "[method]counter.increment",
                &[ComponentValue::Borrow(handle)],
            )
            .unwrap_or_else(|e| panic!("counter-inc iteration {i}: {e}"));
    }

    // value() -> u32 == 8
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[method]counter.value",
            &[ComponentValue::Borrow(handle)],
        )
        .expect("[method]counter.value");
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0],
        ComponentValue::U32(8),
        "counter should read as 5 + 3 increments = 8"
    );

    // Drop the handle through the runtime's host-driven canon
    // resource.drop entry point. This bumps the generation on the
    // slot so any surviving reference is stale. The 12-counter
    // fixture declares no dtor, so the engine reference is only
    // used to satisfy the sig; no core call fires as part of the
    // drop.
    let rep_at_drop = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop should succeed on live handle");
    // The rep at drop is the guest-side slot ordinal — for the
    // very first constructor call in a fresh instance that's slot 0.
    assert_eq!(rep_at_drop, 0);
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX)
            .expect("live-count"),
        0,
        "drop removes the live handle from the table"
    );

    // Any subsequent use of the stale handle must trap through the
    // runtime's resource-lower path, not reach the guest.
    let err = inst
        .call_export(
            rt.engine_mut(),
            "[method]counter.value",
            &[ComponentValue::Borrow(handle)],
        )
        .expect_err("stale-handle call must fail");
    match err {
        RuntimeError::Resource(ResourceError::StaleHandle { .. }) => {}
        other => panic!("expected StaleHandle, got {other:?}"),
    }

    // A second drop of the same handle likewise surfaces as stale
    // — proves the generation bump makes double-drop observable.
    let err = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect_err("second drop must fail");
    match err {
        RuntimeError::Resource(ResourceError::StaleHandle { .. }) => {}
        other => panic!("expected StaleHandle on double-drop, got {other:?}"),
    }
}

#[test]
fn unknown_resource_type_idx_rejects_at_drop() {
    // Loading the same fixture but drop with a nonsense typeidx to
    // prove the runtime distinguishes "unknown resource" from
    // "stale handle".
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    let bogus_handle = ResourceHandle::new(0);
    let bogus_ty = TypeIdx(9_999);
    match inst.drop_resource(rt.engine_mut(), bogus_ty, bogus_handle) {
        Err(RuntimeError::UnknownResourceType { type_idx }) => {
            assert_eq!(type_idx, bogus_ty);
        }
        other => panic!("expected UnknownResourceType, got {other:?}"),
    }
}
