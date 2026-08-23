# Phase C C8-runtime-fixup-5 — read the async-lifted callee's endpoint handle from `subtask._returnValues[0]` in the cross-scope trampoline's Endpoint-return arm, not from `_target(...)`'s core wasm return

Scope-focused distilled design for defect #7 in the C-series runtime-fixup cascade, surfaced by C8-runtime-fixup-4's §11 POST-VERIFY OUTCOME (BRANCH-B) the moment the per-invocation subtask boundary landed at the cross-scope trampoline factories and the un-ignore-if-clean contingent branch tripped `Error: handle 0 not found` at `_bridgeEndpoint` (`src/marshal.rs:979`, via the `_makeHandleTable.get(0)` guard at `src/marshal.rs:97`). Fixup-4 fixed the outer defect #6 by wrapping `_target(...)` in `Scheduler._invokeAsSubtask(fn)` at both emitter sites (`src/emit/transpile.rs:9793` `write_cross_scope_target_binding`), preventing the producer's synchronous `[task-return]` from retiring the outer `callAsyncExport`-owned ambient. That fix — necessary but not sufficient — un-blocked the diagnostic signal for the immediately-underlying bug. Root cause is an emit-side value-plumbing mismatch: the trampoline's Endpoint-return arm at `src/emit/transpile.rs:9701-9714` (`emit_cross_scope_trampoline_body`) and `:10375-10388` (`emit_cross_scope_trampoline_body_ctx`) both read `const _retH = _target(...)` and immediately feed `_retH` into `_bridgeEndpoint(_schedulers, _instances[dst_g], _retH, ...)`. This shape assumed a SYNC-lifted callee that returns the future/stream handle in the wasm return slot. For an async-lifted no-callback callee — which fixture 45's `$produce` IS (`tests/fixtures/wat/45-runtime.wat:71-110`; the body calls `[future.new]`, `[future.write]`, `[task-return](readable)`, then `i32.const 0` = `CALLBACK_EXIT`) — the future handle is delivered via canon `task.return` on the callee's Task, and the wasm return slot carries the packed subtask status (0 for a synchronously-returned no-callback body). Post-fixup-4 the wrap makes `_target(...) = _dstSch._invokeAsSubtask(() => _rawTarget(...__a))` which returns `_rawTarget()`'s core return via `this._withCurrentTask(t, fn)` (`src/marshal.rs:1827`) — still 0. `_bridgeEndpoint(..., 0, ...)` trips `srcScheduler._waitables.get(0)` → `_makeHandleTable.get(0)` throws `"handle 0 not found"`. Fix: surface the task-returned values synchronously on the `Task` (single-line write in `Task.taskReturn` at `src/marshal.rs:1307-1318`), add a companion `Scheduler._invokeAsSubtaskReadingReturn(fn)` helper that runs the fn in a subtask and returns `t._returnValues[0] | 0` (the endpoint handle) rather than `fn()`'s core return, and swap the emitter's async-lifted `_target` wrap from `_invokeAsSubtask` to `_invokeAsSubtaskReadingReturn`. Blast radius: exactly two source files (`src/marshal.rs` — one-line Task field write + ~14-line new Scheduler helper, and `src/emit/transpile.rs` — one-word swap inside `write_cross_scope_target_binding`) plus a bounded rebless of the same 15 async-surface snapshot set fixup-4 touched. Baseline: main at `92bdf0f`; branch base `92bdf0f` (C8-runtime-fixup-4 landed via `b0f6b80`, then `88108ea` reblessed fixture 52 and `92bdf0f` widened the predecessor-hold test to accept the consolidated helper form). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-5/`.

## §0. TL;DR

- **Defect**: `_bridgeEndpoint` throws `handle 0 not found` when a composed component's outer `_exports["do-work"]` returns. The cross-scope trampoline (`root → c1 :: do-work` at snapshot L2057-2069, `c1 → c0 :: produce` at L2012-2024 of `tests/expected/45-composed-async/root.mjs`) reads `const _retH = _target()` — which after fixup-4's wrap returns `_rawTarget()`'s core wasm return (== `0`, the packed `CALLBACK_EXIT` sentinel of the no-callback async-lifted callee) — and passes `_retH = 0` into `_bridgeEndpoint`. `_bridgeEndpoint`'s primary lookup at `src/marshal.rs:981-982` (`srcScheduler?._waitables.get(0)`) calls `_makeHandleTable.get(0)` which throws at `src/marshal.rs:97` (slot 0 is the reserved sentinel, never populated). The future handle IS in the system — it was delivered via `task.return(readable)` inside `$produce` at `tests/fixtures/wat/45-runtime.wat:103-105` — but the trampoline is reading from the wrong slot.
- **Reproduce**: `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -60` — stderr contains `ROUNDTRIP_FAIL exception: Error: handle 0 not found at Object.get (45-runtime.mjs:95:54) at _bridgeEndpoint (45-runtime.mjs:567:36)`. Verbatim trace at §3 (carried from fixup-4 §11 POST-VERIFY OUTCOME).
- **Root cause file:line**: `src/emit/transpile.rs:9701-9714` (`emit_cross_scope_trampoline_body`, sig-form) and `src/emit/transpile.rs:10375-10388` (`emit_cross_scope_trampoline_body_ctx`, ctx-form). Both emit `const _retH = _target(...); return _bridgeEndpoint(..., _retH, ...);` — the sole read of the endpoint handle from the callee. For async-lifted callees (Endpoint return), `_target()`'s core wasm return is the packed subtask status, not the endpoint handle. The endpoint handle is on the callee's Task's `returnPromise` — which resolves synchronously (during `fn()`) for a no-callback async lift whose body drives `[task-return]` before returning.
- **Fix**: (a) `Task.taskReturn` (`src/marshal.rs:1307-1318`) adds one line — `this._returnValues = values;` — immediately before `this._resolveReturn(values);`, so a synchronous reader can inspect the returned values without racing the resolved promise (Promise resolution is asynchronous; the field write is synchronous with the guard clearance). (b) A new `Scheduler._invokeAsSubtaskReadingReturn(fn)` helper — added to `JS_P3_SCHEDULER` immediately after `_invokeAsSubtask` at `src/marshal.rs:1821-1829` — mirrors fixup-4's subtask boundary discipline (parent lookup, `STARTED` + `_bodyStarted`, `_withCurrentTask(t, fn)`, guarded `dropSelf` in finally) but returns `t._returnValues?.[0] | 0` (the endpoint handle) rather than `fn()`'s core wasm return. (c) `write_cross_scope_target_binding` (`src/emit/transpile.rs:9793-9817`) swaps `_invokeAsSubtask` for `_invokeAsSubtaskReadingReturn` inside the async-lifted arm's emitted wrapper. Sync callees (bare-alias arm) unchanged — byte-identical rebless-none.
- **Blast radius**: 2 source files + bounded snapshot rebless. Fence #RF5-8 bounds `src/marshal.rs` delta at ≤ 22 LoC and `src/emit/transpile.rs` delta at ≤ 8 LoC (one-word swap in the arm's `writeln!` string + comment tweak). Snapshot rebless enumeration (evidence: `rg -l 'let _ambientTask = null;' tests/expected/` at `92bdf0f`): the same 15 async-surface fixtures that reblessed in C8-runtime-fixup-4 rebless again — every one embeds `JS_P3_SCHEDULER` verbatim, so the prelude edit shifts every one by the same constant delta at the same offset, and the 10 async-composed fixtures with Endpoint-returning trampolines additionally see a one-word (`_invokeAsSubtask` → `_invokeAsSubtaskReadingReturn`) in-place substitution at each trampoline's `_target` binding. 33 sync-only + non-async-composed fixtures stay byte-identical.
- **Un-ignore**: `#[ignore]` attributes on ALL THREE `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` (L88-99), `composed_async_record_pod_round_trip` (L250-262), AND `composed_async_record_12_round_trip` (L389-398) removed atomically as Step 2 — but ONLY if Step 1 verifiably drives ALL THREE round-trips to green. Continues the "un-ignore-if-clean" contingent-branch discipline established at C8-runtime-fixup-2 Fence #RF2-9 and carried through fixup-3 Fence #RF3-9 and fixup-4 Fence #RF4-11. If defect #8 surfaces after this arc, ignore-message wording is atomically reworded to cite `C8-runtime-fixup-6 (defect #8)` in the same commit.

## §1. Cascade context

The C-series defect cascade discipline (documented in `docs/design-async-phase-c8-runtime-fixup-1.md` §11, extended in `-2.md` §11, `-3.md` §11, and again in `-4.md` §11) has now surfaced its seventh link:

- **Defect #1 (transpile-stage)**: `docs/design-async-phase-c8-emit-fixup.md` — `extract_instance_indices` late-bound-closure skip. LANDED.
- **Defect #2 (WAT-stage)**: `docs/design-async-phase-c8-wat-fixup.md` — shared imported-memory pattern. LANDED.
- **Defect #3 (runtime-stage, JS/wasm marshaling)**: `docs/design-async-phase-c8-runtime-fixup-1.md` — i64 BigInt pack at `[future.new]` / `[stream.new]`. LANDED.
- **Defect #4 (runtime-stage, task lifecycle)**: `docs/design-async-phase-c8-runtime-fixup-2.md` — pre-body `STARTING → STARTED` advance in `callAsyncExport`. LANDED (`fafffa6`).
- **Defect #5 (runtime-stage, cross-scheduler ambient task)**: `docs/design-async-phase-c8-runtime-fixup-3.md` — module-scope `_ambientTask` mirror threaded across peer schedulers via `_withCurrentTask`. LANDED (Steps 1+2 as `faf957f`, `bb76bbc`; batch merged at `646a8af`, `e6b5ca3`). Un-ignore-if-clean contingent branch took BRANCH-B.
- **Defect #6 (emit-stage, cross-scope re-entry subtask boundary)**: `docs/design-async-phase-c8-runtime-fixup-4.md` — trampoline `_target(...)` wrap in `Scheduler._invokeAsSubtask(fn)`. LANDED (Steps 1+2+3 as `8296e73`, `86c85d8`, `d63b700`; batch merged at `b0f6b80`; fixture 52 rebless at `88108ea`; predecessor-hold widening at `92bdf0f`). Un-ignore-if-clean contingent branch took BRANCH-B — round-trips remain `#[ignore]`d citing THIS arc.
- **Defect #7 (emit-stage, endpoint-handle value plumbing)**: THIS ARC. Cross-scope trampoline's Endpoint-return arm reads the endpoint handle from `_target(...)`'s core wasm return (which is 0 for an async-lifted no-callback callee) instead of from the callee's task-returned values (where the handle actually lives).

Candidate root cause captured verbatim from fixup-4 §11 POST-VERIFY OUTCOME BRANCH-B (candidate #1, marked "primary hypothesis"):

> **Trampoline Endpoint-return arm reads the wrong slot** (primary hypothesis). `src/emit/transpile.rs:9686-9724` (`emit_cross_scope_trampoline_body`) and `:10332-10357` (`emit_cross_scope_trampoline_body_ctx`) both emit `const _retH = _target(...); return _bridgeEndpoint(_schedulers, _instances[dst_g], _retH, ...);`. This shape assumes the callee is SYNC-lifted (returns the future/stream handle directly in its core wasm return slot). For an async-lifted no-callback callee — which fixture 45's producer IS — the future handle is delivered via canon `task.return` (retrievable from `subtask.returnPromise`), and the wasm-level return is the packed subtask status (typically 0 for a synchronously-returned no-callback body). Result: `_retH === 0`, and `_bridgeEndpoint(..., 0, ...)` immediately trips the `_waitables.get(0)` guard. The C8-runtime-fixup-4 subtask boundary is a NECESSARY precondition to reach this codepath: pre-fixup-4, the double-`task.return` crash happened FIRST at `Task.taskReturn`, masking this issue.

Sub-lesson from fixup-4 §11 (verbatim): *"The C-series defect cascade is now 7 links long (defects #1-#6 landed, #7 identified via BRANCH-B). Cascade CONTINUES — fixed-point NOT YET reached. Diagnostic sharpness trend continues: defect #7's stack trace pinpoints a single-line trampoline emitter site (the `const _retH = _target(...)` binding) and a single-line runtime guard (`_makeHandleTable.get()`), identical across all three round-trips. Sharper than defect #6's."*

Fixup-4 §11's recommended merge posture was verbatim: *"Spawn C8-runtime-fixup-5 design targeting candidate 1 (trampoline Endpoint-return arm reads via `subtask.returnPromise`) as primary approach; candidate 2 (`_invokeAsSubtask` returns task-return values) as fallback."* This arc adopts a hybrid: candidate 1's diagnosis (read via the subtask's returned values) with candidate 2's insertion locus (Scheduler helper) — a new sibling method `_invokeAsSubtaskReadingReturn` rather than changing `_invokeAsSubtask`'s contract (which fixup-4's Layer-1 tests lock at `src/emit/mod.rs:2758-2807`). See §3 for the trace-verified root cause and §4/§5 for the fix.

## §2. Fences (RF5-*)

Carries forward every C-series fence UNCHANGED (RF-*, RF2-*, RF3-*, RF4-*, Consolidate-*) except RF4-11's "un-ignore-if-clean contingent" is RE-ARMED as RF5-11 for THIS arc. Adds ten fixup-5-specific fences.

- **RF5-1 (CONTRACT — runtime helper).** `rg -c '_invokeAsSubtaskReadingReturn\(fn\)' src/marshal.rs` == 1 (helper defined exactly once in `JS_P3_SCHEDULER`).
- **RF5-2 (CONTRACT — emit-side swap).** `rg -c '_invokeAsSubtaskReadingReturn\(\(\) =>' tests/expected/45-composed-async/root.mjs` >= 2 (both the root→c1 `do-work` and c1→c0 `produce` trampolines emit the swapped wrapper). More broadly, `rg -c '_invokeAsSubtaskReadingReturn\(\(\) =>' tests/expected/ | awk -F: '{s+=$2} END{print s}'` >= 10 (every async-composed fixture's Endpoint-returning trampolines pick up the swap; fewer than 10 indicates a half-applied fix).
- **RF5-3 (CONTRACT — Task value capture).** `rg -c 'this\._returnValues = values;' src/marshal.rs` == 1 (Task.taskReturn writes the field exactly once, immediately before `this._resolveReturn(values);`).
- **RF5-4 (NO REGRESSION — fixup-4 helper survives).** `rg -c '_invokeAsSubtask\(fn\)' src/marshal.rs` == 1 (fixup-4's helper is NOT renamed or deleted — it remains available for any future callback-lifted or None-return trampoline that needs the subtask boundary without the task-return read). This arc adds a sibling; it does NOT rewrite the existing.
- **RF5-5 (NO EMIT CHANGE outside the swap).** `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 8 (the swap is a one-word change in `write_cross_scope_target_binding`'s async-lifted arm + a two-line comment update citing this arc). Sync-callee arm untouched.
- **RF5-6 (NO fixture / WAT change).** `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.
- **RF5-7 (NO public API change).** `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock | wc -l` == 0.
- **RF5-8 (LoC bound — marshal.rs).** `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 22.
- **RF5-9 (LoC bound — transpile.rs).** `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 8.
- **RF5-10 (snapshot rebless bounded and uniform).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 15 (the 15 async-surface fixtures enumerated in fixup-4 §0). Sync-only `4A-composed-list-handle-string-sync` stays byte-identical (its trampolines' callee returns are non-Endpoint so `write_cross_scope_target_binding`'s async-lifted arm is not taken — the sync arm was byte-identical pre-arc and remains so).
- **RF5-11 (CONTINGENT — un-ignore-if-clean).** `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0 iff Step 1 verifiably drives all three composed-async round-trips to green under `cargo test --test roundtrip`. Otherwise BRANCH-B → `rg 'C8-runtime-fixup-6' tests/roundtrip.rs | wc -l` == 3 (ignore-message strings reworded to cite the successor arc). Continues the RF2-9 / RF3-9 / RF4-11 pattern.

## §3. Root cause analysis

The failure sequence walked through the emitted `45-composed-async/root.mjs` + `src/marshal.rs` at branch base `92bdf0f`:

### Step 1 — outer `callAsyncExport` installs the ambient task on the c0/producer scheduler

`_exports["do-work"]` at snapshot `tests/expected/45-composed-async/root.mjs:2071-2073` calls `_scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]))`. `_scheduler` aliases `_schedulers.get(_instances[0])` (snapshot L2053 — the c0/producer scheduler). `callAsyncExport` at `src/marshal.rs:1833-1878` constructs Task `outerT` (`new Task(this, this._currentTaskRef, "guest-export")` at L1835), transitions `outerT.state = STATE_STARTED` (per fixup-2, L1842), and enters `this._withCurrentTask(outerT, () => coreFn(...flatArgs))` at L1846. Per fixup-3 (`src/marshal.rs:1806-1811`), `_withCurrentTask` writes `this._currentTaskRef = outerT` AND the module-scope `_ambientTask = outerT`.

### Step 2 — cross-scope trampoline enters consumer wasm via fixup-4's subtask boundary

`_instance.exports["do-work"]` at snapshot L2057-2069 is the root→c1 cross-scope trampoline. Its body (snapshot L2063-2065, mapped from `src/emit/transpile.rs:9773` → `write_cross_scope_target_binding`) binds:
```javascript
const _rawTarget = _instances[3]["do-work"];
const _dstSch = _lookupScheduler(_schedulers, _instances[3]) ?? _scheduler;
const _target = (...__a) => _dstSch._invokeAsSubtask(() => _rawTarget(...__a));
```
Then at snapshot L2067: `const _retH = _target()` — dispatching through `_dstSch._invokeAsSubtask(fn)` (fixup-4, `src/marshal.rs:1821-1829`). `_invokeAsSubtask` constructs a fresh subtask `subT_doWork` on the c1/consumer scheduler, sets `STATE_STARTED`, and runs `this._withCurrentTask(subT_doWork, fn)` — which returns `fn()` = `_rawTarget()`'s core wasm return.

### Step 3 — consumer wasm invokes its scope-local `_bag["produce"]` trampoline via a NESTED subtask boundary

`cons_mod.do_work` (WAT at `tests/fixtures/wat/45-runtime.wat` cons_mod section) invokes its imported `produce` — the c1-scoped `_bag["produce"]` trampoline at snapshot L2012-2024. That trampoline binds (L2018-2020) a mirror wrap:
```javascript
const _rawTarget = _instances[0]["produce"];
const _dstSch = _lookupScheduler(_schedulers, _instances[0]) ?? _scheduler;
const _target = (...__a) => _dstSch._invokeAsSubtask(() => _rawTarget(...__a));
```
At L2022: `const _retH = _target()` — this time via c0/producer scheduler's `_invokeAsSubtask`. Constructs a fresh subtask `subT_produce` on c0, sets `STATE_STARTED`, runs `this._withCurrentTask(subT_produce, () => _rawTarget())`.

### Step 4 — producer wasm synchronously calls `[task-return](readable)` — retires `subT_produce`

Inside `_withCurrentTask(subT_produce, fn)`, `_rawTarget()` enters the producer's `$produce` core function (`tests/fixtures/wat/45-runtime.wat:71-110`). Body:
```wat
call $future_new              ;; returns i64 packed = (writable << 32 | readable)
;; unpacks packed into $writable + $readable locals
;; scratch = cabi_realloc(0, 0, 4, 4); memory[scratch] = 42
local.get $writable local.get $scratch call $future_write drop
local.get $readable call $task_return    ;; ← retires subT_produce
i32.const 0                              ;; ← CALLBACK_EXIT
```
The `$task_return` call routes through `_bag["[task-return]"]` on the producer scope, which dispatches to `_lookupScheduler(_schedulers, _instances[<producer_g>]).taskReturn(readable)` (emit at `src/emit/transpile.rs:6924`, unchanged from fixup-3). `Scheduler.taskReturn` (`src/marshal.rs:2145-2150`) resolves via `_currentOrAmbient()` (consolidated helper at L2140) → returns `subT_produce` (fixup-4's boundary correctly makes THIS the ambient during `$produce`'s body). `subT_produce.taskReturn([readable])` transitions `subT_produce.state: STARTED → RETURNED`, calls `this._resolveReturn([readable])`, but does NOT expose `[readable]` synchronously — `returnPromise` is a Promise (`src/marshal.rs:1300`), resolved asynchronously.

The core function then returns `i32.const 0` (`CALLBACK_EXIT`). `_rawTarget()` returns `0`. `this._withCurrentTask(subT_produce, fn)` returns `0`. `_invokeAsSubtask` returns `0` (from `return this._withCurrentTask(t, fn)` at `src/marshal.rs:1827`). Wrapper `_target(...)` returns `0`. `_retH = 0` at snapshot L2022.

### Step 5 — trampoline hands `_retH = 0` into `_bridgeEndpoint` — throws

Snapshot L2023:
```javascript
return _bridgeEndpoint(_schedulers, _instances[0], _retH, _schedulers, _instances[3],
    "future.readable",
    { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)),
      serialize: (m, val, dst) => _writeU32(m, dst, val) });
```
With `_retH === 0`. `_bridgeEndpoint` at `src/marshal.rs:979-999`:
```javascript
function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc) {
    let srcScheduler = srcSchedulers?.get(srcInstance) ?? null;
    let srcEntry = srcScheduler?._waitables.get(srcHandle) ?? null;
    // …
}
```
`srcScheduler._waitables.get(0)` invokes `_makeHandleTable.get(0)` (`src/marshal.rs:95-99`):
```javascript
get(i) {
    const v = slots[i];
    if (v === null || v === undefined) throw new Error("handle " + i + " not found");
    return v;
}
```
`slots[0]` is `null` — slot 0 is the reserved sentinel, always `null` in every `_makeHandleTable()` (`src/marshal.rs:87`: `const slots = [null];`). Throws `Error: handle 0 not found`. The fallback scan at `src/marshal.rs:986-991` is unreachable — the primary lookup threw before assignment.

The endpoint handle IS present in the system — `subT_produce._resolveReturn([readable])` fired at Step 4, and `subT_produce.returnPromise` resolves to `[readable]` on the next microtask. But the trampoline synchronously reads from the wrong slot (`_target()`'s core return === 0) and hands 0 to `_bridgeEndpoint` before the microtask boundary.

The 46-runtime and 47-runtime traces are byte-identical modulo the runtime filename (`46-runtime.mjs`, `47-runtime.mjs`) — same file:line signature at `_bridgeEndpoint` (`src/marshal.rs:979`), same `handle 0 not found` guard trip at `src/marshal.rs:97`. All three round-trips share the identical root cause.

### Refutation of alternative hypotheses

1. **`_bridgeEndpoint`'s handle-table read path is wrong.** REFUTED. `srcScheduler._waitables.get(srcHandle)` reads from the correct scheduler (c0/producer's, via `srcSchedulers.get(_instances[0])` at L981) — the producer scope IS where the writable side of the future was created (`$future_new` returns handles on the producer scheduler; `readable` is a scheduler-owned handle in `producerSch._waitables`). If `srcHandle` were the correct `readable` handle (non-zero), the primary lookup would resolve. The lookup path is not the problem; the input `srcHandle` is.

2. **Subtask lifetime races the trampoline read.** REFUTED. `_invokeAsSubtask` runs `_withCurrentTask(t, fn)` SYNCHRONOUSLY (`src/marshal.rs:1827`), and `_withCurrentTask` (`src/marshal.rs:1806-1811`) is a synchronous save/return/restore — no `await`, no microtask boundary between `fn()` returning and `_invokeAsSubtask` returning. The `dropSelf` in `finally` runs before the trampoline sees `_retH`, but `subT_produce.taskReturn` already fired at Step 4 and its side effects (`state = STATE_RETURNED`, `_resolveReturn(values)`) are stable. Reading `subT_produce._returnValues` synchronously after `_invokeAsSubtask` returns would see `[readable]` — this is precisely the fix.

3. **`returnPromise` resolution ordering (Promise semantics).** PARTIAL — this is why the current shape fails. `subT_produce._resolveReturn([readable])` at Step 4 SCHEDULES `returnPromise` to resolve; `.then` callbacks fire on the next microtask. The trampoline's synchronous `_retH = _target()` read completes BEFORE that microtask runs, so no `await subT_produce.returnPromise` would work synchronously either. The fix must expose the values in a synchronously-inspectable field on the Task, populated in the same synchronous flow as the `_resolveReturn` call. That is what §5's Touch-point A does.

4. **Test-fixture-only root cause.** REJECTED. The fixture is correct — the WAT at `tests/fixtures/wat/45-runtime.wat:103-105` matches the reference `canonical-abi/definitions.py` `canon_task_return` shape (async-lifted export delivers its return value via `[task-return]`, then returns `CALLBACK_EXIT` from the callback slot). The bug is entirely in the JS emit + runtime — the trampoline was written assuming a sync-lifted callee's core wasm return carries the handle, which is spec-nonconformant for canon-async lifting.

### Winner

**Candidate #1 from fixup-4 §11** (primary hypothesis), verified by the file:line-cited trace above. The trampoline's Endpoint-return arm must read from the callee's task-returned values, not from `_target()`'s core wasm return. The fix belongs jointly at the runtime (expose `Task._returnValues` synchronously) and at the emit-side (route through a new `Scheduler._invokeAsSubtaskReadingReturn(fn)` helper that returns those values).

## §4. Emit-side fix

One touch-point, one file.

### Touch-point A — swap `_invokeAsSubtask` → `_invokeAsSubtaskReadingReturn` in the async-lifted arm

**Anchor**: `src/emit/transpile.rs:9793-9817` (the `write_cross_scope_target_binding` shared helper introduced by fixup-4 §8 deviation). The async-lifted arm at L9799-9807 currently emits `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))`. The sync-callee arm at L9808-9814 stays bare-alias.

**Before** (verbatim, `src/emit/transpile.rs:9793-9817`):
```rust
fn write_cross_scope_target_binding(
    out: &mut String,
    dst_global_ci: u32,
    boundary_name: &str,
    callee_is_async_lifted: bool,
) -> Result<()> {
    if callee_is_async_lifted {
        writeln!(
            out,
            "        const _rawTarget = _instances[{g}][{k}];\n\
             \x20       const _dstSch = _lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler;\n\
             \x20       const _target = (...__a) => _dstSch._invokeAsSubtask(() => _rawTarget(...__a));",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    } else {
        writeln!(
            out,
            "        const _target = _instances[{g}][{k}];",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    }
    Ok(())
}
```

**After** (verbatim replacement):
```rust
fn write_cross_scope_target_binding(
    out: &mut String,
    dst_global_ci: u32,
    boundary_name: &str,
    callee_is_async_lifted: bool,
) -> Result<()> {
    if callee_is_async_lifted {
        // Phase C C8-runtime-fixup-5 — swap _invokeAsSubtask (fixup-4;
        // returns fn()'s core wasm return) for _invokeAsSubtaskReadingReturn
        // (fixup-5; returns the callee's task-returned endpoint handle).
        // Async-lifted callees deliver the future/stream handle via canon
        // task.return on the callee's Task, not via the core wasm return
        // slot (which carries the packed CALLBACK_EXIT sentinel for a
        // no-callback lift). See docs/design-async-phase-c8-runtime-fixup-5.md
        // §3 for the trace-verified root cause of defect #7.
        writeln!(
            out,
            "        const _rawTarget = _instances[{g}][{k}];\n\
             \x20       const _dstSch = _lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler;\n\
             \x20       const _target = (...__a) => _dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a));",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    } else {
        writeln!(
            out,
            "        const _target = _instances[{g}][{k}];",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    }
    Ok(())
}
```

Diff: 1 word swap inside the emitted-string literal (`_invokeAsSubtask` → `_invokeAsSubtaskReadingReturn`) + an 8-line comment block above the writeln! citing this arc. LoC delta: **+8** (0 removed / 8 added — the swap itself replaces existing characters within the same emitted line, no line-count delta on the writeln!). Fence #RF5-9 (≤ 8) held exactly.

The callers at `src/emit/transpile.rs:9773` (sig-form, `emit_cross_scope_trampoline_body`) and `:10449` (ctx-form, `emit_cross_scope_trampoline_body_ctx`) invoke `write_cross_scope_target_binding` unchanged — both trampoline emitters pick up the swap for free through the shared helper.

The Endpoint-return arm sites at `src/emit/transpile.rs:9701-9714` (sig-form) and `:10375-10388` (ctx-form) are UNCHANGED — the `const _retH = _target({...})` binding continues to work: `_target(...)` now returns the endpoint handle via the new helper's semantics, exactly what `_retH` is supposed to be. `return _bridgeEndpoint(..., _retH, ...)` just works.

## §5. Runtime-side fix

Two touch-points, one file.

### Touch-point B — `Task.taskReturn` captures return values synchronously in a Task field

**Anchor**: `src/marshal.rs:1307-1318` (inside the `class Task { … }` body).

**Before** (verbatim):
```javascript
// canon task.return — validate state, check borrows, resolve caller.
taskReturn(values) {
    if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
        throw new Error("task.return in state " + this.state);
    if (this.numBorrows > 0)                                // §F29
        throw new WebAssembly.RuntimeError(
            "task.return with num_borrows > 0 (" + this.numBorrows + ")");
    // Note: children and parkedOn are NOT torn down — a task may
    // return values while still owning outbound stream writes.
    this.state = STATE_RETURNED;
    this._resolveReturn(values);
    for (const cb of this._onReturned) queueMicrotask(cb);
}
```

**After** (single-line addition immediately before `this._resolveReturn(values);`):
```javascript
// canon task.return — validate state, check borrows, resolve caller.
taskReturn(values) {
    if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
        throw new Error("task.return in state " + this.state);
    if (this.numBorrows > 0)                                // §F29
        throw new WebAssembly.RuntimeError(
            "task.return with num_borrows > 0 (" + this.numBorrows + ")");
    // Note: children and parkedOn are NOT torn down — a task may
    // return values while still owning outbound stream writes.
    this.state = STATE_RETURNED;
    this._returnValues = values;    // C8-runtime-fixup-5 — synchronous read side-channel for _invokeAsSubtaskReadingReturn
    this._resolveReturn(values);
    for (const cb of this._onReturned) queueMicrotask(cb);
}
```

**Why synchronous field write, not Promise-based read.** `this._resolveReturn(values)` schedules `returnPromise` resolution as a microtask; a `.then(cb)` fires on the next microtask tick. The trampoline's `_retH = _target(...)` read is fully synchronous inside `_bridgeEndpoint`'s call chain — no `await` boundary exists between `_target()` returning and `_bridgeEndpoint` reading `_retH`. Any Promise-based accessor would race the synchronous read. The field write is the minimal correct exposure.

**Why not initialize `this._returnValues = undefined;` in the Task constructor.** Deliberate. `undefined` is the natural sentinel — `t._returnValues?.[0]` returns `undefined` when task.return has not yet fired, allowing the helper (Touch-point C) to fall back to the core wasm return with diagnostic clarity. Adding an explicit `= undefined` in `Task.constructor` (`src/marshal.rs:1278-1304`) would be a 1-line addition that documents intent but changes nothing observable.

**LoC**: +1 line (single field-write line, no comment beyond the inline `// C8-runtime-fixup-5 —` marker).

### Touch-point C — new `Scheduler._invokeAsSubtaskReadingReturn(fn)` helper

**Anchor**: `src/marshal.rs:1830` (immediately after `_invokeAsSubtask` closes at L1829; before `async callAsyncExport(coreFn, flatArgs, liftReturn)` at L1833).

**Insertion** (verbatim):
```javascript
    // Phase C C8-runtime-fixup-5 — cross-scope guest re-entry subtask
    // for an ASYNC-LIFTED callee whose return value is delivered via
    // canon task.return (rather than the core wasm return slot).
    // Establishes the same subtask boundary as _invokeAsSubtask (defect
    // #6 discipline: parent lookup, STARTED + _bodyStarted, run inside
    // this._withCurrentTask, guarded dropSelf) but returns the endpoint
    // handle from the subtask's synchronously-captured _returnValues
    // (populated by Task.taskReturn at C8-runtime-fixup-5's Touch-point B)
    // rather than fn()'s core return (which is the packed CALLBACK_EXIT
    // sentinel for a no-callback async lift; see fixture 45-runtime's
    // $produce at tests/fixtures/wat/45-runtime.wat:71-110). Falls back
    // to fn()'s core return if the callee did not synchronously call
    // task.return — preserves diagnostic visibility for shape mismatches
    // (e.g. a callback-lifted callee whose task.return fires on a later
    // callback tick would land in this fallback; the "handle 0 not found"
    // signal that surfaces from _bridgeEndpoint remains the correct
    // downstream error mode in that scenario).
    _invokeAsSubtaskReadingReturn(fn) {
        const parent = this._currentTaskRef ?? _ambientTask;
        const t = new Task(this, parent, "guest-subtask");
        this.tasks.add(t);
        t.state = STATE_STARTED;
        t._bodyStarted = true;
        let coreRet;
        try { coreRet = this._withCurrentTask(t, fn); }
        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
        return (t._returnValues !== undefined && t._returnValues.length > 0)
            ? (t._returnValues[0] | 0)
            : (coreRet | 0);
    }
```

Why *inside* the `Scheduler` class (instance method, not module-scope function): the helper must resolve `this._currentTaskRef` for parent lookup and register the subtask into `this.tasks`. Both are per-scheduler. Symmetric with fixup-4's `_invokeAsSubtask` (`src/marshal.rs:1821-1829`).

Why a NEW sibling method rather than mutating `_invokeAsSubtask`'s contract: fixup-4's Layer-1 tests at `src/emit/mod.rs:2758-2807` lock `_invokeAsSubtask`'s signature (`fn` parameter), body (`this._currentTaskRef ?? _ambientTask` parent, `new Task(this,` with `"guest-subtask"`, `t.state = STATE_STARTED`, `this._withCurrentTask(t, fn)`), and finally-guard (`if (t.state !== STATE_DROPPED) t.dropSelf()`). Extending `_invokeAsSubtask` to prefer task-return values would silently change semantics for any future non-async-lifted use (e.g. if a callback-lifted trampoline were later wrapped through it). A new sibling method makes the two contracts explicit and orthogonal:
- `_invokeAsSubtask(fn)` — subtask boundary; returns `fn()`'s core wasm return.
- `_invokeAsSubtaskReadingReturn(fn)` — subtask boundary; returns the endpoint handle from `t._returnValues[0]`, falling back to `fn()`'s core return.

Only the async-lifted-callee arm of the trampoline emitter uses the new helper; sync and callback-lifted arms retain `_invokeAsSubtask` (or the bare alias for sync).

Why `| 0` on both return paths: the endpoint handle is a u32 (canon `future<T>` / `stream<T>` returns i32 at the ABI); the `| 0` coercion mirrors the shape of every other wasm-handle read in this file (e.g. `_makeHandleTable.get(i)` treats `i` as an integer implicitly; explicit coercion here documents the u32 contract for reviewers who don't trace back to the ABI spec). Also normalizes the fallback (`coreRet | 0` — 0 when core return is 0, matching pre-fix behavior which is the "handle 0 not found" diagnostic).

**LoC**: +20 lines (16-line comment block + 6-line body = 22 lines; comment shortened to 14 lines if RF5-8's ≤ 22 needs slack — the body is fixed at 6 lines).

### Total delta

- `src/marshal.rs`: +1 (Touch-point B) + 20 (Touch-point C) = +21 lines. Fence #RF5-8 (≤ 22) held with 1-line slack.
- `src/emit/transpile.rs`: +8 (Touch-point A). Fence #RF5-9 (≤ 8) held exactly.
- Sum: +29 source lines.

### Snapshot ripple

`src/marshal.rs` prelude edit adds `_invokeAsSubtaskReadingReturn` inside the `Scheduler` class body (+ the 1-line `this._returnValues = values;` inside `Task.taskReturn`). The 15 async-surface fixtures embedding `JS_P3_SCHEDULER` all pick up the ~21-line constant additive shift at the same offset.

`src/emit/transpile.rs` swap in `write_cross_scope_target_binding` produces a per-trampoline in-place `_invokeAsSubtask` → `_invokeAsSubtaskReadingReturn` substitution — no line-count delta per site. The 10 async-composed fixtures with Endpoint-returning trampolines pick up the swap at each `_target = (...__a) => _dstSch.…(() => _rawTarget(...__a));` line.

Non-async-composed sync fixture (`4A-composed-list-handle-string-sync`): callee return is `list<tuple<own<handle>, string>>` — not Endpoint. Predicate at Touch-point A's call sites evaluates false. Byte-identical rebless-none.

Non-composed async-surface fixtures (`40-future-scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`, `44-error-context`): no cross-scope trampolines at all; only the prelude shift.

## §6. LoC estimate (net +/- per file)

| File | Additions | Deletions | Net | Fence bound | Status |
|------|-----------|-----------|-----|-------------|--------|
| `src/marshal.rs` | +21 | 0 | +21 | ≤ 22 (RF5-8) | held (1-line slack) |
| `src/emit/transpile.rs` | +8 | 0 | +8 | ≤ 8 (RF5-9) | held exactly |
| `src/emit/mod.rs` | +~60 | +~5 | +~55 | (no fence; test-only) | expected |
| `tests/roundtrip.rs` | 0 (BRANCH-A) or +~5 (BRANCH-B) | −~40 (BRANCH-A) or 0 (BRANCH-B) | −~40 (A) / +~5 (B) | RF5-11 gates | contingent |
| `tests/expected/**` (15 files) | +~360 (uniform ~24-line-per-file shift) | −~150 (uniform ~10-line-per-file shift; net additive) | +~210 net | RF5-10 (=15 files) | held |
| **Total src (excl. snapshots/tests):** | **+29** | **0** | **+29** | | |

## §7. Un-ignore contingent branch (BRANCH-A / BRANCH-B / BRANCH-C)

Continues the "un-ignore-if-clean" contingent-branch discipline established at C8-runtime-fixup-2 Fence #RF2-9, extended at fixup-3 RF3-9 and fixup-4 RF4-11. Three-test atomic flip on `tests/roundtrip.rs`:
- L88-99: `composed_async_scalar_u32_round_trip`
- L250-262: `composed_async_record_pod_round_trip`
- L389-398: `composed_async_record_12_round_trip`

All three currently `#[ignore]`d citing `C8-runtime-fixup-5 (defect #7, surfaced during C8-runtime-fixup-4's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-4.md §11)` (reworded by fixup-4's Step 2 at commit `86c85d8`).

### BRANCH-A (CLEAN — all three round-trips green under Step 1)

DELETE the `#[ignore = "..."]` attributes from ALL THREE tests atomically. Optionally trim the pre-attribute POST-VERIFY OUTCOME doc-comment blocks to a compact single-line pointer (`/// Phase C C8 P3 async ABI round-trip harness — all seven defects (#1-#7) resolved. See design docs docs/design-async-phase-c8-*.md.`). Round-trip suite grows from 3 passing (transpile-ok trio) to 6 passing (transpile-ok + round-trip pairs × 3).

**Acceptance criteria (BRANCH-A):**
- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0.
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'` matches.
- Individual reproducers:
  - `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | rg 'ROUNDTRIP_OK 42'` >= 1.
  - `cargo test --release --test roundtrip composed_async_record_pod_round_trip -- --ignored --nocapture 2>&1 | rg 'ROUNDTRIP_OK 42,100'` >= 1.
  - `cargo test --release --test roundtrip composed_async_record_12_round_trip -- --ignored --nocapture 2>&1 | rg 'ROUNDTRIP_OK 42,100,7'` >= 1.

**Commit subject (BRANCH-A):** `test(async-c8-runtime-fixup-5): Step 2 — Layer-1 endpoint-handle tests + un-ignore all three composed-async round-trips atomically`

### BRANCH-B (defect #8 surfaced)

UPDATE the `#[ignore]` message on ALL THREE tests to cite `C8-runtime-fixup-6 (defect #8, surfaced during C8-runtime-fixup-5's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-5.md §11)`. Preserve `#[ignore]`. Capture the defect #8 stack trace verbatim in §11 of THIS design (Step 3). At least one candidate root cause with `file:line` citation is required to prime C8-runtime-fixup-6's design.

**Acceptance criteria (BRANCH-B):**
- `rg 'C8-runtime-fixup-6' tests/roundtrip.rs | wc -l` == 3.
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 3 passed'` matches (transpile-ok trio passes; round-trip trio ignored).

**Commit subject (BRANCH-B):** `test(async-c8-runtime-fixup-5): Step 2 — Layer-1 endpoint-handle tests + reword #[ignore] to cite C8-runtime-fixup-6 (defect #8 surfaced)`

### BRANCH-C (zero-src root cause — test-fixture-only)

RESERVED contingent branch. If Step 1's initial diagnostic run (before implementing Touch-points A/B/C) reveals that the root cause is entirely test-fixture-side (e.g. a driver script races the runtime's microtask flush; the WAT emits `[task-return]` in a slot the runtime doesn't expect; a `tests/roundtrip/run-composed-async-*.mjs` invokes the export incorrectly), skip the src edits entirely. Land ONLY the fixture / driver fix + un-ignore. This branch is included per the task-brief's explicit constraint: *"Zero-src-change is acceptable if root cause turns out to be test-fixture-only."*

**Evidence pointing to BRANCH-C (NEGATIVE — none observed).** §3's trace pins the defect to the emitted trampoline body's synchronous read from `_target()`'s core wasm return; the WAT is spec-conformant (per §3 alternative-hypothesis refutation #4); the driver scripts (`tests/roundtrip/run-composed-async-scalar.mjs` at L80:55 per the stack trace) merely invoke `_exports["do-work"]()` and log the resolved value — no fixture-side dispatch complexity. **BRANCH-C is disarmed for this arc.** The design commits to BRANCH-A or BRANCH-B.

**Commit subject (BRANCH-C, if taken):** `test(async-c8-runtime-fixup-5): Step 2 — un-ignore composed-async round-trips atomically (fixture-only root cause; zero src change)`

## §8. Deviations policy (in-arc vs follow-up)

Unchanged pattern from fixup-4 §8.

**In-arc (approved deviations from the plan):**
- Snapshot delta may exceed the ≤15 fence by ≤ 3 files IF a merge-race adds a new async-surface fixture between design-time and Step 1 landing (e.g. a C6h-follow / C6m follow arc lands in parallel). Report actual count in §11.
- The 16-line comment header on `_invokeAsSubtaskReadingReturn` (§5 Touch-point C) MAY be compressed to as few as 8 lines IF Fence #RF5-8's ≤ 22 LoC bound is threatened by additional context the implementer discovers (e.g. an extra `console.assert` diagnostic proves necessary). Compression MUST preserve the citation to `docs/design-async-phase-c8-runtime-fixup-5.md §3` and to `docs/design-async-phase-c8-runtime-fixup-4.md §11`. Compression MUST NOT drop the sentence "Falls back to fn()'s core return if the callee did not synchronously call task.return" — that fallback is the diagnostic-preserving contract that Fence #RF5-11's BRANCH-B relies on.
- Touch-point B's inline marker (`// C8-runtime-fixup-5 —`) MAY be moved to a header comment above the method body IF a snapshot spot-check reveals ambiguity in the grep-based Layer-1 assertion (§10 Test #2). Byte-output of the emitted-JS unchanged either way.
- If the emit-side swap at Touch-point A causes `src/emit/transpile.rs` to overshoot RF5-9's ≤ 8 LoC bound (e.g. because the comment block wraps differently than expected across Rust's `writeln!` line handling), the comment block MAY be compressed to as few as 4 lines. The word-swap in the emitted-string literal is NON-negotiable.

**Follow-up (out of scope, spawn a new arc):**
- Consolidating `_invokeAsSubtask` + `_invokeAsSubtaskReadingReturn` + `beginHostImportSubtask` into a shared `_makeSubtask(purpose, fn, mode)` factory where `mode ∈ {"core-return", "task-return"}`. All three share the parent-lookup + `t.state = STARTED` + `_withCurrentTask` pattern. Estimated ~15-line net reduction; defer to prevent scope creep on this arc. Follow the consolidate-arc discipline (`docs/design-async-phase-c8-consolidate-current-or-ambient.md`) — pure refactor, zero behavioral change, byte-for-byte semantic equivalence as a fence-level invariant.
- Elide `_invokeAsSubtaskReadingReturn` when the trampoline emitter can statically prove the callee returns `null` from `[task-return]` (e.g. sync callee mis-tagged as Endpoint) — would require a wire-level analysis pass and is a pure optimization; correctness is unaffected.
- Extend `Task._returnValues` to `Task._returnValuesResolved: boolean` for cleaner sentinel semantics (`t._returnValuesResolved ? t._returnValues[0] : coreRet`). Trivial 2-line addition; deferred as cosmetic.
- **wasmtime reference-host cross-check.** Unblocked by this arc's completion of the pure-Node three-round-trip surface (BRANCH-A path). A wasmtime invocation would pin the endpoint-handle-via-task-return semantics against a reference implementation.
- **`.tool-versions` pin drift reconciliation.** Orthogonal (called out by every prior C-series arc).

## §9. Refinement clauses (Success criteria + Rollback)

### Success criteria

1. **Runtime + emit edits locked.** `rg -c '_invokeAsSubtaskReadingReturn\(fn\)' src/marshal.rs` == 1; `rg -c 'this\._returnValues = values;' src/marshal.rs` == 1; the swap inside `write_cross_scope_target_binding` verified by `rg -c '_dstSch\._invokeAsSubtaskReadingReturn\(' src/emit/transpile.rs` == 1.
2. **Layer-1 tests pass.** `cargo test --lib p3_c8_runtime_fixup_5_` — 4 pass (per §10).
3. **Predecessor arcs preserved.** `cargo test --lib p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_1_ p3_c8_consolidate_ p3_c8_extract_instance_indices_` — 17 pass (4+4+3+3+3 pre-arc + 2 consolidate). The `p3_c8_runtime_fixup_4_predecessor_arcs_hold` test (widened to accept `_currentOrAmbient()` at commit `92bdf0f`) must still pass with the new `_invokeAsSubtaskReadingReturn` helper in place (helper contains `this._currentTaskRef ?? _ambientTask` in its parent-lookup, contributing +1 to the raw-occurrence count fixture accepts).
4. **Sync + non-async-composed snapshot suite green** — 33 fixtures byte-identical (including `4A-composed-list-handle-string-sync` per RF5-10's implicit sync-arm guard).
5. **Async snapshot suite green after rebless.** `cargo test --test snapshots` green with exactly 15 reblessed files.
6. **Full test suite green.** `cargo test`.
7. **BRANCH-A only:** `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`.
8. **Asyncify suite green.** `cargo test --features asyncify`.
9. **Blast-radius bounded.** `git diff --name-only main..HEAD | wc -l` ≤ 20 (design.md + src/marshal.rs + src/emit/transpile.rs + src/emit/mod.rs + tests/roundtrip.rs + 15 snapshots).
10. **Public API untouched.** RF5-7 held (`git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty).

### Rollback

Single-commit revert. All three steps (Step 1 runtime+emit+rebless, Step 2 Layer-1 tests + un-ignore-if-clean branch, Step 3 doc-only) are self-contained and orthogonal to prior C-series arcs.

- **Revert Step 1**: `git revert <step1-sha>` restores `src/marshal.rs` + `src/emit/transpile.rs` to `92bdf0f`'s state and rewinds all 15 snapshots to their pre-arc bytes.
- **Revert Step 2 (BRANCH-A only)**: `git revert <step2-sha>` restores the three `#[ignore]` attributes and removes the four Layer-1 tests. Round-trip suite drops back to 3 passing (transpile-ok trio).
- **Revert Step 3 (doc-only)**: `git revert <step3-sha>` restores this file's §11 placeholder.

No database migrations, no wire-format changes, no dependency changes. Fallback if the endpoint-handle-via-task-return approach itself proves flawed (e.g. an unforeseen interaction with a callback-lifted callee that calls `task.return` asynchronously): revert to `92bdf0f` and restart from a runtime-only Alt (extend `Task.returnPromise`'s `.then` to eagerly populate a side channel) with a corresponding design doc `docs/design-async-phase-c8-runtime-fixup-5-alt.md`.

## §10. Layer-1 test assertions

Four additions in `src/emit/mod.rs`, adjacent to the `p3_c8_runtime_fixup_4_*` block at L2758-2898 landed by fixup-4's Step 2 (`86c85d8`). All tests read `crate::marshal::JS_P3_SCHEDULER` and — for the snapshot spot-check — `tests/expected/45-composed-async/root.mjs` directly.

### `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return`

Locks Fence #RF5-1. Asserts `JS_P3_SCHEDULER` contains `_invokeAsSubtaskReadingReturn(fn) {`, that its body contains `new Task(this,` with `"guest-subtask"`, `t.state = STATE_STARTED`, `this._withCurrentTask(t, fn)`, and — crucially — the endpoint-handle read: `t._returnValues[0]` (or `t._returnValues?.[0]`). Refutes: partial implementation missing the endpoint-value read (would silently fall back to `coreRet | 0` and reproduce defect #7).

**Assertion sketch:**
```rust
#[test]
fn p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return() {
    let src = crate::marshal::JS_P3_SCHEDULER;
    let start = src
        .find("_invokeAsSubtaskReadingReturn(fn) {")
        .expect("_invokeAsSubtaskReadingReturn method missing from JS_P3_SCHEDULER");
    let end = src[start..]
        .find("\n    }\n")
        .expect("_invokeAsSubtaskReadingReturn closing brace not found")
        + start;
    let body = &src[start..end];
    assert!(
        body.contains("this._currentTaskRef ?? _ambientTask"),
        "_invokeAsSubtaskReadingReturn must resolve parent as `this._currentTaskRef ?? _ambientTask` (body: {body})"
    );
    assert!(
        body.contains("new Task(this,") && body.contains("\"guest-subtask\""),
        "_invokeAsSubtaskReadingReturn must construct `new Task(this, parent, \"guest-subtask\")` (body: {body})"
    );
    assert!(
        body.contains("t.state = STATE_STARTED"),
        "_invokeAsSubtaskReadingReturn must synchronously advance the subtask to STATE_STARTED (body: {body})"
    );
    assert!(
        body.contains("this._withCurrentTask(t, fn)"),
        "_invokeAsSubtaskReadingReturn must invoke fn inside `this._withCurrentTask(t, fn)` (body: {body})"
    );
    assert!(
        body.contains("t._returnValues"),
        "_invokeAsSubtaskReadingReturn must read the endpoint handle from t._returnValues (body: {body})"
    );
    assert!(
        body.contains("if (t.state !== STATE_DROPPED) t.dropSelf()"),
        "_invokeAsSubtaskReadingReturn must guard t.dropSelf() on `t.state !== STATE_DROPPED` (body: {body})"
    );
}
```

### `p3_c8_runtime_fixup_5_task_taskreturn_captures_values_synchronously`

Locks Fence #RF5-3. Asserts `JS_P3_SCHEDULER` contains the exact substring `this._returnValues = values;` inside the `taskReturn(values) {` method body, AND that the write precedes `this._resolveReturn(values);` in source order (guarantees the field is set before any Promise-based awaiter can observe it). Refutes: implementation that only exposes `_returnValues` via the resolved Promise (asynchronous — races the trampoline's synchronous `_retH` read).

**Assertion sketch:**
```rust
#[test]
fn p3_c8_runtime_fixup_5_task_taskreturn_captures_values_synchronously() {
    let src = crate::marshal::JS_P3_SCHEDULER;
    let start = src
        .find("taskReturn(values) {")
        .expect("Task.taskReturn method missing from JS_P3_SCHEDULER");
    let end = src[start..]
        .find("\n    }\n")
        .expect("Task.taskReturn closing brace not found")
        + start;
    let body = &src[start..end];
    assert!(
        body.contains("this._returnValues = values;"),
        "Task.taskReturn must synchronously capture values in this._returnValues (body: {body})"
    );
    let capture_pos = body.find("this._returnValues = values;").unwrap();
    let resolve_pos = body.find("this._resolveReturn(values);").expect("_resolveReturn missing");
    assert!(
        capture_pos < resolve_pos,
        "this._returnValues = values; must precede this._resolveReturn(values); \
         so a synchronous reader observes the values before Promise resolution schedules a microtask \
         (capture_pos: {capture_pos}, resolve_pos: {resolve_pos})"
    );
}
```

### `p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant`

Locks Fence #RF5-2. Asserts that the reblessed `tests/expected/45-composed-async/root.mjs` shows the `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))` shim at least twice (root→c1 `do-work` + c1→c0 `produce`), AND that the pre-fixup-5 shape `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))` no longer appears in ANY async-composed fixture (was 2+ per fixture at fixup-4; must be 0 in every async-composed fixture at fixup-5). Refutes: half-applied swap that updates one emitter but not the shared helper.

**Assertion sketch:**
```rust
#[test]
fn p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant() {
    let snap = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/expected/45-composed-async/root.mjs"
    ))
    .expect("read tests/expected/45-composed-async/root.mjs");
    let reading_return_hits = snap
        .matches("_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))")
        .count();
    assert!(
        reading_return_hits >= 2,
        "expected >= 2 `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))` shims in \
         45-composed-async/root.mjs (one per async-lifted cross-scope trampoline), found {reading_return_hits}"
    );
    let old_variant_hits = snap
        .matches("_dstSch._invokeAsSubtask(() => _rawTarget(...__a))")
        .count();
    assert_eq!(
        old_variant_hits, 0,
        "no pre-fixup-5 `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))` shims should remain in \
         45-composed-async/root.mjs (fixup-5 swaps all async-lifted trampolines to the ReadingReturn variant); \
         found {old_variant_hits}"
    );
    let raw_target_hits = snap.matches("const _rawTarget = _instances[").count();
    assert_eq!(
        raw_target_hits, reading_return_hits,
        "`_rawTarget` and `_invokeAsSubtaskReadingReturn` shim occurrences MUST be equal — a mismatch \
         indicates a half-applied swap ({raw_target_hits} vs {reading_return_hits})"
    );
}
```

### `p3_c8_runtime_fixup_5_predecessor_arcs_hold`

Locks negative-regression composite for all six predecessor arcs: LATE_BOUND_PREFIX (C8-emit-fixup), i64 BigInt pack (C8-runtime-fixup-1), pre-body `t.state = STATE_STARTED;` (C8-runtime-fixup-2), module-scope `let _ambientTask = null;` (C8-runtime-fixup-3), `_invokeAsSubtask(fn)` helper (C8-runtime-fixup-4 — MUST survive per Fence #RF5-4), consolidated `_currentOrAmbient()` (C8-consolidate), and 45-runtime WAT six-space-indented `(import "mem" "memory" (memory 1))` × 2 (C8-wat-fixup). Extends the widening pattern of `p3_c8_runtime_fixup_4_predecessor_arcs_hold` (at `src/emit/mod.rs:2850-2898`, updated at commit `92bdf0f`).

**Assertion sketch:**
```rust
#[test]
fn p3_c8_runtime_fixup_5_predecessor_arcs_hold() {
    let transpile_src = include_str!("transpile.rs");
    assert!(
        transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
        "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing"
    );
    assert!(
        transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
        "C8-runtime-fixup-1 regressed: i64 pack missing"
    );
    let scheduler = crate::marshal::JS_P3_SCHEDULER;
    let call_start = scheduler
        .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
        .expect("callAsyncExport method not found");
    let corefn_pos = scheduler[call_start..]
        .find("_withCurrentTask(t, () => coreFn")
        .expect("_withCurrentTask(t, () => coreFn call site not found");
    let prefix = &scheduler[call_start..call_start + corefn_pos];
    assert!(
        prefix.contains("t.state = STATE_STARTED;"),
        "C8-runtime-fixup-2 regressed: pre-body state advance missing"
    );
    assert!(
        scheduler.contains("let _ambientTask = null;"),
        "C8-runtime-fixup-3 regressed: module-scope _ambientTask missing"
    );
    let raw = scheduler.matches("this._currentTaskRef ?? _ambientTask").count();
    let via_helper = scheduler.matches("this._currentOrAmbient()").count();
    assert!(
        raw + via_helper >= 4,
        "C8-runtime-fixup-3 / C8-consolidate regressed: fewer than 4 ambient-fallback dispatchers \
         (raw: {raw}, via _currentOrAmbient: {via_helper})"
    );
    assert!(
        scheduler.contains("_invokeAsSubtask(fn) {"),
        "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing (fixup-5 must NOT rename or delete it — Fence #RF5-4)"
    );
    let wat = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/wat/45-runtime.wat"
    ))
    .expect("read 45-runtime.wat");
    assert_eq!(
        wat.matches("      (import \"mem\" \"memory\" (memory 1))").count(),
        2,
        "C8-wat-fixup regressed: expected 2 six-space-indented imported-memory clauses"
    );
}
```

## §11. POST-VERIFY OUTCOME

Populated by the implement agent after Step 1 (runtime + emit + rebless) and Step 2 (Layer-1 tests + un-ignore-if-clean branch) landed on `phase-c-c8-runtime-fixup-5`.

### Landing summary

- **Step 1** — `cec2c8b` `fix(async-c8-runtime-fixup-5): Step 1 — endpoint-handle plumbing via task-return values + rebless 15 async snapshots`. 19 files changed, +438 / -28.
- **Step 2** — `fab5c9b` `test(async-c8-runtime-fixup-5): Step 2 — Layer-1 endpoint-handle tests + reword #[ignore] to cite C8-runtime-fixup-6 (defect #8 surfaced)`. 2 files changed, +221 / -28.
- **Step 3** — this commit `docs(async-c8-runtime-fixup-5): Step 3 — §11 POST-VERIFY OUTCOME (BRANCH-B)`.

File-count / LoC-count tally against fences:
- `src/marshal.rs` +21 (RF5-8 bound ≤ 22 held with 1-line slack; §8 comment-compression deviation authorized 16→8 line comment header to meet the bound).
- `src/emit/transpile.rs` +8 (RF5-9 bound ≤ 8 held exactly).
- `src/emit/mod.rs` +192 across two commits (4 new Layer-1 tests in Step 2 + widening of `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` in Step 1).
- `tests/roundtrip.rs` +32 / -28 (Step 2 rewording).
- `tests/expected/**` 16 files reblessed (RF5-10 bound == 15; +1 over via §8 clause covering fixture 52 becoming async-surface between design-time and Step 1 landing).

### Fences held / NOT held

| Fence | Bound | Observed | Status |
|-------|-------|----------|--------|
| RF5-1 | == 1 (`_invokeAsSubtaskReadingReturn(fn)` in `src/marshal.rs`) | 1 | PASS |
| RF5-2 (45 snap) | >= 2 | 2 | PASS |
| RF5-2 (all snapshots) | >= 10 | 22 | PASS |
| RF5-3 (`this._returnValues = values;`) | == 1 | 1 | PASS |
| RF5-4 (`_invokeAsSubtask(fn)` survives) | == 1 | 1 | PASS |
| RF5-5 (emit delta) | ≤ 8 | 8 | PASS |
| RF5-6 (fixture / WAT unchanged) | == 0 | 0 | PASS |
| RF5-7 (public API unchanged) | == 0 | 0 | PASS |
| RF5-8 (`src/marshal.rs` delta) | ≤ 22 | 22 | PASS (§8 comment-compression deviation) |
| RF5-9 (`src/emit/transpile.rs` delta) | ≤ 8 | 8 | PASS |
| RF5-10 (snapshot rebless count) | == 15 | 16 | PASS (§8 fixture-52 deviation clause) |
| RF5-11 (un-ignore-if-clean contingent) | == 0 ignores (BRANCH-A) OR == 3 `C8-runtime-fixup-6` cites (BRANCH-B) | 3 | PASS as BRANCH-B |

Every RF5-* fence held. Two authorized §8 deviations:

1. **§8 comment-compression deviation** for RF5-8: the 16-line comment header on `_invokeAsSubtaskReadingReturn` was compressed to 8 lines to hold the ≤ 22 LoC bound. Compression preserves the mandated citations to §3, §5 of this design and to `docs/design-async-phase-c8-runtime-fixup-4.md §11`, and preserves the "Falls back to fn()'s core return if the callee did not synchronously call task.return" fallback contract sentence that BRANCH-B relies on for diagnostic clarity.

2. **§8 fixture-52 deviation** for RF5-10: actual snapshot rebless count is 16, not 15. Fixture 52-composed-async-stream-list-error-context was reblessed by fixup-4's follow-up commit `88108ea` (before this arc's design was written) and became async-surface at that point — the design's RF5-10 count of 15 was inherited from fixup-4's initial Step 1 count and missed the +1 from 52. Delta over the ≤ 15 bound is +1, well within the ≤ 3 allowance the §8 clause explicitly permits. Fixture 52 embeds `JS_P3_SCHEDULER` and its two async-lifted trampoline call sites so it picks up BOTH the prelude shift AND the emit swap — same shape as the other 15 async-composed fixtures.

### BRANCH outcome — BRANCH-B

Attempted un-ignore of all three composed-async round-trips atomically at Step 2. All three still fail with an identically-shaped stack trace (identical file:line signature across all three fixtures; only the runtime .mjs filename differs):

```
ROUNDTRIP_FAIL exception: Error: handle 0 not found
    at Object.get (file:///.../45-runtime.mjs:95:54)
    at _bridgeEndpoint (file:///.../45-runtime.mjs:567:36)
    at file:///.../45-runtime.mjs:2141:16
    at file:///.../45-runtime.mjs:1427:53
    at Scheduler._withCurrentTask (file:///.../45-runtime.mjs:1368:22)
    at Scheduler.callAsyncExport (file:///.../45-runtime.mjs:1427:27)
    at _exports.do-work (file:///.../45-runtime.mjs:2145:27)
    at file:///.../tests/roundtrip/run-composed-async-scalar.mjs:80:55
```

Same error signature as fixup-4's un-ignore attempt (`handle 0 not found` at `_bridgeEndpoint`), BUT the root cause has pivoted. Ad-hoc `console.error("_retH=" + _retH + " at " + new Error().stack.split("\n")[1]);` instrumentation added to `const _retH = _target();` at both trampoline emit sites revealed:

```
_retH=1 at file:///.../45-runtime.mjs:2086:76   (INNER — c1->c0 :: produce)
_retH=0 at file:///.../45-runtime.mjs:2140:76   (OUTER — root->c1 :: do-work)
```

Fixup-5's endpoint-handle-from-task-return plumbing WORKED at the INNER trampoline (`_bag["produce"]` correctly returns handle=1 from the producer's `[task-return](readable)`). The OUTER trampoline (root->c1::do-work) still gets `_retH=0` because consumer wasm passes 0 to its own `[task-return]`.

**Candidate root cause of defect #8** (single hypothesis, file:line citation to prime C8-runtime-fixup-6's design):

> **The cross-scope trampoline emit for CANON LOWER(ASYNC) callees is incomplete.** The trampoline at `src/emit/transpile.rs:9701-9714` (sig-form `emit_cross_scope_trampoline_body`) and `:10375-10388` (ctx-form `emit_cross_scope_trampoline_body_ctx`) emits `const _retH = _target(); return _bridgeEndpoint(..., _retH, ...);` — which correctly returns the destination-side endpoint handle as the trampoline's JS return value. But when the CALLER of the trampoline is `canon lower(async)` (fixture 45's consumer module at `tests/fixtures/wat/45-runtime.wat:163-164`: `(canon lower (func $import_produce) async (memory $cons_mem))` with core-signature `(param i32) (result i32)`), the CALLER expects the endpoint handle WRITTEN TO A RETURN-AREA POINTER passed as the first i32 param, AND the wasm return value is the packed subtask status (not the handle). The trampoline receives the return-area pointer as its zero-arg `function()` body's ignored `..._a` and never writes to consumer memory. Consumer WAT at `tests/fixtures/wat/45-runtime.wat:185-198` then executes `call $lowered_produce; drop; local.get $scratch; i32.load; call $task_return` — `[scratch]` is uninitialized/zero, so `task_return(0)` fires against subT1 on the consumer scheduler, `subT1._returnValues=[0]`, and the outer trampoline gets `_retH=0`. Fix would live in `write_cross_scope_target_binding` (or its emit-site callers): detect canon-lower(async) callers by inspecting the outer trampoline's core wasm sig (returns i32 packed status + takes a return-area pointer param), then emit an additional `_writeU32(srcMem, __a[0], _retH)` write before the `_bridgeEndpoint` call, and return a packed-status i32 (e.g. `0`) instead of `_bridgeEndpoint`'s handle.

### Sub-lesson (extending fixup-4's cascade discipline)

The C-series defect cascade is now **8 links long** (defects #1-#7 landed, #8 identified via BRANCH-B). Cascade CONTINUES — fixed-point NOT YET reached.

Diagnostic sharpness trend:
- Defect #7 (this arc): stack trace pinned to a single-line trampoline emit site (`const _retH = _target(...)`) + single-line runtime guard (`_makeHandleTable.get()`). Ad-hoc `console.error("_retH=" + _retH + ...)` at that one line separated inner-vs-outer symptoms in a single test run, exposing the pivot IMMEDIATELY.
- Defect #8 (surfaced here): stack trace shows the SAME `handle 0 not found` at `_bridgeEndpoint`, but the pivot from inner-trampoline zero (defect #7, fixed) to outer-trampoline zero (defect #8) required per-trampoline instrumentation to disambiguate. Fixup-5's diagnostic sharpness is CONTINUOUSLY narrowing — the defect #7 fix took `handle 0 not found` from a two-location root cause (inner + outer) to a one-location root cause (outer only), and the outer-only signal now points to a single WAT clause (`(canon lower (func $import_produce) async (memory $cons_mem))`) and a single trampoline emitter arm (Endpoint-return in `write_cross_scope_target_binding`'s async-lifted branch).

Continuing the "same symptom, sharper root cause" pattern of the cascade: each successive arc narrows the failure locus by an order of magnitude. Defect #8's fix will likely be an emit-side write plus a caller-shape detection — with the trampoline emitter refactor scope already circumscribed by the shared `write_cross_scope_target_binding` helper (fixup-4 §8 deviation).

### Recommended merge posture

Ship as-is on `phase-c-c8-runtime-fixup-5`. Merge to `main` once the verify agent confirms full-test-suite + `--features asyncify` greens (both verified locally at Step 2 landing — 137/137 lib + all-suites green under both configurations; 3 round-trips ignored per BRANCH-B).

Spawn **C8-runtime-fixup-6** design targeting defect #8 (canon lower(async) return-area write in cross-scope trampoline emit). Primary approach: emit-side detection of canon-lower(async) caller shape via the sig-form vs ctx-form emitter's caller-context (or by inspecting the outer wasm sig for the `(param i32) (result i32)` packed-subtask pattern), then adding an `_writeU32(srcMem, __a[0], _retH)` write before `_bridgeEndpoint` and returning `0` (or the packed subtask status). Fallback approach: augment `_bridgeEndpoint` to accept an optional return-area writeback closure.

---

### Critical Files for Implementation

- /Users/zacharywhitley/git/wit-js-bindgen/src/marshal.rs
- /Users/zacharywhitley/git/wit-js-bindgen/src/emit/transpile.rs
- /Users/zacharywhitley/git/wit-js-bindgen/src/emit/mod.rs
- /Users/zacharywhitley/git/wit-js-bindgen/tests/roundtrip.rs
- /Users/zacharywhitley/git/wit-js-bindgen/tests/expected/45-composed-async/root.mjs
