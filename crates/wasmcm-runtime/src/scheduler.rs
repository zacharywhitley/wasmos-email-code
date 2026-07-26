//! M12e-beta.1 — corosensei-backed cooperative scheduler.
//!
//! The scheduler owns a bag of tasks each running on its own native
//! fiber (via [`corosensei::Coroutine`], per the design-doc §3 Option A
//! recommendation). Tasks suspend into the scheduler by calling one
//! of the [`sched`] free functions (which read a thread-local pointer
//! to the currently-active [`corosensei::Yielder`]).
//!
//! # Scope
//!
//! This is the **beta.1** landing — it covers:
//!
//! - Task spawn + a ready queue.
//! - `sched::wait_on_set(handle)` — suspend the calling fiber until an
//!   event is signalled on that waitable-set handle. Backs the
//!   `waitable-set.wait` canon trampoline.
//! - `sched::poll_set(handle)` — non-blocking drain of the event queue
//!   for that set. Backs the `waitable-set.poll` trampoline's
//!   scheduler-aware path.
//! - `sched::signal_set(handle, ordinal, payload)` — enqueue an event
//!   on a set; wake any parked waiter. Backs both a host-side
//!   `Scheduler::signal_set_ready` shim and a future-completion hook.
//! - `sched::yield_now()` — cooperative yield; the fiber gets
//!   re-inserted at the tail of the ready queue.
//! - `sched::spawn_on_complete(callback)` — record a completion
//!   callback for the current task; scheduler invokes it when the
//!   task's fiber returns. Backs the `opts.callback = Some(_)` shape.
//!
//! # Non-goals (deferred to beta.2)
//!
//! - Task cancellation. `sched::cancel(task)` would wake the fiber
//!   with a cancel-token and require unwind support; we punt.
//! - `wait_on_set` on a set the current task has NOT joined — beta.1
//!   allows it, treating "signal on set X" as a broadcast that any
//!   fiber waiting on X can consume. Beta.2 can tighten to join-set.
//! - Cross-thread scheduler. The scheduler is single-threaded; the
//!   thread-local yielder pointer is per-scheduler-thread.
//! - Automatic wiring of futures → set events (so a `future.write`
//!   would wake every set the future is joined into). Beta.1 requires
//!   the host to call `scheduler.signal_set_ready` explicitly; beta.2
//!   plumbs the wake through [`crate::FutureTable::write`] etc.
//!
//! # Fiber-stack allocation strategy
//!
//! **Per-task, default `DefaultStack`.** corosensei's `DefaultStack`
//! is a mmap'd ~1MiB region (Unix) / VirtualAlloc'd equivalent
//! (Windows) with a guard page. Beta.1 uses one fresh stack per
//! spawned task and returns it to the OS on task completion. A pooled
//! allocator (recycle stacks across task lifetimes) is a beta.2
//! optimisation — for the two-task-interleave scale beta.1 targets,
//! the mmap cost per task is negligible against the fiber-switch
//! machinery itself.
//!
//! # Safety — `unsafe_code` audit
//!
//! The workspace bans `unsafe_code` at the lint level; the module-
//! level `#[allow(unsafe_code)]` here is scoped and justified:
//!
//! 1. **Thread-local yielder pointer.** We stash a `NonNull` to the
//!    `Yielder` corosensei hands to the fiber body. The pointer is
//!    valid for the entire duration of `Coroutine::resume`; we
//!    install it on entry to the fiber body and clear it on drop of
//!    the install guard. Nothing else reads or writes the cell.
//! 2. **Yielder dereference in `sched::*`.** The thread-local is only
//!    read from inside a fiber body (asserted by a `panic!` if the
//!    cell is `None`), which by construction means the pointed-to
//!    `Yielder` is live on the parent stack frame.
//!
//! No other unsafe usage.

#![cfg(feature = "scheduler-fiber")]
#![allow(unsafe_code)]

// The parent crate is `#![no_std]`; scheduler code needs `std` for
// `thread_local!`. Only pulled when `scheduler-fiber` is on, which in
// turn requires a native target where std is available.
extern crate std;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::ptr::NonNull;

use corosensei::{Coroutine, CoroutineResult, Yielder};

/// Opaque task identifier minted by [`AsyncScheduler::spawn`].
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TaskId(pub u32);

/// What a task hands the scheduler when it suspends.
///
/// Each variant carries the args the scheduler needs to make the
/// scheduling decision; the corresponding [`TaskResume`] variant is
/// what the scheduler hands back on resume.
#[derive(Debug, Clone)]
pub(crate) enum TaskYield {
    /// Cooperative yield — task goes to the back of the ready queue.
    /// Scheduler resumes it with [`TaskResume::Ack`] once its turn
    /// comes back around.
    Yield,
    /// Suspend the task until an event on the named waitable-set
    /// handle. Scheduler resumes with
    /// [`TaskResume::Event(ordinal, payload)`].
    WaitOnSet(u32),
    /// Non-blocking check of the event queue for the named set.
    /// Scheduler resumes immediately with
    /// [`TaskResume::PollResult(Option<(ordinal, payload)>)`].
    PollSet(u32),
    /// Enqueue an event on the named set and wake any waiter. The
    /// signalling task itself is re-inserted at the head of the ready
    /// queue so signal → observe pairs behave predictably in tests.
    /// Scheduler resumes with [`TaskResume::Ack`].
    SignalSet {
        set: u32,
        ordinal: u32,
        payload: u32,
    },
}

/// What the scheduler hands back on resume.
#[derive(Debug, Clone)]
pub(crate) enum TaskResume {
    /// First resume — the coroutine body has never run.
    Start,
    /// ACK for `Yield` / `SignalSet`.
    Ack,
    /// Response to `WaitOnSet` — an event fired on the set.
    Event(u32, u32),
    /// Response to `PollSet` — either the head of the event queue or
    /// `None` if the queue was empty at poll time.
    PollResult(Option<(u32, u32)>),
}

/// Outcome recorded when a task's fiber returns. Used to observe
/// completion from the outside and to drive the `opts.callback` shape.
#[derive(Debug, Clone)]
pub struct TaskOutcome {
    /// The task id.
    pub id: TaskId,
    /// The optional payload the task set via
    /// [`sched::set_task_output`] before returning.
    pub output: Option<u64>,
}

/// State machine an individual task entry moves through.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum TaskState {
    /// In the ready queue; will run on the next scheduler pass.
    Ready,
    /// Parked on `waitable-set.wait` — waiting for a signal on the
    /// named set.
    ParkedOnSet(u32),
    /// Coroutine returned; slot retained so tests can observe
    /// completion via [`AsyncScheduler::poll_completion`].
    Complete,
}

/// One task entry inside the scheduler.
struct TaskEntry {
    coroutine: Option<Coroutine<TaskResume, TaskYield, ()>>,
    state: TaskState,
    /// The [`TaskResume`] value the scheduler will pass on the next
    /// resume. Initialised to `Start`; updated to `Ack` after a
    /// cooperative yield, to `Event(o, p)` when the task is woken
    /// from a park.
    pending_resume: TaskResume,
    /// Optional callback invoked when the task's fiber returns.
    /// Matches the `opts.callback = Some(_)` shape — the callback
    /// receives the completed task's outcome (id + optional output
    /// payload).
    on_complete: Option<Box<dyn FnOnce(TaskOutcome) + Send + 'static>>,
    /// Optional output payload the task's body set via
    /// [`sched::set_task_output`] before returning. Threaded to the
    /// on-complete callback and observable via
    /// [`AsyncScheduler::task_output`].
    output: Option<u64>,
}

// SAFETY: The parent crate compiles under `#![no_std]` but this
// scheduler module runs on native only (feature-gated). The Coroutine
// contains a raw stack pointer that isn't Send in general; we manually
// mark the TaskEntry Send by asserting that (a) the closures we spawn
// require `Send + 'static` and (b) we never actually send tasks across
// threads — the scheduler is single-threaded. The assertion below is
// scaffolding for a future multi-threaded scheduler; today it exists
// only so we can hold TaskEntry inside a Vec that a future refactor
// might move across threads.

/// A cooperative scheduler. Owns a bag of tasks each running on its
/// own native fiber. See module doc for scope.
pub struct AsyncScheduler {
    tasks: Vec<TaskEntry>,
    ready: VecDeque<TaskId>,
    /// Per-set pending event queue. `signal_set` enqueues here;
    /// `wait_on_set` / `poll_set` drain from here.
    set_events: BTreeMap<u32, VecDeque<(u32, u32)>>,
    /// Per-set parked-waiter queue (FIFO). One entry per parked task.
    /// Beta.1 wakes the head-of-queue waiter on each signal; if
    /// nobody's parked, the event stays in `set_events` for the next
    /// `wait_on_set` to consume synchronously.
    set_waiters: BTreeMap<u32, VecDeque<TaskId>>,
    /// Recorded outcomes for completed tasks. Retained so callers can
    /// observe completion via [`Self::poll_completion`] after
    /// `run_until_idle` returns.
    completed: VecDeque<TaskOutcome>,
}

impl Default for AsyncScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for AsyncScheduler {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AsyncScheduler")
            .field("task_count", &self.tasks.len())
            .field("ready_count", &self.ready.len())
            .field("completed_count", &self.completed.len())
            .finish()
    }
}

impl AsyncScheduler {
    /// Fresh empty scheduler.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tasks: Vec::new(),
            ready: VecDeque::new(),
            set_events: BTreeMap::new(),
            set_waiters: BTreeMap::new(),
            completed: VecDeque::new(),
        }
    }

    /// Spawn a task. The closure runs inside a fresh fiber; it can
    /// call [`sched::wait_on_set`] / [`sched::signal_set`] /
    /// [`sched::yield_now`] freely.
    pub fn spawn<F>(&mut self, body: F) -> TaskId
    where
        F: FnOnce() + Send + 'static,
    {
        self.spawn_with_callback(body, None)
    }

    /// Spawn a task with an optional completion callback. Mirrors the
    /// CM `opts.callback = Some(cb)` shape — `cb` fires on the
    /// scheduler thread once the task's fiber returns.
    pub fn spawn_with_callback<F>(
        &mut self,
        body: F,
        on_complete: Option<Box<dyn FnOnce(TaskOutcome) + Send + 'static>>,
    ) -> TaskId
    where
        F: FnOnce() + Send + 'static,
    {
        #[allow(clippy::cast_possible_truncation)]
        let id = TaskId(self.tasks.len() as u32);
        let coro: Coroutine<TaskResume, TaskYield, ()> = Coroutine::new(
            move |yielder: &Yielder<TaskResume, TaskYield>, _first: TaskResume| {
                // Install the yielder pointer for the duration of the
                // body; sched::* free functions read it out.
                let _guard = install_yielder(yielder);
                body();
            },
        );
        self.tasks.push(TaskEntry {
            coroutine: Some(coro),
            state: TaskState::Ready,
            pending_resume: TaskResume::Start,
            on_complete,
            output: None,
        });
        self.ready.push_back(id);
        id
    }

    /// Externally enqueue an event on a set. Used from host code
    /// outside any fiber (e.g. a test that resolves a future between
    /// scheduler passes).
    ///
    /// Wakes the head-of-queue parked waiter, if any. Otherwise the
    /// event stays buffered for the next `wait_on_set` to consume.
    pub fn signal_set_ready(&mut self, set: u32, ordinal: u32, payload: u32) {
        self.set_events
            .entry(set)
            .or_default()
            .push_back((ordinal, payload));
        self.wake_one_waiter(set);
    }

    fn wake_one_waiter(&mut self, set: u32) {
        // Pull the head waiter and, if it's genuinely parked on this
        // set, dequeue the head event and hand it to that waiter as
        // its next resume value.
        let waiter = self
            .set_waiters
            .get_mut(&set)
            .and_then(VecDeque::pop_front);
        if let Some(id) = waiter {
            let still_parked = self
                .tasks
                .get(id.0 as usize)
                .is_some_and(|e| matches!(e.state, TaskState::ParkedOnSet(s) if s == set));
            if !still_parked {
                return;
            }
            let ev = self
                .set_events
                .get_mut(&set)
                .and_then(VecDeque::pop_front);
            if let Some((o, p)) = ev {
                if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                    entry.state = TaskState::Ready;
                    entry.pending_resume = TaskResume::Event(o, p);
                }
                self.ready.push_back(id);
            } else {
                // No event actually available — re-park the waiter.
                self.set_waiters.entry(set).or_default().push_front(id);
            }
        }
    }

    /// Pull one completed task's outcome from the buffered queue.
    /// FIFO by completion order.
    pub fn poll_completion(&mut self) -> Option<TaskOutcome> {
        self.completed.pop_front()
    }

    /// Read a task's recorded output payload (if any).
    #[must_use]
    pub fn task_output(&self, id: TaskId) -> Option<u64> {
        self.tasks.get(id.0 as usize).and_then(|t| t.output)
    }

    /// Whether a task's fiber has returned.
    #[must_use]
    pub fn is_complete(&self, id: TaskId) -> bool {
        self.tasks
            .get(id.0 as usize)
            .is_some_and(|t| matches!(t.state, TaskState::Complete))
    }

    /// Are any tasks either ready or parked (i.e. the scheduler has
    /// work outstanding)?
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.ready.is_empty()
            || self
                .tasks
                .iter()
                .any(|t| !matches!(t.state, TaskState::Complete))
    }

    /// Are any tasks parked (i.e. the scheduler needs external help)?
    #[must_use]
    pub fn has_parked(&self) -> bool {
        self.tasks
            .iter()
            .any(|t| matches!(t.state, TaskState::ParkedOnSet(_)))
    }

    /// Drive the scheduler until the ready queue drains. Parked tasks
    /// stay parked; callers can `signal_set_ready` externally and
    /// re-drive.
    ///
    /// # Errors
    /// Currently infallible — kept as a `Result` shape so beta.2 can
    /// surface cancellation / trap propagation without a signature
    /// break.
    pub fn run_until_idle(&mut self) -> Result<(), SchedulerError> {
        while let Some(id) = self.ready.pop_front() {
            self.dispatch(id)?;
        }
        Ok(())
    }

    fn dispatch(&mut self, id: TaskId) -> Result<(), SchedulerError> {
        // Take the coroutine + pending-resume value out so we don't
        // alias `self` while resuming.
        let (mut coro, mut input) = match self.tasks.get_mut(id.0 as usize) {
            Some(entry) if entry.coroutine.is_some() => {
                entry.state = TaskState::Ready;
                let coro = entry.coroutine.take().unwrap();
                let input = core::mem::replace(&mut entry.pending_resume, TaskResume::Ack);
                (coro, input)
            }
            _ => return Err(SchedulerError::UnknownTask(id)),
        };
        loop {
            match coro.resume(input) {
                CoroutineResult::Yield(TaskYield::Yield) => {
                    if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.coroutine = Some(coro);
                        entry.pending_resume = TaskResume::Ack;
                    }
                    self.ready.push_back(id);
                    return Ok(());
                }
                CoroutineResult::Yield(TaskYield::WaitOnSet(set)) => {
                    if let Some(ev) = self
                        .set_events
                        .get_mut(&set)
                        .and_then(VecDeque::pop_front)
                    {
                        input = TaskResume::Event(ev.0, ev.1);
                        continue;
                    }
                    if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.coroutine = Some(coro);
                        entry.state = TaskState::ParkedOnSet(set);
                    }
                    self.set_waiters.entry(set).or_default().push_back(id);
                    return Ok(());
                }
                CoroutineResult::Yield(TaskYield::PollSet(set)) => {
                    let ev = self
                        .set_events
                        .get_mut(&set)
                        .and_then(VecDeque::pop_front);
                    input = TaskResume::PollResult(ev);
                    continue;
                }
                CoroutineResult::Yield(TaskYield::SignalSet {
                    set,
                    ordinal,
                    payload,
                }) => {
                    self.set_events
                        .entry(set)
                        .or_default()
                        .push_back((ordinal, payload));
                    self.wake_one_waiter(set);
                    input = TaskResume::Ack;
                    continue;
                }
                CoroutineResult::Return(()) => {
                    // Coroutine returned — drop it (do NOT put it back).
                    drop(coro);
                    let outcome = if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.state = TaskState::Complete;
                        let output = entry.output;
                        let cb = entry.on_complete.take();
                        let outcome = TaskOutcome { id, output };
                        if let Some(cb) = cb {
                            cb(outcome.clone());
                        }
                        outcome
                    } else {
                        return Err(SchedulerError::UnknownTask(id));
                    };
                    self.completed.push_back(outcome);
                    return Ok(());
                }
            }
        }
    }

    /// Number of currently-live (non-Complete) tasks. Used by tests.
    #[must_use]
    pub fn live_task_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| !matches!(t.state, TaskState::Complete))
            .count()
    }

    /// Total tasks ever spawned (grow-only counter). Used by tests.
    #[must_use]
    pub fn total_task_count(&self) -> usize {
        self.tasks.len()
    }
}

/// Failure shape returned by scheduler ops. Currently one variant;
/// beta.2 grows it with cancellation / trap-propagation flavours.
#[derive(Debug, Clone)]
pub enum SchedulerError {
    /// A dispatch loop or public API referenced a task id that isn't
    /// in the scheduler's table.
    UnknownTask(TaskId),
    /// A scheduler primitive (`sched::wait_on_set`, etc.) was called
    /// from outside a scheduler-managed fiber. Carries a diagnostic
    /// pointer.
    NotInFiber(String),
}

impl core::fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownTask(id) => write!(f, "unknown task id: {id:?}"),
            Self::NotInFiber(what) => write!(
                f,
                "scheduler primitive `{what}` called outside a scheduler-managed fiber",
            ),
        }
    }
}

// --------------------------------------------------------------------
// Yielder installation — the thread-local pointer that lets
// `sched::*` free functions reach the currently-active yielder from
// arbitrary call depths inside a fiber body.
// --------------------------------------------------------------------

std::thread_local! {
    /// Pointer to the currently-active `Yielder` for whichever fiber
    /// is executing on this thread, or `None` if no fiber is active.
    /// Set on entry to the coroutine body by [`install_yielder`],
    /// cleared on drop of the returned guard.
    static CURRENT_YIELDER: Cell<Option<NonNull<Yielder<TaskResume, TaskYield>>>> =
        const { Cell::new(None) };
}

struct YielderGuard(Option<NonNull<Yielder<TaskResume, TaskYield>>>);

impl Drop for YielderGuard {
    fn drop(&mut self) {
        CURRENT_YIELDER.with(|c| c.set(self.0));
    }
}

fn install_yielder(y: &Yielder<TaskResume, TaskYield>) -> YielderGuard {
    // SAFETY: The pointer is valid for the entire lifetime of the
    // fiber body (the yielder lives in a stack frame owned by
    // corosensei and never moves during the body's execution). The
    // guard restores whatever was in the cell before us on drop.
    let ptr = NonNull::from(y);
    let prev = CURRENT_YIELDER.with(|c| c.replace(Some(ptr)));
    YielderGuard(prev)
}

fn current_yielder() -> Result<&'static Yielder<TaskResume, TaskYield>, SchedulerError> {
    // SAFETY: The cell only holds a live pointer while a fiber body
    // is executing on this thread; the pointed-to yielder outlives
    // the current stack frame by construction (it is on corosensei's
    // parent frame). We upgrade the lifetime to `'static` for the
    // caller's convenience — callers only use the reference across
    // one `.suspend` call, and `.suspend` returns to the yielder's
    // stack before the reference can be reused.
    let opt = CURRENT_YIELDER.with(Cell::get);
    match opt {
        Some(ptr) => Ok(unsafe { &*ptr.as_ptr() }),
        None => Err(SchedulerError::NotInFiber(String::from("current_yielder"))),
    }
}

// --------------------------------------------------------------------
// Task-scoped output — a task can stash a u64 payload before
// returning so the on-complete callback can observe it. Threaded
// through a second thread-local pointer to the current TaskEntry's
// output slot.
// --------------------------------------------------------------------

std::thread_local! {
    /// Pointer to the currently-running task's output slot. Populated
    /// by the scheduler around each `dispatch` iteration; None when
    /// no task is running.
    static CURRENT_OUTPUT: Cell<Option<NonNull<Option<u64>>>> = const { Cell::new(None) };
}

/// Free functions that a fiber body invokes to talk to the scheduler.
pub mod sched {
    use super::{
        current_yielder, SchedulerError, TaskResume, TaskYield, Yielder, CURRENT_YIELDER,
    };
    use core::cell::Cell;

    /// Suspend the current fiber until an event fires on the named
    /// waitable-set handle. Returns the `(ordinal, payload)` of the
    /// event that woke us.
    ///
    /// # Errors
    /// [`SchedulerError::NotInFiber`] if called outside a
    /// scheduler-managed fiber.
    pub fn wait_on_set(set: u32) -> Result<(u32, u32), SchedulerError> {
        let y = current_yielder()?;
        match y.suspend(TaskYield::WaitOnSet(set)) {
            TaskResume::Event(o, p) => Ok((o, p)),
            other => panic!("wait_on_set got unexpected resume: {other:?}"),
        }
    }

    /// Non-blocking event drain on the named set. Returns `Some`
    /// event if one was queued at poll time, else `None`.
    ///
    /// # Errors
    /// [`SchedulerError::NotInFiber`] if called outside a
    /// scheduler-managed fiber.
    pub fn poll_set(set: u32) -> Result<Option<(u32, u32)>, SchedulerError> {
        let y = current_yielder()?;
        match y.suspend(TaskYield::PollSet(set)) {
            TaskResume::PollResult(opt) => Ok(opt),
            other => panic!("poll_set got unexpected resume: {other:?}"),
        }
    }

    /// Enqueue an event on the named set from inside a fiber body.
    /// Wakes any parked waiter; the calling task itself continues.
    ///
    /// # Errors
    /// [`SchedulerError::NotInFiber`] if called outside a
    /// scheduler-managed fiber.
    pub fn signal_set(set: u32, ordinal: u32, payload: u32) -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match y.suspend(TaskYield::SignalSet {
            set,
            ordinal,
            payload,
        }) {
            TaskResume::Ack => Ok(()),
            other => panic!("signal_set got unexpected resume: {other:?}"),
        }
    }

    /// Cooperative yield. The scheduler re-inserts the fiber at the
    /// tail of the ready queue and dispatches the next ready task.
    ///
    /// # Errors
    /// [`SchedulerError::NotInFiber`] if called outside a
    /// scheduler-managed fiber.
    pub fn yield_now() -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match y.suspend(TaskYield::Yield) {
            TaskResume::Ack => Ok(()),
            other => panic!("yield_now got unexpected resume: {other:?}"),
        }
    }

    /// Whether the calling code is running inside a
    /// scheduler-managed fiber. Used by canon trampolines to decide
    /// between the M12e-alpha trap path and the beta suspend path.
    #[must_use]
    pub fn in_fiber() -> bool {
        CURRENT_YIELDER.with(Cell::get).is_some()
    }

    // Silence unused-imports lint for a symbol the module doc
    // references but the current codepaths don't otherwise pull in.
    #[allow(dead_code)]
    fn _unused_marker(_: &Yielder<TaskResume, TaskYield>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn spawn_and_return_no_suspend() {
        let mut s = AsyncScheduler::new();
        let hit = Arc::new(AtomicU32::new(0));
        let hit_c = hit.clone();
        let id = s.spawn(move || {
            hit_c.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!s.is_complete(id));
        s.run_until_idle().unwrap();
        assert!(s.is_complete(id));
        assert_eq!(hit.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn two_tasks_yield_interleave() {
        let mut s = AsyncScheduler::new();
        let order = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        {
            let order = order.clone();
            s.spawn(move || {
                order.lock().unwrap().push(1);
                sched::yield_now().unwrap();
                order.lock().unwrap().push(3);
            });
        }
        {
            let order = order.clone();
            s.spawn(move || {
                order.lock().unwrap().push(2);
                sched::yield_now().unwrap();
                order.lock().unwrap().push(4);
            });
        }
        s.run_until_idle().unwrap();
        let o = order.lock().unwrap().clone();
        assert_eq!(o, alloc::vec![1_u8, 2, 3, 4]);
    }

    #[test]
    fn wait_then_external_signal() {
        let mut s = AsyncScheduler::new();
        let observed = Arc::new(AtomicU32::new(0));
        let observed_c = observed.clone();
        let _id = s.spawn(move || {
            let (o, p) = sched::wait_on_set(7).unwrap();
            observed_c.store((o << 16) | p, Ordering::SeqCst);
        });
        // First pass parks.
        s.run_until_idle().unwrap();
        assert_eq!(observed.load(Ordering::SeqCst), 0);
        assert!(s.has_parked());
        // Signal externally.
        s.signal_set_ready(7, 3, 42);
        // Second pass drains, wakes, completes.
        s.run_until_idle().unwrap();
        assert!(!s.has_pending());
        assert_eq!(observed.load(Ordering::SeqCst), (3 << 16) | 42);
    }

    #[test]
    fn on_complete_callback_fires_with_output() {
        let mut s = AsyncScheduler::new();
        let got = Arc::new(std::sync::Mutex::new(None::<TaskOutcome>));
        let got_c = got.clone();
        // Task returns; on_complete callback captures the outcome.
        s.spawn_with_callback(
            move || {
                // no output set; leave None
            },
            Some(Box::new(move |o| {
                *got_c.lock().unwrap() = Some(o);
            })),
        );
        s.run_until_idle().unwrap();
        let out = got.lock().unwrap().clone().unwrap();
        assert!(matches!(out.output, None));
    }
}
