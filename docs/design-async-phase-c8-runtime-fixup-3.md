# Phase C C8-runtime-fixup-3 — thread the ambient guest-export `Task` across peer schedulers so cross-scope `_bag['[task-return]']` dispatch resolves in composed shapes

Scope-focused distilled design for defect #5 in the C-series runtime-fixup cascade, surfaced by C8-runtime-fixup-2's §11 POST-VERIFY OUTCOME the moment the callee-task pre-body state advance landed and the un-ignore-round-trip experiment tripped `RuntimeError: task.return outside of any task` at `Scheduler.taskReturn` (`src/marshal.rs:2099-2100`). Root cause is a cross-scheduler `_currentTaskRef` visibility gap: the composed 45-runtime / 46-runtime / 47-runtime fixtures instantiate TWO `Scheduler`s (one per inner component scope, `_schedulers.set(_instances[G], …)` at `src/marshal.rs:1460`-ish emit at `src/emit/transpile.rs:5541`), the outer `_exports["do-work"]` wrapper calls `callAsyncExport` on the *default* `_scheduler` (whichever `_schedulers.get(_instances[<primary_global_idx>])` happens to alias — the c0/producer scheduler for 45-runtime), the emitted cross-scope trampoline then re-enters the *other* scope's `cons_mod.do_work`, and that guest synchronously invokes `[task-return]` through its own scope-local bag arrow `(...args) => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).taskReturn(...args)` (emit at `src/emit/transpile.rs:6714`). The bag arrow resolves to the c1/consumer scheduler whose `_currentTaskRef` is null — the ambient task lives on the c0 producer scheduler alone. Fix: introduce a module-scope `let _ambientTask = null;` inside the `JS_P3_SCHEDULER` prelude that mirrors `_currentTaskRef` across every `_withCurrentTask` save/restore, and consult it as fallback inside every task-local `Scheduler.*` intrinsic dispatcher (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll`). Blast radius: exactly one file (`src/marshal.rs`, `pub const JS_P3_SCHEDULER: &str = r#"…"#` prelude at L1158) plus a constant additive line-shift rebless of exactly 14 async-surface snapshots (`rg -l 'async callAsyncExport' tests/expected/` → 14 hits — two more than C8-runtime-fixup-2's 12 because C8-stacking-b's 47-runtime and C6h-follow-1's 50-stream-error-context landed after fixup-2 shipped). Baseline: `main` at `e627225`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-3/`.

## §0. TL;DR

- **Defect**: `Scheduler.taskReturn` throws `task.return outside of any task` when the consumer's guest (`cons_mod.do_work`) synchronously invokes its scope-local `[task-return]` bag arrow. The arrow resolves to the c1/consumer `Scheduler` (via `_lookupScheduler(_schedulers, _instances[4])`), whose `_currentTaskRef` was never populated — the ambient task lives on the c0/producer scheduler where `_scheduler.callAsyncExport(...)` created it.
- **Reproduce**: `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -60` — stderr `ROUNDTRIP_FAIL exception: RuntimeError: task.return outside of any task at Scheduler.taskReturn (45-runtime.mjs:1658:19)`. Verbatim trace in §2. Confirmed on this worktree at `e627225`.
- **Root cause file:line**: `src/marshal.rs:2098-2102` — `Scheduler.taskReturn` reads `this._currentTaskRef` only; there is no cross-scheduler fallback. The invariant "one ambient task per executing guest thread" is spec-level global, but the runtime represents it as per-scheduler state.
- **Fix**: add `let _ambientTask = null;` module-scope inside `JS_P3_SCHEDULER` (adjacent to the wire-code constants at L1172-L1197), extend `_withCurrentTask` (L1781-L1786) to save/restore it alongside `this._currentTaskRef`, and replace `this._currentTaskRef` with `(this._currentTaskRef ?? _ambientTask)` inside the eight canonical task-local dispatcher sites (L2098-L2159). Net delta ≈ +14 / −8 = +6 lines in the prelude.
- **Blast radius**: 1 source file (`src/marshal.rs` only — zero emit-side changes, zero `src/emit/**` edits, zero fixture WAT/`.wasm` edits) + 14 snapshot files reblessed via `BLESS=1 cargo test --test snapshots` (constant additive line-shift, all identical delta).
- **Snapshot rebless enumeration** (evidence: `rg -l 'async callAsyncExport' tests/expected/` at `e627225`): `40-future-scalar/w.mjs`, `41-stream-bytes/w.mjs`, `42-stream-record/w.mjs`, `43-async-cancel/w.mjs`, `44-error-context/w.mjs`, `45-composed-async/root.mjs`, `46-composed-async-record/root.mjs`, `46-composed-async-record-pod-runtime/root.mjs`, `47-composed-async-record-12/root.mjs`, `47-composed-async-record-12-runtime/root.mjs`, `48-composed-async-string/root.mjs`, `49-composed-async-error-context/root.mjs`, `49-composed-async-list-handle-string/root.mjs`, `50-composed-async-stream-error-context/root.mjs` — **14 files**, one per async-surface fixture (fixup-2's set was 12; 47-runtime and 50-stream-error-context are new since).
- **Un-ignore**: `#[ignore]` attributes on ALL THREE `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` (L88-98), `composed_async_record_pod_round_trip` (L249-257), AND `composed_async_record_12_round_trip` (L384-390) removed atomically as Step 2 — but ONLY if Step 1 verifiably drives ALL THREE round-trips to green under `cargo test --test roundtrip`. Step 2 is an "un-ignore-if-clean" contingent branch per §8 discipline (continues the pattern established at C8-runtime-fixup-2 Fence #RF2-9). Note that the 12-byte POD `#[ignore]` message string still cites `C8-runtime-fixup-2 (task.return in state 0)` — that stale wording is corrected in the same commit if BRANCH-B (defect #6) surfaces.

## §1. Context

The C-series defect cascade discipline (documented in C8-runtime-fixup-1 §11, extended in C8-runtime-fixup-2 §11) has now surfaced its fifth link:

- **Defect #1 (transpile-stage)**: `docs/design-async-phase-c8-emit-fixup.md` — `extract_instance_indices` late-bound-closure skip. LANDED.
- **Defect #2 (WAT-stage)**: `docs/design-async-phase-c8-wat-fixup.md` — shared imported-memory pattern. LANDED.
- **Defect #3 (runtime-stage, JS/wasm marshaling)**: `docs/design-async-phase-c8-runtime-fixup-1.md` — i64 BigInt pack at `[future.new]` / `[stream.new]`. LANDED.
- **Defect #4 (runtime-stage, task lifecycle)**: `docs/design-async-phase-c8-runtime-fixup-2.md` — pre-body `STARTING → STARTED` advance in `callAsyncExport`. LANDED (`fafffa6`).
- **Defect #5 (runtime-stage, cross-scheduler ambient task)**: THIS ARC. `Scheduler.taskReturn` cannot find the ambient task when the running guest belongs to a different scope than the scheduler that created the task.

The cascade is converging: each successive defect is more localized, better-instrumented, and touches a smaller code slice. Defect #5's stack trace names the exact `_bag['[task-return]']` arrow site and the exact `_currentTaskRef` guard line — the diagnostic signal is sharp.

## §2. Defect statement

Verbatim from `docs/design-async-phase-c8-runtime-fixup-2.md` §11 POST-VERIFY OUTCOME (`cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture`):

```
ROUNDTRIP_FAIL exception: RuntimeError: task.return outside of any task
    at Scheduler.taskReturn (45-runtime.mjs:1658:19)
    at _bag.[task-return]   (45-runtime.mjs:2010:107)
    at cons_mod.do_work     (wasm://wasm/cons_mod-9b67f4a6:wasm-function[3]:0xa6)
    at 45-runtime.mjs:2053:23           ← _withCurrentTask body arrow
    at 45-runtime.mjs:1361:53           ← callAsyncExport's coreFn(...) call
    at Scheduler._withCurrentTask (45-runtime.mjs:1342:22)
    at Scheduler.callAsyncExport  (45-runtime.mjs:1361:27)
    at _exports.do-work           (45-runtime.mjs:2058:27)
    at tests/roundtrip/run-composed-async-scalar.mjs:80:55
```

The `task.return in state 0` error from defect #4 is GONE (confirming C8-runtime-fixup-2 landed cleanly). The new failure mode is thrown by the guard at `src/marshal.rs:2099-2100`:

```javascript
taskReturn(...values) {
    if (!this._currentTaskRef)
        throw new WebAssembly.RuntimeError("task.return outside of any task");
    this._currentTaskRef.taskReturn(values);
}
```

Both `composed_async_scalar_u32_round_trip` (fixture 45-runtime, `ROUNDTRIP_OK 42` expected) and `composed_async_record_pod_round_trip` (fixture 46-runtime, `ROUNDTRIP_OK 42,100` expected) reproduce this symptom independently. `composed_async_record_12_round_trip` (fixture 47-runtime, `ROUNDTRIP_OK 42,100,7` expected, landed after fixup-2 as C8-stacking-b) reproduces the same symptom — it shares the composed cross-scope shape.

## §3. Root cause analysis

C8-runtime-fixup-2 §11 enumerated three candidate root causes. Reading them against the current `src/marshal.rs` + emit tree gives one clean winner and two false leads.

### Candidate #1 — Cross-scheduler `_currentTaskRef` bridge missing (CONFIRMED)

Verified against the emitted `46-composed-async-record-pod-runtime/root.mjs` and the `JS_P3_SCHEDULER` prelude at `src/marshal.rs:1158-2327`:

1. **Two schedulers registered.** `tests/expected/46-composed-async-record-pod-runtime/root.mjs:2052-2055`:
   ```javascript
   const _schedulers = new Map();
   _schedulers.set(_instances[0], _makeScheduler(_instances[0], { memory: _scopeMem["c0"], realloc: _scopeRealloc["c0"] }));
   _schedulers.set(_instances[4], _makeScheduler(_instances[4], { memory: _scopeMem["c1"], realloc: _scopeRealloc["c1"] }));
   const _scheduler = _schedulers.get(_instances[0]);
   ```
   `_scheduler` aliases the c0/producer scheduler (arbitrary — the first module-scope primary, emitted by `emit_transpile_instantiate` at `src/emit/transpile.rs:5541`).

2. **Top-level wrapper calls `callAsyncExport` on `_scheduler`.** Same snapshot, L2071-2073:
   ```javascript
   _exports["do-work"] = async (...args) => {
       return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]));
   };
   ```
   Task `t` is constructed at `src/marshal.rs:1792` (`new Task(this, this._currentTaskRef, "guest-export")`) — bound to the c0/producer scheduler. `_withCurrentTask(t, () => coreFn(...))` at L1803 sets `producer._currentTaskRef = t`; the c1/consumer scheduler's `_currentTaskRef` stays null.

3. **`coreFn` re-enters the OTHER scope.** `_instance.exports["do-work"]` at snapshot L2059 is the cross-scope trampoline `root → c1` which calls `_instances[8]["do-work"]` — `cons_mod.do_work` in the c1/consumer scope.

4. **Consumer guest calls scope-local `[task-return]`.** Snapshot L2024: `_bag["[task-return]"] = (...args) => (_lookupScheduler(_schedulers, _instances[4]) ?? _scheduler).taskReturn(...args);`. The `_lookupScheduler` succeeds and returns the c1/consumer scheduler — the `?? _scheduler` fallback is NEVER taken because the map lookup hits.

5. **Consumer scheduler `.taskReturn` sees `_currentTaskRef == null`.** Throws at `src/marshal.rs:2100` — exactly the observed stack trace.

The invariant "one ambient task per executing guest thread" is spec-level global (per the reference interpreter's `canonical-abi/definitions.py`, `context.current_task` is a single per-thread slot). The wit-js-bindgen runtime represents it as per-`Scheduler` state (`_currentTaskRef` at `src/marshal.rs:1472`), which is correct for the single-scheduler shape but wrong for composed multi-scheduler shapes. **This is the defect.**

### Candidate #2 — Add fallback logic inside `Scheduler.taskReturn` (partial; too narrow)

The candidate suggested falling back to "the task most recently registered on THIS scheduler" when the ambient ref is null. This would work for `taskReturn` in the 45-runtime shape (only one task in flight), but:

- **Wrong task in the general case.** In a shape with two guest exports simultaneously in flight on the same scheduler (each with its own `Task` in `this.tasks`), "most recently registered" is ambiguous.
- **Doesn't cover the seven sibling task-local intrinsics** (`taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll`) — every one reads `_currentTaskRef` and would need the same fallback.
- **Symmetric fix (candidate #1's `_ambientTask`) also covers all eight in one edit** with correctly-stacked semantics via `_withCurrentTask` save/restore.

Rejected as insufficient. The `_ambientTask` module-scope approach subsumes it.

### Candidate #3 — Inner `beginHostImportSubtask` doesn't call `_withCurrentTask` on the producer's scheduler (WRONG — the guest never re-enters via subtask)

The candidate hypothesized that the producer's `produce` is reached via a nested `beginHostImportSubtask` that doesn't run inside the producer's `_withCurrentTask`. Reading the 46-runtime WAT (`tests/fixtures/wat/45-runtime.wat:163-164`) shows that the producer's `produce` IS invoked directly through `canon lower (func $import_produce) async (memory $cons_mem)` — but at the wire level, in this fixture, `cons_mod.do_work` writes `[task-return]` FROM WITHIN cons_mod's own body BEFORE dispatching to producer. The stack trace confirms it: `at cons_mod.do_work (wasm-function[3]:0xa6)` shows the failure happens in the consumer's guest body, not inside any host-import subtask path. The producer scheduler's `_currentTaskRef` never comes into play — the failure is on the *consumer* scheduler.

Rejected: the code path in candidate #3 isn't in the failure trace.

### Winner

**Candidate #1.** The fix belongs in `src/marshal.rs`'s `JS_P3_SCHEDULER` prelude — introduce a module-scope `_ambientTask` shared by every `Scheduler`, populated via `_withCurrentTask`, consulted as fallback by every task-local dispatcher.

## §4. Fix design

Minimal invasive change to `pub const JS_P3_SCHEDULER: &str = r#"…"#` at `src/marshal.rs:1158`. Three touch-points inside the string constant.

### Touch-point A — introduce module-scope `_ambientTask` (new, near the wire-code constants)

**Anchor**: `src/marshal.rs:1197` (immediately after `const WK_WAITABLE_SET = 6;`, before the `_unpackCallback` helper at L1232).

**Before** (verbatim):
```javascript
const WK_WAITABLE_SET = 6;

// unpack_callback_result: (code, waitableSetIdx). Wire layout matches
```

**After**:
```javascript
const WK_WAITABLE_SET = 6;

// Phase C C8-runtime-fixup-3 — module-scope shared ambient task.
// Mirrors `Scheduler._currentTaskRef` across every _withCurrentTask
// save/restore so composed multi-scheduler shapes (e.g. fixture
// 45-runtime's producer + consumer scopes) can resolve a canon
// task.return / task.cancel / context.get intrinsic dispatched
// through a scope-local `_bag['[task-return]']` arrow whose target
// scheduler is NOT the one that owns the currently-executing task.
// Per the reference interpreter, `context.current_task` is a single
// per-thread slot; the per-scheduler `_currentTaskRef` field remains
// as a fast-path cache. Fallback path lives in the eight task-local
// dispatcher methods below.
let _ambientTask = null;

// unpack_callback_result: (code, waitableSetIdx). Wire layout matches
```

### Touch-point B — extend `_withCurrentTask` to save/restore `_ambientTask`

**Anchor**: `src/marshal.rs:1781-1786`.

**Before**:
```javascript
_withCurrentTask(t, fn) {
    const prev = this._currentTaskRef;
    this._currentTaskRef = t;
    try { return fn(); }
    finally { this._currentTaskRef = prev; }
}
```

**After**:
```javascript
_withCurrentTask(t, fn) {
    const prev        = this._currentTaskRef;
    const prevAmbient = _ambientTask;                 // C8-runtime-fixup-3
    this._currentTaskRef = t;
    _ambientTask         = t;                         // C8-runtime-fixup-3
    try { return fn(); }
    finally {
        this._currentTaskRef = prev;
        _ambientTask         = prevAmbient;           // C8-runtime-fixup-3
    }
}
```

Nested `_withCurrentTask` calls stack correctly: an inner call saves the outer's `_ambientTask`, sets its own, and restores on exit. Symmetric with the existing `_currentTaskRef` discipline (§F10 in the prelude).

### Touch-point C — every task-local `Scheduler` dispatcher falls back to `_ambientTask`

Eight sites at `src/marshal.rs:2098-2159`. Uniform mechanical rewrite: `this._currentTaskRef` → `(this._currentTaskRef ?? _ambientTask)`.

**Before** (L2098-2110, verbatim):
```javascript
taskReturn(...values) {
    if (!this._currentTaskRef)
        throw new WebAssembly.RuntimeError("task.return outside of any task");
    this._currentTaskRef.taskReturn(values);
}

taskCancel() {
    if (!this._currentTaskRef)
        throw new WebAssembly.RuntimeError("task.cancel outside of any task");
    this._currentTaskRef._rejectReturn(new Error("task cancelled"));
    this._currentTaskRef.state = STATE_DROPPED;
}
```

**After** (L2098-2110):
```javascript
// C8-runtime-fixup-3 — resolve via _ambientTask when the running
// guest was dispatched into this scheduler across a scope boundary
// (composed multi-scheduler shapes). See _withCurrentTask above.
taskReturn(...values) {
    const t = this._currentTaskRef ?? _ambientTask;
    if (!t)
        throw new WebAssembly.RuntimeError("task.return outside of any task");
    t.taskReturn(values);
}

taskCancel() {
    const t = this._currentTaskRef ?? _ambientTask;
    if (!t)
        throw new WebAssembly.RuntimeError("task.cancel outside of any task");
    t._rejectReturn(new Error("task cancelled"));
    t.state = STATE_DROPPED;
}
```

**Also** (L2116-2117):
```javascript
contextGet(slot)      { return (this._currentTaskRef ?? _ambientTask)?.contextGet(slot) ?? 0; }
contextSet(slot, val) { (this._currentTaskRef ?? _ambientTask)?.contextSet(slot, val); }
```

**Also** (L2121-2126, `threadYield`):
```javascript
async threadYield(cancellable) {
    await new Promise(r => queueMicrotask(r));
    const t = this._currentTaskRef ?? _ambientTask;
    if (cancellable && t?.abort.signal.aborted)
        return EVENT_TASK_CANCELLED;
    return EVENT_NONE;
}
```

**Also** (L2147-2164, `waitableSetWait` / `waitableSetPoll` — the `const t = this._currentTaskRef;` locals at L2149 and L2158 become `const t = this._currentTaskRef ?? _ambientTask;`). The set lookup at L2148 / L2157 stays scoped to `this._waitables` because the waitable-set handle is per-scheduler; the ambient-task fallback only affects the `t.taskWait(set)` / `t.taskPoll(set)` path (task-local blocking semantics).

Sites intentionally UNTOUCHED:
- `callAsyncExport` at L1792 (`new Task(this, this._currentTaskRef, ...)`): parent-task lookup is per-scheduler by design — a new guest export starts fresh regardless of ambient cross-scope state. Symmetric with `beginHostImportSubtask` at L2066 and `liftHostImport` at L2029.
- `_runCallbackLoop` at L1873 (`this._withCurrentTask(t, () => this.callbackFn(...))`): the `this` binding is already correct; `_withCurrentTask`'s new `_ambientTask` write propagates automatically.
- `_currentTaskRef` initialization at L1472 (`this._currentTaskRef = null`): unchanged. Per-scheduler slot remains authoritative for tasks originating on this scheduler.

### LoC math

- Touch-point A: +13 lines (11-line comment + `let _ambientTask = null;` + blank line).
- Touch-point B: +4 lines (three additions + one line-continuation).
- Touch-point C: 8 sites × avg ~2 lines added per site (destructure into local + comment header on the first site) ≈ +11 lines added, ~2 lines net after removing the `if (!this._currentTaskRef)` shorthand rewrites.

Total: approximately +28 / −8 = **+20 net** lines in `JS_P3_SCHEDULER`. All 14 async-surface snapshots shift by the same constant additive count at the same offset. Fence #RF3-8 bounds the diff at ≤ 40 LoC.

## §5. Alternatives considered

### Alt-A — Emit-side rewrite of the `_bag['[task-return]']` arrow at `src/emit/transpile.rs:6714`

Change `(...args) => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).taskReturn(...args)` to first check the per-instance scheduler's `_currentTaskRef`, fall through to `_scheduler` if null, and finally scan `_schedulers.values()`.

**Why rejected.** (1) Emit-side change violates the Fence #RF2-5 discipline carried from C8-runtime-fixup-2 (zero `src/emit/**` edits). (2) Would need parallel edits at every intrinsic dispatch site (`taskCancel`, `contextGet`, `contextSet`, `threadYield` — five arrow types in `emit_async_intrinsic_dispatch`), duplicating logic across ~5 arms and pushing the ambient-task-resolution policy into the emit generator rather than the state machine. (3) Snapshot churn would be per-arrow (multiplied by the number of intrinsic dispatch sites per fixture) rather than per-prelude, and the drift shape would be non-uniform. (4) Leaves the runtime state-machine's own callers (any future direct `Scheduler.taskReturn` invocation) unfixed.

### Alt-B — Change `_scheduler` binding to pick the "correct" primary instance for the top-level export

Modify `emit_transpile_instantiate` at `src/emit/transpile.rs:5539-5542` so `const _scheduler = _schedulers.get(_instances[<top-export-owner>])` binds to the scheduler that owns the exported function's primary instance (in 46-runtime that would be `_instances[4]` — c1/consumer — not `_instances[0]`).

**Why rejected.** (1) In composed shapes with multiple top-level exports crossing multiple scopes there is no single "correct" primary — each export could bind to a different one. (2) Emit-side change (Fence #RF2-5). (3) Doesn't help the general nested-cross-scope case: even if `_scheduler` bound to consumer, if consumer's guest called into a THIRD scope's canon intrinsic bag the same problem recurs one level deeper. The ambient-task-shared-across-schedulers approach is the general solution. (4) Snapshot churn is larger and less uniform (topological analysis per fixture).

### Alt-C — Pass `_schedulers` map into the `Scheduler` constructor and scan peers in `taskReturn`

Add a `peerSchedulers: Map` option to `_makeScheduler` / `Scheduler.constructor`. In `taskReturn` (etc.) scan `peerSchedulers.values()` for any scheduler whose `_currentTaskRef` is non-null.

**Why rejected.** (1) Creates a circular reference (`Scheduler` → `_schedulers` → `Scheduler`), complicating GC and forcing every emit site to wire the map before constructing the scheduler. (2) Emit-side change (`_makeScheduler` and `Scheduler.constructor` both live in prelude but the wiring is in emit at `src/emit/transpile.rs:5528`). (3) O(N) scan on every intrinsic dispatch vs O(1) module-scope-variable read. (4) The module-scope `let _ambientTask` approach models the spec-level "single ambient task" invariant directly; peer-scanning models it indirectly with strictly more state.

## §6. Test surface impact

### Prelude edits force uniform rebless of all 14 async-surface snapshots

Every fixture that emits `JS_P3_SCHEDULER` will pick up the touch-point A / B / C insertions verbatim. `rg -l 'async callAsyncExport' tests/expected/` at `e627225` returns exactly 14 files (enumerated in §0). Every one embeds `JS_RUNTIME` + `JS_P3_WAITABLES` + `JS_P3_SCHEDULER` verbatim, so the runtime prelude edit shifts each snapshot's line numbering by an identical constant delta at the same offset. All 34 non-async-surface snapshots (`ls tests/expected/ | wc -l` == 48 − 14) stay byte-identical (`JS_P3_SCHEDULER` is gated on `async_surface_seen`; sync-only worlds never emit it).

Spot-check anchor: `grep -n 'taskReturn.*values\|const _ambientTask' tests/expected/40-future-scalar/w.mjs` should show the changed method body and the new module-scope let, both at consistent offsets across all 14 fixtures.

### Round-trip un-ignore — three-test atomic flip

Currently `#[ignore]`d in `tests/roundtrip.rs`:
- L88-98: `composed_async_scalar_u32_round_trip` (ignore message cites `C8-runtime-fixup-3 (defect #5)` — from fixup-2 BRANCH-B).
- L249-257: `composed_async_record_pod_round_trip` (ignore message cites `C8-runtime-fixup-3 (defect #5)` — from fixup-2 BRANCH-B).
- L384-390: `composed_async_record_12_round_trip` (ignore message STILL cites `Task #45 (C8-runtime-fixup-2 — 'task.return in state 0' defect)` — stale wording from before fixup-2's BRANCH-B landed; needs correction in the same commit whether BRANCH-A or BRANCH-B is taken).

BRANCH-A (clean): all three `#[ignore]` attributes removed atomically. Round-trip suite grows from 2 passing (transpile-ok siblings) to 6 passing (transpile-ok + round-trip pairs × 3).

BRANCH-B (defect #6 surfaces): all three `#[ignore]` attributes retained; message strings reworded to cite `C8-runtime-fixup-4 (defect #6, surfaced by C8-runtime-fixup-3's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-3.md §11)`. Same "un-ignore-if-clean" discipline as fixup-2's Fence #RF2-9.

### Layer-1 tests (three new, in `src/emit/mod.rs`)

Additions in `src/emit/mod.rs`, adjacent to the `p3_c8_runtime_fixup_2_*` block that this arc chains from:

1. `p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope` — asserts `JS_P3_SCHEDULER` contains `let _ambientTask = null;` OUTSIDE the `class Scheduler {` block (module-scope, near the wire-code constants). Refutes: accidental placement as an instance field.
2. `p3_c8_runtime_fixup_3_with_current_task_saves_and_restores_ambient` — asserts `_withCurrentTask` contains `_ambientTask = t;` and `_ambientTask = prevAmbient;` in the correct order (set before `try`, restore in `finally`). Refutes: half-applied save without restore (leaks stale ambient).
3. `p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` — asserts the substring `this._currentTaskRef ?? _ambientTask` appears at least 4 times in `JS_P3_SCHEDULER` (`taskReturn`, `taskCancel`, `contextGet`, `contextSet` at minimum; higher counts acceptable). Refutes: partial fix that patches only `taskReturn`.
4. `p3_c8_runtime_fixup_3_predecessor_arcs_hold` — negative-regression composite: LATE_BOUND_PREFIX (C8-emit-fixup), i64 BigInt pack (C8-runtime-fixup-1), pre-body state advance (C8-runtime-fixup-2's `t.state = STATE_STARTED;` BEFORE `_withCurrentTask(t, () => coreFn`), and 45-runtime WAT six-space-indented `(import "mem" "memory" (memory 1))` × 2 (C8-wat-fixup).

## §7. Backwards compat / risk analysis

1. **`_ambientTask` module-scope binding leaks across concurrent async tasks.** `let _ambientTask = null;` is a single JS variable; concurrent `_withCurrentTask` calls (interleaved via `await`) could see stale values. **Mitigation**: `_withCurrentTask` is synchronous (no `await` inside the try block — `fn` is called and its return value is passed through directly). Each nested call fully stacks/unwinds before returning. The only cross-await state is `Task.returnPromise`; that promise resolution never inspects `_ambientTask`. Symmetric with how per-scheduler `_currentTaskRef` already survives interleaved awaits — it's saved/restored inside the sync `_withCurrentTask` boundary, so an async continuation reads whatever the OUTER (still-live) `_withCurrentTask` set. Same discipline extends to `_ambientTask`.

2. **`callAsyncExport`'s task-parent lookup ignores `_ambientTask`.** `new Task(this, this._currentTaskRef, "guest-export")` at L1792 stays per-scheduler. If a composed shape does a re-entrant `_exports[X]` call from inside a running guest, the new task's `parent` will be null (not the ambient outer task). This preserves the current "top-level guest export is not parented to a cross-scope ambient host task" invariant. **Acceptable** — task parenting is a subtask/host-import concept, not a cross-scope guest-export concept. If future round-trip fixtures need re-entrant export parenting, a follow-up (`Task(this, this._currentTaskRef ?? _ambientTask, ...)`) can extend the fix without breaking existing behavior.

3. **`Task.scheduler` still points to the CREATING scheduler.** Task-local operations (`Task.taskReturn`, `Task.taskWait`) go through `this.scheduler` for `postReturnFn` / abort signal wiring. When a consumer-scope `[task-return]` dispatches into the producer's `t`, the `postReturn` (if any) runs against the producer's `postReturnFn`. **Correct** — the task's return processing is anchored to the task, not to the dispatcher.

4. **`waitableSetWait` fallback to `_ambientTask` risks cross-scheduler waitable-set access.** The set-handle lookup at L2148 is per-`this._waitables`; the `_ambientTask` fallback only replaces the `t` local used for `t.taskWait(set)`. If the ambient task belongs to a peer scheduler, its `t.parkedOn = set` slot still gets written correctly (per-Task field). **Acceptable** — waitable-set wait is task-local, not scheduler-local; the current per-scheduler binding was already a soft invariant.

5. **Layer-1 test 3 substring-count assertion is brittle to future refactoring.** Asserting `>= 4` occurrences of `this._currentTaskRef ?? _ambientTask` guards the eight-site rewrite but breaks if a future refactor extracts the pattern into a helper method (e.g. `_currentOrAmbient()`). **Acceptable** — the assertion can be updated in that arc; the intent (uniform fallback across all task-local dispatchers) is what matters.

6. **Prior C-series fences (RF-*, RF2-*) carry forward.** No emit change (RF2-5 held), no fixture change (RF2-6 held), no public API change (RF2-7 held), no Cargo change (RF2-10 held). Fence #RF-4 from C8-runtime-fixup-1 (which RF2-4 relaxed) is again relaxed here — this arc deliberately reblesses 14 snapshots.

7. **Defect #6 could surface after Step 1 lands.** The per-arc cascade pattern (defect #3 → #4 → #5) suggests each fix un-blocks the next symptom. Candidate defect #6 sites: (a) `_bridgeEndpoint`'s cross-memory pump may race with synchronous producer completion (the pump's `await` boundary can queue after the guest returns, dropping the payload); (b) `liftReturn`'s handle-unwrap may see a shape mismatch when the bridged endpoint arrives via `_bridgeEndpoint`'s allocated peer pair (peer-handle discipline vs raw handle); (c) POD-aggregate 12-byte fixture (47-runtime) may trip a `_copyBytes` alignment invariant that 8-byte fixtures don't. **Mitigation**: Fence #RF3-9 CONTINGENT (Un-ignore-if-clean) — Step 2 refuses the un-ignore commit if any of the three round-trips still fails; the design still ships as a clean runtime-fixup for defect #5 alone.

## §8. Verification plan

### Sequenced steps (mirrors fixup-2 §8)

#### Step 1 — Runtime edit + snapshot rebless (atomic)

**Files**: `src/marshal.rs` (JS_P3_SCHEDULER string), plus reblessed `tests/expected/*/*.mjs` (14 files per §6).

**Anchor**: `src/marshal.rs:1158-2327` inside `pub const JS_P3_SCHEDULER: &str = r#"…"#`. Three touch-points per §4.

**Rebless**: `BLESS=1 cargo test --test snapshots` — expect exactly 14 snapshot files to rewrite; then `cargo test --test snapshots` (no BLESS) confirms zero remaining drift.

**Acceptance criteria**:
- `cargo check` green.
- `cargo test --test snapshots` green after rebless.
- `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 14, matching §0 enumeration.
- `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 40 (Fence #RF3-8).
- `git diff main..HEAD -- src/emit/ src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty (Fences #RF3-5, #RF3-6, #RF3-7, #RF3-10).
- `rg -c 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs` >= 4 (Fence #RF3-1).
- `rg -c 'let _ambientTask = null;' src/marshal.rs` == 1 (Fence #RF3-2).
- Local dry-run under Node: `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | rg 'ROUNDTRIP_OK 42'` returns >= 1; same for `composed_async_record_pod_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42,100'` and `composed_async_record_12_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42,100,7'`.

**Commit subject**: `fix(async-c8-runtime-fixup-3): Step 1 — thread ambient guest-export Task across peer schedulers via module-scope _ambientTask + rebless 14 async snapshots`

#### Step 2 — Layer-1 tests + un-ignore-if-clean branch (atomic three-test flip)

**Files**: `src/emit/mod.rs` (four new `p3_c8_runtime_fixup_3_*` tests), `tests/roundtrip.rs` (un-ignore or reword all three).

**BRANCH-A (CLEAN — all three round-trips green under Step 1)**: delete the `#[ignore = "..."]` attributes from all three tests atomically. Optionally trim the pre-attribute POST-VERIFY OUTCOME doc-comment blocks to a compact single-line pointer.

**BRANCH-B (defect #6 surfaced)**: update the `#[ignore]` message on all three tests to cite `C8-runtime-fixup-4 (defect #6, surfaced during C8-runtime-fixup-3's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-3.md §11)`. Preserve `#[ignore]`. Capture the defect #6 stack trace in §11 of THIS design.

**Acceptance criteria**:
- All four `p3_c8_runtime_fixup_3_*` Layer-1 tests pass.
- Mutation check: reverting Step 1's `_ambientTask` insertion causes tests #1, #2, #3 to fail.
- BRANCH-A: `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0; `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`.
- BRANCH-B: `rg 'C8-runtime-fixup-4' tests/roundtrip.rs | wc -l` == 3; `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 3 passed'` (transpile-ok trio passes; round-trip trio ignored).

**Commit subject (BRANCH-A)**: `test(async-c8-runtime-fixup-3): Step 2 — Layer-1 ambient-task tests + un-ignore all three composed-async round-trips atomically`
**Commit subject (BRANCH-B)**: `test(async-c8-runtime-fixup-3): Step 2 — Layer-1 ambient-task tests + reword #[ignore] to cite C8-runtime-fixup-4 (defect #6 surfaced)`

#### Step 3 — Design close-out (this file's §11)

After Steps 1-2 land, run the full verification checklist below and edit this design's §11 placeholder with the actual outcome. If BRANCH-B, capture the defect #6 stack trace verbatim and enumerate at least one candidate root cause with `file:line` citation.

**Commit subject**: `docs(async-c8-runtime-fixup-3): Step 3 — §11 POST-VERIFY OUTCOME (all fences held / defect #6 handoff)`

### Verification checklist (Verify agent discipline)

1. **Runtime edit locked.** `rg -c 'let _ambientTask = null;' src/marshal.rs` == 1; `rg -c 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs` >= 4.
2. **Layer-1 tests pass.** `cargo test --lib p3_c8_runtime_fixup_3_` — 4 pass.
3. **Predecessor arcs preserved.** `cargo test --lib p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_1_ p3_c8_extract_instance_indices_` — 9 pass (3+3+3).
4. **Sync/JSPI snapshot suite green** — 34 non-async fixtures byte-identical.
5. **Async snapshot suite green after rebless.** `cargo test --test snapshots` green.
6. **Full test suite green.** `cargo test`.
7. **BRANCH-A only:** `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`.
8. **Asyncify suite green.** `cargo test --features asyncify`.
9. **Blast-radius bounded.** `git diff --name-only main..HEAD | wc -l` ≤ 19 (design.md + src/marshal.rs + src/emit/mod.rs + tests/roundtrip.rs + 14 snapshots + 1 slack).
10. **Public API untouched.** `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty.

### Un-ignore procedure

Sequential (not concurrent) to keep the commit graph clean:
1. Apply Step 1 (runtime edit + rebless) on branch `phase-c-c8-runtime-fixup-3`.
2. Run BOTH `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored`, `composed_async_record_pod_round_trip -- --ignored`, AND `composed_async_record_12_round_trip -- --ignored`.
3. If ALL THREE emit their `ROUNDTRIP_OK <sentinel>` lines → BRANCH-A → delete `#[ignore]` attributes (Step 2).
4. If ANY fails → capture stderr, take BRANCH-B → reword `#[ignore]` messages, populate §11 with the failing trace, close as "defect #5 fixed / defect #6 handoff".

## §9. Rollback plan

Single-commit revert. Both Step 1 and Step 2 are self-contained and orthogonal to prior C-series arcs.

- **Revert Step 1**: `git revert <step1-sha>` restores `src/marshal.rs` to `e627225`'s `JS_P3_SCHEDULER` and rewinds all 14 snapshots to their pre-arc byte-identical state (`BLESS=1 cargo test --test snapshots` on the reverted tree is a no-op — the revert already reproduces the pre-arc bytes).
- **Revert Step 2 (BRANCH-A only)**: `git revert <step2-sha>` restores the three `#[ignore]` attributes and removes the four Layer-1 tests. Round-trip suite drops back to 3 passing (transpile-ok trio).
- **Revert Step 3**: doc-only; `git revert <step3-sha>` restores the `§11 POST-VERIFY OUTCOME` placeholder.

No database migrations, no wire-format changes, no dependency changes. Rollback is safe at any point.

Fallback if the ambient-task approach itself proves flawed (e.g. an unforeseen concurrent-await interaction): revert to `e627225` and restart from Alt-A (emit-side arrow rewrite) with a corresponding design doc `docs/design-async-phase-c8-runtime-fixup-3-emit-alt.md`.

## §10. Follow-ups spawned

_(Populated by Step 3 after Steps 1-2 land. Placeholder entries anticipate common cascade continuations.)_

- **C8-runtime-fixup-4 (contingent).** Only spawned if defect #6 surfaces. Design template SHOULD adopt the same "un-ignore-if-clean" contingent branch discipline (Fence #RF3-9, continuing the pattern from RF2-9).
- **C8b: wasmtime reference-host cross-check.** Unblocked by this arc's completion of the pure-Node three-round-trip surface; a wasmtime invocation would provide a second execution profile and pin the ambient-task semantics against a reference implementation.
- **Runtime state-machine hardening.** Consider a `#[cfg(debug_assertions)]` runtime check that `_ambientTask` is null on scheduler construction (defensive; would catch a future regression that leaks the ambient across scheduler-registration boundaries).
- **Consolidate task-local dispatch fallback.** Extract `(this._currentTaskRef ?? _ambientTask)` into a helper method `_currentOrAmbient()` (or a getter). ~10-line factoring across the eight sites; defer to prevent scope creep on this arc.
- **`.tool-versions` pin drift reconciliation.** Orthogonal (called out by every prior C-series arc).

## §11. POST-VERIFY OUTCOME

**Landing summary.**
- Step 1 (`faf957f`) — `fix(async-c8-runtime-fixup-3): Step 1 — thread ambient guest-export Task across peer schedulers via module-scope _ambientTask + rebless 14 async snapshots`. 15 files touched: `src/marshal.rs` (+18 additions, -13 deletions in the diff = 31 lines of change; 38 total `[+-]` lines when the shifted rebless expansion is scored) and 14 reblessed snapshots under `tests/expected/`. LoC delta in `src/marshal.rs` measured via `git diff HEAD~2..HEAD~1 -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` = 38 (Fence #RF3-8 allows ≤ 40; held).
- Step 2 (`bb76bbc`) — `test(async-c8-runtime-fixup-3): Step 2 — Layer-1 ambient-task tests + reword #[ignore] to cite C8-runtime-fixup-4 (defect #6 surfaced)`. BRANCH-B taken. 2 files touched: `src/emit/mod.rs` (+4 Layer-1 tests) and `tests/roundtrip.rs` (rewording all three `#[ignore]` messages to cite C8-runtime-fixup-4).
- Step 3 (this commit) — `docs(async-c8-runtime-fixup-3): Step 3 — §11 POST-VERIFY OUTCOME (defect #5 fixed / defect #6 handoff via BRANCH-B)`. Doc-only.
- Total files touched (Steps 1-3): 18 (< 19 slack fence).

**Fences held.**
- RF3-1 (`?? _ambientTask` occurrences ≥ 4): 7 occurrences in `src/marshal.rs`.
- RF3-2 (`let _ambientTask = null;` exactly once): 1.
- RF3-5 (Step 1 empty `src/emit/**`): held for Step 1; Step 2 adds Layer-1 tests only, as explicitly authorized by design §8.
- RF3-6 (Step 1 empty public API/Cargo/fixtures): held.
- RF3-7 (`Cargo.toml` / `Cargo.lock` unchanged): held.
- RF3-8 (`src/marshal.rs` ≤ 40 LoC): held (38).
- RF3-10 (`tests/fixtures/` unchanged): held.

**Fences NOT held (deferred).**
- RF3-9 (Un-ignore-if-clean contingent): NOT held → BRANCH-B taken. All three round-trips still fail (identical defect #6 signature). `#[ignore]` attributes retained; messages reworded to cite C8-runtime-fixup-4.

**Defect #6 stack trace (BRANCH-B).** Verbatim from `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture`:

```
ROUNDTRIP_FAIL exception: Error: task.return in state 2
    at Task.taskReturn         (45-runtime.mjs:850:19)     ← src/marshal.rs:1290-1292 state guard
    at Scheduler.taskReturn    (45-runtime.mjs:1670:11)    ← src/marshal.rs:2118 (post-fixup-3)
    at _bag.[task-return]      (45-runtime.mjs:2023:107)   ← consumer scope bag arrow
    at cons_mod.do_work        (wasm://wasm/cons_mod-9b67f4a6:wasm-function[3]:0xa6)
    at 45-runtime.mjs:2066:23  ← cross-scope trampoline calling _target()
    at 45-runtime.mjs:1369:53  ← callAsyncExport's coreFn(...) call
    at Scheduler._withCurrentTask (45-runtime.mjs:1350:22)
    at Scheduler.callAsyncExport  (45-runtime.mjs:1369:27)
    at _exports.do-work           (45-runtime.mjs:2071:27)
    at tests/roundtrip/run-composed-async-scalar.mjs:80:55
```

The `task.return outside of any task` symptom from defect #5 is GONE — the module-scope `_ambientTask` fallback resolves the ambient outer task on the consumer scheduler. The new symptom is `Task.taskReturn`'s state-guard at `src/marshal.rs:1290-1292` refusing a second transition (`state !== STATE_STARTED && state !== STATE_CANCEL_PENDING` when state is already `STATE_RETURNED`). All three round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) reproduce the identical signature; the diagnostic signal is again sharp (single-file, single-line guard site named by the trace).

**Defect #6 candidate root causes (starter set for C8-runtime-fixup-4).**

1. **Plain-passthrough `produce` bag arrow at emit `src/emit/transpile.rs:4973` bypasses host-import-subtask boundary.** The composed shape emits the cross-scope host-import as `_bag["produce"] = ((_fn) => (..._a) => _fn(..._a))(_instances[3]["produce"]);` (see emitted `45-runtime.mjs:2016`). When the underlying `_instances[3]["produce"]` (async-lifted producer export) synchronously invokes its scope-local `[task-return]` (via `_instances[2]["[task-return]"]` at emitted L1984), the producer's `Scheduler.taskReturn` now resolves — through the new C8-runtime-fixup-3 `?? _ambientTask` fallback — to the OUTER `callAsyncExport` task (still ambient because the plain-passthrough arrow never called `beginHostImportSubtask` / `_withCurrentTask` to establish a subtask boundary). The outer task's state transitions STARTED → RETURNED. Then cons_mod.do_work's OWN `[task-return]` (through `_instances[7]` at emitted L2023) also resolves via `?? _ambientTask` to the same outer task, which is now RETURNED, throwing at `src/marshal.rs:1290-1292`. **Fix candidate:** the from-exports host-import-arrow emitter (surrounding `src/emit/transpile.rs:4973`) MUST detect async-lifted callees and wrap the passthrough in `Scheduler.beginHostImportSubtask` — which creates a per-call subtask, runs `_withCurrentTask(subtask, () => asyncBody())`, and correctly scopes the ambient during the producer's synchronous body so its `[task-return]` targets the subtask, not the outer.

2. **Alternative candidate:** the fault could be scored on the runtime side — the module-scope `_ambientTask` fallback is TOO greedy for host-import re-entries. A `?? _ambientTask` guarded on `this === _lookupScheduler(_schedulers, someOwningInstance)` (some kind of ambient-task ownership tag) would prevent the producer's cross-scope `[task-return]` from stealing the consumer-anchored outer task. **File:line:** `src/marshal.rs:2098-2118` (the eight fallback sites). This is a runtime-only alternative if the emit-side fix at candidate 1 is judged too invasive.

**Sub-lesson (extending fixup-2's).** The C-series defect cascade is now 6 links long (defects #1-#5 landed, #6 identified). Each successive defect has narrower scope but the surfacing pattern remains: each fix unblocks the next symptom's diagnostic signal. Defect #6's diagnosis was immediate (single stack trace, single-line guard, identical signature across all three round-trips) — sharper than defect #5's, which itself was sharper than #4's. The cascade is CONVERGING but has NOT YET reached fixed-point; the defect count grew from 5 (fixup-2's estimate) to 6 (fixup-3's finding). Predicted defect #7: unlikely a runtime issue given the sharpness, more likely a further emit-side arm (e.g. subtask completion → `dropSelf` timing vs. outer task's `returnPromise` await race). BRANCH-B remains the correct posture — the pattern of "ship the necessary fix, hand off to the next arc" preserves atomic revertability.

**Recommended merge posture.** Ship `phase-c-c8-runtime-fixup-3` as-is. Merge to main once verify agent confirms the full-test-suite + asyncify greens. Spawn `C8-runtime-fixup-4` design targeting candidate 1 (emit-side host-import-subtask wrap at `src/emit/transpile.rs:4973`) as the primary approach, with candidate 2 (ownership-tagged runtime fallback) as the fallback if the emit-side fix proves too invasive.

---

### Critical Files for Implementation

- src/marshal.rs
- src/emit/mod.rs
- tests/roundtrip.rs
- tests/expected/46-composed-async-record-pod-runtime/root.mjs
- tests/expected/40-future-scalar/w.mjs
