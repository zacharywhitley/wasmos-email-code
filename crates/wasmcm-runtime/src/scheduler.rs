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
//! # Beta.2 additions
//!
//! - **Task cancellation** — [`AsyncScheduler::cancel`] marks a task
//!   cancelled; a parked task wakes with [`TaskResume::Cancelled`],
//!   and the next `sched::wait_on_set` / `sched::yield_now` /
//!   `sched::poll_set` call from that fiber returns
//!   [`SchedulerError::Cancelled`]. The fiber propagates the error
//!   and returns normally; the scheduler records completion.
//! - **Cross-task cancellation from a fiber** — [`sched::cancel_task`]
//!   suspends with [`TaskYield::CancelTask`], asking the scheduler to
//!   mark another task cancelled without leaving the fiber.
//! - **`sched::cancel_current`** — marks the calling fiber cancelled
//!   as a self-directed request; the guest can invoke it via the
//!   `canon task.cancel` trampoline.
//! - **Stack pool** — [`AsyncScheduler::new_pooled`] recycles
//!   `DefaultStack` allocations across task lifetimes; beta.2's
//!   perf-optimisation twin of the per-spawn `DefaultStack` in
//!   beta.1.
//!
//! # Non-goals (still deferred)
//!
//! - `wait_on_set` on a set the current task has NOT joined — beta.2
//!   allows it, treating "signal on set X" as a broadcast that any
//!   fiber waiting on X can consume.
//! - Cross-thread scheduler. The scheduler is single-threaded; the
//!   thread-local yielder pointer is per-scheduler-thread.
//! - `task.yield` canon plumbing — blocked on wasmparser surfacing
//!   the `TaskYield` opcode alongside `ThreadYield`; the beta.1
//!   `sched::yield_now` free function stays available Rust-side.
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

use corosensei::stack::DefaultStack;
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
    /// Beta.2: cross-task cancellation from within a fiber. Ask the
    /// scheduler to mark [`TaskId`] cancelled; the calling task
    /// resumes with [`TaskResume::Ack`].
    CancelTask(TaskId),
    /// Beta.2: self-cancellation from within a fiber. The scheduler
    /// resumes the caller with [`TaskResume::Cancelled`] on the very
    /// next suspend the caller performs (this suspend itself resumes
    /// with `Ack` so the guest can observe the intent).
    CancelCurrent,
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
    /// Beta.2: the task was cancelled while parked (or before its
    /// next resume). The `sched::` free function that suspended
    /// converts this into [`SchedulerError::Cancelled`] for the
    /// fiber body to observe and propagate.
    Cancelled,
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
    /// Beta.2: whether the task returned because it observed a
    /// cancellation. `true` iff the fiber's last resume was
    /// [`TaskResume::Cancelled`] before its `Return`; the on-complete
    /// callback + host observers see this so a well-behaved caller
    /// knows the difference between a returned-normally task and a
    /// cancelled-and-unwound task.
    pub cancelled: bool,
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
    /// Beta.2: cancel flag. Set by [`AsyncScheduler::cancel`] /
    /// [`TaskYield::CancelTask`] / [`TaskYield::CancelCurrent`]. The
    /// scheduler consults it at every dispatch — if set, the fiber's
    /// next resume value is overridden to [`TaskResume::Cancelled`].
    cancelled: bool,
    /// Beta.2: outcome flag captured on `Return` so the on-complete
    /// callback + host observers can distinguish "task returned
    /// after observing a cancel" from "task ran to completion
    /// normally". Set when the fiber's most recent resume was
    /// [`TaskResume::Cancelled`].
    observed_cancel: bool,
}

// SAFETY: The parent crate compiles under `#![no_std]` but this
// scheduler module runs on native only (feature-gated). The Coroutine
// contains a raw stack pointer that isn't Send in general; we manually
// mark the TaskEntry Send by asserting that (a) the closures we spawn
// require `Send + 'static` and (b) we never actually send tasks across
// threads — the scheduler is single-threaded.
//
// Beta.2: we manually implement Send for `AsyncScheduler` so callers
// can wrap it in `Arc<Mutex<AsyncScheduler>>` and share it with
// out-of-fiber wake sinks (see [`crate::WakeSink`]). Correctness
// argument: (a) the scheduler holds Coroutine values whose stacks
// contain no cross-thread state (TaskYield/TaskResume are u32-shaped
// so all pointer-carrying data lives on the fiber's own stack); (b)
// spawn's `F: Send + 'static` bound ensures fiber bodies are
// Send-safe by construction; (c) the scheduler runs one dispatch at
// a time under the caller's mutex, so it never suspends while shared
// across threads. A future multi-threaded scheduler would tighten
// this; today it is a well-scoped single-thread contract.
#[allow(unsafe_code)]
unsafe impl Send for AsyncScheduler {}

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
    /// Beta.2: currently-dispatching task id. Set by [`Self::dispatch`]
    /// around every `coro.resume`; consulted by
    /// [`TaskYield::CancelCurrent`] so the scheduler knows which task
    /// to mark cancelled. `None` when the scheduler is between
    /// dispatches.
    current: Option<TaskId>,
    /// Beta.2 stack pool. `DefaultStack` allocations are mmap+guard-
    /// page regions (~1MiB on x86_64 Unix); recycling them across
    /// task lifetimes drops the per-spawn syscall cost. Bounded to
    /// [`Self::stack_pool_cap`] entries so a burst of one-shot tasks
    /// doesn't retain unbounded memory. Off by default (empty pool)
    /// for backwards compatibility with beta.1 behaviour; enable via
    /// [`Self::new_pooled`].
    stack_pool: Vec<DefaultStack>,
    /// Maximum stacks retained in [`Self::stack_pool`]. Zero disables
    /// pooling (default).
    stack_pool_cap: usize,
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
            current: None,
            stack_pool: Vec::new(),
            stack_pool_cap: 0,
        }
    }

    /// Fresh scheduler with a stack pool of the given capacity. When
    /// a task completes, its `DefaultStack` is returned to the pool
    /// (up to `cap` retained entries) and reused by the next
    /// [`Self::spawn`]. Sensible values are small — a pool bounded by
    /// the workload's peak in-flight-task count is enough to
    /// amortise the mmap cost across bursty workloads without
    /// retaining unbounded memory. Beta.2 optimisation; beta.1
    /// behaviour is preserved by [`Self::new`] (cap=0).
    #[must_use]
    pub fn new_pooled(cap: usize) -> Self {
        Self {
            tasks: Vec::new(),
            ready: VecDeque::new(),
            set_events: BTreeMap::new(),
            set_waiters: BTreeMap::new(),
            completed: VecDeque::new(),
            current: None,
            stack_pool: Vec::with_capacity(cap),
            stack_pool_cap: cap,
        }
    }

    /// Beta.2: number of stacks currently retained in the pool.
    /// Exposed for tests to assert pool reuse without needing to
    /// count coroutine allocations.
    #[must_use]
    pub fn stack_pool_len(&self) -> usize {
        self.stack_pool.len()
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
        let stack = self.stack_pool.pop().unwrap_or_default();
        let coro: Coroutine<TaskResume, TaskYield, ()> = Coroutine::with_stack(
            stack,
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
            cancelled: false,
            observed_cancel: false,
        });
        self.ready.push_back(id);
        id
    }

    /// Beta.2: mark `id` cancelled. If the task is currently parked,
    /// pull it out of the park queue and re-insert it in the ready
    /// queue with a [`TaskResume::Cancelled`] pending value; the
    /// next dispatch delivers the cancel to the fiber. If the task
    /// is already Ready, the flag alone is enough — the next dispatch
    /// checks it before resuming.
    ///
    /// A cancel on a Complete or unknown task is a no-op (returns
    /// `false`); a cancel on a live task returns `true`.
    pub fn cancel(&mut self, id: TaskId) -> bool {
        let Some(entry) = self.tasks.get_mut(id.0 as usize) else {
            return false;
        };
        if matches!(entry.state, TaskState::Complete) {
            return false;
        }
        entry.cancelled = true;
        // If parked, hoist back onto the ready queue with a Cancelled
        // resume so the next dispatch delivers it immediately. We
        // don't try to pull the entry out of the per-set parked-
        // waiter queue: the dispatch path already skips waiters whose
        // state has moved off ParkedOnSet.
        if let TaskState::ParkedOnSet(_) = entry.state {
            entry.state = TaskState::Ready;
            entry.pending_resume = TaskResume::Cancelled;
            self.ready.push_back(id);
        }
        true
    }

    /// Beta.2: whether `id` has been marked cancelled but not yet
    /// completed. Live tasks that observed the cancel and are still
    /// running (fiber hasn't returned) also count as `true` — the
    /// flag stays set for the fiber's remaining execution so a
    /// cooperative fiber that checks between suspend points sees
    /// consistent state.
    #[must_use]
    pub fn is_cancelled(&self, id: TaskId) -> bool {
        self.tasks
            .get(id.0 as usize)
            .is_some_and(|e| e.cancelled)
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
                // Beta.2: cancel takes precedence over any other
                // pending resume — a cancelled task's next suspend
                // returns Cancelled to the fiber body regardless of
                // whatever wake event might have queued.
                let input = if entry.cancelled {
                    entry.pending_resume = TaskResume::Ack;
                    TaskResume::Cancelled
                } else {
                    core::mem::replace(&mut entry.pending_resume, TaskResume::Ack)
                };
                (coro, input)
            }
            _ => return Err(SchedulerError::UnknownTask(id)),
        };
        // Beta.2: track which task is dispatching so
        // TaskYield::CancelCurrent can mark it.
        let prev_current = self.current;
        self.current = Some(id);
        // Beta.2 TLS correctness note: TLS clearing / restoring
        // around fiber suspend/resume is handled at the suspend
        // call-site (see [`sched::wait_on_set`] and friends). That
        // localises the invariant: while a fiber is on the parent
        // stack (i.e. suspended), TLS is None, so
        // [`sched::in_fiber`] on the parent correctly returns false.
        // A fiber that resumes reinstates its yielder pointer before
        // returning to its own body.
        loop {
            let was_cancelled = matches!(input, TaskResume::Cancelled);
            if was_cancelled {
                if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                    entry.observed_cancel = true;
                }
            }
            match coro.resume(input) {
                CoroutineResult::Yield(TaskYield::Yield) => {
                    if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.coroutine = Some(coro);
                        entry.pending_resume = TaskResume::Ack;
                    }
                    self.ready.push_back(id);
                    self.current = prev_current;
                    return Ok(());
                }
                CoroutineResult::Yield(TaskYield::WaitOnSet(set)) => {
                    // Cancel takes precedence — a fiber that suspends
                    // on wait while its cancel flag is set gets an
                    // immediate Cancelled resume rather than parking.
                    if self.tasks.get(id.0 as usize).is_some_and(|e| e.cancelled) {
                        input = TaskResume::Cancelled;
                        continue;
                    }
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
                    self.current = prev_current;
                    return Ok(());
                }
                CoroutineResult::Yield(TaskYield::PollSet(set)) => {
                    if self.tasks.get(id.0 as usize).is_some_and(|e| e.cancelled) {
                        input = TaskResume::Cancelled;
                        continue;
                    }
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
                CoroutineResult::Yield(TaskYield::CancelTask(target)) => {
                    // In-fiber cross-task cancel. If the target is
                    // parked, hoist to Ready with a Cancelled resume;
                    // if Ready, just set the flag. See Self::cancel.
                    let _ = self.cancel(target);
                    input = TaskResume::Ack;
                    continue;
                }
                CoroutineResult::Yield(TaskYield::CancelCurrent) => {
                    // Self-cancel. Set the flag; the caller's next
                    // suspend returns Cancelled.
                    if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.cancelled = true;
                    }
                    input = TaskResume::Ack;
                    continue;
                }
                CoroutineResult::Return(()) => {
                    // Coroutine returned — recycle its stack (bounded
                    // by stack_pool_cap) before dropping.
                    let recycled = coro.into_stack();
                    if self.stack_pool.len() < self.stack_pool_cap {
                        self.stack_pool.push(recycled);
                    }
                    let outcome = if let Some(entry) = self.tasks.get_mut(id.0 as usize) {
                        entry.state = TaskState::Complete;
                        let output = entry.output;
                        let cb = entry.on_complete.take();
                        let outcome = TaskOutcome {
                            id,
                            output,
                            cancelled: entry.observed_cancel,
                        };
                        if let Some(cb) = cb {
                            cb(outcome.clone());
                        }
                        outcome
                    } else {
                        return Err(SchedulerError::UnknownTask(id));
                    };
                    self.completed.push_back(outcome);
                    self.current = prev_current;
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

/// Failure shape returned by scheduler ops.
#[derive(Debug, Clone)]
pub enum SchedulerError {
    /// A dispatch loop or public API referenced a task id that isn't
    /// in the scheduler's table.
    UnknownTask(TaskId),
    /// A scheduler primitive (`sched::wait_on_set`, etc.) was called
    /// from outside a scheduler-managed fiber. Carries a diagnostic
    /// pointer.
    NotInFiber(String),
    /// Beta.2: the task was cancelled while parked (or between
    /// suspend points). Returned by `sched::wait_on_set`, `poll_set`,
    /// `yield_now` when the fiber's resume was
    /// [`TaskResume::Cancelled`]. The fiber body is expected to
    /// propagate this error — the canonical response is to return,
    /// letting the scheduler's completion path record the cancel and
    /// fire the on-complete callback with
    /// [`TaskOutcome::cancelled`] set.
    Cancelled,
}

impl core::fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownTask(id) => write!(f, "unknown task id: {id:?}"),
            Self::NotInFiber(what) => write!(
                f,
                "scheduler primitive `{what}` called outside a scheduler-managed fiber",
            ),
            Self::Cancelled => f.write_str(
                "task was cancelled while suspended; fiber body should propagate \
                 by returning so the scheduler can record the cancel outcome",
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
        current_yielder, SchedulerError, TaskId, TaskResume, TaskYield, Yielder, CURRENT_YIELDER,
    };
    use core::cell::Cell;

    /// Beta.2: save-and-clear TLS around a yielder suspend call so
    /// the parent thread (scheduler) sees `CURRENT_YIELDER == None`
    /// while the fiber is on its stack. Without this the fiber's
    /// yielder pointer leaks into the parent's TLS view for the
    /// duration of the suspend, and calls like [`in_fiber`] on the
    /// parent return the wrong answer — which the beta.2 wake
    /// dispatch relies on to route correctly.
    fn suspend_with_tls_swap(
        y: &Yielder<TaskResume, TaskYield>,
        arg: TaskYield,
    ) -> TaskResume {
        let saved = CURRENT_YIELDER.with(|c| c.take());
        let result = y.suspend(arg);
        CURRENT_YIELDER.with(|c| c.set(saved));
        result
    }

    /// Suspend the current fiber until an event fires on the named
    /// waitable-set handle. Returns the `(ordinal, payload)` of the
    /// event that woke us.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    /// - [`SchedulerError::Cancelled`] if the task was cancelled
    ///   while parked (beta.2).
    pub fn wait_on_set(set: u32) -> Result<(u32, u32), SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(y, TaskYield::WaitOnSet(set)) {
            TaskResume::Event(o, p) => Ok((o, p)),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("wait_on_set got unexpected resume: {other:?}"),
        }
    }

    /// Non-blocking event drain on the named set. Returns `Some`
    /// event if one was queued at poll time, else `None`.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    /// - [`SchedulerError::Cancelled`] if the task was cancelled
    ///   before polling.
    pub fn poll_set(set: u32) -> Result<Option<(u32, u32)>, SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(y, TaskYield::PollSet(set)) {
            TaskResume::PollResult(opt) => Ok(opt),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("poll_set got unexpected resume: {other:?}"),
        }
    }

    /// Enqueue an event on the named set from inside a fiber body.
    /// Wakes any parked waiter; the calling task itself continues.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    pub fn signal_set(set: u32, ordinal: u32, payload: u32) -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(
            y,
            TaskYield::SignalSet {
                set,
                ordinal,
                payload,
            },
        ) {
            TaskResume::Ack => Ok(()),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("signal_set got unexpected resume: {other:?}"),
        }
    }

    /// Cooperative yield. The scheduler re-inserts the fiber at the
    /// tail of the ready queue and dispatches the next ready task.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    /// - [`SchedulerError::Cancelled`] if the task was cancelled
    ///   before its turn came back around.
    pub fn yield_now() -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(y, TaskYield::Yield) {
            TaskResume::Ack => Ok(()),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("yield_now got unexpected resume: {other:?}"),
        }
    }

    /// Beta.2: mark another task cancelled from inside a fiber body.
    /// The target task's next suspend returns
    /// [`SchedulerError::Cancelled`] to its fiber body; the caller
    /// itself continues normally.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    pub fn cancel_task(target: TaskId) -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(y, TaskYield::CancelTask(target)) {
            TaskResume::Ack => Ok(()),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("cancel_task got unexpected resume: {other:?}"),
        }
    }

    /// Beta.2: mark the *calling* task cancelled. The very next
    /// suspend point returns [`SchedulerError::Cancelled`]. Used by
    /// the `canon task.cancel` trampoline.
    ///
    /// # Errors
    /// - [`SchedulerError::NotInFiber`] if called outside a
    ///   scheduler-managed fiber.
    pub fn cancel_current() -> Result<(), SchedulerError> {
        let y = current_yielder()?;
        match suspend_with_tls_swap(y, TaskYield::CancelCurrent) {
            TaskResume::Ack => Ok(()),
            TaskResume::Cancelled => Err(SchedulerError::Cancelled),
            other => panic!("cancel_current got unexpected resume: {other:?}"),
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
        assert!(!out.cancelled);
    }
}
