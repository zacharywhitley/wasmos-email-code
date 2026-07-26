//! M12e-beta.1 — Fiber-backed cooperative scheduler.
//!
//! Sibling to `m12e_waitables_alpha.rs`. Alpha's tests pin the
//! state-only primitives + the trapping `wait`. This file exercises
//! the [`wasmcm_runtime::AsyncScheduler`] that beta.1 lands — real
//! fiber suspend on `waitable-set.wait`, plus the scheduler-aware
//! poll drain, cooperative yield, and the `opts.callback`-style
//! on-complete hook.
//!
//! Design doc: `docs/m12e-scheduler-design.md`.
//!
//! # Scope this file covers
//!
//! - Two-task interleave via cooperative `sched::yield_now`.
//! - One task blocks on `sched::wait_on_set`, a second task fires
//!   `sched::signal_set` from inside its own fiber, blocked task
//!   resumes with the payload.
//! - Externally-driven wake: main-thread calls
//!   `scheduler.signal_set_ready` between scheduler passes and the
//!   parked task resumes on the next pass.
//! - `RuntimeInstance::waitable_set_wait` invoked from inside a
//!   fiber suspends into the scheduler (proves the public host API
//!   is scheduler-aware, not just the free functions).
//! - `RuntimeInstance::waitable_set_wait` invoked outside a fiber
//!   keeps the alpha refuse — belt-and-suspenders regression.
//! - Multiple joined waitables on one set — the scheduler wakes on
//!   the first event to fire; a second event on the same set is
//!   drained by the next `wait_on_set` synchronously.
//! - `opts.callback`-style on-complete callback fires with the
//!   completed task's outcome (id + output).

#![cfg(feature = "scheduler-fiber")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::MockEngine;
use wasmcm_ir::Component;
use wasmcm_runtime::{sched, AsyncScheduler, Runtime, RuntimeError, WaitableSetHandle};

/// Same "empty component reaches an instantiated RuntimeInstance"
/// fixture used by the alpha tests. Beta.1 doesn't need a component
/// with real wasm — the scheduler's suspend/resume is exercised
/// through the public host API + `sched::*` free functions.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

// -------------------------------------------------------------------
// A1: Two-task interleave via cooperative yield.
//
// Both tasks record a step into a shared vector; the yields force
// the scheduler to alternate; the recorded order pins the round-
// robin schedule.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_two_tasks_cooperative_yield_interleaves() {
    let mut s = AsyncScheduler::new();
    let order: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));

    let o = order.clone();
    s.spawn(move || {
        o.lock().unwrap().push(11);
        sched::yield_now().unwrap();
        o.lock().unwrap().push(13);
        sched::yield_now().unwrap();
        o.lock().unwrap().push(15);
    });
    let o = order.clone();
    s.spawn(move || {
        o.lock().unwrap().push(12);
        sched::yield_now().unwrap();
        o.lock().unwrap().push(14);
        sched::yield_now().unwrap();
        o.lock().unwrap().push(16);
    });

    s.run_until_idle().unwrap();

    let got = order.lock().unwrap().clone();
    // Round-robin: A11, B12, A13, B14, A15, B16.
    assert_eq!(got, vec![11, 12, 13, 14, 15, 16]);
    assert_eq!(s.live_task_count(), 0);
}

// -------------------------------------------------------------------
// A2: Two-task interleave via wait/signal.
//
// Task A: waits on set S — parks. Task B: signals S — task A wakes
// with the (ordinal, payload). Order-of-completion should be [B
// first, A second].
// -------------------------------------------------------------------

#[test]
fn m12e_beta_task_wait_and_task_signal_interleaves() {
    let mut s = AsyncScheduler::new();
    // A's observation of the wake event, encoded as high16=ordinal,
    // low16=payload.
    let observed = Arc::new(AtomicU32::new(0));
    let done_order: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));

    let obs = observed.clone();
    let doa = done_order.clone();
    s.spawn(move || {
        let (ord, pay) = sched::wait_on_set(101).unwrap();
        obs.store((ord << 16) | pay, Ordering::SeqCst);
        doa.lock().unwrap().push(1); // A completes second
    });

    let dob = done_order.clone();
    s.spawn(move || {
        // B does two yields to let A park first.
        sched::yield_now().unwrap();
        sched::signal_set(101, 7, 42).unwrap();
        dob.lock().unwrap().push(2); // B completes first
    });

    s.run_until_idle().unwrap();

    assert!(!s.has_pending(), "no tasks should remain");
    assert_eq!(observed.load(Ordering::SeqCst), (7_u32 << 16) | 42);
    let seq = done_order.lock().unwrap().clone();
    assert_eq!(seq, vec![2, 1], "B must complete before A wakes");
}

// -------------------------------------------------------------------
// A3: Externally-driven wake.
//
// Main thread runs the scheduler once — A parks. Main thread signals
// externally. Main thread runs again — A wakes and completes.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_external_signal_wakes_parked_task() {
    let mut s = AsyncScheduler::new();
    let observed = Arc::new(AtomicU32::new(0));

    let obs = observed.clone();
    s.spawn(move || {
        let (ord, pay) = sched::wait_on_set(200).unwrap();
        obs.store((ord << 16) | pay, Ordering::SeqCst);
    });

    s.run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), 0, "A parks, no wake yet");
    assert!(s.has_parked(), "A must be parked");

    s.signal_set_ready(200, 3, 99);

    s.run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), (3_u32 << 16) | 99);
    assert!(!s.has_pending());
}

// -------------------------------------------------------------------
// A4: Multiple events on one set — FIFO drain.
//
// Signal three events, spawn three waiters; each waiter observes one
// event in order.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_multiple_events_on_one_set_fifo_drain() {
    let mut s = AsyncScheduler::new();
    // Pre-signal 3 events.
    s.signal_set_ready(500, 10, 1);
    s.signal_set_ready(500, 20, 2);
    s.signal_set_ready(500, 30, 3);

    let seen = Arc::new(Mutex::new(Vec::<(u32, u32)>::new()));
    for _ in 0..3 {
        let seen = seen.clone();
        s.spawn(move || {
            let ev = sched::wait_on_set(500).unwrap();
            seen.lock().unwrap().push(ev);
        });
    }
    s.run_until_idle().unwrap();

    let got = seen.lock().unwrap().clone();
    assert_eq!(got, vec![(10, 1), (20, 2), (30, 3)]);
    assert!(!s.has_pending());
}

// -------------------------------------------------------------------
// A5: RuntimeInstance::waitable_set_wait inside a fiber suspends.
//
// The public host API surface is scheduler-aware: a task's body can
// invoke `runtime_instance.waitable_set_wait(...)` and it will
// suspend into the scheduler, not trap.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_runtime_waitable_set_wait_inside_fiber_suspends() {
    // The RuntimeInstance + WaitableSetHandle must be reachable from
    // inside the task body.  We pass them as raw indices threaded
    // through a shared vec so we don't have to plumb Send bounds on
    // RuntimeInstance itself.
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();
    let set: WaitableSetHandle = inst.waitable_set_new();

    // Move the instance into an Arc<Mutex<...>> so the fiber body
    // can lock it briefly to invoke the public API.  RuntimeInstance
    // is Send + !Sync; the Mutex keeps our access serialised across
    // fiber suspend/resume.
    let inst = Arc::new(Mutex::new(inst));

    let mut s = AsyncScheduler::new();
    let observed = Arc::new(AtomicU32::new(0));

    let obs = observed.clone();
    let inst_c = inst.clone();
    s.spawn(move || {
        let guard = inst_c.lock().unwrap();
        // The public API surfaces the same suspend when called from
        // inside a fiber. `.waitable_set_wait` returns (ordinal,
        // payload) on wake.
        let out = guard.waitable_set_wait(set);
        // Release the lock so the outer test can call
        // signal_set_ready without contending. `waitable_set_wait`
        // did suspend/resume already since we hit this line.
        drop(guard);
        let (ord, pay) = out.unwrap();
        obs.store((ord << 16) | pay, Ordering::SeqCst);
    });

    // First pass: task parks inside the public API's suspend.
    s.run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), 0);
    assert!(s.has_parked());

    // External signal targeting the set handle used by the public
    // API.  The scheduler's per-set event queue is keyed on the same
    // u32 raw handle the RuntimeInstance's WaitableSetHandle wraps.
    s.signal_set_ready(set.as_u32(), 5, 55);

    s.run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), (5_u32 << 16) | 55);
}

// -------------------------------------------------------------------
// A6: Out-of-fiber wait still refuses.  Belt-and-suspenders
// regression that the fiber-only suspend does not turn on the
// public API's suspend for non-scheduler callers.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_out_of_fiber_wait_still_traps_with_scheduler_pointer() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();
    let set = inst.waitable_set_new();

    let err = inst
        .waitable_set_wait(set)
        .expect_err("out-of-fiber wait must still trap");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("cooperative scheduler"),
                "expected scheduler-pointer diagnostic, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

// -------------------------------------------------------------------
// A7: on-complete callback fires with the task outcome (mimicking
// the `opts.callback = Some(cb)` shape from the CM async spec).
// -------------------------------------------------------------------

#[test]
fn m12e_beta_on_complete_callback_fires_with_outcome() {
    let mut s = AsyncScheduler::new();
    let captured = Arc::new(Mutex::new(None::<wasmcm_runtime::TaskOutcome>));

    let cap = captured.clone();
    s.spawn_with_callback(
        move || {
            // No suspends — just complete.
        },
        Some(Box::new(move |outcome| {
            *cap.lock().unwrap() = Some(outcome);
        })),
    );
    s.run_until_idle().unwrap();

    let got = captured.lock().unwrap().clone();
    let out = got.expect("callback fired");
    assert!(matches!(out.output, None));
}

// -------------------------------------------------------------------
// A8: Callback fires on a task that had to park+resume.  Exercises
// the interaction between on_complete + suspend/resume — the
// callback should fire once the task's fiber returns after the
// wait completes, not on the park itself.
// -------------------------------------------------------------------

#[test]
fn m12e_beta_on_complete_callback_fires_after_wait_resume() {
    let mut s = AsyncScheduler::new();
    let hits = Arc::new(AtomicU32::new(0));

    let hits_c = hits.clone();
    s.spawn_with_callback(
        move || {
            let _ = sched::wait_on_set(300).unwrap();
        },
        Some(Box::new(move |_o| {
            hits_c.fetch_add(1, Ordering::SeqCst);
        })),
    );
    s.run_until_idle().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 0, "not fired on park");

    s.signal_set_ready(300, 1, 1);
    s.run_until_idle().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1, "fired on final return");
}
