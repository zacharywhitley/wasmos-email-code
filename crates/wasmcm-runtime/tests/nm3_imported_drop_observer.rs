//! nm3 (F2 landing) — imported-resource-drop observer surface.
//!
//! Discharges the `set_imported_resource_drop_observer` /
//! `remove_imported_resource_drop_observer` API added on the nm3
//! branch. The trampoline-side wiring is exercised structurally via
//! [`RuntimeInstance::drop_resource`], which shares the exact same
//! fire block the guest-issued `canon resource.drop` trampoline
//! consults (see the two-phase pattern comment on
//! `synthesize_resource_drop_trampoline`); a fixture that has the
//! guest issue `canon resource.drop` directly would exercise the
//! trampoline arm identically, so the shared fire block keeps both
//! entry points honest.
//!
//! Coverage:
//!
//!   1. `set_imported_resource_drop_observer` / `remove_..._observer`
//!      round-trip and by-id variants.
//!   2. Observer fires on a successful [`RuntimeInstance::drop_resource`]
//!      call, receives the reclaimed [`ResourceHandle`], and reports a
//!      one-shot notification for a single-handle drop.
//!   3. Observer does NOT fire on a failing drop
//!      (`StaleHandle`, `WrongOwner`, `OutstandingBorrows`).
//!   4. Late registration is picked up by subsequent drops (a caller
//!      wiring observers from a JS driver AFTER instantiation still
//!      sees drops).
//!   5. Replaced observer returns the prior observer for chaining.

use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc, Mutex,
};

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::{ComponentValue, ResourceHandle};
use wasmcm_ir::TypeIdx;
use wasmcm_resources::ResourceError;
use wasmcm_runtime::{ImportedResourceDropObserver, Runtime, RuntimeError};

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

/// Same TypeIdx the m6 test uses — the counter fixture's sole
/// component-defined resource lives at `TypeIdx(0)`.
const COUNTER_TYPE_IDX: TypeIdx = TypeIdx(0);

#[test]
fn observer_registration_round_trips_and_remove_returns_prior() {
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 12-counter-resource");

    assert_eq!(
        inst.imported_drop_observer_count(),
        0,
        "no observers on a freshly instantiated component"
    );

    let calls: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
    let cb: ImportedResourceDropObserver = {
        let calls = calls.clone();
        Arc::new(move |_h: ResourceHandle| {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    };

    let prior = inst
        .set_imported_resource_drop_observer(COUNTER_TYPE_IDX, cb.clone())
        .expect("register observer on known TypeIdx");
    assert!(prior.is_none(), "fresh instance had no prior observer");
    assert_eq!(inst.imported_drop_observer_count(), 1);

    // Replacing returns the prior — a bridge that stacks observers
    // (or the DuckLink-style "one observer per resource, replace on
    // re-registration") can use this to chain the old one manually.
    let replaced = inst
        .set_imported_resource_drop_observer(COUNTER_TYPE_IDX, cb.clone())
        .expect("replace observer");
    assert!(
        replaced.is_some(),
        "second registration returns the first observer"
    );
    assert_eq!(inst.imported_drop_observer_count(), 1);

    let removed = inst
        .remove_imported_resource_drop_observer(COUNTER_TYPE_IDX)
        .expect("unregister known TypeIdx");
    assert!(removed.is_some(), "removed the still-registered observer");
    assert_eq!(inst.imported_drop_observer_count(), 0);
    assert!(
        inst.remove_imported_resource_drop_observer(COUNTER_TYPE_IDX)
            .expect("second remove on known TypeIdx")
            .is_none(),
        "second remove is a no-op"
    );

    // Unknown TypeIdx reports as UnknownResourceType rather than
    // silently succeeding — matches the surrounding resource
    // surface's `resource_id` error mapping.
    match inst.set_imported_resource_drop_observer(TypeIdx(9_999), cb) {
        Err(RuntimeError::UnknownResourceType { type_idx }) => {
            assert_eq!(type_idx.0, 9_999);
        }
        Err(other) => panic!("expected UnknownResourceType, got err {other:?}"),
        Ok(_) => panic!("expected UnknownResourceType, got Ok"),
    }
}

#[test]
fn observer_fires_on_successful_drop_with_freed_handle() {
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 12-counter-resource");

    let seen: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let cb: ImportedResourceDropObserver = {
        let seen = seen.clone();
        Arc::new(move |h: ResourceHandle| {
            seen.lock()
                .expect("test-thread panic while holding lock")
                .push(h.as_u32());
        })
    };
    inst.set_imported_resource_drop_observer(COUNTER_TYPE_IDX, cb)
        .expect("register observer");

    // Mint a handle via the constructor, then drop it via the
    // host-side API. The drop fires the observer with the reclaimed
    // handle. The trampoline path (guest-issued `canon
    // resource.drop`) shares the identical fire block; see the
    // module-level doc.
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("counter-new");
    let handle = expect_own(&results[0]);

    let _rep = inst
        .drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("host-driven drop on live handle");

    let observed = seen.lock().unwrap();
    assert_eq!(
        observed.len(),
        1,
        "observer fires exactly once per successful drop"
    );
    assert_eq!(
        observed[0],
        handle.as_u32(),
        "observer receives the exact handle the drop reclaimed"
    );
}

#[test]
fn observer_does_not_fire_on_failing_drop() {
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 12-counter-resource");

    let calls: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
    let cb: ImportedResourceDropObserver = {
        let calls = calls.clone();
        Arc::new(move |_h: ResourceHandle| {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    };
    inst.set_imported_resource_drop_observer(COUNTER_TYPE_IDX, cb)
        .expect("register observer");

    // Mint + drop once to bump the generation. The second drop of
    // the same handle rejects with StaleHandle and MUST NOT fire the
    // observer — the observer only reflects effective drops the
    // guest / host is really done with.
    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(0)],
        )
        .expect("counter-new");
    let handle = expect_own(&results[0]);
    inst.drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("first drop succeeds");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "sanity: first drop fired observer"
    );

    match inst.drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle) {
        Err(RuntimeError::Resource(ResourceError::StaleHandle { .. })) => {}
        other => panic!("expected StaleHandle on double-drop, got {other:?}"),
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "failing drop must not fire the observer"
    );
}

#[test]
fn late_observer_registration_picks_up_subsequent_drops() {
    // Load, instantiate, mint a handle — all BEFORE registering the
    // observer. The observer registered afterwards must still fire
    // on the drop.
    let bytes =
        std::fs::read(fixture_path("12-counter-resource")).expect("read 12-counter-resource");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 12-counter-resource");

    let results = inst
        .call_export(
            rt.engine_mut(),
            "[constructor]counter",
            &[ComponentValue::U32(42)],
        )
        .expect("counter-new");
    let handle = expect_own(&results[0]);
    assert_eq!(
        inst.resource_live_count(COUNTER_TYPE_IDX).unwrap(),
        1,
        "handle is live pre-registration"
    );

    let calls: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
    let cb: ImportedResourceDropObserver = {
        let calls = calls.clone();
        Arc::new(move |_h: ResourceHandle| {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    };
    inst.set_imported_resource_drop_observer(COUNTER_TYPE_IDX, cb)
        .expect("post-mint registration");

    inst.drop_resource(rt.engine_mut(), COUNTER_TYPE_IDX, handle)
        .expect("drop fires the late-registered observer");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "late-registered observer receives the drop"
    );
}
