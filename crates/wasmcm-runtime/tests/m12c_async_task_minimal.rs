//! M12c — Async-task minimal (task.return + context.{get,set} +
//! backpressure.{inc,dec}).
//!
//! Discharges the M12c exit criterion described in
//! `docs/holdout-1-async-cm-scoping.md` §M12c: the runtime accepts a
//! component that declares `Feature::Async` (in the single-task
//! subset), synthesises trampolines for the five concrete async-task
//! canon arms, and round-trips their observable state through the
//! per-instance [`wasmcm_runtime::RuntimeInstance`] host-facing
//! surface.
//!
//! Tier of coverage this pass:
//!
//! 1. Feature refusal is gone: a fresh runtime instantiates against a
//!    parsed component whose IR carries `Feature::Async` without
//!    landing on `RuntimeError::Unsupported`.
//! 2. Host-facing API round-trip: `context.set` / `context.get`
//!    round-trip through `RuntimeInstance` on the empty fixture
//!    (which has no imports / exports / canons — the tables ARE the
//!    surface under test).
//! 3. `backpressure_count` reads as zero on a fresh instance — the
//!    guest-mutation path is exercised by the internal state-machine
//!    tests inside `lib.rs` and the parser-promotion tests below.
//! 4. Parser: hand-crafted wire (task.return / context.get /
//!    context.set / backpressure.{inc,dec}) decodes into the concrete
//!    `Canon::TaskReturn` / `Canon::ContextGet` / `Canon::ContextSet`
//!    / `Canon::BackpressureInc` / `Canon::BackpressureDec` arms
//!    (not `Canon::Deferred`) and marks `Feature::Async`.
//! 5. Single-task ordering + capture semantics are pinned by the
//!    `#[cfg(test)]` unit tests inside `lib.rs`
//!    (`m12c_task_return_captures_and_take_clears`,
//!    `m12c_double_task_return_traps_before_take`,
//!    `m12c_take_then_capture_succeeds_for_next_task`) — those
//!    exercise the private [`AsyncTaskTable`] state machine that the
//!    guest-side `task.return` trampoline drives.  This file covers
//!    the surface reachable from the public API.
//!
//! The guest-side `task.return` end-to-end wire (guest calls it
//! mid-lift and the outer `call_export` observes it) is a follow-up
//! that also touches `call_export`'s aggregate-return path; this
//! test file covers the pieces landed by M12c itself.

use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_ir::{Canon, Component, ContextValType, Feature};
use wasmcm_runtime::{Runtime, RuntimeError};

/// A component with no imports, exports, canons, or core modules is
/// still a valid instantiation target — the runtime just runs the
/// import-check + refuse-set loop, then materialises an empty
/// [`RuntimeInstance`] whose shared registry carries a fresh
/// `AsyncTaskTable`, which is all the M12c public API needs.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

/// Build an empty component with the `Feature::Async` bit marked —
/// pre-M12c this would have refused at `instantiate`; post-M12c it
/// must succeed as long as the canons the component names are
/// M12c-supported (this helper names none, matching the "declares
/// async but does not use it" wit-bindgen 0.36+ pattern).
fn empty_component_with_async_feature() -> Arc<Component> {
    let mut c = Component::empty(0);
    c.features_used.mark(Feature::Async);
    Arc::new(c)
}

/// Section 1: feature-refusal relaxation.  A component marked
/// `Feature::Async` (with no async canons actually used) now
/// instantiates cleanly.
#[test]
fn m12c_async_feature_marker_no_longer_refused_at_instantiate() {
    let mut rt = Runtime::new(MockEngine::new());
    let inst = rt
        .instantiate(empty_component_with_async_feature())
        .expect("Feature::Async alone must not refuse at instantiate after M12c");
    assert_eq!(
        inst.backpressure_count(),
        0,
        "fresh instance starts with backpressure 0"
    );
    assert_eq!(
        inst.context_get(0),
        0,
        "unset context slot reads back as zero"
    );
    assert!(
        !inst.task_return_completed(),
        "no task.return has fired on a fresh instance"
    );
}

/// Section 2: still-refused features remain refused.  After M12c AND
/// M12d landed together, `Feature::Stream` is executable via
/// [`crate::StreamTable`] and no longer trips the eager refuse-set;
/// `Feature::Threads` and `Feature::SharedThreads` (M12f) remain the
/// scheduler-gated hold-out — this pins that the M12c relaxation of
/// `Feature::Async` did not inadvertently drop the threads gates.
#[test]
fn m12c_stream_and_threads_still_refused_at_instantiate() {
    for f in [Feature::Threads, Feature::SharedThreads] {
        let mut c = Component::empty(0);
        c.features_used.mark(f);
        let mut rt = Runtime::new(MockEngine::new());
        let err = rt
            .instantiate(Arc::new(c))
            .expect_err("M12f-gated thread features must still refuse post-M12c");
        assert!(
            matches!(err, RuntimeError::Unsupported(_)),
            "expected Unsupported, got {err:?}"
        );
    }
}

/// Section 3a: `context.{get,set}` host round-trip.
///
/// Exercises both the i32-shaped width (low 32 bits) and the i64-
/// shaped width (full 64 bits) — the canon's declared `ty` immediate
/// is either i32 or i64 per the CanonicalABI validator, and the
/// public host API widens both to `u64`.
#[test]
fn m12c_context_get_set_round_trips_through_public_api() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).expect("empty instantiate");

    // Unset reads zero (matches the CM spec's zero-init contract).
    assert_eq!(inst.context_get(0), 0);
    // Write then read: i32-shaped value fits in low 32 bits.
    inst.context_set(0, u64::from(0xC0FF_EE00u32));
    assert_eq!(inst.context_get(0), u64::from(0xC0FF_EE00u32));
    // i64-shaped: full width.
    inst.context_set(1, 0xDEAD_BEEF_CAFE_F00Du64);
    assert_eq!(inst.context_get(1), 0xDEAD_BEEF_CAFE_F00Du64);
    // A gap in slot ordinals still reads zero.
    assert_eq!(inst.context_get(2), 0);
    // Overwrite in place.
    inst.context_set(0, 0);
    assert_eq!(inst.context_get(0), 0);
}

/// Section 3b: `backpressure_count` is read-only on the host surface.
///
/// The write path (`backpressure.inc` / `backpressure.dec`) is
/// guest-mutable via the trampolines; the host observes but does
/// not mutate.  This mirrors the CM spec's "guest signals
/// backpressure to the host" direction.  A fresh instance reads
/// zero; the state-machine unit tests inside `lib.rs`
/// (`m12c_backpressure_inc_dec_saturate_at_the_bounds`) cover the
/// arithmetic + saturation semantics against the same
/// `AsyncTaskTable` the trampoline mutates.
#[test]
fn m12c_backpressure_count_read_only_on_host_surface() {
    let mut rt = Runtime::new(MockEngine::new());
    let inst = rt.instantiate(empty_component()).expect("instantiate");
    assert_eq!(inst.backpressure_count(), 0);
}

/// Section 4: `task.return` host observation on a fresh instance.
///
/// The write path (`task.return`) is guest-only via the trampoline.
/// The host takes the captured value via `take_task_return`; a
/// fresh instance has none.  Capture + take + single-task ordering
/// are pinned by the state-machine unit tests inside `lib.rs`.
#[test]
fn m12c_task_return_take_yields_none_on_a_fresh_instance() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).expect("instantiate");

    assert!(!inst.task_return_completed());
    assert!(inst.take_task_return().is_none());
    // Idempotent — a second take also yields None (no state
    // corruption from the first observation).
    assert!(inst.take_task_return().is_none());
    assert!(!inst.task_return_completed());
}

/// Section 5: parser round-trip — hand-crafted component binaries
/// carrying each of the five M12c canon opcodes decode into the
/// concrete `Canon::*` arm (not `Canon::Deferred`) and mark
/// `Feature::Async` on the ledger.
///
/// Each fixture is a minimal valid component preamble followed by a
/// single canon section whose payload is the target opcode.
///
/// Wire encodings (see wasmparser's `readers/component/canonicals.rs`):
/// - `0x09` — task.return (result-list, then canon-opts)
/// - `0x0a` — context.get (ValType byte, then slot LEB u32)
/// - `0x0b` — context.set (ValType byte, then slot LEB u32)
/// - `0x24` — backpressure.inc (no operands)
/// - `0x25` — backpressure.dec (no operands)
///
/// Core ValType bytes: `0x7f = i32`, `0x7e = i64`.
mod parser_promotion {
    use super::*;

    fn component_preamble() -> Vec<u8> {
        vec![
            0x00, b'a', b's', b'm', // magic
            0x0d, 0x00, 0x01, 0x00, // component version 13.0.1.0
        ]
    }

    fn wrap_canon_section(mut preamble: Vec<u8>, payload: Vec<u8>) -> Vec<u8> {
        preamble.push(8); // canon section id
        #[allow(clippy::cast_possible_truncation)]
        preamble.push(payload.len() as u8);
        preamble.extend_from_slice(&payload);
        preamble
    }

    #[test]
    fn backpressure_inc_promotes_to_concrete_arm() {
        let bytes = wrap_canon_section(component_preamble(), vec![0x01, 0x24]);
        let component = wasmcm_parser::parse(&bytes).expect("parse");
        assert_eq!(component.canon.len(), 1);
        assert!(matches!(component.canon[0], Canon::BackpressureInc));
        assert!(component.features_used.has(Feature::Async));
    }

    #[test]
    fn backpressure_dec_promotes_to_concrete_arm() {
        let bytes = wrap_canon_section(component_preamble(), vec![0x01, 0x25]);
        let component = wasmcm_parser::parse(&bytes).expect("parse");
        assert_eq!(component.canon.len(), 1);
        assert!(matches!(component.canon[0], Canon::BackpressureDec));
        assert!(component.features_used.has(Feature::Async));
    }

    #[test]
    fn context_get_i32_slot_zero_promotes_to_concrete_arm() {
        // 0x0a = context.get, then ValType (0x7f = i32), then slot (0).
        let bytes = wrap_canon_section(component_preamble(), vec![0x01, 0x0a, 0x7f, 0x00]);
        let component = wasmcm_parser::parse(&bytes).expect("parse");
        assert_eq!(component.canon.len(), 1);
        match &component.canon[0] {
            Canon::ContextGet { ty, slot } => {
                assert!(matches!(ty, ContextValType::I32));
                assert_eq!(*slot, 0);
            }
            other => panic!("expected Canon::ContextGet, got {other:?}"),
        }
        assert!(component.features_used.has(Feature::Async));
    }

    #[test]
    fn context_set_i32_slot_zero_promotes_to_concrete_arm() {
        // 0x0b = context.set, then ValType (0x7f = i32), then slot (0).
        // Note: `i64` slots require wasmparser's `cm64` feature — off
        // by default — so we exercise the i32 arm here.  Slot immediate
        // must be zero per the CanonicalABI validator's current gating
        // (spec allows a larger space but the wasmparser 0.254
        // validator only accepts 0); the runtime handles the wider
        // slot space uniformly via `ContextValType` + slot: u32 once
        // the validator loosens.
        let bytes = wrap_canon_section(component_preamble(), vec![0x01, 0x0b, 0x7f, 0x00]);
        let component = wasmcm_parser::parse(&bytes).expect("parse");
        assert_eq!(component.canon.len(), 1);
        match &component.canon[0] {
            Canon::ContextSet { ty, slot } => {
                assert!(matches!(ty, ContextValType::I32));
                assert_eq!(*slot, 0);
            }
            other => panic!("expected Canon::ContextSet, got {other:?}"),
        }
        assert!(component.features_used.has(Feature::Async));
    }

    #[test]
    fn task_return_unit_result_promotes_to_concrete_arm() {
        // 0x09 = task.return, then `resultlist` (0x01 0x00 = no result
        // per wasmparser's read_resultlist), then opts (0x00 = empty).
        let bytes = wrap_canon_section(
            component_preamble(),
            vec![0x01, 0x09, 0x01, 0x00, 0x00],
        );
        let component = wasmcm_parser::parse(&bytes).expect("parse");
        assert_eq!(component.canon.len(), 1);
        match &component.canon[0] {
            Canon::TaskReturn { result, opts } => {
                assert!(result.is_none(), "unit-result task.return decodes as None");
                assert!(!opts.async_, "no async opt on this fixture");
                assert!(opts.callback.is_none());
            }
            other => panic!("expected Canon::TaskReturn, got {other:?}"),
        }
        assert!(component.features_used.has(Feature::Async));
    }
}
