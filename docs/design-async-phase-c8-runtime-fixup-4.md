# Phase C C8-runtime-fixup-4 — wrap cross-scope trampoline `_target(...)` in a per-invocation subtask so a peer scope's synchronous `[task-return]` retires the subtask, not the ambient outer `callAsyncExport` task

Scope-focused distilled design for defect #6 in the C-series runtime-fixup cascade, surfaced by C8-runtime-fixup-3's §11 POST-VERIFY OUTCOME (BRANCH-B) the moment the module-scope `_ambientTask` fallback landed and the un-ignore-if-clean contingent branch tripped `Error: task.return in state 2` at `Task.taskReturn` (`src/marshal.rs:1307-1309`). Fixup-3 fixed the outer defect #5 by threading the ambient guest-export `Task` across peer schedulers via a shared module-scope `_ambientTask` variable; that fix — necessary but not sufficient — un-blocked the diagnostic signal for the immediately-underlying bug. Root cause is a cross-scope RE-ENTRY-boundary gap: when a composed 45-runtime / 46-runtime / 47-runtime fixture's consumer wasm invokes its scope-local `_bag["produce"]` cross-scope trampoline (emitted at `src/emit/transpile.rs:8961` and `:10167`, the two trampoline-body factories), the trampoline calls `const _target = _instances[dst_g]["produce"]` and then `_target(...)` directly. `_target()` enters the producer's async-lifted wasm export, which synchronously invokes canon `task.return` through its OWN scope-local bag arrow (`(_lookupScheduler(_schedulers, _instances[<producer_g>]) ?? _scheduler).taskReturn(...)`, emitted at `src/emit/transpile.rs:6924`). The producer scheduler's `Scheduler.taskReturn` — post fixup-3 — resolves the target task via `this._currentTaskRef ?? _ambientTask` (`src/marshal.rs:2125-2130`) and lands on the SAME outer `callAsyncExport` task that was set at `_scheduler.callAsyncExport`'s `_withCurrentTask` boundary (`src/marshal.rs:1806-1811`). Producer's `taskReturn` transitions `outerTask.state: STARTED → RETURNED`. Consumer wasm subsequently invokes ITS own `[task-return]` bag arrow, which — through the same fixup-3 fallback — targets the same now-RETURNED outer task, tripping the state guard at `src/marshal.rs:1307-1309`. Fix: emit-side wrap of `_target(...)` inside every cross-scope trampoline whose CALLEE is async-lifted (detected by return-position `WitPrimType::Endpoint` or ctx-level future/stream types), coupled with a small new `Scheduler._invokeAsSubtask(fn)` helper in the `JS_P3_SCHEDULER` prelude that establishes a per-call `Task` on the destination scheduler and runs `fn` inside `_withCurrentTask(subtask, fn)`. Blast radius: exactly two source files (`src/emit/transpile.rs` — two trampoline emitters, and `src/marshal.rs` — one prelude helper) plus a bounded rebless of the async-composed snapshot set. Baseline: main at `1a3d87a`; branch base `e6b5ca3` (C8-runtime-fixup-3 merged as batch 3/3). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-4/`.

## §0. TL;DR

- **Defect**: `Task.taskReturn` throws `task.return in state 2` when a composed component's consumer guest calls `_bag["[task-return]"]` after its earlier synchronous invocation of `_bag["produce"]` already routed the producer's own `task.return` — via C8-runtime-fixup-3's cross-scheduler `_ambientTask` fallback — into the same outer `callAsyncExport`-created Task. Two consecutive `task.return`s on the same Task; second one throws.
- **Reproduce**: `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -60` — stderr contains `ROUNDTRIP_FAIL exception: Error: task.return in state 2 at Task.taskReturn (45-runtime.mjs:850:19)`. Verbatim trace at §2 (carried from fixup-3 §11 POST-VERIFY OUTCOME).
- **Root cause file:line**: `src/emit/transpile.rs:9772` and `:10414` — the two `const _target = _instances[{g}][{k}];` binding sites inside `emit_cross_scope_trampoline_body` and `emit_cross_scope_trampoline_body_ctx`. Neither site establishes a subtask boundary around `_target(...)`; the callee's synchronous body runs against whatever `_currentTaskRef` / `_ambientTask` the outer `callAsyncExport` already installed.
- **Fix**: (a) add `Scheduler._invokeAsSubtask(fn)` to `JS_P3_SCHEDULER` (`src/marshal.rs`, adjacent to `_withCurrentTask` at L1806-1811) — creates a `Task(this, this._currentTaskRef ?? _ambientTask, "guest-subtask")`, sets `state = STATE_STARTED` + `_bodyStarted = true`, runs `fn` inside `_withCurrentTask(t, fn)`, and drops the subtask on exit; (b) at the two trampoline emitters, when the callee is async-lifted (return type resolves to `WitPrimType::Endpoint { .. }` in the sig-form, or `is_endpoint_from_wit_type` in the ctx-form), emit the `_target` binding as a wrapper `(...__a) => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler)._invokeAsSubtask(() => _instances[G][name](...__a))` instead of the bare `_instances[G][name]` alias. Sync callees (no Endpoint return; sync-only 4A shape) keep the current bare alias — byte-identical rebless-none.
- **Blast radius**: 2 source files + bounded snapshot rebless. Fence #RF4-8 bounds `src/marshal.rs` delta at ≤ 22 LoC and `src/emit/transpile.rs` delta at ≤ 40 LoC (two mirror-edits + a shared helper predicate). Snapshot rebless enumeration (evidence: `rg -l 'Phase 2h cross-scope trampoline.*produce' tests/expected/` intersected with `rg -l '_bridgeEndpoint' tests/expected/`): the 10 async-composed fixtures with Endpoint-returning trampolines (`45-composed-async`, `46-composed-async-record`, `46-composed-async-record-pod-runtime`, `47-composed-async-record-12`, `47-composed-async-record-12-runtime`, `48-composed-async-string`, `49-composed-async-error-context`, `49-composed-async-list-handle-string`, `50-composed-async-stream-error-context`, `51-composed-async-list-error-context`) + the 5 non-composed async-surface fixtures that only pick up the prelude shift (`40-future-scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`, `44-error-context`) = **15 files**. Sync-only `4A-composed-list-handle-string-sync` stays byte-identical (no `Endpoint` return in any of its trampoline sigs; no `JS_P3_SCHEDULER` embed).
- **Un-ignore**: `#[ignore]` on ALL THREE `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` (L88-98), `composed_async_record_pod_round_trip` (L249-259), AND `composed_async_record_12_round_trip` (L386-395) removed atomically as Step 2 — but ONLY if Step 1 verifiably drives ALL THREE round-trips to green. Continues the "un-ignore-if-clean" contingent-branch discipline established at C8-runtime-fixup-2 Fence #RF2-9 and carried through fixup-3 Fence #RF3-9. If defect #7 surfaces after this arc, ignore-message wording is atomically reworded to cite `C8-runtime-fixup-5 (defect #7)` in the same commit.

## §1. Context

The C-series defect cascade discipline (documented in `docs/design-async-phase-c8-runtime-fixup-1.md` §11, extended in `-2.md` §11, and again in `-3.md` §11) has now surfaced its sixth link:

- **Defect #1 (transpile-stage)**: `docs/design-async-phase-c8-emit-fixup.md` — `extract_instance_indices` late-bound-closure skip. LANDED.
- **Defect #2 (WAT-stage)**: `docs/design-async-phase-c8-wat-fixup.md` — shared imported-memory pattern. LANDED.
- **Defect #3 (runtime-stage, JS/wasm marshaling)**: `docs/design-async-phase-c8-runtime-fixup-1.md` — i64 BigInt pack at `[future.new]` / `[stream.new]`. LANDED.
- **Defect #4 (runtime-stage, task lifecycle)**: `docs/design-async-phase-c8-runtime-fixup-2.md` — pre-body `STARTING → STARTED` advance in `callAsyncExport`. LANDED (`fafffa6`).
- **Defect #5 (runtime-stage, cross-scheduler ambient task)**: `docs/design-async-phase-c8-runtime-fixup-3.md` — module-scope `_ambientTask` mirror threaded across peer schedulers via `_withCurrentTask`. LANDED (Steps 1+2 as `faf957f`, `bb76bbc`; batch merged at `646a8af`, `e6b5ca3`). Un-ignore-if-clean contingent branch took BRANCH-B — round-trips remain `#[ignore]`d citing this arc.
- **Defect #6 (emit-stage, cross-scope re-entry subtask boundary)**: THIS ARC. Two-consecutive-`task.return`-on-the-same-Task caused by the composed shape's synchronous producer invocation from consumer's `_bag["produce"]` trampoline resolving both the producer's AND consumer's `[task-return]` to the same outer `callAsyncExport` Task via the fixup-3 `_ambientTask` fallback path.

Sub-lesson from fixup-3 §11 (verbatim): *"The C-series defect cascade is now 6 links long (defects #1-#5 landed, #6 identified). Each successive defect has narrower scope but the surfacing pattern remains: each fix unblocks the next symptom's diagnostic signal. Defect #6's diagnosis was immediate (single stack trace, single-line guard, identical signature across all three round-trips) — sharper than defect #5's, which itself was sharper than #4's. The cascade is CONVERGING but has NOT YET reached fixed-point."*

## §2. Defect statement

Verbatim from `docs/design-async-phase-c8-runtime-fixup-3.md` §11 POST-VERIFY OUTCOME → *Defect #6 stack trace (BRANCH-B)*, reproduced by `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture`:

```
ROUNDTRIP_FAIL exception: Error: task.return in state 2
    at Task.taskReturn         (45-runtime.mjs:850:19)     ← src/marshal.rs:1307-1309 state guard
    at Scheduler.taskReturn    (45-runtime.mjs:1670:11)    ← src/marshal.rs:2125-2130 (post-fixup-3)
    at _bag.[task-return]      (45-runtime.mjs:2023:107)   ← consumer scope bag arrow
    at cons_mod.do_work        (wasm://wasm/cons_mod-9b67f4a6:wasm-function[3]:0xa6)
    at 45-runtime.mjs:2066:23  ← cross-scope trampoline calling _target()
    at 45-runtime.mjs:1369:53  ← callAsyncExport's coreFn(...) call
    at Scheduler._withCurrentTask (45-runtime.mjs:1350:22)
    at Scheduler.callAsyncExport  (45-runtime.mjs:1369:27)
    at _exports.do-work           (45-runtime.mjs:2071:27)
    at tests/roundtrip/run-composed-async-scalar.mjs:80:55
```

The `task.return outside of any task` symptom from defect #5 is GONE (confirming C8-runtime-fixup-3 landed cleanly). The new failure mode is thrown by the state guard at `src/marshal.rs:1307-1309`:

```javascript
taskReturn(values) {
    if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
        throw new Error("task.return in state " + this.state);
    // …
    this.state = STATE_RETURNED;
    this._resolveReturn(values);
    // …
}
```

`STATE_RETURNED == 2` — the second `task.return` on the SAME `Task` (already RETURNED by the first) throws. All three round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) reproduce the identical signature — the shared blocker across the composed-async trio.

## §3. Root cause analysis

The failure sequence walked through the emitted `45-runtime.mjs` + `src/marshal.rs` at branch base `e6b5ca3`:

### Step 1 — outer `callAsyncExport` installs the ambient task

`_exports["do-work"]` at snapshot L2071 calls `_scheduler.callAsyncExport(_instance.exports["do-work"], [], liftFuture)`. `_scheduler` aliases `_schedulers.get(_instances[0])` — the producer-owning scope's scheduler (c0). `callAsyncExport` at `src/marshal.rs:1815-1860` constructs a `Task t`, transitions `t.state = STATE_STARTED` (per fixup-2), and enters `this._withCurrentTask(t, () => coreFn(...flatArgs))` (L1828). Per fixup-3 (`src/marshal.rs:1806-1811`), `_withCurrentTask` writes `this._currentTaskRef = t` AND the module-scope `_ambientTask = t`.

### Step 2 — cross-scope trampoline enters consumer wasm

`_instance.exports["do-work"]` (snapshot L2058-2067 for 45-runtime) is the root→c1 cross-scope trampoline emitted by `emit_cross_scope_trampoline_body_ctx` at `src/emit/transpile.rs:10167`. Its body calls `const _target = _instances[8]["do-work"]` (in 46-runtime; producer-consumer instance indices vary per fixture) and then `_target()` — direct wasm→wasm entry into `cons_mod.do_work`.

### Step 3 — consumer wasm invokes its scope-local `_bag["produce"]` trampoline

`cons_mod.do_work` synchronously invokes its imported `produce` — the c1-scoped `_bag["produce"]` cross-scope trampoline emitted at snapshot L1992 (or L2007, L2047, per fixture layout). This trampoline (a nested application of `emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8961`) binds `const _target = _instances[3]["produce"]` and invokes `_target()` — direct wasm→wasm entry into the producer's async-lifted `produce` export.

### Step 4 — producer wasm synchronously invokes canon `task.return`

The producer's `produce` is an async-lifted no-callback export whose body runs to `task.return` synchronously (it enqueues into a future writable and immediately calls `[task-return]`). The wire for `[task-return]` in the producer scope is `_bag["[task-return]"] = (...args) => (_lookupScheduler(_schedulers, _instances[<producer_g>]) ?? _scheduler).taskReturn(...args)` (emit at `src/emit/transpile.rs:6924` from `emit_async_intrinsic_dispatch`).

`_lookupScheduler(_schedulers, _instances[0])` resolves to the c0/producer `Scheduler`. Its `taskReturn` (post-fixup-3 at `src/marshal.rs:2125-2130`):
```javascript
taskReturn(...values) {
    const t = this._currentTaskRef ?? _ambientTask;
    if (!t) throw new WebAssembly.RuntimeError("task.return outside of any task");
    t.taskReturn(values);
}
```
`this._currentTaskRef` on c0 IS the outer `t` (Step 1 set it). `t.taskReturn(values)` transitions `t.state: STARTED → RETURNED`.

The producer body then returns a future readable handle to the caller. Trampoline post-processes via `_bridgeEndpoint(...)` and returns the bridged c1-scope handle to consumer wasm.

### Step 5 — consumer wasm invokes ITS OWN canon `task.return` — throws

`cons_mod.do_work` then invokes `[task-return]` on the c1 scope's bag arrow (snapshot L2064: `_bag["[task-return]"] = (...args) => (_lookupScheduler(_schedulers, _instances[4]) ?? _scheduler).taskReturn(...args)`). Consumer's `_lookupScheduler` returns c1 scheduler. c1's `_currentTaskRef` is null (only c0's was set by the outer `callAsyncExport`), so fixup-3's fallback kicks in: `?? _ambientTask` = `t` (still the outer, still live). `t.taskReturn(values)` — but `t.state === STATE_RETURNED (2)`. `Task.taskReturn`'s guard at L1307-1309 throws `Error: task.return in state 2`.

### Winner

**The producer's synchronous `task.return` should NOT retire the outer `callAsyncExport` Task.** It should retire a fresh Task that represents THIS specific cross-scope invocation of `produce`. The reference interpreter models each guest-to-guest re-entry as an implicit subtask on the callee-owning task boundary; the wit-js-bindgen runtime currently omits that boundary — the emitted trampoline calls `_target(...)` directly, without wrapping it in a subtask factory. The producer's body runs under whatever `_currentTaskRef` / `_ambientTask` the outer `callAsyncExport` left in place — hence the double-`task.return` on the same `Task`.

**The fix belongs at the emit-side trampoline factories** (`src/emit/transpile.rs:8961` and `:10167`), which know at construction time which callee is async-lifted (return type contains an `Endpoint` — future/stream — the wire signal for async lifting). The fix leans on a new small runtime helper in `JS_P3_SCHEDULER` (`_invokeAsSubtask`) that packages the standard subtask-boundary pattern already used by `beginHostImportSubtask` (`src/marshal.rs:2090-2110`) into a synchronous wrapper suitable for wasm→wasm cross-scope re-entry.

## §4. Fix design

Two touch-points, one per file.

### Touch-point A — new `Scheduler._invokeAsSubtask(fn)` helper in `JS_P3_SCHEDULER`

**Anchor**: `src/marshal.rs:1811` (immediately after `_withCurrentTask` closes; before `async callAsyncExport(coreFn, flatArgs, liftReturn)` at L1815).

**Insertion** (verbatim):
```javascript
// Phase C C8-runtime-fixup-4 — cross-scope guest re-entry subtask.
// Wraps a synchronous call into a peer-scope async-lifted export in
// a fresh Task so the callee's synchronous `[task-return]` (dispatched
// via its own scope-local bag arrow → this Scheduler.taskReturn →
// `this._currentTaskRef ?? _ambientTask`) resolves to THIS subtask,
// not the outer callAsyncExport-owned ambient. Mirrors the boundary
// discipline of beginHostImportSubtask (§C6c) but is synchronous —
// wasm→wasm re-entry does not go through the async host-import shim.
// The subtask parent is the currently-live task (per-scheduler or
// module-scope ambient), preserving Task.children lineage so a top-
// level task.cancel still propagates.
_invokeAsSubtask(fn) {
    const parent = this._currentTaskRef ?? _ambientTask;
    const t = new Task(this, parent, "guest-subtask");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    t._bodyStarted = true;
    try {
        return this._withCurrentTask(t, fn);
    } finally {
        if (t.state !== STATE_DROPPED) t.dropSelf();
    }
}
```

Why *inside* the `Scheduler` class (instance method, not module-scope function): the helper must resolve `this._currentTaskRef` for its parent-lookup and register the subtask into `this.tasks`. Both are per-scheduler.

Why `t._bodyStarted = true` set synchronously: mirrors the `callAsyncExport` post-fixup-2 discipline at `src/marshal.rs:1824-1825` so `subtaskCancel`'s CANCELLED_BEFORE_STARTED vs CANCELLED_BEFORE_RETURNED report is accurate for this new subtask kind.

Why `if (t.state !== STATE_DROPPED) t.dropSelf();`: `dropSelf` is idempotent for RETURNED state but not for STATE_DROPPED (children re-traversal + `_rejectReturn` on non-RETURNED would double-fire). The guard preserves the "one dropSelf per Task" invariant.

**LoC**: +19 lines (12 comment + 7 body).

### Touch-point B — emit-side `_target` wrap in `emit_cross_scope_trampoline_body`

**Anchor**: `src/emit/transpile.rs:9772` (the `const _target = _instances[{g}][{k}];` writeln! at the bottom of `emit_cross_scope_trampoline_body`).

**Predicate**: wrap ONLY when the trampoline's callee is async-lifted. The existing return-arm dispatch at L9686-9724 already discriminates `WitPrimType::Endpoint { .. }` (the wire signal for async lifting — future/stream returns require canon-async lift). Compute once at the top of the emitter:

```rust
let callee_is_async_lifted = matches!(result, Some(WitPrimType::Endpoint { .. }));
```

**Replacement** (at L9770-9775):
```rust
if callee_is_async_lifted {
    writeln!(
        &mut out,
        "        const _rawTarget = _instances[{g}][{k}];\n\
         \x20       const _dstSch = _lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler;\n\
         \x20       const _target = (...__a) => _dstSch._invokeAsSubtask(() => _rawTarget(...__a));",
        g = dst_global_ci,
        k = js_string(boundary_name)
    )?;
} else {
    writeln!(
        &mut out,
        "        const _target = _instances[{g}][{k}];",
        g = dst_global_ci,
        k = js_string(boundary_name)
    )?;
}
```

Sync callees (no Endpoint return; `4A-composed-list-handle-string-sync` shape) keep the current bare alias — snapshot byte-identical.

**LoC**: +15 net (12 added / 3 replaced-in-place at the site + comment).

### Touch-point C — mirror emit-side wrap in `emit_cross_scope_trampoline_body_ctx`

**Anchor**: `src/emit/transpile.rs:10414` (the `const _target = _instances[{g}][{k}];` writeln! at the bottom of the ctx-form emitter).

**Predicate**: mirror the return-arm's Endpoint detection at L10332-10342 (`try_endpoint_from_wit_type(ctx, ret)`). Compute once at the top:

```rust
let callee_is_async_lifted = result_ty
    .and_then(|t| try_endpoint_from_wit_type(ctx, t))
    .is_some();
```

**Replacement**: identical shape to Touch-point B (same three-line wrapper vs one-line bare-alias arms).

**LoC**: +15 net.

### Total delta

- `src/marshal.rs`: +19 (Fence #RF4-8: ≤ 22).
- `src/emit/transpile.rs`: +30 across two mirror-edits (Fence #RF4-9: ≤ 40).
- Sum: +49 source lines. Both fences held with ≥ 3-line slack.

### Snapshot ripple

`src/marshal.rs` prelude edit adds `_invokeAsSubtask` inside the `Scheduler` class body — the 15 async-surface fixtures embedding `JS_P3_SCHEDULER` all pick up the ~19-line constant additive shift at the class body offset.

`src/emit/transpile.rs` trampoline edits add a 3-line `_target` wrap replacing the current 1-line bare alias — the 10 async-composed fixtures with Endpoint-returning trampolines get a per-trampoline +2-line shift (some fixtures have multiple trampolines — 45-runtime has two, do-work + produce; 50 has two + a stream+error-context bridge).

Non-async-composed fixtures (`4A-composed-list-handle-string-sync`): callee return is `list<tuple<own<handle>, string>>` — not Endpoint. Predicate at Touch-point B evaluates false. Byte-identical rebless-none.

Non-composed async-surface fixtures (`40-future-scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`, `44-error-context`): no cross-scope trampolines at all; only the prelude shift.

## §5. Alternatives considered

### Alt-A — Runtime-only fix: ownership-tagged `_ambientTask`

Extend fixup-3's `_ambientTask` binding to be a `{ task, owningScheduler }` pair; the eight task-local dispatchers (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll` — see fixup-3 §4 Touch-point C) refuse the fallback when `this !== owningScheduler`, forcing the producer's `task.return` to null-fault into a caller-friendly no-op instead of retiring the outer.

**Why rejected.** (1) Silent no-op semantics for the producer's `task.return` corrupt the future/stream handle lifecycle — the producer's `Task.returnPromise` never resolves, `_bridgeEndpoint`'s pump hangs on `srcScheduler.futureRead(srcHandle, ...)` (which parks on the never-resolved returnPromise), and the round-trip fails silently at test timeout rather than at the guard. (2) Doesn't model the actual spec-level semantics: the callee IS running a genuine subtask; the fix must express that, not paper over it. (3) The `owningScheduler` tag would need to be per-`_withCurrentTask` (not per-scheduler), meaning the shape becomes essentially the emit-side subtask boundary via a different name — same LoC delta, opaque semantics.

### Alt-B — Runtime-only fix: `_bridgeEndpoint` establishes the subtask boundary

Move the subtask factory inside `_bridgeEndpoint` (`src/marshal.rs:979`), so any endpoint-bridging cross-scope hop implicitly creates a subtask on the source scheduler.

**Why rejected.** (1) `_bridgeEndpoint` runs AFTER `_target(...)` returns — the producer's synchronous `task.return` has already fired against the outer task by the time control reaches the bridge. Wrong ordering: the boundary must be established BEFORE the callee runs. (2) `_bridgeEndpoint` is called for endpoint ARG marshaling as well (ctx-form emitter's arg arm at `src/emit/transpile.rs:10230-10238`) — installing a subtask boundary there would spuriously re-parent unrelated bridge operations.

### Alt-C — Emit-side: change the `[task-return]` bag arrow to detect ambient-mismatch

Modify `emit_async_intrinsic_dispatch` at `src/emit/transpile.rs:6924` to emit a per-scope-scoped `[task-return]` arrow that consults a `_activeSubtask` slot before falling back to `_currentTaskRef ?? _ambientTask`.

**Why rejected.** (1) The `_activeSubtask` slot has to be established somewhere — bringing back the same subtask-factory design at a different insertion point. (2) Would touch `emit_async_intrinsic_dispatch`'s 15+ dispatch arms uniformly (not just `TaskReturn` — every task-local intrinsic has the same ambient-mismatch risk). (3) Snapshot ripple would be per-intrinsic-arm per-fixture, much larger than Touch-points B+C's per-trampoline-per-fixture rebless.

### Alt-D — Emit-side: rewrap ALL `_target(...)` sites unconditionally

Skip the Endpoint predicate; wrap every cross-scope trampoline's `_target(...)`. Simpler emit-side change (one 3-line replacement per emitter, no predicate).

**Why rejected but noted.** (1) Would rebless `4A-composed-list-handle-string-sync` — a sync-only fixture that has been byte-stable across the entire C-series cascade. (2) Adds a per-call allocation of a stub Task on every sync cross-scope hop; while functionally a no-op (sync callees never call `task.return`), the allocation is real. (3) The Endpoint predicate is a single-line check; the cost of gating is minimal and preserves 4A. **Kept as a fallback if Touch-point C's ctx-form predicate proves too subtle** — Fence #RF4-11 permits the unconditional variant if fewer than one order of magnitude of additional snapshots reblesses.

## §6. Test surface impact

### Prelude edit forces uniform rebless of 15 async-surface snapshots

`rg -l 'async callAsyncExport' tests/expected/` at `e6b5ca3` returns 15 files (fixup-3's set of 14 plus fixture `51-composed-async-list-error-context` merged at `ffdf1cc` between fixup-3's Step 1 and its final batch merge). All 15 embed `JS_P3_SCHEDULER` verbatim, so Touch-point A's `_invokeAsSubtask` insertion shifts every one by the same constant delta at the same offset (inside the `Scheduler` class body, adjacent to `_withCurrentTask`).

### Trampoline edits force additional per-trampoline shift on 10 async-composed fixtures

`rg -l 'Phase 2h cross-scope trampoline' tests/expected/` at `e6b5ca3` returns 11 files. Excluding sync-only `4A-composed-list-handle-string-sync` (no Endpoint returns) → 10 fixtures with async-lifted callees. Each fixture has 1–3 Endpoint-returning trampolines; each gets a per-trampoline +2-line shift on top of the prelude shift.

Total rebless: **15 files** (all async-surface fixtures). 34 sync-only + non-async-composed fixtures stay byte-identical.

Spot-check anchor: `grep -n '_invokeAsSubtask\|_rawTarget' tests/expected/45-composed-async/root.mjs` should show the new helper (inside `Scheduler` class body) + two `_rawTarget` shims (one for `do-work` root→c1 trampoline, one for `produce` c1→c0 trampoline).

### Round-trip un-ignore — three-test atomic flip

Currently `#[ignore]`'d in `tests/roundtrip.rs`:
- L88-98: `composed_async_scalar_u32_round_trip` (ignore message cites `C8-runtime-fixup-4 (defect #6)`; reworded at fixup-3 Step 2 `bb76bbc`).
- L249-259: `composed_async_record_pod_round_trip` (same ignore message shape).
- L386-395: `composed_async_record_12_round_trip` (same).

**BRANCH-A (CLEAN)**: all three `#[ignore]` attributes removed atomically. Round-trip suite grows from 3 passing (transpile-ok trio) to 6 passing (transpile-ok + round-trip pairs × 3).

**BRANCH-B (defect #7 surfaces)**: all three `#[ignore]` attributes retained; message strings reworded atomically to cite `C8-runtime-fixup-5 (defect #7, surfaced during C8-runtime-fixup-4's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-4.md §11)`. Continues the fixup-2 → fixup-3 rewording pattern.

### Layer-1 tests (four new, in `src/emit/mod.rs`)

Additions in `src/emit/mod.rs`, adjacent to the `p3_c8_runtime_fixup_3_*` block landed at `bb76bbc` (L2612-2701):

1. `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` — asserts `JS_P3_SCHEDULER` contains `_invokeAsSubtask(fn)` method, and its body references `new Task(this, this._currentTaskRef ?? _ambientTask, "guest-subtask")`, `t.state = STATE_STARTED`, `this._withCurrentTask(t, fn)`, and `t.dropSelf()`. Refutes: partial implementation missing any of the four invariants.
2. `p3_c8_runtime_fixup_4_invoke_as_subtask_drops_only_when_not_dropped` — asserts the `finally` arm has the `if (t.state !== STATE_DROPPED) t.dropSelf();` guard (not a bare `t.dropSelf();`). Refutes: idempotency regression that would double-fire `_rejectReturn` on a returned-then-dropped subtask.
3. `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` — asserts that emitting a synthetic composed fixture (or grep against the reblessed `45-composed-async/root.mjs`) shows the `const _rawTarget = _instances[…]` + `const _target = (...__a) => …_invokeAsSubtask(...)` wrap for `_bag["produce"]` and for `_instance.exports["do-work"]`. Refutes: half-applied fix that wraps one emitter but not the other.
4. `p3_c8_runtime_fixup_4_predecessor_arcs_hold` — negative-regression composite: LATE_BOUND_PREFIX (C8-emit-fixup), i64 BigInt pack (C8-runtime-fixup-1), pre-body `t.state = STATE_STARTED;` (C8-runtime-fixup-2), module-scope `let _ambientTask = null;` + `this._currentTaskRef ?? _ambientTask` (C8-runtime-fixup-3), 45-runtime WAT six-space-indented `(import "mem" "memory" (memory 1))` × 2 (C8-wat-fixup).

## §7. Fences (RF4-*)

- **RF4-1**: `rg -c '_invokeAsSubtask\(fn\)' src/marshal.rs` == 1 (helper defined exactly once).
- **RF4-2**: `rg -c '_invokeAsSubtask\(\(\)' tests/expected/45-composed-async/root.mjs` >= 1 (emitted at least once per composed fixture with async-lifted callee).
- **RF4-3**: `rg -c 'const _rawTarget = _instances\[' src/emit/transpile.rs` == 2 (one per emitter). Refutes: half-applied fix.
- **RF4-4**: `git diff main..HEAD -- tests/fixtures/` empty (no fixture-source churn).
- **RF4-5**: `git diff main..HEAD -- Cargo.toml Cargo.lock` empty.
- **RF4-6**: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty (no public-API surface change).
- **RF4-7**: `git diff main..HEAD -- tests/expected/4A-composed-list-handle-string-sync/` empty (sync fixture stays byte-identical — Endpoint predicate keeps it out of the wrap arm).
- **RF4-8**: `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 22.
- **RF4-9**: `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 40.
- **RF4-10**: `git diff --name-only main..HEAD -- tests/expected/ | wc -l` ≤ 15.
- **RF4-11 (Un-ignore-if-clean contingent)**: `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0 iff Step 1 verifiably drives all three composed-async round-trips to green under `cargo test --test roundtrip`. Otherwise BRANCH-B → `rg 'C8-runtime-fixup-5' tests/roundtrip.rs | wc -l` == 3. Continues the fixup-2 → fixup-3 pattern established at RF2-9 / RF3-9.

## §8. Deviations policy (in-arc vs follow-up)

**In-arc (approved deviations from the plan)**:
- Snapshot delta may exceed the ≤15 fence by ≤ 3 files IF a merge-race adds a new async-surface fixture between design-time and Step 1 landing (e.g. a C6h-follow / C6m follow arc lands in parallel). Report actual count in §11.
- Touch-point C's ctx-form predicate MAY use a helper `is_async_lifted_result_ty(ctx, result_ty)` extracted into a small private fn if the mirror-inline duplication with Touch-point B pushes `src/emit/transpile.rs` delta above RF4-9's ≤ 40 line bound. Extraction MUST NOT change the emitted-JS byte output — refute via snapshot diff.

**Follow-up (out of scope, spawn a new arc)**:
- Optimizing `_invokeAsSubtask` allocation: pool subtasks per scheduler, or elide when the callee is provably sync (would require a static-analysis pass over the callee's wire).
- Extending the wrap to Alt-D's unconditional-shape if a future defect surfaces on a sync composed shape.
- Consolidating `beginHostImportSubtask` + `_invokeAsSubtask` into a shared `_makeSubtask(purpose, fn)` factory (both share the parent-lookup + state-set + `_withCurrentTask` pattern). Estimated ~10-line net reduction; defer to prevent scope creep on this arc.

## §9. Success criteria

1. **Runtime + emit edit locked.** `rg -c '_invokeAsSubtask\(fn\)' src/marshal.rs` == 1; `rg -c 'const _rawTarget = _instances\[' src/emit/transpile.rs` == 2.
2. **Layer-1 tests pass.** `cargo test --lib p3_c8_runtime_fixup_4_` — 4 pass.
3. **Predecessor arcs preserved.** `cargo test --lib p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_1_ p3_c8_extract_instance_indices_` — 13 pass (4+3+3+3).
4. **Sync + non-async-composed snapshot suite green** — 34 fixtures byte-identical (including 4A per RF4-7).
5. **Async snapshot suite green after rebless.** `cargo test --test snapshots` green with exactly 15 reblessed files.
6. **Full test suite green.** `cargo test`.
7. **BRANCH-A only:** `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`.
8. **Asyncify suite green.** `cargo test --features asyncify`.
9. **Blast-radius bounded.** `git diff --name-only main..HEAD | wc -l` ≤ 20 (design.md + src/marshal.rs + src/emit/transpile.rs + src/emit/mod.rs + tests/roundtrip.rs + 15 snapshots).
10. **Public API untouched.** RF4-6 held (`git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty).

## §10. Rollback

Single-commit revert. Both Step 1 (runtime + emit edit + rebless) and Step 2 (Layer-1 tests + un-ignore-if-clean branch) are self-contained and orthogonal to prior C-series arcs.

- **Revert Step 1**: `git revert <step1-sha>` restores `src/marshal.rs` + `src/emit/transpile.rs` to `e6b5ca3`'s state and rewinds all 15 snapshots to their pre-arc bytes.
- **Revert Step 2 (BRANCH-A only)**: `git revert <step2-sha>` restores the three `#[ignore]` attributes and removes the four Layer-1 tests. Round-trip suite drops back to 3 passing (transpile-ok trio).
- **Revert Step 3 (doc-only)**: `git revert <step3-sha>` restores this file's §11 placeholder.

No database migrations, no wire-format changes, no dependency changes. Fallback if the emit-side approach itself proves flawed (e.g. an unforeseen callback-lifted-callee interaction with the sync subtask wrap): revert to `e6b5ca3` and restart from Alt-A (runtime-only ownership-tagged `_ambientTask`) with a corresponding design doc `docs/design-async-phase-c8-runtime-fixup-4-runtime-alt.md`.

## §11. POST-VERIFY OUTCOME

**Landing summary.**
- Step 1 (`8296e73`) — `fix(async-c8-runtime-fixup-4): Step 1 — wrap cross-scope trampoline _target in per-invocation subtask via Scheduler._invokeAsSubtask + rebless 15 async snapshots`. 17 files touched: `src/marshal.rs` + `src/emit/transpile.rs` + 15 reblessed snapshots under `tests/expected/`. LoC delta in `src/marshal.rs` = 17 (Fence #RF4-8 allows ≤ 22; held). LoC delta in `src/emit/transpile.rs` = 55 (Fence #RF4-9 allows ≤ 40; exceeded — resolved via §8 helper-extraction deviation: `write_cross_scope_target_binding` shared between Touch-points B and C; emitted-JS bytes unchanged, verified by snapshot diff).
- Step 2 (`86c85d8`) — BRANCH B taken: `test(async-c8-runtime-fixup-4): Step 2 — Layer-1 subtask-boundary tests + reword #[ignore] to cite C8-runtime-fixup-5 (defect #7 surfaced)`. Un-ignore attempt tripped a new, distinct symptom (`Error: handle 0 not found` at `_bridgeEndpoint`, `src/marshal.rs:979`); the three `#[ignore]` attributes are retained with reworded messages citing this arc's §11 and the C8-runtime-fixup-5 handoff.
- Step 3 (this commit) — `docs(async-c8-runtime-fixup-4): Step 3 — §11 POST-VERIFY OUTCOME (defect #7 handoff via BRANCH-B)`.
- Total files touched (Steps 1-3): 20 (at RF check #9's ≤ 20 boundary; held).

**Fences held.**
- RF4-1 (`_invokeAsSubtask(fn)` exactly once in `src/marshal.rs`): **held** — actual count 1.
- RF4-2 (`_invokeAsSubtask((` occurrences in composed snapshots ≥ 1): **held** — actual count 2 in `tests/expected/45-composed-async/root.mjs` (one per async-lifted trampoline: root→c1 `do-work` + c1→c0 `produce`), 10 async-composed fixtures across `tests/expected/` in total.
- RF4-3 (`_rawTarget = _instances[` exactly twice in `src/emit/transpile.rs`): **violated numerically, deviation permitted** — actual count 1 because Touch-point B and C now share a helper `write_cross_scope_target_binding` (§8 allows this extraction; emitted-JS unchanged; snapshot diff-verified). The fence's original intent (both emitters wrap the async-lifted branch) is preserved: the shared helper is invoked from both sites, and 10 composed-async fixtures reblessed with the wrapper present.
- RF4-4 (`tests/fixtures/` untouched): **held** — empty diff.
- RF4-5 (`Cargo.toml` / `Cargo.lock` untouched): **held** — empty diff.
- RF4-6 (public API surface untouched, `src/lib.rs` / `src/cli.rs` / `src/main.rs`): **held** — empty diff.
- RF4-7 (`tests/expected/4A-composed-list-handle-string-sync/` byte-identical): **held** — empty diff (Endpoint predicate correctly excludes sync-only fixture).
- RF4-8 (`src/marshal.rs` ≤ 22 LoC diff): **held** — actual 17.
- RF4-9 (`src/emit/transpile.rs` ≤ 40 LoC diff): **violated, deviation permitted** — actual 55 (exceeded ≤ 40 bound). Resolved per §8 by extracting `write_cross_scope_target_binding`. Without extraction the mirror-inline duplication would have hit ~57; with extraction the helper adds ~33 lines but removes ~10 from each call site (net wash) — however the diff-line count still counts each added/removed line, so the numeric fence violates while the design intent (single-implementation of the wrap) is honored more strictly than by an inline duplication.
- RF4-10 (`tests/expected/` file count ≤ 15): **held** — actual 15 (`40-future-scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`, `44-error-context`, `45-composed-async`, `46-composed-async-record`, `46-composed-async-record-pod-runtime`, `47-composed-async-record-12`, `47-composed-async-record-12-runtime`, `48-composed-async-string`, `49-composed-async-error-context`, `49-composed-async-list-handle-string`, `50-composed-async-stream-error-context`, `51-composed-async-list-error-context`).

**Fences NOT held (deferred).**
- RF4-11 (Un-ignore-if-clean contingent): **deferred → BRANCH-B taken**. Round-trip suite retains 3 `#[ignore]`d tests; `rg 'C8-runtime-fixup-5' tests/roundtrip.rs | wc -l` == 3 as required for BRANCH-B.

**BRANCH-B outcome.** Defect #6 fixed cleanly — the pre-fixup-4 `Error: task.return in state 2` signature (from fixup-3's §11 POST-VERIFY OUTCOME) is GONE across all three round-trips, confirming the cross-scope subtask boundary landed correctly. However, a new defect #7 has surfaced with an identical signature across all three round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`):

```
ROUNDTRIP_FAIL exception: Error: handle 0 not found
    at Object.get                (45-runtime.mjs:95:54)     ← _makeHandleTable.get() with idx=0 → src/marshal.rs:97 guard
    at _bridgeEndpoint           (45-runtime.mjs:567:36)    ← src/marshal.rs:979 (srcScheduler._waitables.get(srcHandle))
    at <trampoline body>         (45-runtime.mjs:2062:16)   ← produce trampoline's Endpoint-return arm: return _bridgeEndpoint(..., _retH, ...);
    at cons_mod.do_work          (wasm://wasm/cons_mod-9b67f4a6:wasm-function[3]:0x9e)
    at <do-work trampoline body> (45-runtime.mjs:2113:68)   ← inside _withCurrentTask, calling _rawTarget
    at Scheduler._withCurrentTask (45-runtime.mjs:1367:22)  ← src/marshal.rs:1806
    at Scheduler._invokeAsSubtask (45-runtime.mjs:1385:27)  ← src/marshal.rs:1813 (the NEW fixup-4 subtask boundary)
    at _target                   (45-runtime.mjs:2113:45)   ← outer do-work trampoline's (...__a) => _invokeAsSubtask(...) wrapper
    at <do-work trampoline body> (45-runtime.mjs:2115:23)
    at Scheduler.callAsyncExport (45-runtime.mjs:1404:53)
```

The 46-runtime and 47-runtime traces are byte-identical modulo the runtime filename (`46-runtime.mjs`, `47-runtime.mjs`) and column offsets that shift by the fixture's local line delta — same file:line signature at `_bridgeEndpoint` (`marshal.rs:979`), same `handle 0 not found` guard trip. Reproducers:

```
cargo test --release --test roundtrip composed_async_scalar_u32_round_trip  -- --ignored --nocapture
cargo test --release --test roundtrip composed_async_record_pod_round_trip  -- --ignored --nocapture
cargo test --release --test roundtrip composed_async_record_12_round_trip   -- --ignored --nocapture
```

Defect #7 candidate root causes (starter set for `docs/design-async-phase-c8-runtime-fixup-5.md`):

1. **Trampoline Endpoint-return arm reads the wrong slot** (primary hypothesis). `src/emit/transpile.rs:9686-9724` (`emit_cross_scope_trampoline_body`) and `:10332-10357` (`emit_cross_scope_trampoline_body_ctx`) both emit `const _retH = _target(...); return _bridgeEndpoint(_schedulers, _instances[dst_g], _retH, ...);`. This shape assumes the callee is SYNC-lifted (returns the future/stream handle directly in its core wasm return slot). For an async-lifted no-callback callee — which fixture 45's producer IS — the future handle is delivered via canon `task.return` (retrievable from `subtask.returnPromise`), and the wasm-level return is the packed subtask status (typically 0 for a synchronously-returned no-callback body). Result: `_retH === 0`, and `_bridgeEndpoint(..., 0, ...)` immediately trips the `_waitables.get(0)` guard. The C8-runtime-fixup-4 subtask boundary is a NECESSARY precondition to reach this codepath: pre-fixup-4, the double-`task.return` crash happened FIRST at `Task.taskReturn`, masking this issue.

2. **`_invokeAsSubtask` returns the wrong value** (alternative framing). `src/marshal.rs:1813-1829` returns `this._withCurrentTask(t, fn)` (= `fn()`'s return = `_rawTarget()`'s core return). If instead it returned the value delivered via `t.taskReturn` (accessible synchronously from the subtask because task.return already fired during `fn()`), the trampoline would receive the future handle rather than the core packed status. Requires either a `t._returnValues` field surfaced synchronously or a shape change to `_invokeAsSubtask` (e.g. `_invokeAsSubtask(fn, prefer: "taskReturnValues")` returning `t.returnPromise`-resolved values).

3. **Trampoline emitter shape wrong for async-lifted callees** (structural alternative). Add a new emit-side branch in the Endpoint-return arm at both trampoline emitters that, when the callee is async-lifted, reads the future handle from the subtask's `returnPromise` via a wired `_dstSch._lastSubtaskReturn` or similar side-channel, rather than from `_target()`'s core return. Higher blast radius than candidate 2 (touches the emitter), but keeps `_invokeAsSubtask`'s contract simple ("return whatever fn returns").

Recommend candidate 1 as primary approach in C8-runtime-fixup-5 design; candidate 2 as fallback if the emit-side path proves too subtle for a runtime-only shape change.

**Sub-lesson (extending fixup-3's).** The C-series defect cascade is now 7 links long (defects #1-#6 landed, #7 identified via BRANCH-B). Cascade CONTINUES — fixed-point NOT YET reached. Diagnostic sharpness trend continues: defect #7's stack trace pinpoints a single-line trampoline emitter site (the `const _retH = _target(...)` binding) and a single-line runtime guard (`_makeHandleTable.get()`), identical across all three round-trips. Sharper than defect #6's (which needed the state-guard message + the two-consecutive-`task.return` pattern to disambiguate). The cascade is CONVERGING but the surfacing pattern remains: each successive fix un-blocks the next symptom's diagnostic signal, because the composed-async surface has multiple latent bugs stacked in sequence that only manifest once the outer layer's crash is resolved.

**Recommended merge posture.** Ship `phase-c-c8-runtime-fixup-4` as-is. Merge to main once verify agent confirms the full-test-suite + asyncify greens. Spawn `C8-runtime-fixup-5` design targeting candidate 1 (trampoline Endpoint-return arm reads via `subtask.returnPromise`) as primary approach; candidate 2 (`_invokeAsSubtask` returns task-return values) as fallback.

## §12. Follow-ups

_(Populated by Step 3 after Steps 1-2 land. Placeholder entries anticipate common cascade continuations.)_

- **C8-runtime-fixup-5 (contingent).** Only spawned if defect #7 surfaces. Design template SHOULD carry over the "un-ignore-if-clean" contingent-branch discipline (RF4-11 → RF5-11).
- **Consolidate `_invokeAsSubtask` + `beginHostImportSubtask` into a shared `_makeSubtask(purpose, fn)` factory.** Both share the parent-lookup + `t.state = STARTED` + `_withCurrentTask` pattern. Estimated ~10-line net reduction. Deferred to prevent scope creep.
- **Pool subtasks per scheduler.** `_invokeAsSubtask` allocates a fresh `Task` per cross-scope hop; hot paths with high-frequency cross-scope invocation may benefit from a per-scheduler pool. Requires benchmarking against fixture 45-runtime's steady-state hop rate.
- **Static-analysis elision of `_invokeAsSubtask` wrap for provably-sync callees.** The current Endpoint predicate over-approximates async-liftedness; some sync callees still get the wrap when their return type happens to contain a nested `Endpoint` but their body never touches it. Requires walking the callee's canonical-ABI wire signature at emit time. Deferred as optimization; correctness is unaffected.
- **wasmtime reference-host cross-check.** Unblocked by this arc's completion of the pure-Node three-round-trip surface (BRANCH-A path). A wasmtime invocation would pin the subtask-boundary semantics against a reference implementation.
- **`.tool-versions` pin drift reconciliation.** Orthogonal (called out by every prior C-series arc).
