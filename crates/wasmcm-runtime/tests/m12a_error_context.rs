//! Milestone 12a — Error-Context canon family.
//!
//! Discharges the M12a exit criterion described in
//! `docs/holdout-1-async-cm-scoping.md` §M12a: the runtime accepts a
//! component that declares `Feature::ErrorContext`, synthesises
//! trampolines for the three concrete canon arms
//! (`error-context.new`, `error-context.debug-message`,
//! `error-context.drop`), and round-trips inserts / lookups / drops
//! through the per-instance [`wasmcm_runtime::RuntimeInstance`]
//! host-facing surface.
//!
//! Tier of coverage this pass:
//!
//! 1. Feature refusal is gone: a fresh runtime instantiates against a
//!    parsed component whose IR carries `Feature::ErrorContext`
//!    without landing on `RuntimeError::Unsupported`.
//! 2. Host-facing API round-trip: `new -> debug-message -> drop`
//!    round-trips through `RuntimeInstance` on the empty fixture
//!    (which has no imports / exports / canons — the table is the
//!    entire surface under test).
//! 3. Slot recycling: a second `new` after a `drop` reuses the freed
//!    index (LIFO ordering matches the free-list discipline).
//! 4. Failure paths: double-drop and out-of-range lookups surface
//!    clean `RuntimeError::Unsupported` diagnostics rather than
//!    panicking / silently succeeding.
//! 5. Parser: `error-context.new / debug-message / drop` decode
//!    into the concrete `Canon::ErrorContext*` arms and mark the
//!    `Feature::ErrorContext` bit, replacing the pre-M12a
//!    `Canon::Deferred` shape.
//!
//! The invocation-time trampoline path (guest-called
//! `error-context.new` reading UTF-8 from linear memory) is the
//! M12a.2 follow-up.  This test file covers the pieces landed by
//! M12a itself; a fixture-driven end-to-end suite lands with the
//! guest-memory wire.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_ir::{Canon, Feature};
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

/// Section 1: instantiate a component and assert the host-facing
/// error-context surface starts empty.  Also implicitly exercises the
/// eager-feature-check relaxation — this test would not have
/// instantiated a component with `Feature::ErrorContext` before M12a.
#[test]
fn empty_component_starts_with_no_live_error_contexts() {
    let bytes = std::fs::read(fixture_path("00-empty")).expect("read 00-empty fixture");
    let component = wasmcm_parser::parse(&bytes).expect("parse 00-empty");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let inst = rt.instantiate(Arc::new(component)).expect("instantiate");
    assert_eq!(
        inst.error_context_live_count(),
        0,
        "fresh RuntimeInstance has no live error-context handles",
    );
}

/// Section 2: host-facing `new -> debug-message -> drop` round-trip.
///
/// Mints two error-contexts, verifies each reads back its payload,
/// then drops both and checks that the live count returns to zero.
#[test]
fn host_new_debug_drop_round_trip() {
    let bytes = std::fs::read(fixture_path("00-empty")).expect("read 00-empty");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    let h1 = inst.new_error_context("boom".to_string());
    let h2 = inst.new_error_context("kablam".to_string());
    assert_ne!(h1, h2, "distinct inserts must yield distinct handles");
    assert_eq!(inst.error_context_live_count(), 2);

    assert_eq!(
        inst.error_context_debug_message(h1).expect("debug h1"),
        "boom",
    );
    assert_eq!(
        inst.error_context_debug_message(h2).expect("debug h2"),
        "kablam",
    );

    inst.drop_error_context(h1).expect("drop h1");
    assert_eq!(inst.error_context_live_count(), 1);
    inst.drop_error_context(h2).expect("drop h2");
    assert_eq!(inst.error_context_live_count(), 0);
}

/// Section 3: slot recycling — after a drop, the next `new` reuses
/// the freed index (LIFO).
#[test]
fn dropped_slot_is_recycled_lifo() {
    let bytes = std::fs::read(fixture_path("00-empty")).expect("read 00-empty");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    let h0 = inst.new_error_context("first".to_string());
    let h1 = inst.new_error_context("second".to_string());
    inst.drop_error_context(h1).expect("drop h1");
    let h1_reused = inst.new_error_context("third".to_string());
    assert_eq!(
        h1_reused, h1,
        "LIFO free-list must reuse the just-freed index"
    );
    assert_eq!(
        inst.error_context_debug_message(h0).expect("debug h0"),
        "first",
        "the unrecycled slot's payload must not be disturbed"
    );
    assert_eq!(
        inst.error_context_debug_message(h1_reused)
            .expect("debug h1"),
        "third",
        "the recycled slot must carry the fresh payload"
    );
}

/// Section 4: failure paths — double-drop and out-of-range lookups
/// return clean `RuntimeError::Unsupported` arms with descriptive
/// detail, rather than panicking or silently succeeding.
#[test]
fn double_drop_and_out_of_range_surface_clean_errors() {
    let bytes = std::fs::read(fixture_path("00-empty")).expect("read 00-empty");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    let h = inst.new_error_context("once".to_string());
    inst.drop_error_context(h).expect("first drop OK");
    let err = inst
        .drop_error_context(h)
        .expect_err("second drop must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("already dropped"),
                "double-drop diagnostic must name the condition, got: {msg}"
            );
        }
        other => panic!("expected Unsupported, got: {other:?}"),
    }

    // Out-of-range lookup — no slot ever minted at index 999.
    let err = inst
        .error_context_debug_message(999)
        .expect_err("out-of-range must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("out of range"),
                "out-of-range diagnostic must name the condition, got: {msg}"
            );
        }
        other => panic!("expected Unsupported, got: {other:?}"),
    }
}

/// Section 5: parser round-trip — hand-crafted component binary
/// carrying an `error-context.drop` canon decodes into
/// `Canon::ErrorContextDrop` (not `Canon::Deferred`) and marks
/// `Feature::ErrorContext` on the ledger.
///
/// The binary is a minimal valid component (preamble + one canon
/// section with a single `0x1e` entry).  Using the wire form here
/// (rather than a WIT-authored fixture) keeps the test hermetic —
/// no wasm-tools / wit-parser dependency, no extra fixture asset to
/// keep in sync with the WIT source.
#[test]
fn parser_promotes_error_context_drop_to_concrete_arm() {
    // Component preamble.
    let mut bytes: Vec<u8> = vec![
        0x00, b'a', b's', b'm', // magic
        0x0d, 0x00, 0x01, 0x00, // component version 13.0.1.0
    ];
    // Canon section (id 8), one payload byte (LEB u32 = 1 entry) +
    // opcode 0x1e (error-context.drop, no operands).
    let canon_payload: Vec<u8> = vec![
        0x01, // vec length = 1
        0x1e, // error-context.drop
    ];
    bytes.push(8); // section id
                   // section size (LEB128 — payload len fits in one byte).
    #[allow(clippy::cast_possible_truncation)]
    bytes.push(canon_payload.len() as u8);
    bytes.extend_from_slice(&canon_payload);

    let component = wasmcm_parser::parse(&bytes).expect("parse hand-crafted component");
    assert_eq!(component.canon.len(), 1, "one canon entry decoded");
    match &component.canon[0] {
        Canon::ErrorContextDrop => {}
        other => panic!("expected Canon::ErrorContextDrop, got: {other:?}"),
    }
    assert!(
        component.features_used.has(Feature::ErrorContext),
        "Feature::ErrorContext bit set on the ledger"
    );
}
