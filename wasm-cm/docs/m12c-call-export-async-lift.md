# M12c follow-up — `call_export_async_core`: driving async lifts from the top-level entry

**Status:** design doc; no runtime code changes.
**Scope:** completes M12c's contract for the `call_export` end-to-end
path — supplies the dispatch loop that drives an `opts.async_` lift's
callback state machine until `AsyncTaskTable` yields a `task.return`
payload the caller can observe.
**Prerequisites landed:** M12c async-task minimal (task.return
capture, `TaskState`, single-task mode); M12e-alpha (waitable-set
state); M12e-beta.1/2/3 (fiber engine + wake-side auto-signalling +
canon-LOWER auto-callback loop + `lift_callback_handle` accessor).
**Cross-refs:** `docs/holdout-1-async-cm-scoping.md` §M12c,
`docs/m12e-scheduler-design.md` §8 (M12e-beta.2 deferred follow-up
note this doc redeems),
[`ADR-015-reentrancy-invariants.md`](decisions/ADR-015-reentrancy-invariants.md)
(the `call_export` entry guard MUST stay held across the async loop).

---

## 1. Current state

### 1.1 The failure

A guest exporting an `async func` (equivalently: a lift with
`opts.async_ = true` or `opts.always_task_return = true`) that gets
invoked through `driver.callExport` (the runtime-guest's top-level
entry) crashes with `RuntimeError: memory access out of bounds` mid-
lift. Reproducer: any `wit-bindgen 0.60` guest whose WIT declares
`async func f(record) -> variant`, driven through
`~/git/wit-js-bindgen/examples/wasmos-browser/`'s
`bootRuntimeGuest → driver.callExport`. Trace:

```
JS driver.callExport
  → wasmcm_call_export_v2                        (runtime-guest exports.rs:552)
  → RuntimeInstance::call_export                 (runtime lib.rs:13425)
  → RuntimeInstance::call_export_core            (runtime lib.rs:13706)
  → engine.call(core_func, flat_args)            (interprets async-lift return as sync)
  → guest callback state machine walks uninit    → OOB
```

`call_export_core` at `lib.rs:13706` never inspects
`local.canon_opts.async_`. It always treats the lift as producing a
flat scalar / aggregate / memory-mode return through the existing
marshaller. An `opts.async_` lift instead produces the CM async
three-word return convention (`{status, waitable_handle, payload_ptr}`
per Canon.md §Async lift return); reading those three words as a
plain flat return corrupts host expectations, and the guest's
`wit-bindgen-rt 0.44 async_support::callback` state machine — which
is expecting the host to re-enter with `EVENT_STARTED` /
`EVENT_SUBTASK` / `EVENT_STREAM_READ` events — walks off into
uninit and traps.

### 1.2 The documented deferral

`lib.rs:8690-8699` (inside `resolve_canon_opts`, the M12e-beta.2
callback relaxation):

> M12e-beta.2 (2026-07-26): also relax `opts.callback`. The callback
> opt names a core func the runtime will invoke when the lifted async
> task completes; beta.2 resolves the handle at bind time and exposes
> it to the host caller via [`RuntimeInstance::invoke_lift_callback`]
> so a scheduler-aware embedder can wire it to `spawn_with_callback`'s
> on-complete hook. **Fully-automatic invocation from the scheduler's
> completion path is deferred to a follow-up** (needs an engine-handle
> capture the current callback surface doesn't thread — see the
> beta.2 docs).

This doc IS the deferred follow-up. Note the doc-vs-reality drift:
the comment references `invoke_lift_callback`, but the actual API
that landed is `RuntimeInstance::lift_callback_handle` at
`lib.rs:12622` (returns the resolved `FuncHandle`; caller invokes it
via `engine.call`).

### 1.3 The zero test coverage

`crates/wasmcm-runtime/tests/m12c_async_task_minimal.rs:39-42`:

> The guest-side `task.return` end-to-end wire (guest calls it mid-
> lift and the outer `call_export` observes it) is a follow-up that
> also touches `call_export`'s aggregate-return path; this test file
> covers the pieces landed by M12c itself.

The 8 m12* test files pass, but none of them drive an async lift end-
to-end through `RuntimeInstance::call_export`. Whatever this
milestone lands is the first end-to-end test — every corner case we
miss becomes a regression later.

---

## 2. What already works (don't rebuild)

Machinery to compose with, not touch:

| Piece | File:line | What it does |
|---|---|---|
| `AsyncTaskTable` | `lib.rs:11961` | Per-instance backpressure + context slots + `task.return` capture slot + `completed` flag. |
| `synthesize_task_return_trampoline` | `lib.rs:8017` | Guest-facing `canon task.return` trampoline. Captures value into `AsyncTaskTable`; memory-mode result path already handles `string`/`list<T>`/aggregate with an emitted `(memory M)` opt. |
| `synthesize_waitable_set_{wait,poll}_trampoline` | `lib.rs:7369`, `7303` | Guest-facing `waitable-set.{wait,poll}` trampolines. `poll` returns immediately; `wait` currently suspends via the fiber scheduler (M12e-beta.1). |
| `AsyncTaskTable::take_return_value` | `lib.rs:12003+` (impl block) | Host-side observer: pulls the captured value + clears state. |
| `RuntimeInstance::take_task_return` | `lib.rs:13098` | Public host API over the above. |
| `RuntimeInstance::task_return_completed` | `lib.rs:13107` | Public boolean over the completion flag. |
| `RuntimeInstance::lift_callback_handle` | `lib.rs:12622` | Public: given an export name, returns the resolved `opts.callback` core-func handle. `None` if the lift has no callback. |
| Bind-time relaxation | `lib.rs:8680-8703` | `resolve_canon_opts` accepts `opts.async_`, `opts.always_task_return`, `opts.callback` for M12c same-task lifts. |
| Auto-callback for canon-LOWER | `lib.rs:6482-6503` (M12e-beta.3) | Pre-existing template for the loop-until-return pattern in the reverse direction. |
| M12e-beta scheduler | `crates/wasmcm-runtime/src/scheduler.rs` | Fiber engine + `sched::wait_on_set` / `sched::signal_set` / `sched::cancel_task`. Available on native; on wasm32 runtime-guest builds it degrades to a trap (per M12e-beta.1 §7). |

New code owes nothing beyond the loop and the callback dispatch. All
state machinery, all trampolines, all the return-value plumbing
already exist and are exercised (unit-level) by m12c and m12e-beta
tests.

---

## 3. The gap, in one sentence

`call_export_core` has no dispatch loop that drives the guest's
`opts.callback` core func with async lifecycle events until
`AsyncTaskTable::take_return_value` produces a payload.

---

## 4. Proposed shape — `call_export_async_core`

**Signature** (Rust-shaped):

```rust
fn call_export_async_core(
    &mut self,
    engine: &mut impl HostEngine,
    name: &str,
    args: &[ComponentValue],
    local: &LocalBinding,         // already unpacked by caller
    marshal_plan: Option<&MarshalPlan>,
) -> Result<CallExportCoreOutcome, RuntimeError>;
```

**Where it slots in.** A branch inside `call_export_core`, not a
separate top-level function called from `call_export`. Rationale:

- `call_export` owns the ADR-015 INV-1 MAY_ENTER guard + the
  post-return debt check + delegate-binding fan-out. The async loop
  runs inside the same guarded scope, no differently from sync.
- `CallExportCoreOutcome` (which encodes flat return vs memory-mode
  return vs no-return + optional post-return hook) is what
  `call_export` already knows how to interpret. Reusing it means
  callers don't grow a new outcome enum.
- Branching point is one `if local.canon_opts.async_ ||
  local.canon_opts.always_task_return` check after the
  `ExportBindingKind` match and before the sync-only param-flatten
  path (`lib.rs:13858` onward). Everything above that check is shared;
  everything below moves into either the existing sync body or the
  new async body.

**Public surface change:** none. Callers of `RuntimeInstance::call_export`
see the same shape. `take_task_return` still exists but on the async
path is called *by* `call_export_async_core` before it returns — the
outer caller receives a normal `CallExportCoreOutcome` carrying the
lifted payload, not an "async in progress" sentinel. This preserves
the sync entry-point contract callers depend on (including our own
`wasmcm_call_export_v2`).

---

## 5. The event loop

Pseudocode, Rust-shaped:

```rust
// 5.1 Marshal params exactly as the sync path does — the async ABI's
//     param shape is identical to sync's (three-word return convention
//     is only on the *return* side).
let core_args = marshal_params(engine, args, &func_ty, &local.canon_opts, ...)?;

// 5.2 First call: invoke the async lift itself. The guest allocates
//     a task, may synchronously call task.return before returning,
//     may register waitable-set.wait subscriptions, may spawn subtasks.
//     Return convention: three i32 words per Canon.md §Async lift.
let (status_word, waitable_handle, payload_ptr) =
    engine.call_async_lift(core_func, &core_args)?;

let callback = local.canon_opts.callback
    .ok_or_else(|| RuntimeError::Unsupported(alloc::format!(
        "export '{name}' declares opts.async_ but no opts.callback — the \
         M12c single-task loop needs the callback to sequence STARTED / \
         RETURNED events. wit-bindgen 0.60 emits both together; a lift \
         with async but no callback is a producer-side error."
    )))?;

let mut status = SubtaskStatus::from_word(status_word);
let mut event = EventCode::Started;
let mut event_payload = (waitable_handle, payload_ptr);

// 5.3 Drive until RETURNED.
loop {
    // 5.3.1 Short-circuit if task.return already fired (common for
    //       same-task synchronous body — the guest called task.return
    //       inside the lift before returning). Skip the callback then.
    if self.task_return_completed() {
        break;
    }

    // 5.3.2 If the previous status word said the task is already
    //       RETURNED, the guest is telling us not to call the callback
    //       — task.return will not fire (unit-return lift) OR it fired
    //       between our checks. Either way, exit the loop.
    if status == SubtaskStatus::Returned {
        break;
    }

    // 5.3.3 Fire the callback with the current event. Callback returns
    //       a new status word.
    let cb_ret: i32 = engine.call(callback, &[
        CoreValue::I32(event as i32),
        CoreValue::I32(event_payload.0 as i32),
        CoreValue::I32(event_payload.1 as i32),
    ])?.expect_i32("callback returns i32 status")?;

    status = SubtaskStatus::from_word(cb_ret);

    // 5.3.4 Compute the next event. Sources, in priority order:
    //       a. `AsyncTaskTable::completed` — task.return fired → break next iteration.
    //       b. `sched::pop_ready_event()` — a waitable in a set became ready.
    //       c. If the callback returned status=WAIT and no waitable is ready:
    //          the same-task M12c mode can't make progress → return a
    //          diagnostic Unsupported error naming the offending call
    //          site (M12e-beta scheduler-required path — a follow-up).
    event = match self.next_async_event(waitable_handle)? {
        NextEvent::TaskReturned      => EventCode::Returned,       // will exit on the next iter's 5.3.1
        NextEvent::SubtaskDone(h, p) => { event_payload = (h, p); EventCode::Subtask }
        NextEvent::StreamRead(h, p)  => { event_payload = (h, p); EventCode::StreamRead }
        // ... other event variants
        NextEvent::NoneReadyBlocked  => return Err(waitable_wait_gap_error(name)),
    };
}

// 5.4 Read the captured payload. `take_task_return` returns None
//     iff the lift had a unit result (opts.always_task_return = true
//     without any task.return call is a spec violation; we surface
//     an internal-error diagnostic).
let payload = self.take_task_return();

// 5.5 Marshal the payload back through the lift's declared result
//     type using the ordinary result-lifting path (memory-mode /
//     flat / scalar), byte-identical to the sync path once the
//     ComponentValue is in hand.
build_call_export_outcome(func_ty, payload, local.canon_opts.post_return)
```

**Loop-termination proof:** the loop exits on §5.3.1 (task.return
fired) or §5.3.2 (guest reports RETURNED). Both conditions are
reachable in the M12c single-task synchronous body — the guest lift
body always calls task.return before returning to the runtime, so
§5.3.1 fires on the first iteration for the common case. The
callback path (§5.3.3) is only entered when the guest returned
non-RETURNED status *and* task.return hasn't fired — that means the
guest is in a "yield to me for an event" state, which for M12c means
either the wake sink already has the answer or we're in scheduler
territory (§10).

---

## 6. The three-word async-lift return convention

Per `~/git/wasm-cm/docs/holdout-1-async-cm-scoping.md` §M12c and CM
Canon.md §Async lift, an `opts.async_` lift returns three i32 words
on the core-wasm side rather than a flat scalar or memory-mode
pointer:

| Word | Field | Semantics |
|---|---|---|
| 0 | `status` | `SubtaskStatus` enum (`0=Starting, 1=Started, 2=Returned, 3=Cancelled_Before_Started, 4=Cancelled_Before_Returned, 5=Cancelled_After_Returned`). |
| 1 | `waitable_handle` | Handle to a `waitable-set` the guest wants signalled on completion, or 0 if no set is joined. |
| 2 | `payload_ptr` | Pointer to a guest-memory buffer whose contents are event-code-specific. For `Started`, unused; for other codes, holds a per-event payload word or bag. |

`wit-bindgen-rt 0.44 async_support::abi_v2`
(`~/git/wasi-rs/crates/wit-bindgen-rt/src/async_support/abi_v2.rs`
in practice; scheduling of that crate lives outside wasm-cm) encodes
these three words at every async lift entry. wasm-cm's task.return
trampoline captures the payload out-of-band into `AsyncTaskTable` —
the runtime NEVER reads bytes off `payload_ptr` for a task.return
event. The status word is what the loop reads to decide "is this
task done."

**Assumption to verify pre-implementation:** the exact ordering of
the three return words is set by canonical ABI; we should read the
current canon spec + a wit-bindgen 0.60 emit to double-check the
ordering matches (`status`, `waitable_handle`, `payload_ptr` here is
per holdout-1 §M12c prose — the code emit is authoritative). Flag
in §12.

---

## 7. Callback surface — the engine-handle deferral

The M12e-beta.2 deferral said: *"needs an engine-handle capture the
current callback surface doesn't thread"*. Concretely, today's
`lift_callback_handle` returns a `FuncHandle` — the caller has to
know which engine to call it on. In the sync M12e-beta.3 canon-LOWER
loop at `lib.rs:6482-6503`, the engine handle is threaded through
via the enclosing call stack (`RuntimeInstance` has direct access to
`engine` at that call site).

For `call_export_async_core`, the engine handle IS in scope — it's
the `engine: &mut impl HostEngine` param of the enclosing
`call_export_core`. So no cross-crate re-threading is needed *for
this loop*.

The deferred "engine-handle capture the current callback surface
doesn't thread" was about a *scheduler-driven* completion path where
the wake fires from inside `sched::signal_set` and needs to re-enter
the guest without the outer `call_export`'s engine handle on the
stack. That scheduler-driven completion is M12e-beta.4 or later
territory; this doc explicitly does not attempt it. The M12c same-
task synchronous body path (which is what our counter needs) is a
single-frame loop where the engine handle is stack-local — no new
capture needed.

**Consequence:** this milestone does NOT modify `HostEngineCallback`
or `create_host_func_async`. It threads the engine handle through
one new function signature and calls it in the loop. Contained
change; no cross-crate ABI drift.

---

## 8. `waitable-set.wait` short-circuit

Per §5.3.4, when the callback returns status=WAIT (i.e., "I called
waitable-set.wait; wake me when the joined set has a ready event"),
`call_export_async_core` MUST determine whether the wake condition
is already satisfied *before* deferring to the scheduler.

The AsyncTaskTable + wake-side auto-signalling from M12e-beta.2 gives
us the needed observer surface. The short-circuit check:

```rust
fn next_async_event(&mut self, waitable_handle: u32) -> Result<NextEvent, RuntimeError> {
    // Priority 1: task.return already fired — the guest was going to
    // WAIT for its own future, but its future is already resolved.
    if self.task_return_completed() {
        return Ok(NextEvent::TaskReturned);
    }
    // Priority 2: any waitable in the set has a pending ready event
    // in the wake queue (M12e-beta.2 auto-signalling drops these
    // there when Future/Stream tables transition to Ready).
    if let Some((ord, payload)) = self.pop_ready_event_for_set(waitable_handle) {
        return Ok(NextEvent::from_ordinal(ord, payload));
    }
    // Priority 3: no ready event AND the guest asked to wait. In M12c
    // single-task mode we have no other tasks to run — refuse cleanly.
    Ok(NextEvent::NoneReadyBlocked)
}
```

`NoneReadyBlocked` surfaces as an `Unsupported` diagnostic naming
the export + the waitable-set handle, pointing readers at M12e-beta
for scheduler support. This is the "counter's simple case works;
anything needing real interleaving upgrades to the fiber scheduler"
boundary.

**What we're NOT changing.** The existing `wait` trampoline at
`lib.rs:7369` already suspends via the fiber scheduler when one is
present (M12e-beta.1). This doc's `NoneReadyBlocked` diagnostic
fires only when both (a) we're on the top-level `call_export_async_core`
path *and* (b) the fiber scheduler is unavailable (wasm32
runtime-guest) *and* (c) no wake is queued. On native embedders with
the scheduler present, the existing suspend path handles it and this
diagnostic never fires.

---

## 9. Interaction with the sync path

State diagram for the branching point in `call_export_core`:

```
                     call_export_core(name, args)
                              │
              ┌───────────────┴───────────────┐
              │ inspect local.canon_opts       │
              └───────────────┬───────────────┘
                              │
       ┌──────────────────────┴──────────────────────┐
       │                                             │
   opts.async_ = false                       opts.async_ = true
    OR opts.always_task_return = false        OR opts.always_task_return = true
       │                                             │
       │                                             │
       ▼                                             ▼
  ── sync path (unchanged) ──               ── call_export_async_core ──
   marshal_params → engine.call →            marshal_params → three-word lift →
    unwrap flat/memory result →              event loop → take_task_return →
    optional post_return → return             marshal payload → optional
                                              post_return → return
```

**Regression surface for the sync path:** zero — the else branch is
literally the current body of `call_export_core`, unmoved.

**Failure paths that stay unchanged:** `MissingExport`,
`PostReturnDebtViolation`, `ExportBindingKind::Delegate` / `Instance`
diagnostics, Wall 11 pre-diagnostic, arity mismatch. All fire above
the async/sync branch point.

---

## 10. What we still don't handle (Phase 1 of the fix)

Explicit non-goals so the follow-up work is scoped:

1. **Interleaved subtasks.** Multiple in-flight tasks on the same
   instance. M12c single-task invariant remains; a second concurrent
   task through `call_export` traps.
2. **Backpressure-triggered pauses inside a lift body.** The lift can
   call `backpressure.inc` freely (counter bumps), but a wake path
   that fires only after `backpressure.dec` is scheduler-shaped.
3. **Host-initiated cancellation mid-flight.** `sched::cancel_task`
   exists (M12e-beta.2) but the top-level `call_export_async_core`
   loop has no injection point for it. Follow-up.
4. **Stream reads inside the lift body.** `stream.read` on an empty-
   not-closed stream requires the M12e fiber suspend. Our counter's
   `subscribe-patches` returns a stream but never reads inside a lift
   body; ordinary lift-side `stream.write` continues to work.
5. **`opts.callback = None` async lifts.** Every `wit-bindgen 0.60`
   async emit pairs `async_` with a callback; a lift declaring
   `async_` without a callback is rejected with a producer-side
   diagnostic.

---

## 11. Test plan

**Minimum fixture** — a new crate under `crates/wasmcm-runtime/tests/fixtures/`:

- `m12c_call_export_async_lift_scalar/` — guest with
  `async fn foo(u32) -> u32` that calls `task.return(x + 1)` in the
  lift body before returning. Rust test drives it via
  `RuntimeInstance::call_export`, asserts result == `x + 1`.

**Extension fixtures**:

- `m12c_call_export_async_lift_record/` — `async fn bar(record { a: u32, b: string }) -> variant { ok(u32), err(string) }`. Same shape; exercises memory-mode task.return.
- `m12c_call_export_async_lift_resource/` — `async fn baz() -> own<my-resource>`. Exercises resource-typed async return; this is what our counter's `mount` needs.

**Regression baseline** — all 31 wasmcm-runtime + wasmcm-runtime-guest
test binaries must stay green. Specifically:

- `m12a_error_context.rs`, `m12b_futures_tier_a.rs`,
  `m12c_async_task_minimal.rs`, `m12d_streams_tier_a.rs`,
  `m12e_waitables_alpha.rs`, `m12e_beta_scheduler.rs`,
  `m12e_beta2_scheduler.rs`, `m12e_beta3_auto_callback.rs`.
- `wall11_gap_closures.rs` (Wall 11 sync-func regression).

**External verification** — the parent's counter guest
(`~/elena-wasm/target/wasm32-unknown-unknown/release/counter.component.wasm`)
should mount cleanly via the browser spike after this milestone
lands. Not a wasm-cm-repo test, but the load-bearing consumer.

---

## 12. LOC estimate + risk register

**Files touched:**

| File | Delta LOC | Nature |
|---|---|---|
| `crates/wasmcm-runtime/src/lib.rs` | +400–700 | new `call_export_async_core` fn + branch in `call_export_core` + `next_async_event` helper + `SubtaskStatus` enum + `EventCode` enum |
| `crates/wasmcm-runtime/tests/m12c_call_export_async_lift_scalar.rs` | +80 | new |
| `crates/wasmcm-runtime/tests/m12c_call_export_async_lift_record.rs` | +100 | new |
| `crates/wasmcm-runtime/tests/m12c_call_export_async_lift_resource.rs` | +120 | new |
| `crates/wasmcm-runtime/tests/fixtures/*` | +150 (3 × ~50) | new wasm fixture crates |
| `crates/wasmcm-runtime-guest/src/exports.rs` | +30 | `wasmcm_call_export_v2` needs no change if the inner `call_export` blocks until task.return — verify; may need a small loop upgrade for the beta.4 scheduler-driven case (out of scope here) |
| `docs/holdout-1-async-cm-scoping.md` | +30 | update M12c entry to note the call-export loop landed |
| `docs/m12e-scheduler-design.md` | +20 | update §8 deferral note to reference this doc |
| `crates/wasmcm-runtime/src/lib.rs` doc-comment | +5 | fix `invoke_lift_callback` reference → `lift_callback_handle` (documentation drift) |

**Total: ~950–1200 LOC.** Fits the scope-report's Bucket B/lower-C
band, on the smaller side of that band because the state machinery
and trampolines are already in place — this is a dispatch loop, not
new subsystems.

**Top risks:**

1. **Callback state-machine mis-sequencing → silent memory
   corruption.** The event-code encoding + status-word encoding are
   contracts wit-bindgen-rt 0.44 enforces on the guest side. If we
   send the wrong event code or misread the status word, the guest
   walks off into uninit (which is exactly the OOB we're seeing
   today). Mitigation: the m12c_call_export_async_lift_scalar
   fixture exercises the whole event/status wire on a trivial shape;
   any wrong-word bug traps loud instead of silent.
2. **Engine-handle threading breaking an existing invariant.** Minimal
   here — the engine is already stack-local at the call site. The
   only novel plumbing is passing `engine` from `call_export_core`
   through to `call_export_async_core` and from there into the
   callback call. No new struct fields, no `Arc<Mutex<>>` sharing,
   no cross-crate handoff. Risk band: low.
3. **AsyncTaskTable concurrent-access assumptions.** M12c is single-
   task-per-instance and `AsyncTaskTable` is behind
   `SharedResourceRegistry`'s `Mutex`. Our loop takes the lock, reads
   `completed`, drops the lock, calls the callback (which may re-
   enter through `task.return` trampoline and re-lock), takes the
   lock again. If we hold the lock across the callback call we'd
   deadlock; if we release too early we race a wake auto-signal.
   The existing M12e-beta.2 canon-LOWER loop at `lib.rs:6482-6503`
   solved this — copy its lock-scope pattern verbatim.

---

## 13. Maintainer sign-off checklist

Before landing:

- [ ] All 31 existing test binaries green (`cargo test -p wasmcm-runtime`, `-p wasmcm-runtime-guest`).
- [ ] Three new m12c_call_export_async_lift_* tests green.
- [ ] `wall11_gap_closures.rs` regression passes (Wall 11 sync path unaffected).
- [ ] `docs/holdout-1-async-cm-scoping.md` §M12c entry updated with landing note + LOC.
- [ ] `docs/m12e-scheduler-design.md` §8 deferral note updated to cite this doc as redeemed.
- [ ] `invoke_lift_callback` → `lift_callback_handle` doc drift fixed at `lib.rs:8694` and `lib.rs:10339`.
- [ ] `RUNNING_LOC_COUNT` (if the workspace has one) updated.
- [ ] Parent's counter guest (external consumer) can mount cleanly through the browser spike.
- [ ] Any `todo!()` / `unimplemented!()` on the new async path traces back to a §10 non-goal, not to a shortcut.
- [ ] The M12c bullet in the top-level README updated if the current phrasing says "state only" — replace with "state + top-level dispatch".

---

## 14. Rejected shortcuts

- **"Just call the callback once and hope task.return fires."** Works
  for the same-task-body case where the guest calls task.return
  before returning — fails silently for any guest that yields once
  (waits on a resolved future) before returning. Since we can't
  distinguish the two at bind time, we always drive the full loop.
- **"Poll task_return_completed in a tight loop without ever calling
  the callback."** Guest that does its work inside the callback
  (event-driven-style) never fires task.return without a callback
  invocation → infinite loop. Callback dispatch is not optional.
- **"Route async lifts through the scheduler unconditionally."**
  Works on native (fiber scheduler present) but traps on wasm32
  runtime-guest (no fibers). This doc's whole point is to unblock the
  wasm32 host without requiring the scheduler; upgrade to scheduler-
  driven only when M12e-beta.4 wires the engine-handle capture.
- **"Change the WIT to sync on the consumer side."** Legitimate
  downstream workaround (the parent considered it at multiple points)
  but doesn't retire the wasm-cm gap. Every future guest with `async
  func` hits the same wall.

---

## 15. Answered assumptions (wire evidence)

Verified against `tests/fixtures/17-async-lift-scalar/component.wasm`
(built from `crates/m12c-async-lift-fixture` — a `wit-bindgen 0.60`
guest exporting `async fn foo(u32) -> u32` and `async fn bar(record)
-> variant`). Disassembled with `wasm-tools print`; excerpts below
are literal wire evidence.

### 15.1 Async-lift core-func signature — **NOT three-word**

**Doc §6 assumed:** three i32 return words `{status, waitable_handle,
payload_ptr}`.
**Wire reality:** the async-lift core func returns a **single packed
i32**.

Evidence (fixture `[async-lift]...#foo`, core func 16 in `$main`):

```
(func (;16;) (type 7) (param i32) (result i32)  ;; type 7 = (func (param i32) (result i32))
```

The core func takes exactly the guest-facing scalar param(s) — one
i32 for foo (input u32 lowered) — and returns exactly one i32. That
i32 is the packed task-status word per Canon.md §Async lift return
(low bits: `SubtaskStatus`; high bits: waitable/task handle when the
status is a wait-state; RETURNED carries no handle because the
runtime consults `AsyncTaskTable::take_return_value` for the payload).

**Design revision required:** §5's `engine.call_async_lift` should
return a *single* i32 the code then unpacks via the same
`waitable_event::*` / `SUBTASK_RETURNED` constants already in
`lib.rs:11192-11201`. Delete the `waitable_handle, payload_ptr`
return-tuple destructuring in §5.2. See §15.5 for the doc revisions
this implies.

### 15.2 Callback core-func signature — **confirmed**

**Doc §5 assumed:** `(event: i32, waitable_handle: i32, payload:
i32) -> i32`.
**Wire reality:** confirmed literally.

Evidence (fixture `[callback][async-lift]...#foo`, core func 17):

```
(func (;17;) (type 3) (param i32 i32 i32) (result i32)  ;; type 3 = (func (param i32 i32 i32) (result i32))
```

Three i32 params → one i32 result. The three params are the event
code, waitable handle, and event payload (spec order); the returned
i32 is the next-state word the runtime interprets identically to the
initial async-lift return (§15.1). Design §5 stands as-is on the
callback surface.

### 15.3 Resource-typed `task.return` — **deferred, code path present but untested**

**Doc §15 asked:** whether `synthesize_task_return_trampoline`
(`lib.rs:8017`) handles `own<T>` in the memory-mode result path.
**Status:** the fixture's `foo`/`bar` don't exercise resources —
scalar / variant-of-scalar-string only. `task.return` in the fixture
takes the `(canon task.return (result u32))` shape (line 12493 of
the wat) plus the memory-mode `(canon task.return (result 1)
(memory $memory) string-encoding=utf8)` shape for bar (line 12508).
Both are scalar/aggregate, not resource.

**Design revision:** §5's marshalling narrative should NOT claim
resource-typed task.return works Phase 1 of this fix. Add to §10
"non-goals" — resource-typed task.return is separate, deferred to
whichever fixture exercises it. Our counter's `mount` returns
`Result<own<view-session>, view-error>` and WILL hit this — so
counter regression at task #5 either surfaces it as a follow-up or
requires a targeted extension. Do NOT block task #3 on it; land the
scalar+aggregate path first.

### 15.4 Async `post_return` — **no evidence needed for Phase 1**

**Doc §15 asked:** does the async path invoke `opts.post_return`?
**Wire reality:** the fixture declares neither lift with a
`post_return` opt — `wit-bindgen 0.60` doesn't emit one for guests
that don't need cleanup. The whole fixture wat shows no
`post-return` / `post_return` mentions.

**Design revision:** §5 can defer async post_return semantics to a
later follow-up. If a caller passes an async lift with post_return,
refuse with an explicit `Unsupported("async post_return follow-up:
not wired in this M12c pass; component 'X' export 'Y'")` diagnostic
rather than guessing at the lifecycle point. Default assumption
stands (call post_return after `take_return_value` succeeds) but
don't code it Phase 1.

### 15.5 Design revisions needed

Downstream tasks #3 / #4 MUST fold these in before implementation:

1. **`call_export_async_core` return convention.** Change §5.2 from
   `let (status_word, waitable_handle, payload_ptr) = engine.call_async_lift(...)?;`
   to `let packed = engine.call_async_lift(...)?;` where `packed` is
   an `i32`. Add a helper `AsyncLiftStatus::unpack(packed) -> (state:
   SubtaskState, handle_or_zero: u32)` matching the Canon spec's
   packing. `handle_or_zero == 0` for RETURNED (payload lives in
   `AsyncTaskTable`).
2. **§5.3 event loop.** The `SubtaskStatus::from_word(status_word)`
   line becomes the unpack above. Everything downstream — the
   callback dispatch loop, the `AsyncTaskTable::take_return_value`
   read after break — is unchanged.
3. **§6 rewrite.** Replace the "three-word return convention"
   subsection entirely with "packed status word" — see §15.1 for
   the exact wat evidence. Reference `lib.rs:11192-11201`'s
   `waitable_event` module for the state constants.
4. **§10 non-goals.** Add: "Resource-typed `task.return` — the
   scalar + aggregate paths land this fix; own<T>/borrow<T> in the
   async result position is a separate follow-up whose target
   fixture the counter (task #5) provides."
5. **§10 non-goals (post_return).** Add: "Async lifts with
   `post_return` opt refuse at instantiate with an explicit
   Unsupported diagnostic; the lifecycle timing is Canon-spec-
   defined but no fixture exists — deferred."

### 15.7 Post-implementation follow-up — AsyncTaskTable scope

**Discovered while landing task #3 of this doc.** The dispatch loop
(`call_export_async_core` at `lib.rs:14198+`) works correctly for
the "one instance, no composition" case. It fails for the
wit-bindgen 0.60 composed-fixture case (our
`17-async-lift-scalar` fixture is one; the parent's counter guest
is another) because:

1. wit-bindgen 0.60 emits an outer component whose exported
   instance is a nested "shim-component" projection. The outer's
   `$main` core-instance owns the `canon task.return` declarations
   and gets a trampoline synthesised against the OUTER's
   `SharedResourceRegistry.async_task`.
2. `call_export("iface/name#foo")` routes through
   `project_instance_export` at `lib.rs:13606` to the NESTED
   `RuntimeInstance`, which has its OWN fresh
   `SharedResourceRegistry` (created at `lib.rs:2385` inside
   `instantiate_with_ref_imports`).
3. My `call_export_async_core` runs on the NESTED, so
   `self.task_return_completed()` and `self.take_task_return()`
   consult the NESTED's async_task — which is always empty because
   the guest's task.return wrote to the OUTER's async_task.

Verified with a debug-counter patch (since removed) that
`last_trampoline_owner=0, self.owner=1` at trap time.

The dispatch loop, param marshalling, callback surface, and
result-marshalling all work — they'd pass on a
non-composed guest. The block is purely the registry-scoping
mismatch between the trampoline site (outer) and the callable
site (nested projection view).

**Options (parent to pick):**

- **A.** Make `AsyncTaskTable` runtime-global (one per `Runtime`,
  Arc-shared into every `RuntimeInstance`). Cleanest architecturally
  — M12c is explicitly single-task-per-runtime anyway. Requires
  moving the `async_task` field out of `CanonResourceRegistry` and
  threading it separately. Estimated ~150 LOC across `Runtime`,
  `RuntimeInstance`, `instantiate_with_ref_imports`, and every
  `async_task` accessor.
- **B.** Share the outer's `SharedResourceRegistry` with any nested
  shim-instance whose sole role is projection (detected by absence
  of own core-instances). Narrower change but has to detect the
  "pure projection" case at bind time.
- **C.** Give `RuntimeInstance` a `Weak<Mutex<...>>` reference to
  its "async parent" so `call_export_async_core` can walk to the
  outer's registry when its own is empty. Small change but leaks
  the composition tree into the runtime API.

Recommended: **A**. The single-task invariant is documented
throughout M12c; there's no per-instance state the async_task
should logically own. B is a workaround; C leaks structure.

### 15.6 Holdout registration

**Recommendation stands:** propose "Holdout 4 — M12c call-export
async-lift dispatch" as a fresh entry, cross-referenced from
`docs/holdout-1-async-cm-scoping.md` §M12c "Deferred follow-ups."
Non-blocking.

### 15.9 M12e-alpha — callback-return decode + wake queue (landed)

Complements §15.8. The tier-A callback loop discarded the guest's
return code (`let _ = cb_ret;`) and re-ticked EVENT_NONE up to 8
times before erroring — which was correct for the M12c synchronous-
body shape but wrong for anything that yields, waits on a set, or
polls. §15.9 lands the decode.

**Constants** (mirrors `wit-bindgen-rt-0.44/src/async_support.rs:306-309`):

- `CALLBACK_CODE_EXIT = 0` — guest is done.
- `CALLBACK_CODE_YIELD = 1` — waker-driven self-reschedule.
- `CALLBACK_CODE_WAIT = 2` (high 28 bits: waitable-set handle) —
  block until a wake fires on that set.
- `CALLBACK_CODE_POLL = 3` — check the set once, don't block if nothing.

**Actions per return code:**

| Code | wasm-cm behaviour |
|------|-------------------|
| EXIT | break the loop; task.return likely already fired |
| YIELD | re-invoke with EVENT_NONE; reset consecutive-NONE counter |
| WAIT / POLL (wake ready) | consume a wake from the per-instance queue, re-invoke with `(ordinal, waitable, 0)` |
| POLL (queue empty) | tick EVENT_NONE; increment consecutive-NONE counter |
| WAIT (queue empty) | refuse cleanly — no scheduler on the stack |
| unknown | refuse with the raw cb_ret in the diagnostic |

**Cap change.** Old cap was 8 total callback iterations. New cap is 8
*consecutive* EVENT_NONE ticks without progress. YIELD and wake-fed
WAIT/POLL don't count — they're legitimate progress signals.

**Wake queue.** A `BTreeMap<u32 set_handle, VecDeque<(ordinal, waitable, code)>>`
per RuntimeInstance. `fire_wake_on_sets` pushes to it (in addition to
any external `wake_sink` dispatch), `drain_wake_for_set` pops
FIFO-per-set. Set keys are removed when their deque empties, so many
lifetimes' worth of transient waitables don't leak the map.

**Regression coverage** (in the `tests` module):

- `m12e_alpha_wake_queue_drain_returns_none_for_stale_set`
- `m12e_alpha_wake_queue_enqueue_then_drain_round_trips`
- `m12e_alpha_wake_queue_preserves_fifo_within_a_set`
- `m12e_alpha_wake_queue_isolates_distinct_set_handles`
- `m12e_alpha_wake_queue_drops_set_key_when_last_entry_removed`

**Known open follow-up (browser).** Extended trace-ring
instrumentation across §15.9 continues to falsify hypotheses without
moving the trap PC. New evidence (this pass, wasm-cm session-5):

- **NO waitable-set.new fires during mount.** Trace-instrumented
  waitable-set.{new, poll, wait, drop}, waitable.join, and stream.new
  — none appear in the counter's mount trace. Falsifies the "leftover
  waitables from wit_stream::new in mount body" hypothesis.

The elena-wasm counter's async `mount` still traps under JSPI at
`wit_bindgen::rt::async_support::callback`. Trap PC is unchanged
from pre-tier-B — but the failure IS reached AFTER the counter
successfully invokes:

1. context.get (returns something the guest reads as null → assert
   `context_get().is_null()` at wit-bindgen-0.60/rt/async_support.rs:560
   passes),
2. context.set (stores the fresh TaskState pointer),
3. context.get (immediately, inline from `callback`).

The assert at line 578 `assert!(!state.is_null())` on the third op
is the load-bearing panic — the counter set a valid pointer on Call
2 and reads it back as null on Call 3. Under tier-B that only
happens if `current_task` differs between the set and the get, or
if the TaskEntry gets reset between them.

Working hypothesis: JSPI's suspend/resume between Call 2 and Call 3
causes a nested `call_export_async_core` entry that silently
re-invokes `begin_task` (the `debug_assert!(current_task.is_none())`
elides in release), which allocates a new task-id and leaves the
Call-2 pointer stranded on the prior task.

Diagnostic-path forward: **vendor-patch wit-bindgen 0.60** with
distinguishable panic strings on each assert / unwrap in
`async_support::callback`, `TaskState::callback`, and `TaskState::poll`.
The current asserts all go through `core::panicking::panic` with a
static &str message that doesn't survive the wasm-JSPI trap boundary
back to JS. If each site has a distinct string, the counter's rodata
(which we can inspect via wasm-tools) will pin the failing site by
whichever string got called into. Alternative: modify wit-bindgen's
guest generator to emit trace-buffer writes at each control-flow
branch of the async wrapper (like §15.9 did for wasm-cm's canon
trampolines).

The decode + wake-queue work stands on its own — the browser wall
is upstream of the decode loop (fires in the inline callback that
`[async-lift]#mount` invokes directly, before any packed status
reaches wasm-cm's loop).

### 15.8 Tier-B — task-id-keyed context store (landed)

**Motivation.** Downstream browser demo (elena-wasm counter) tripped
`assert!(!state.is_null())` at `wit-bindgen-rt-0.44/src/async_support.rs:389`
under JSPI: the lift body did `context.set(0, FutureState*)` before an
`.await`, then the callback iteration observed `context.get(0) == null`.
Under wasmtime the mount body task-returned synchronously so the callback
never fired — the wall was only reachable under JSPI-driven yield.

Root cause: the tier-A `AsyncTaskTable` stored context as a shared
per-instance `Vec<Option<u64>>`. Any code path that reset that array
mid-lifecycle (or, hypothetically, entered `call_export_async_core`
fresh under JSPI unwind/resume) clobbered the pointer.

**Shape landed.**

```rust
struct TaskEntry { context: Vec<Option<u64>> }

pub(crate) struct AsyncTaskTable {
    backpressure: u32,
    tasks: BTreeMap<AsyncTaskId, TaskEntry>,   // implicit-0 + per-lift
    current_task: Option<AsyncTaskId>,
    next_task_id: AsyncTaskId,
    return_value: Option<ComponentValue>,
    completed: bool,
}
```

Routing: `set_context`/`get_context` key against
`current_task.unwrap_or(IMPLICIT_TASK_ID)`. Direct-host callers that
never bracket a task (existing unit tests) land on the implicit-0
entry and round-trip unchanged.

Lifecycle: `call_export_async_core` opens with `begin_task()` (fresh
monotonic id) and holds an `AsyncTaskGuard` whose `Drop` calls
`end_task()` — every `?` error path and the callback-cap timeout end
the task cleanly, so `begin_task`'s single-task debug-assert doesn't
trip on the next lift and `tasks` doesn't leak.

**Why this closes the JSPI wall.** Even if the browser dispatch enters
`wasmcm_call_export_v2` afresh for a callback iteration (unwinding the
wasm-cm host stack), the persistent `AsyncTaskTable` inside
runtime-guest.wasm keeps `current_task = Some(id)` with the pointer
still in `tasks[id].context[0]`, so `context.get(0)` returns the
FutureState* the lift stashed.

**What tier-B does NOT do.**

- Doesn't add scheduler primitives (M12e).
- Doesn't add multi-task-in-flight; `begin_task` debug-asserts on
  re-entry with a live task.
- Doesn't touch backpressure semantics.

**Regression coverage.** `tests` module in `wasmcm-runtime`:
`tier_b_begin_task_allocates_monotonic_ids_starting_at_one`,
`tier_b_context_slots_are_isolated_across_task_lifecycles`,
`tier_b_context_survives_within_a_single_task_lifetime`,
`tier_b_implicit_fallback_survives_when_no_begin_task_active`,
`tier_b_end_task_frees_the_entry_so_tasks_does_not_leak`,
`tier_b_reset_for_new_task_ends_in_flight_and_clears_implicit`.

End-to-end regression under JSPI still needs browser execution — the
existing `foo_yielding_lift_roundtrip` fixture stays ignored because
wasmtime runs `spawn_local` synchronously; a JSPI-alike scheduler shim
is a follow-up.

---

## 16. Author's note on assumption verification

**Retracted after §15 verification.** Two assumptions were wrong:
the "three-word return" and the resource-in-task.return code path
being ready. Both surfaced from the actual wire in the
`17-async-lift-scalar` fixture (`crates/m12c-async-lift-fixture/`).
The callback signature and the general event-loop shape survived
verification unchanged.

Doc consumers: read §15.5 before starting task #3. The event-loop
narrative in §5 is still correct but §5.2's return-tuple
destructuring needs the "packed i32" revision or the code will
compile against a phantom shape and fail at first execution.
