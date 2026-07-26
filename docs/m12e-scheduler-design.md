# M12e — Waitables + scheduler design

**Status:** design doc for the M12e-beta scheduler landing.
M12e-**alpha** shipped the state-only waitable-set primitives alongside
this doc — see §5. **M12e-beta.1** landed the corosensei fiber engine
+ suspend/resume of `waitable-set.wait` + scheduler-aware `poll` drain
+ `opts.callback`-shape on-complete hook + cooperative `sched::yield_now`
— see §7. **M12e-beta.2** landed wake-side subscription auto-signalling
from FutureTable/StreamTable, task cancellation via
`AsyncScheduler::cancel` + `sched::cancel_task/cancel_current`,
executable `canon task.cancel` / `canon subtask.cancel` trampolines
(in-fiber), stack pool (`AsyncScheduler::new_pooled`), `opts.callback`
bind-time relaxation with resolved-handle accessor, and a TLS
correctness fix — see §8 for the full landing.

**Prerequisites landed:** M12a error-context (`6269c76`),
M12b futures tier A (`e0e99b4`), holdout-3 aggregate signatures
(`2c8800e`).

**Scoping doc cross-ref:** `docs/holdout-1-async-cm-scoping.md` §M12e.

---

## 1. What M12e-alpha ships

Five executable canon arms with a state-only handle table
([`WaitableSetTable`] in `wasmcm-runtime`, parallel in shape to
[`FutureTable`]) and a **trapping** `waitable-set.wait` — the guest
gets a diagnostic-rich pointer at this doc's §3 recommendation
rather than a suspend point.

| Canon | Arg wire | Result | Alpha behaviour |
|---|---|---|---|
| `waitable-set.new` | `[]` | `[i32]` | Allocate a new set; return its handle. |
| `waitable.join` | `[waitable:i32, set:i32]` | `[]` | Push a waitable handle onto the set. Waitable is a future / stream / subtask handle. |
| `waitable-set.poll` | `[set:i32, mem_addr:i32]` | `[i32]` | Walk the set; if any child is Ready, return its ordinal ORed with a "has-event" bit and write the payload word at `mem_addr`. Otherwise return NONE (0). Never blocks. |
| `waitable-set.wait` | `[set:i32, mem_addr:i32]` | `[i32]` | **Alpha:** trap with the M12e-beta pointer diagnostic. Beta: suspend the fiber until any child is Ready. |
| `waitable-set.drop` | `[i32]` | `[]` | Release the set. Traps if the set still has non-detached waitables. |

`task.yield`, `task.cancel`, `subtask.cancel`, `subtask.drop` are the
adjacent async-task canons the scoping doc lists in the M12e family.
Alpha lands them as **diagnostic-only trapping trampolines** — the
opcodes reach the trampoline layer instead of feature-refusing, but
the trampoline itself surfaces a "needs M12e-beta scheduler" message
because the operations are meaningless without one.

**`Feature::Async` stays refused** at the eager check because
`waitable-set.wait` under alpha is not a functional suspend. A guest
that reaches `wait` at run time hits a trap, not a completion, so
relaxing the feature gate would surface an inferior UX than the
current clean refusal. Beta relaxes the gate.

## 2. What "the scheduler" has to do

The Component Model async spec (`CanonicalABI.md` §Async and
§Waitables) demands that `waitable-set.wait` **block the calling
task** until at least one waitable in the set becomes Ready. Once
Ready, the wait returns which waitable fired and (for streams /
subtask completion) an inline payload word.

That "block the calling task" is the core new machinery:

- **Somebody has to run** during the block: another subtask, a host
  callback that resolves a future, a stream writer draining a queue.
- **The blocked task's stack has to be preserved** so it can resume
  where it left off — mid-Wasm-function, mid-canon-lower.
- **Preemption is co-operative** — Wasm has no OS-thread interrupt
  model; the guest yields at `wait`, `poll` (if the poll suspends
  under a policy decision), `yield`, or at any op the spec designates
  as a suspend point.

So the scheduler needs, at minimum:

1. **A stack per suspended task.** A running task's linear-memory
   Wasm frames live in the guest's shadow stack + engine's operand
   stack; suspending the task means capturing both such that a later
   resume restores them.
2. **A ready queue.** Something the "which task to run next" loop
   walks; the wake-side of `future.resolve`, `stream.push`, and
   `subtask.complete` enqueues here.
3. **A wake-side channel** from each waitable back to the sets it's
   joined to, so a resolve on a future wakes every set that named it.
4. **Cancellation propagation.** `task.cancel` on a task that itself
   is `wait`ing means the wait wakes with a cancelled ordinal — the
   scheduler has to plumb the cancellation through the ready queue.

## 3. Options for the "stack per suspended task" machinery

### Option A — Native fiber engine (recommended)

Use a mature Rust fiber crate. Two credible candidates:

| Crate | Fit | Notes |
|---|---|---|
| [`corosensei`](https://crates.io/crates/corosensei) | 1st-tier native. `no_std` compatible with the `alloc` feature. Portable across x86_64 / aarch64 / macOS / Linux / Windows. | Actively maintained; used by production async runtimes (Rio, some game engines). Small dependency (assembly + a scheduler shim). |
| [`psm`](https://crates.io/crates/psm) | Lower level: stack-switch primitive only, no coroutine wrapper. | Would need a hand-rolled Coroutine on top; more code, more risk. |

**Pros:**
- Zero runtime-guest overhead when `Feature::Async` is refused — the
  fiber-heavy code path only compiles into the "native embedder"
  side of the runtime.
- Preserves the guest's shadow-stack + operand-stack automatically
  by capturing the whole native stack under `HostEngine::call`.
- Composes with the existing `HostFuncCallback` shape — a
  `waitable-set.wait` callback body can call `coroutine.suspend()`
  and the callback returns to the engine, which returns to
  `RuntimeInstance::call_export`, which handles the "please run
  another task" transition and later resumes the fiber.

**Cons:**
- **Does not compile to `wasm32-unknown-unknown`.** The runtime-guest
  blob (M11) is a wasm32 build; there is no stack-switch primitive on
  wasm32 (barring proposal `stack-switching` which is not shippable
  today). That means the guest blob's own scheduler cannot use
  corosensei — it needs a fallback, or the feature gate stays on
  `runtime-guest` targets.
- Adds a native-only dependency to `wasmcm-runtime`. Not a blocker;
  M11's blob-shrink pass already excludes std-heavy paths under
  `no_std` features.

**Recommendation:** land corosensei behind a `scheduler-fiber` cargo
feature enabled by default on `cfg(not(target_arch = "wasm32"))` and
off on `runtime-guest`. Runtime-guest keeps the alpha trapping
`waitable-set.wait` behaviour until Option C (below) is decided.

### Option B — CPS transformation of guest cores

Rewrite guest wasm at load time to make every suspend point an
explicit CPS return: the guest returns a continuation value
`{ suspended: bool, resume_key: i32 }` instead of blocking, and the
runtime schedules a `resume(key)` re-entry when the wait fires.

**Pros:**
- Portable to any wasm32 target — no native stack switching needed.
- Composes with M11's portability pillar (the guest can carry its
  own async runtime).

**Cons:**
- **Massive transformation surface.** Every function call that could
  reach a `wait` needs the CPS rewrite; the rewrite has to preserve
  shadow-stack pointers, cabi_realloc frames, etc.
- Doubles the compile-time work of every guest that touches async.
- Interacts badly with post-return, dtor, and canon-lift trampolines
  that already have their own frame discipline.
- Rejected in wasmtime, wasmer, and JCO for the same reasons.

**Recommendation:** do not pursue. Keep this row for the record.

### Option C — Host-side async / tokio integration

Wire suspend points into `.await` on the host runtime. Only works
if the outer embedder is tokio (or another Future-based executor).

**Pros:**
- Trivially portable — anywhere tokio runs, this runs.
- Composes with an outer async server naturally: a Cloudflare Worker
  or an async wasi:http implementation can put a wait behind an
  await, and the host loop drives progress.

**Cons:**
- **Wasm's engine model is synchronous.** A `HostFuncCallback` must
  return a value before `engine.call` unwinds; you cannot `await`
  inside it and hand the executor control. Some engines
  (wasmtime with `async` support, wasmer with `js-async`) split
  the call into a Future, but our `HostEngine` SPI does not.
- **Runtime-guest can't participate.** Runtime-guest is wasm32; it
  has no host tokio.
- Would require a second `HostEngine::async_call` shape on top of
  today's `call` — nontrivial SPI change (`ADR-002`).

**Recommendation:** revisit for M13+ once tokio-async-engine support
is a stated non-goal or explicit goal.

### Option D — Nested-instance re-entry

Piggy-back on Endive's existing nested-instance mechanism: instead
of a fiber, spawn each suspend-able task in a fresh nested
instance and use the nested-instance re-entry channel
(ADR-008-runtime-guest-wit-canonical-export) to route resumes.

**Pros:**
- Reuses existing infra.
- No native fiber dep.

**Cons:**
- Doesn't actually solve the problem — the nested instance still
  needs to have its stack preserved across `engine.call`, which
  puts us back at Option A/B/C.
- Cost per suspended task is a whole instance rather than just a
  stack — orders of magnitude more.

**Recommendation:** reject.

## 4. Recommended M12e-beta plan

1. **Corosensei fiber engine** behind `scheduler-fiber` cargo
   feature, on for native targets, off for wasm32.
2. **`waitable-set.wait` trampoline** captures the current
   coroutine + set handle, suspends into the scheduler's ready
   queue, and returns the observed event on resume.
3. **`FutureTable::write` / `StreamTable::push` / subtask
   completion** enqueue every joined-set on the ready queue.
4. **Runtime-guest keeps M12e-alpha's trapping wait.** Documented
   in ADR-Nx ("runtime-guest cannot schedule; use tier A")
   alongside the tier-A future note in
   `docs/holdout-1-async-cm-scoping.md`.
5. **Retire `Feature::Async`** from the eager refuse-set once
   streams (M12d) and async-tasks (M12c) are also landed — a lone
   scheduler unlocks nothing if streams and tasks still refuse.
   Depending on landing order, the retirement moves in lockstep.
6. **Second ADR** — the wait/poll re-entry protocol. Anchors the
   invariant that a `waitable-set.poll` returning NONE(0) is
   observable behaviour a guest can loop on; a
   `waitable-set.wait` MUST NOT return NONE, must always name an
   event.
7. **Feature flag naming.** Introduce `Feature::Waitables` as a
   distinct IR bit that separates from `Feature::Async` — the
   scoping doc reads "Feature::Waitables" and both this doc and
   the scoping doc want it. Adding it is a small IR-shape change
   (one variant + one bit + `mark` / `has` arms); punted from
   alpha to keep the alpha diff surgical.

## 5. Alpha's shape (landed alongside this doc)

- `Canon::WaitableSetNew` / `WaitableSetPoll` / `WaitableSetWait` /
  `WaitableSetDrop` / `WaitableJoin` executable arms in `wasmcm-ir`.
- `TaskYield` / `TaskCancel` / `SubtaskCancel` / `SubtaskDrop`
  executable arms — trap at trampoline invoke with the M12e-beta
  pointer; the reason for lifting them out of `Canon::Deferred` is
  the *same* as for the waitables: a guest that reaches them today
  gets a "canon deferred" diagnostic; alpha promotes that to a
  "you reached the M12e async family; beta is not landed" message
  that names the specific op.
- `WaitableSetTable` on `CanonResourceRegistry` alongside
  `FutureTable` and `ErrorContextTable`.
- Public host API: `RuntimeInstance::waitable_set_new`,
  `waitable_set_drop`, `waitable_set_join`, `waitable_set_poll`,
  `waitable_set_live_count`.
- **`Feature::Async` stays refused.** Alpha's trampolines are
  reachable only via the diagnostic path, not via a functional call
  path — but the primitive tables + poll semantics are exercised by
  the Rust-side test surface.

The alpha's `Feature::Async` is *not* relaxed because a guest whose
core module names `waitable-set.wait` as a core-func import expects
`wait` to block, not trap. Landing the alpha behind the same feature
gate would make async-flavoured components *degrade* rather than
refuse. The clean refusal today gives callers a signal; a trap gives
them a corrupted control flow.

## 6. Open questions to resolve in beta

1. **Cancellation on a `wait`ing task.** Does the wake carry a
   cancel token that the wait returns as its ordinal, or does the
   scheduler unwind the fiber with a trap? Wasmtime's answer is the
   first; mimic it.
2. **`waitable-set.poll` policy.** Under scheduler-driven progress,
   should `poll` be strictly non-blocking (spec) or opportunistically
   drain a small number of ready events? The former is spec-correct;
   the latter can starve `wait`. Recommend spec-strict.
3. **Fairness.** Cooperative scheduling means a task that never
   yields blocks everybody. Do we impose a deadline? Wasmtime does
   not; we probably shouldn't either at v1.
4. **Waitable-set drop on non-empty set.** Spec says trap; alpha
   traps. Beta might want to detach + drop rather than trap.
5. **Interaction with wasi-preview3 async imports.** Once wasi:io/poll
   lands, its `pollable` type is a waitable — does it join a set
   via `waitable.join`? Presumably yes; needs cross-ref with the
   `wasi-rs` wasip3 tracking doc.

---

## 7. M12e-beta.1 — what landed

Landed on the M12e-beta.1 landing (`crates/wasmcm-runtime/src/scheduler.rs`,
`crates/wasmcm-runtime/tests/m12e_beta_scheduler.rs`):

- **corosensei 0.2 fiber engine** behind `scheduler-fiber` cargo
  feature — default-on for the crate itself so `cargo test -p
  wasmcm-runtime` runs the beta suite, off in every workspace
  dependent (`default-features = false` at the workspace level) so
  the `wasmcm-runtime-guest` wasm32 build does not pull the
  compile-error `Unsupported target` corosensei throws when built
  for `wasm32-unknown-unknown`.
- **`AsyncScheduler`** — round-robin ready queue over
  `Coroutine<TaskResume, TaskYield, ()>` fibers.  Fiber-stack
  allocation is **per-task, `DefaultStack`** (~1MiB mmap'd on Unix
  with a guard page).  Pooling is a beta.2 optimisation — the
  two-task-interleave scale beta.1 targets doesn't warrant it.
- **`sched::` free functions** — `wait_on_set`, `poll_set`,
  `signal_set`, `yield_now`, `in_fiber`.  All go through a
  thread-local `Yielder` pointer so the trampoline layer can call
  them from arbitrary call depths inside a fiber body.
- **`waitable-set.wait` trampoline** — when the trampoline runs
  inside a `AsyncScheduler`-managed fiber (checked via
  `sched::in_fiber()`), it suspends via `sched::wait_on_set(handle)`
  and resumes with the ordinal of the fired event.  Outside a fiber
  it keeps the M12e-alpha refuse-to-degrade trap (with the same
  scheduler-pointer diagnostic).
- **`waitable-set.poll` trampoline** — scheduler-aware drain of the
  per-set event queue when inside a fiber; alpha's unconditional NONE
  outside.
- **`RuntimeInstance::waitable_set_wait`** — same in-fiber /
  out-of-fiber split as the trampoline, so a host that invokes the
  public API from inside a task body gets the suspend, and one that
  invokes it from the main thread gets the trap.
- **`AsyncScheduler::spawn_with_callback`** — the `opts.callback =
  Some(cb)` shape.  Callback fires on the scheduler thread when the
  task's fiber returns.
- **8 integration tests** in `m12e_beta_scheduler.rs` covering
  cooperative yield interleave, wait+signal interleave, externally-
  driven wake, FIFO drain across multiple events, `RuntimeInstance`
  public-API suspend inside a fiber, out-of-fiber refuse regression,
  on-complete callback (no-suspend + park+resume paths).
- **`Feature::Async` gating** unchanged from M12c retirement —
  Async passes at instantiate time regardless of the
  `scheduler-fiber` feature.  Guests that reach a fiber-only op
  without a scheduler on the stack get the per-op trap with the
  scheduler-pointer diagnostic, not a blanket instantiate refuse.
  Rationale: the M12c relaxation was justified by the per-op
  diagnostic path, which stays intact when scheduler-fiber is off.

Fiber-stack allocation strategy note: `corosensei::DefaultStack`
uses `libc::mmap` (Unix) / `VirtualAlloc` (Windows) with a guard
page.  Default size is architecture-dependent (~1MiB on x86_64/Unix).
Beta.1 allocates one fresh stack per `spawn` and returns it on
`Coroutine` drop.  The scheduler's `Drop` uses the corosensei
`unwind` feature to force-unwind any parked fibers cleanly.

## 8. M12e-beta.2 — what landed / what's still deferred

Landed on the M12e-beta.2 landing (`crates/wasmcm-runtime/src/scheduler.rs`
+ `crates/wasmcm-runtime/src/lib.rs`,
`crates/wasmcm-runtime/tests/m12e_beta2_scheduler.rs`, 13 new tests):

- **Wake-side subscription from FutureTable / StreamTable — landed.**
  [`WaitableSetTable`] gains a reverse index `joined_index:
  BTreeMap<waitable_handle, Vec<set_handle>>`, updated by
  [`WaitableSetTable::join`]. [`RuntimeInstance::future_resolve`] /
  [`RuntimeInstance::stream_write_host`] /
  [`RuntimeInstance::stream_drop_writer`] look up every subscribing
  set on state change and fire the wake sink. **Removes the beta.1
  "host must signal explicitly" caveat** — a well-configured host
  attaches a wake sink via [`RuntimeInstance::set_wake_sink`] once
  and future/stream resolution auto-wakes joined sets from that
  point on.
- **`opts.callback` on canon lifts — bind-time landed; auto-invoke
  deferred.** The eager refusal is gone: [`ResolvedCanonOpts`] carries
  a resolved [`FuncHandle`] for the callback opt, reachable from the
  host side via [`RuntimeInstance::lift_callback_handle`]. A
  scheduler-aware embedder wires this to
  [`AsyncScheduler::spawn_with_callback`]'s on-complete closure via
  a manual `engine.call` at task completion; fully-automatic
  invocation from inside the scheduler's completion path needs the
  callback surface to thread an engine handle through the
  `Box<dyn FnOnce>` — a `HostFuncCallbackExt` widening that lives
  in a follow-up.
- **Task cancellation — landed.** [`AsyncScheduler::cancel`] marks
  a task cancelled; a parked task wakes with
  [`TaskResume::Cancelled`], and the next `sched::wait_on_set` /
  `sched::poll_set` / `sched::yield_now` call from that fiber
  returns [`SchedulerError::Cancelled`]. [`TaskOutcome::cancelled`]
  is set on completion so callbacks can distinguish returned-normally
  from cancelled-and-unwound. `canon task.cancel` /
  `canon subtask.cancel` trampolines are executable in-fiber (they
  keep the alpha refuse-with-diagnostic when called from
  out-of-fiber). New [`sched::cancel_task`] / [`sched::cancel_current`]
  free functions for the trampoline layer to reach the scheduler
  from inside a fiber. Beta.2 does **not** maintain a separate
  subtask handle table — `subtask.cancel(handle)` treats `handle` as
  the raw scheduler [`TaskId`], which is a tighter contract than the
  CM spec's abstract subtask namespace but sufficient for the
  "make the op executable" scope; a full subtask table is a
  beta.3 / wasip3 uplift.
- **Stack pool — landed.** [`AsyncScheduler::new_pooled(cap)`]
  recycles `corosensei::DefaultStack` allocations across task
  lifetimes; on task completion the stack is returned to the pool
  (bounded by `cap`) and reused by the next `spawn`. Default
  [`AsyncScheduler::new`] keeps the beta.1 per-spawn allocation
  behaviour (cap=0) for backwards compatibility. Drops the per-spawn
  mmap syscall for high-frequency task workloads.
- **corosensei `unwind` feature — enabled.** Beta.1 built corosensei
  without the `unwind` feature; dropping the scheduler with a parked
  fiber then panicked with "panic in a destructor during cleanup".
  Beta.2 adds the feature so dropping the scheduler cleanly
  force-unwinds parked fibers.
- **TLS correctness — fixed.** Beta.1's `CURRENT_YIELDER` thread-local
  was set by [`install_yielder`] once on fiber entry and only
  restored on fiber return — leaving the yielder pointer in TLS
  during suspend, so [`sched::in_fiber`] on the parent thread
  returned a false positive. Beta.2 wraps every `yielder.suspend()`
  in the `sched::` free functions with a save-and-clear-TLS /
  restore pattern so the parent's view sees `None` while any fiber
  is parked. Regression test:
  `m12e_beta2_in_fiber_false_after_fiber_parks`.

### 8.a Still deferred

- **`task.yield` canon.** Not yet wired at the wasmparser layer —
  the `CanonicalFunction::TaskYield` variant does not appear in the
  0.254 API surface the parser sees, only `ThreadYield` which belongs
  to the threads feature. Investigation confirmed no workaround
  exists at 0.254; beta.3 / the wasip3 uplift plumbs it in once
  wasmparser surfaces the opcode. `sched::yield_now` stays available
  Rust-side.
- **Automatic `opts.callback` invocation from the scheduler.** The
  callback core-func handle is resolved at bind time and reachable
  from the host; a scheduler-attached embedder can fire it manually
  from the `spawn_with_callback` on-complete closure. Fully-
  automatic firing from inside the runtime needs the
  `HostFuncCallback` surface to widen so the closure can retain a
  live engine handle — a shape change that touches every trampoline
  synthesis site.
- **Full subtask handle table.** Beta.2's `subtask.cancel` maps 1:1
  to `TaskId`. A proper subtask table (with kind-tagged handles that
  survive scheduler shutdown / restart) is a follow-up.
- **Cross-thread scheduler.** Beta.2's yielder pointer is per-thread;
  a multi-threaded scheduler needs work-stealing + per-thread yielder
  cells. Beta.2 marks `AsyncScheduler` as `Send` (correct for the
  single-threaded design under `Mutex`), but true multi-thread
  dispatch stays out of scope.
- **Endive verification.** Endive drives the wasm32
  `wasmcm_runtime_guest` blob, which cannot pull the fiber engine
  (corosensei is native-only). The Endive `AdapterWasmCmProbeTest`
  therefore keeps the same trap behaviour it did in alpha; beta.2
  doesn't move the Endive gap.

## Appendix — mapping to the scoping doc

| Scoping doc feature (§M12e) | Alpha status | Beta.1 status | Beta.2 status |
|---|---|---|---|
| `waitable-set.new` | Executable | Unchanged | Unchanged |
| `waitable-set.wait` | Traps with beta pointer | Suspend into scheduler (in-fiber) / trap (out-of-fiber) | Unchanged |
| `waitable-set.poll` | Returns NONE(0) always | Drains scheduler event queue in-fiber; NONE out-of-fiber | Also drains wake-side subscription events auto-signalled by future/stream state changes |
| `waitable-set.drop` | Executable (traps on non-empty) | Unchanged | Unchanged (detach+drop still deferred) |
| `waitable.join` | Executable (state-only push) | Unchanged (state-only push) | Also updates reverse index → wake-side subscription auto-fires on future/stream state changes |
| Real subtask concurrency | Refused (no scheduler) | Landed via fiber engine (opaque tasks) | `subtask.cancel` executable via 1:1 TaskId mapping (full subtask table deferred) |
| `opts.callback = Some(_)` on lifts | Refused | Rust-side `spawn_with_callback` shape | Bind-time relaxed; handle resolved and reachable via `lift_callback_handle` (automatic scheduler-side invocation deferred) |
| Fiber engine choice | N/A | corosensei 0.2 behind `scheduler-fiber` feature | Same; `unwind` feature added to fix drop-with-parked-fiber panic |
| runtime-guest wasm32 async | Refused | Refused (option-A fallback deferred to M13) | Same |
| `task.yield` canon | Not surfaced by parser | `sched::yield_now` Rust-side only | Still deferred (wasmparser 0.254 still doesn't surface it — investigation confirmed no workaround) |
| Task cancellation | N/A | N/A | `AsyncScheduler::cancel` + `sched::cancel_task` / `cancel_current` + `TaskResume::Cancelled` + `SchedulerError::Cancelled` + `TaskOutcome::cancelled`; `canon task.cancel` / `subtask.cancel` executable in-fiber |
| Stack pool | N/A | N/A | `AsyncScheduler::new_pooled(cap)` recycles DefaultStack across task lifetimes |
| TLS correctness for `in_fiber` | N/A | Bug — leaked yielder ptr into parent TLS during suspend | Fixed via save-and-clear pattern at each `sched::*` suspend point |
