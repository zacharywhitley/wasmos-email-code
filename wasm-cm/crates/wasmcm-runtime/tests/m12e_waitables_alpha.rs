//! M12e-alpha — Waitable-set state-only primitives.
//!
//! End-to-end integration cover for the public
//! [`RuntimeInstance::waitable_set_new`] /
//! [`RuntimeInstance::waitable_set_join`] /
//! [`RuntimeInstance::waitable_set_poll`] /
//! [`RuntimeInstance::waitable_set_wait`] /
//! [`RuntimeInstance::waitable_set_drop`] surface.
//!
//! The per-op state-machine invariants are pinned by the internal
//! `#[cfg(test)]` unit tests inside `lib.rs`; this file exercises
//! the same behaviours through the lock+delegate wrapper the outer
//! runtime exposes to hosts.
//!
//! **Scope reminder** (see `docs/m12e-scheduler-design.md`): the
//! alpha lands the state-only primitives with a trapping `wait` —
//! the fiber engine and wake-side wiring are M12e-beta. The tests
//! below therefore assert the trap on `wait` rather than a
//! successful suspend.

use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_ir::Component;
use wasmcm_runtime::{Runtime, RuntimeError};

/// Minimal empty component — reaches an instantiated
/// [`RuntimeInstance`] whose shared registry carries a fresh
/// [`wasmcm_runtime::WaitableSetTable`], which is all the alpha's
/// public API needs. Same fixture shape as the M12b futures tier-A
/// tests.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

#[test]
fn m12e_alpha_new_and_drop_round_trip_via_public_api() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt
        .instantiate(empty_component())
        .expect("empty instantiate");

    let s = inst.waitable_set_new();
    assert_eq!(inst.waitable_set_live_count(), 1);
    assert_eq!(inst.waitable_set_joined_count(s).unwrap(), 0);

    inst.waitable_set_drop(s).expect("drop empty ok");
    assert_eq!(inst.waitable_set_live_count(), 0);
}

#[test]
fn m12e_alpha_join_grows_joined_count() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let s = inst.waitable_set_new();
    inst.waitable_set_join(s, 0xDEAD_BEEF).unwrap();
    inst.waitable_set_join(s, 0xCAFE_F00D).unwrap();
    inst.waitable_set_join(s, 0x1234_5678).unwrap();

    assert_eq!(inst.waitable_set_joined_count(s).unwrap(), 3);
}

#[test]
fn m12e_alpha_poll_on_empty_and_non_empty_set_returns_none() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let s = inst.waitable_set_new();
    // Empty: NONE.
    assert_eq!(inst.waitable_set_poll(s).unwrap(), None);

    inst.waitable_set_join(s, 0xDEAD_BEEF).unwrap();
    // Non-empty: still NONE in alpha (no wake-side wired).
    assert_eq!(inst.waitable_set_poll(s).unwrap(), None);
}

#[test]
fn m12e_alpha_wait_on_live_set_traps_with_scheduler_pointer() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let s = inst.waitable_set_new();
    let err = inst.waitable_set_wait(s).expect_err("alpha wait must trap");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("cooperative scheduler"),
                "diagnostic must anchor on the missing scheduler, got: {msg}",
            );
            assert!(
                msg.contains("M12e-alpha") || msg.contains("m12e"),
                "diagnostic must name the sub-milestone, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn m12e_alpha_drop_non_empty_set_refuses_via_public_api() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let s = inst.waitable_set_new();
    inst.waitable_set_join(s, 0xDEAD_BEEF).unwrap();
    let err = inst
        .waitable_set_drop(s)
        .expect_err("alpha refuses non-empty drop");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("still-joined")
                    || msg.contains("non-empty")
                    || msg.contains("waitables"),
                "diagnostic must anchor on the non-empty condition, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    // Set stays live.
    assert_eq!(inst.waitable_set_live_count(), 1);
    assert_eq!(inst.waitable_set_joined_count(s).unwrap(), 1);
}

#[test]
fn m12e_alpha_stale_handle_after_drop_trips_stale_diagnostic() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let s = inst.waitable_set_new();
    inst.waitable_set_drop(s).unwrap();
    // Grow-only table — any op on the retired handle trips
    // StaleHandle cleanly.
    let err = inst.waitable_set_poll(s).expect_err("poll on stale");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("released slot"),
                "diagnostic must point at the retired slot, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
    let err = inst
        .waitable_set_drop(s)
        .expect_err("double-drop must fail");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
}

#[test]
fn m12e_alpha_multiple_sets_are_independent() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let a = inst.waitable_set_new();
    let b = inst.waitable_set_new();
    let c = inst.waitable_set_new();
    assert_eq!(inst.waitable_set_live_count(), 3);

    inst.waitable_set_join(a, 100).unwrap();
    inst.waitable_set_join(a, 101).unwrap();
    inst.waitable_set_join(b, 200).unwrap();

    assert_eq!(inst.waitable_set_joined_count(a).unwrap(), 2);
    assert_eq!(inst.waitable_set_joined_count(b).unwrap(), 1);
    assert_eq!(inst.waitable_set_joined_count(c).unwrap(), 0);

    // Drop empty c; a + b remain.
    inst.waitable_set_drop(c).unwrap();
    assert_eq!(inst.waitable_set_live_count(), 2);
}

#[test]
fn m12e_alpha_thread_features_still_refused_at_instantiate_time() {
    // After M12c landed alongside M12e-alpha, `Feature::Async` is
    // retired from the eager refuse-set — the per-op trampolines for
    // `waitable-set.wait` / `task.cancel` / `subtask.{cancel,drop}`
    // provide the precise per-op diagnostic instead of blanket-
    // refusing every async-flavoured component (see the M12c commit
    // rationale in `docs/holdout-1-async-cm-scoping.md` §M12c).
    // `Feature::Threads` / `Feature::SharedThreads` remain the
    // scheduler-gated hold-outs — this test locks that invariant so
    // the M12c relaxation cannot silently drop the threads gate too.
    for feature in [
        wasmcm_ir::Feature::Threads,
        wasmcm_ir::Feature::SharedThreads,
    ] {
        let mut c = Component::empty(0);
        c.features_used.mark(feature);
        let mut rt = Runtime::new(MockEngine::new());
        let err = rt
            .instantiate(Arc::new(c))
            .expect_err("thread features must still refuse post-M12c");
        assert!(
            matches!(err, RuntimeError::Unsupported(_)),
            "expected Unsupported for {feature:?}, got {err:?}",
        );
    }
}
