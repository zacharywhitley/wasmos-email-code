//! M12e-beta.2 — Wake-side subscription, task cancellation,
//! opts.callback resolve, stack pool.
//!
//! Sibling to `m12e_beta_scheduler.rs`. Beta.1 pinned the fiber
//! engine + basic suspend/resume. Beta.2 closes the remaining gaps:
//!
//! - **Wake-side subscription.** [`RuntimeInstance::future_resolve`] /
//!   [`RuntimeInstance::stream_write_host`] /
//!   [`RuntimeInstance::stream_drop_writer`] auto-fire the wake sink
//!   for every subscribing set — no more "host must call
//!   `signal_set_ready` explicitly" caveat.
//! - **`opts.callback`.** Canon lifts declaring
//!   `opts.callback = Some(f)` bind at instantiate time (was refused
//!   in beta.1); the resolved handle is reachable via
//!   [`RuntimeInstance::lift_callback_handle`].
//! - **Task cancellation.** [`AsyncScheduler::cancel`] marks a task;
//!   parked tasks wake with [`SchedulerError::Cancelled`]; the
//!   `canon task.cancel` / `subtask.cancel` trampolines are
//!   executable (in-fiber) rather than trapping.
//! - **Stack pool.** [`AsyncScheduler::new_pooled`] recycles
//!   `DefaultStack` allocations across task lifetimes.
//!
//! Design doc: `docs/m12e-scheduler-design.md` §8.

#![cfg(feature = "scheduler-fiber")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::{Component, TypeIdx};
use wasmcm_runtime::{
    sched, AsyncScheduler, Runtime, SchedulerError, TaskId, TaskOutcome, WakeSink,
};

/// Fixture reused across the file — a fresh empty component whose
/// `RuntimeInstance` is only exercised for its host-side canon-op
/// APIs (future/stream/waitable-set tables). No wasm involved.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

/// Wire a fresh scheduler into an instance's wake sink. Returns the
/// scheduler wrapped so both the test and the sink can drive it.
fn attach_scheduler(inst: &mut wasmcm_runtime::RuntimeInstance) -> Arc<Mutex<AsyncScheduler>> {
    let sched = Arc::new(Mutex::new(AsyncScheduler::new()));
    let sched_c = sched.clone();
    let sink: WakeSink = Arc::new(move |set: u32, ordinal: u32, payload: u32| {
        // Best-effort lock; if the scheduler is currently locked (we
        // shouldn't be — the sink only fires from out-of-fiber paths),
        // silently drop the wake rather than deadlock. In-fiber wakes
        // never reach here because `fire_wake_on_sets` prefers the
        // `sched::signal_set` path.
        if let Ok(mut s) = sched_c.try_lock() {
            s.signal_set_ready(set, ordinal, payload);
        }
    });
    inst.set_wake_sink(Some(sink));
    sched
}

// -------------------------------------------------------------------
// B0: minimal Arc<Mutex<AsyncScheduler>> spawn + external signal —
// baseline for the wake-side subscription tests below. If this
// segfaults, the whole shared-scheduler design is broken.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_shared_scheduler_baseline_wait_and_signal() {
    let sched = Arc::new(Mutex::new(AsyncScheduler::new()));
    sched.lock().unwrap().spawn(move || {
        let _ = sched::wait_on_set(1).unwrap();
    });
    sched.lock().unwrap().run_until_idle().unwrap();
    assert!(sched.lock().unwrap().has_parked());
    sched.lock().unwrap().signal_set_ready(1, 5, 5);
    sched.lock().unwrap().run_until_idle().unwrap();
    assert!(!sched.lock().unwrap().has_pending());
}

#[test]
fn m12e_beta2_dropping_scheduler_with_parked_fiber_no_crash() {
    // Dropping the scheduler while a fiber is parked exercises
    // corosensei's `unwind` feature (its force_unwind path). Beta.2
    // enables the feature in Cargo.toml so this doesn't abort with
    // "panic in a destructor during cleanup" — regression against
    // dropping the feature.
    let sched = Arc::new(Mutex::new(AsyncScheduler::new()));
    sched.lock().unwrap().spawn(|| {
        let _ = sched::wait_on_set(1).unwrap();
    });
    sched.lock().unwrap().run_until_idle().unwrap();
    assert!(sched.lock().unwrap().has_parked());
    drop(sched);
}

#[test]
fn m12e_beta2_in_fiber_false_after_fiber_parks() {
    // Beta.2 TLS-swap regression: after a fiber suspends,
    // `sched::in_fiber()` on the parent thread must return false —
    // otherwise beta.2's `fire_wake_on_sets` routes wakes through
    // the in-fiber path (`sched::signal_set`) on the parent thread,
    // which is a UB scenario. This regressions the fix.
    let sched = Arc::new(Mutex::new(AsyncScheduler::new()));
    sched.lock().unwrap().spawn(|| {
        let _ = sched::wait_on_set(1).unwrap();
    });
    sched.lock().unwrap().run_until_idle().unwrap();
    assert!(sched.lock().unwrap().has_parked());
    // The critical assertion:
    assert!(!sched::in_fiber(), "parent must not be inside a fiber");
}

// -------------------------------------------------------------------
// B1: future_resolve auto-wakes a fiber waiting on a set that has
// joined the future's reader end.
//
// Setup: host mints a future pair, joins the reader to a set, spawns
// a fiber that waits on the set. Host resolves the future — the wake
// sink fires signal_set_ready on the scheduler, the parked fiber
// wakes and observes the event.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_future_resolve_auto_wakes_joined_set() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();
    let sched = attach_scheduler(&mut inst);

    // Host-side: mint future pair, join reader to a set.
    let (reader, writer) = inst.future_new_pair(TypeIdx(0));
    let set = inst.waitable_set_new();
    inst.waitable_set_join(set, reader.as_u32()).unwrap();

    // Fiber body waits on the set; records the event.
    let observed = Arc::new(AtomicU32::new(0));
    {
        let observed = observed.clone();
        let set_raw = set.as_u32();
        sched.lock().unwrap().spawn(move || {
            let (ord, pay) = sched::wait_on_set(set_raw).unwrap();
            observed.store((ord << 16) | pay, Ordering::SeqCst);
        });
    }

    // First pass: fiber parks.
    sched.lock().unwrap().run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), 0, "fiber should park");
    assert!(sched.lock().unwrap().has_parked());

    // Host resolves the future — wake sink auto-fires on the
    // subscribing set without any explicit scheduler.signal_set call.
    inst.future_resolve(writer, ComponentValue::U32(42)).unwrap();

    // Second pass: fiber wakes, observes the event.
    sched.lock().unwrap().run_until_idle().unwrap();
    let got = observed.load(Ordering::SeqCst);
    // FUTURE_READ = 3; payload is the reader-end raw handle.
    let expected_ord = 3_u32;
    let expected_pay = reader.as_u32();
    assert_eq!(got, (expected_ord << 16) | expected_pay);
    assert!(!sched.lock().unwrap().has_pending());
}

// -------------------------------------------------------------------
// B2: stream_write_host auto-wakes a fiber waiting on a set that
// has joined the stream's reader end.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_stream_write_auto_wakes_joined_set() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();
    let sched = attach_scheduler(&mut inst);

    let (reader, writer) = inst.stream_new_pair(TypeIdx(0));
    let set = inst.waitable_set_new();
    inst.waitable_set_join(set, reader.as_u32()).unwrap();

    let observed = Arc::new(AtomicU32::new(0));
    {
        let observed = observed.clone();
        let set_raw = set.as_u32();
        sched.lock().unwrap().spawn(move || {
            let (ord, pay) = sched::wait_on_set(set_raw).unwrap();
            observed.store((ord << 16) | pay, Ordering::SeqCst);
        });
    }

    sched.lock().unwrap().run_until_idle().unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), 0);
    assert!(sched.lock().unwrap().has_parked());

    // Push an item — wake sink fires.
    let n = inst
        .stream_write_host(writer, alloc_items(&[7u32, 8, 9]))
        .unwrap();
    assert_eq!(n, 3);

    sched.lock().unwrap().run_until_idle().unwrap();
    // STREAM_READ = 2; payload is reader-end handle.
    let expected_ord = 2_u32;
    let expected_pay = reader.as_u32();
    let got = observed.load(Ordering::SeqCst);
    assert_eq!(got, (expected_ord << 16) | expected_pay);
}

// -------------------------------------------------------------------
// B3: stream_drop_writer auto-wakes joined sets (the reader will
// observe CLOSED on next drain).
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_stream_drop_writer_auto_wakes_joined_set() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();
    let sched = attach_scheduler(&mut inst);

    let (reader, writer) = inst.stream_new_pair(TypeIdx(0));
    let set = inst.waitable_set_new();
    inst.waitable_set_join(set, reader.as_u32()).unwrap();

    let observed = Arc::new(AtomicU32::new(0));
    {
        let observed = observed.clone();
        let set_raw = set.as_u32();
        sched.lock().unwrap().spawn(move || {
            let (ord, pay) = sched::wait_on_set(set_raw).unwrap();
            observed.store((ord << 16) | pay, Ordering::SeqCst);
        });
    }

    sched.lock().unwrap().run_until_idle().unwrap();
    assert!(sched.lock().unwrap().has_parked());

    inst.stream_drop_writer(writer).unwrap();

    sched.lock().unwrap().run_until_idle().unwrap();
    let expected_ord = 2_u32; // STREAM_READ
    let expected_pay = reader.as_u32();
    assert_eq!(
        observed.load(Ordering::SeqCst),
        (expected_ord << 16) | expected_pay
    );
    assert!(inst.stream_is_closed(reader));
}

// -------------------------------------------------------------------
// B4: opts.callback shape — spawn_with_callback fires with the
// task's outcome. This is the Rust-side shape the CM canon-lift's
// opts.callback binds against (once beta.2 relaxes the eager
// refusal, canon-lift synthesis can drive this same wire).
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_spawn_with_callback_fires_on_completion() {
    let mut s = AsyncScheduler::new();
    let captured = Arc::new(Mutex::new(None::<TaskOutcome>));
    let cap = captured.clone();
    s.spawn_with_callback(
        move || {
            // A body that suspends and resumes — the callback should
            // still fire on final return, not on the park.
            let _ = sched::wait_on_set(1234).unwrap();
        },
        Some(Box::new(move |outcome| {
            *cap.lock().unwrap() = Some(outcome);
        })),
    );
    s.run_until_idle().unwrap();
    assert!(captured.lock().unwrap().is_none(), "not fired on park");
    // Wake and finish.
    s.signal_set_ready(1234, 42, 7);
    s.run_until_idle().unwrap();
    let outcome = captured.lock().unwrap().clone().unwrap();
    assert!(!outcome.cancelled);
    assert_eq!(outcome.output, None);
}

// -------------------------------------------------------------------
// B5: task cancellation — a parked fiber that gets cancelled wakes
// with SchedulerError::Cancelled and unwinds cleanly. The scheduler
// records the cancelled outcome; parent observes it via the
// on-complete callback.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_task_cancel_wakes_parked_fiber_with_cancelled_error() {
    let mut s = AsyncScheduler::new();
    let observed_err = Arc::new(Mutex::new(None::<String>));
    let saw_cancel = Arc::new(Mutex::new(None::<bool>));

    let obs = observed_err.clone();
    let cap = saw_cancel.clone();
    let id = s.spawn_with_callback(
        move || {
            match sched::wait_on_set(9999) {
                Ok(_) => {
                    *obs.lock().unwrap() = Some("unexpected wake with event".into());
                }
                Err(SchedulerError::Cancelled) => {
                    *obs.lock().unwrap() = Some("Cancelled".into());
                }
                Err(e) => {
                    *obs.lock().unwrap() = Some(format!("other error: {e}"));
                }
            }
            // Fiber returns normally after observing the cancel.
        },
        Some(Box::new(move |outcome| {
            *cap.lock().unwrap() = Some(outcome.cancelled);
        })),
    );

    // First pass: fiber parks on wait_on_set(9999).
    s.run_until_idle().unwrap();
    assert!(s.has_parked(), "fiber must be parked");

    // Cancel the parked task.
    assert!(s.cancel(id));
    assert!(s.is_cancelled(id));

    // Second pass: parked fiber wakes with Cancelled, returns.
    s.run_until_idle().unwrap();
    assert!(!s.has_pending(), "task should have completed");
    assert_eq!(observed_err.lock().unwrap().as_deref(), Some("Cancelled"));
    assert_eq!(*saw_cancel.lock().unwrap(), Some(true));
}

// -------------------------------------------------------------------
// B6: task cancellation before the fiber ever runs. cancel() before
// dispatch → first resume delivers Cancelled.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_cancel_before_dispatch_delivers_cancelled_on_first_yield() {
    let mut s = AsyncScheduler::new();
    let observed = Arc::new(Mutex::new(None::<String>));
    let obs = observed.clone();
    let id = s.spawn(move || {
        // Very first suspend point in the fiber.
        match sched::yield_now() {
            Ok(()) => *obs.lock().unwrap() = Some("Ok".into()),
            Err(SchedulerError::Cancelled) => {
                *obs.lock().unwrap() = Some("Cancelled".into())
            }
            Err(e) => *obs.lock().unwrap() = Some(format!("other: {e}")),
        }
    });
    // Cancel BEFORE the first run — the flag is set on a Ready task.
    assert!(s.cancel(id));

    s.run_until_idle().unwrap();
    assert_eq!(observed.lock().unwrap().as_deref(), Some("Cancelled"));
}

// -------------------------------------------------------------------
// B7: sched::cancel_task — an in-fiber caller marks another task
// cancelled. The target wakes on its next suspend with Cancelled.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_in_fiber_cancel_task_marks_target_cancelled() {
    let mut s = AsyncScheduler::new();
    let target_outcome = Arc::new(Mutex::new(None::<String>));

    let obs = target_outcome.clone();
    let target = s.spawn(move || match sched::wait_on_set(4242) {
        Err(SchedulerError::Cancelled) => *obs.lock().unwrap() = Some("Cancelled".into()),
        Ok(_) => *obs.lock().unwrap() = Some("Ok".into()),
        Err(e) => *obs.lock().unwrap() = Some(format!("other: {e}")),
    });

    // A separate task cancels `target` from inside its own fiber.
    s.spawn(move || {
        // Yield first so target has parked on wait_on_set(4242).
        sched::yield_now().unwrap();
        sched::cancel_task(target).unwrap();
    });

    s.run_until_idle().unwrap();
    assert_eq!(target_outcome.lock().unwrap().as_deref(), Some("Cancelled"));
}

// -------------------------------------------------------------------
// B8: opts.callback bind-time relaxation — a canon lift declaring
// opts.callback should no longer refuse at bind time.
//
// The empty-component fixture doesn't declare any real lifts, so this
// test is a placeholder that documents the shape. The full end-to-end
// (guest wasm with opts.callback) is exercised by the runtime-guest
// / adapter tests once they land a fixture; here we validate the
// bind-time path via the resolve_canon_opts refactor by walking an
// instance that has the shape and asserting lift_callback_handle
// returns None (empty component → no exports → no handle) without
// panic. Regression against a re-tightening of the refusal.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_lift_callback_handle_returns_none_for_unknown_export() {
    let mut rt = Runtime::new(MockEngine::new());
    let inst = rt.instantiate(empty_component()).unwrap();
    assert!(inst.lift_callback_handle("does-not-exist").is_none());
}

// -------------------------------------------------------------------
// B9: stack pool — new_pooled(N) recycles stacks. Spawn N+1 tasks
// serially (each finishing before the next spawn); the pool retains
// at most N stacks; the (N+1)th task reuses one.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_stack_pool_recycles_across_task_lifetimes() {
    let mut s = AsyncScheduler::new_pooled(2);
    assert_eq!(s.stack_pool_len(), 0);

    // First task — pool is empty, new stack allocated.
    s.spawn(|| {});
    s.run_until_idle().unwrap();
    assert_eq!(s.stack_pool_len(), 1, "1 stack recycled");

    // Second task — pool has 1, task takes it, on return pool has 1
    // again (that task's stack; the earlier one was reused).
    s.spawn(|| {});
    s.run_until_idle().unwrap();
    assert_eq!(s.stack_pool_len(), 1);

    // Third task — same shape.
    s.spawn(|| {});
    s.run_until_idle().unwrap();
    assert_eq!(s.stack_pool_len(), 1);

    // Pool cap is 2 — spawn two overlapping tasks so both stacks
    // reach the pool at completion.
    s.spawn(|| sched::yield_now().unwrap());
    s.spawn(|| sched::yield_now().unwrap());
    s.run_until_idle().unwrap();
    assert!(s.stack_pool_len() <= 2, "pool cap enforced");
}

// -------------------------------------------------------------------
// B10: TaskId 1:1 handle mapping — subtask.cancel semantics via
// sched::cancel_task. Beta.2 does not maintain a separate subtask
// handle table (deferred to beta.3 / wasip3); the u32 the guest sees
// on a subtask handle is the raw TaskId.0 the scheduler minted.
// -------------------------------------------------------------------

#[test]
fn m12e_beta2_scheduler_task_id_ordinals_are_sequential() {
    let mut s = AsyncScheduler::new();
    let a = s.spawn(|| {});
    let b = s.spawn(|| {});
    let c = s.spawn(|| {});
    assert_eq!(a, TaskId(0));
    assert_eq!(b, TaskId(1));
    assert_eq!(c, TaskId(2));
    s.run_until_idle().unwrap();
}

// -------------------------------------------------------------------
// Local helpers.
// -------------------------------------------------------------------

fn alloc_items(vals: &[u32]) -> Vec<ComponentValue> {
    vals.iter().copied().map(ComponentValue::U32).collect()
}
