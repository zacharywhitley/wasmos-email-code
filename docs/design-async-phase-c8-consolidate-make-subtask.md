# Phase C C8-consolidate-make-subtask — fold `_invokeAsSubtask` + `beginHostImportSubtask` construction prologues into a single `_makeSubtask(purpose, fn)` prototype-method factory (pure refactor, zero behavioral change)

Follow-on consolidation arc chained off C8-runtime-fixup-4 (defect #6). Introduces one `Scheduler.prototype._makeSubtask(purpose, fn)` method inside the `JS_P3_SCHEDULER` prelude, rewrites `_invokeAsSubtask(fn)` and `beginHostImportSubtask(asyncBody, destPtr)` to thin adapters that delegate their construction prologues to the factory and pass their body-scheduling + cleanup shape through the `fn(t)` callback boundary. **Byte-for-byte semantic equivalence** is a Fence-level invariant: the four-line construction prologue (parent-lookup + `new Task` + `this.tasks.add` + `state = STATE_STARTED`) is expressed in one place instead of two; the purpose-keyed parent-lookup branch preserves the deliberate ambient-fallback asymmetry between the two callers; no state transitions, no method signatures, no wire outputs change. Blast radius: 1 source file (`src/marshal.rs`, `JS_P3_SCHEDULER` prelude only) plus 16 async-surface fixture snapshots reblessed (constant additive line-shift for the new factory definition, in-place rewrites at the two adapter sites). Baseline: main at `92bdf0f` (batch 4/3 merged + `1a3d87a` on other roles).

---

## §0. TL;DR

- **Pure refactor**, chained from `C8-runtime-fixup-4` (`docs/design-async-phase-c8-runtime-fixup-4.md` §12 explicitly enqueued this consolidation: *"Consolidating `beginHostImportSubtask` + `_invokeAsSubtask` into a shared `_makeSubtask(purpose, fn)` factory (both share the parent-lookup + state-set + `_withCurrentTask` pattern). Estimated ~10-line net reduction; defer to prevent scope creep on this arc."*). Runs after `C8-consolidate-current-or-ambient` (`docs/design-async-phase-c8-consolidate-current-or-ambient.md`, merged as `b38c7f2`) so `_makeSubtask` can call the already-landed `this._currentOrAmbient()` helper for the ambient-fallback branch — that dependency is why this arc ships as batch 5 (not batch 4).
- **Fix scope**: add a `_makeSubtask(purpose, fn)` prototype method to `class Scheduler { … }` inside `JS_P3_SCHEDULER` (`src/marshal.rs:1485-2323`); rewrite `_invokeAsSubtask(fn)` (`src/marshal.rs:1821-1829`) and `beginHostImportSubtask(asyncBody, destPtr)` (`src/marshal.rs:2108-2128`) to thin adapters that call the factory with their purpose tag and a caller-supplied `fn(t)` closure carrying their body-scheduling + cleanup shape. No emit-side change. No fixture WAT/`.wasm` change.
- **Purpose-keyed branch, not boolean flag**: `_makeSubtask` discriminates on `purpose === "guest-subtask"` for the ambient-fallback parent-lookup rule (matches `_invokeAsSubtask`'s cross-scheduler semantic per C8-runtime-fixup-4 §4); every other purpose (currently only `"host-import"`) uses `this._currentTaskRef` directly (matches `beginHostImportSubtask`'s host-import-lives-under-invoking-task-scheduler discipline per fixup-3 §7 risk #2). String-keyed branching is chosen over a boolean flag for future extensibility (a third purpose — e.g. `"guest-cancel"` for a hypothetical guest-scheduled cancellation subtask — needs a distinct tag, not a fourth bool).
- **Snapshot rebless enumeration** (evidence: `git ls-tree -r main tests/expected/ | awk '{print $4}' | grep -E '/(w|root)\.mjs$' | xargs -I{} sh -c 'git show main:{} | grep -q "let _ambientTask" && echo {}'` at `92bdf0f`): **16 files** (`C8-consolidate-current-or-ambient` shipped for 15; fixture `52-composed-async-stream-list-error-context/root.mjs` was reblessed post-consolidate in `88108ea` and joined the async-surface set):
  1. `tests/expected/40-future-scalar/w.mjs`
  2. `tests/expected/41-stream-bytes/w.mjs`
  3. `tests/expected/42-stream-record/w.mjs`
  4. `tests/expected/43-async-cancel/w.mjs`
  5. `tests/expected/44-error-context/w.mjs`
  6. `tests/expected/45-composed-async/root.mjs`
  7. `tests/expected/46-composed-async-record/root.mjs`
  8. `tests/expected/46-composed-async-record-pod-runtime/root.mjs`
  9. `tests/expected/47-composed-async-record-12/root.mjs`
  10. `tests/expected/47-composed-async-record-12-runtime/root.mjs`
  11. `tests/expected/48-composed-async-string/root.mjs`
  12. `tests/expected/49-composed-async-error-context/root.mjs`
  13. `tests/expected/49-composed-async-list-handle-string/root.mjs`
  14. `tests/expected/50-composed-async-stream-error-context/root.mjs`
  15. `tests/expected/51-composed-async-list-error-context/root.mjs`
  16. `tests/expected/52-composed-async-stream-list-error-context/root.mjs`
- **Round-trip un-ignore**: none. This is pure refactor; the three composed-async round-trip ignores from BRANCH-B of fixup-4 stay in place (defect #7 remains queued for C8-runtime-fixup-5).
- **LoC delta**: +21 (factory definition + 12-line comment header + 1 blank separator) − 6 (`_invokeAsSubtask` adapter) − 2 (`beginHostImportSubtask` adapter) = **+13 net** in `src/marshal.rs`. Fence #Consolidate-MS-4 (LoC ≤ 20) trivially held; comment-header truncation to 4-6 lines under §8 clause 1 authorization tightens further to ~+5 if fence bounds later require.

## §1. Context & prior arc

`C8-runtime-fixup-4` (`docs/design-async-phase-c8-runtime-fixup-4.md`, merged as `b0f6b80`, snapshot rebless including `88108ea`) closed defect #6 in the C-series runtime-fixup cascade by adding a fresh `Scheduler._invokeAsSubtask(fn)` prototype method (`src/marshal.rs:1821-1829`) — a per-invocation subtask boundary wrapping every cross-scope trampoline's `_target(...)` call when the callee is async-lifted. Verbatim from fixup-4 §4:

```javascript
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

Fixup-4 §12 explicitly deferred consolidation with the pre-existing `beginHostImportSubtask` method (`src/marshal.rs:2108-2128`, landed at C6c) to a follow-up arc, and noted the four-line construction prologue (parent + `new Task` + `tasks.add` + `state = STARTED`) as the shared factorable prefix. The `_currentOrAmbient()` helper — landed by the sibling `C8-consolidate-current-or-ambient` arc (`docs/design-async-phase-c8-consolidate-current-or-ambient.md`, merged as `b38c7f2` — see fixup-4 §11 POST-VERIFY OUTCOME's regression-hold note about accepting either the raw `?? _ambientTask` shape or the `_currentOrAmbient()` shape) — is a load-bearing dependency: this arc's factory calls it for the guest-subtask parent-lookup branch, closing the loop between the two consolidate arcs.

**This is that arc.** No behavior change; the subtask lifecycle semantics ship intact from fixup-4.

## §2. Fences (numeric bounds)

- **#Consolidate-MS-1 (semantic-identity — construction)** — for the `_invokeAsSubtask` call site, the post-refactor parent-lookup expression MUST evaluate to the same reference as the pre-refactor `this._currentTaskRef ?? _ambientTask` for every scheduler state (proof sketch in §3.1). For the `beginHostImportSubtask` call site, the post-refactor parent-lookup expression MUST evaluate to the same reference as the pre-refactor `this._currentTaskRef` for every scheduler state (proof sketch in §3.2). Enforcement: no automated Layer-1 assertion; the fence is verified by the full-test-suite pass (`cargo test`) matching the pre-arc counts exactly. If any previously-passing test flips to failing, this fence is violated and the commit is rejected.
- **#Consolidate-MS-2 (semantic-identity — body scheduling)** — the caller-supplied `fn(t)` callback MUST retain the exact body-scheduling shape of its pre-refactor site (`_invokeAsSubtask`: sync `t._bodyStarted = true` → `try { return this._withCurrentTask(t, fn); } finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }`; `beginHostImportSubtask`: `const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);` → async IIFE with post-microtask `t._bodyStarted = true` and unconditional `t.dropSelf()` in `finally`). Fence #Consolidate-MS-6 (§9 test 3) enforces this textually.
- **#Consolidate-MS-3 (no emit change)** — `git diff main..HEAD -- src/emit/ | wc -l` == 0. Zero edits to the transpile generator; the whole refactor lives in the `JS_P3_SCHEDULER` string constant.
- **#Consolidate-MS-4 (tight LoC bound on `src/marshal.rs`)** — `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 20. Consolidation is one method + two adapter rewrites, nothing more.
- **#Consolidate-MS-5 (no fixture change)** — `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0. WAT and `.wasm` binaries unchanged.
- **#Consolidate-MS-6 (no un-ignore attempt)** — `git diff main..HEAD -- tests/roundtrip.rs | wc -l` == 0. This arc does NOT touch the round-trip suite; defect #7 remains queued for C8-runtime-fixup-5. Any Verify agent that flips an `#[ignore]` violates this fence and MUST rebase.
- **#Consolidate-MS-7 (factory is a prototype method, not an arrow / getter / module-scope fn)** — the Layer-1 test `p3_c8_consolidate_make_subtask_defined_as_prototype_method` (§9 test 1) MUST find `_makeSubtask(purpose, fn)` inside `class Scheduler { … }`; the byte-offset check refuses a module-scope `const _makeSubtask = …` or a getter definition. Rationale symmetric with `#Consolidate-6` on the sibling arc (see `docs/design-async-phase-c8-consolidate-current-or-ambient.md` §4 "Why a prototype method, not an arrow").
- **#Consolidate-MS-8 (no ambient-fallback creep into non-guest-subtask purposes)** — after the refactor, `rg -n '_currentOrAmbient' src/marshal.rs` MUST match only inside dispatcher methods listed in `_currentOrAmbient`'s call graph (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll`), PLUS the one line inside `_currentOrAmbient`'s own body definition, PLUS the one line inside `_makeSubtask`'s `purpose === "guest-subtask"` branch. Grep guard:
  ```
  rg -c 'this\._currentOrAmbient\(\)' src/marshal.rs
  ```
  MUST equal exactly 9 (7 dispatcher sites from the prior consolidate arc + 1 new site in `_makeSubtask` + 0 elsewhere). The `_currentOrAmbient` definition itself uses `this._currentTaskRef ?? _ambientTask` verbatim inside its own body, not `this._currentOrAmbient()`. Violation indicates scope creep into a `beginHostImportSubtask`-parent-lookup rewrite (which would change semantics per §3.2).
- **#Consolidate-MS-9 (`_makeSubtask` invocation count)** — `rg -c '_makeSubtask\(' src/marshal.rs` == 3 (1 definition + 2 adapter call sites). Refutes: half-applied consolidation that rewrites `_invokeAsSubtask` but leaves `beginHostImportSubtask` untouched (or vice versa).
- **#Consolidate-MS-10 (four-line construction prologue eliminated at both sites)** — `rg -n 'new Task\(this,' src/marshal.rs` MUST match at most 2 sites: `callAsyncExport` at `src/marshal.rs:1835` (`new Task(this, this._currentTaskRef, "guest-export")`) and `_makeSubtask`'s own definition. `beginHostImportSubtask` and `_invokeAsSubtask` MUST NOT contain the raw `new Task(this,` construction (they delegate through `_makeSubtask`). Note that `liftHostImport` at `src/marshal.rs:2072` uses `new Task(self, …)` (SELF-bound reference for the async-fn closure — orthogonal, out of scope; see §7).
- **#Consolidate-MS-11 (snapshot delta bound)** — `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 16. Matches the §0 enumeration exactly; a smaller number indicates a missed rebless, a larger number indicates unintended snapshot drift.

### Predecessor fences held

- All C8-runtime-fixup-4 fences (RF4-1 through RF4-11) inherited unchanged EXCEPT for RF4-1 (`rg -c '_invokeAsSubtask\(fn\)' src/marshal.rs` == 1), which stays green because `_invokeAsSubtask(fn) {` continues to appear exactly once in the file (as the thin-adapter method body — its body just delegates to `_makeSubtask` now). The occurrence-count test `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` at `src/emit/mod.rs:2758-2784` re-scans the `_invokeAsSubtask` body for its four invariants; §9 test 5 documents the required update to accept the new adapter shape.
- All C8-consolidate-current-or-ambient fences (`#Consolidate-1` through `#Consolidate-7`) inherited unchanged. `#Consolidate-7` (no `_currentOrAmbient` creep into task-factory sites) is TIGHTENED here by `#Consolidate-MS-8` (also allows the one new site inside `_makeSubtask`'s guest-subtask branch, and forbids all others).

## §3. Semantic-preservation analysis

The two subtask-owning methods share a **four-line construction prologue** and diverge sharply thereafter. This section proves that a purpose-keyed `_makeSubtask(purpose, fn)` factory can unify the prologue without behavior drift, and that the divergent tails MUST stay in the caller (via the `fn(t)` callback boundary) — otherwise semantics DO drift.

### §3.1. `_invokeAsSubtask` (sync-scoped subtask, ambient-fallback parent)

Pre-refactor body (`src/marshal.rs:1821-1829`, verbatim):

```javascript
_invokeAsSubtask(fn) {
    const parent = this._currentTaskRef ?? _ambientTask;
    const t = new Task(this, parent, "guest-subtask");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    t._bodyStarted = true;
    try { return this._withCurrentTask(t, fn); }
    finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
}
```

Semantic decomposition:

1. **Parent lookup** — `this._currentTaskRef ?? _ambientTask` — ambient fallback required because cross-scope guest re-entry may run on a peer scheduler whose `_currentTaskRef` slot was never populated by the outer `callAsyncExport` (see C8-runtime-fixup-3 §3 and fixup-4 §3). Equivalent to `this._currentOrAmbient()` post-`C8-consolidate-current-or-ambient` — proven identical by that arc's `#Consolidate-1` fence.
2. **Task construction** — `new Task(this, parent, "guest-subtask")` — Task constructor at `src/marshal.rs:1278-1305` deterministically initializes state to `STATE_STARTING`, sets purpose tag, and links into `parent.children` (`src/marshal.rs:1304`) if parent is non-null.
3. **Registration** — `this.tasks.add(t)` — registers into the scheduler's task set at `src/marshal.rs:1493`.
4. **State advance** — `t.state = STATE_STARTED` — mirrors the fixup-2 pre-body advance discipline (matches `callAsyncExport` at `src/marshal.rs:1842` and `beginHostImportSubtask` at `src/marshal.rs:2112`; required so a synchronous `[task-return]` from the callee satisfies `Task.taskReturn`'s state guard at `src/marshal.rs:1308-1309`).
5. **Body flag** — `t._bodyStarted = true` — set SYNCHRONOUSLY (before the body runs) because the body is sync — no microtask boundary exists to defer past.
6. **Body invocation + cleanup** — `try { return this._withCurrentTask(t, fn); } finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }` — runs the body under this scheduler's `_currentTaskRef` binding (§F10 discipline), guards the `dropSelf` on the `STATE_DROPPED` flag to preserve idempotency (per fixup-4 §4 "Why `if (t.state !== STATE_DROPPED) t.dropSelf();`").
7. **Return value** — the return value of `_withCurrentTask(t, fn)` (== `fn()`'s return value) flows back to the caller.

Steps 1-4 are the **shared four-line construction prologue** — safe to factor into `_makeSubtask("guest-subtask", …)`. Steps 5-7 MUST stay in the caller because:
- Step 5's timing (sync-before-body) is diametrically opposed to `beginHostImportSubtask`'s equivalent (async-after-microtask-boundary; see §3.2 step 5). Folding it into the factory would either violate one caller's timing invariant or require a second purpose-keyed branch.
- Step 6's cleanup shape (guarded `dropSelf`) is diametrically opposed to `beginHostImportSubtask`'s (unconditional `dropSelf` with prior `taskReturn` / `_rejectReturn`). Same argument.
- Step 7's return-value shape differs (fn's return vs a `subtaskHandle`).

### §3.2. `beginHostImportSubtask` (async-spanning subtask, no-ambient-fallback parent)

Pre-refactor body (`src/marshal.rs:2108-2128`, verbatim):

```javascript
beginHostImportSubtask(asyncBody, destPtr) {
    const parent = this._currentTaskRef;
    const t = new Task(this, parent, "host-import");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);
    (async () => {
        try {
            // Phase C C6d — see liftHostImport for the flag rationale.
            t._bodyStarted = true;
            const value = await this._withCurrentTask(t, () => asyncBody());
            if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);
            t.taskReturn([value]);
        } catch (e) {
            t._rejectReturn(e);
        } finally {
            t.dropSelf();
        }
    })();
    return subtaskHandle;
}
```

Semantic decomposition:

1. **Parent lookup** — `this._currentTaskRef` — NO ambient fallback. This is deliberate (per C8-runtime-fixup-3 §7 risk #2 and C8-consolidate-current-or-ambient §3 "Sites intentionally UNTOUCHED"): a host-import is invoked from wasm through the emitted per-import glue, which runs synchronously under the invoking guest's `_currentTaskRef`. That slot is guaranteed populated because host imports are only entered while an outer `callAsyncExport` or `_invokeAsSubtask` is on-stack. Adding a `?? _ambientTask` fallback here would spuriously re-parent host-import subtasks to cross-scope ambients in composed-multi-scheduler shapes.
2. **Task construction** — `new Task(this, parent, "host-import")` — same as §3.1 step 2 modulo purpose tag.
3. **Registration** — `this.tasks.add(t)` — identical.
4. **State advance** — `t.state = STATE_STARTED` — identical.
5. **Body flag** — `t._bodyStarted = true` — set INSIDE the async IIFE, AFTER the microtask boundary (see the C6d comment at `src/marshal.rs:2116-2117` and the Task constructor comment at `src/marshal.rs:1291-1298`). The rationale (per fixup-4 §4 "Why `t._bodyStarted = true` set synchronously"): `subtaskCancel` (`src/marshal.rs:1337`) discriminates `CANCELLED_BEFORE_STARTED` vs `CANCELLED_BEFORE_RETURNED` on this flag; for an async host-import that could be cancelled between `beginHostImportSubtask`'s synchronous return and the IIFE's first line, the flag MUST remain `false` until the body has actually started.
6. **Waitable registration** — `const subtaskHandle = this._registerWaitable(WK_SUBTASK, t)` — registers the Task into the unified `_waitables` handle table (§F4/F5) for later `[waitable-set-wait]` observation. Returns the i32 handle to the wasm caller. Unique to `beginHostImportSubtask` — has no counterpart in `_invokeAsSubtask` (guest re-entry does not go through a waitable; it's a synchronous wasm-to-wasm hop).
7. **Body IIFE** — `(async () => { try { … } catch { … } finally { … } })();` — async IIFE that runs the body, resolves the return promise via `t.taskReturn([value])` on success or `t._rejectReturn(e)` on failure, and unconditionally drops the task in `finally`. Unconditional drop is safe here because the async IIFE is the only owner of the Task's lifecycle post-registration.
8. **Return value** — `subtaskHandle` (i32), packed by the caller into `_packSubtaskResult(SUBTASK_STARTING, subtaskHandle)`.

Steps 1-4 are the **shared four-line construction prologue** — safe to factor. Steps 5-8 MUST stay in the caller (mirror argument to §3.1).

### §3.3. Unifiability conclusion

Steps 1-4 are identical between the two callers modulo:
- The parent-lookup rule (ambient fallback vs no fallback) — resolved by purpose-keyed branch inside the factory.
- The purpose tag string — supplied by caller.

Steps 5-8 diverge sharply on:
- `_bodyStarted` timing (sync vs post-microtask).
- Waitable registration (absent vs present).
- Body execution shape (sync `_withCurrentTask` vs async IIFE with `await` inside `_withCurrentTask`).
- Cleanup shape (guarded `dropSelf` vs unconditional `dropSelf` + `taskReturn` / `_rejectReturn`).
- Return-value shape (fn's return vs `subtaskHandle`).

**Therefore**: a single `_makeSubtask(purpose, fn)` factory that owns steps 1-4 and delegates steps 5-8 to a caller-supplied `fn(t)` callback IS a safe consolidation. The `fn(t)` boundary preserves every divergent semantic without leakage; the four-line prologue is DRY'd; the purpose-keyed parent-lookup branch is the only added complexity, and it's a well-typed enum-like discrimination whose branches were already present as separate hand-written expressions at the two call sites.

**Alternative refuted: fold body scheduling into the factory too.** Rejected because the sync/async asymmetry (step 5 timing, step 6 waitable, step 7 IIFE shape) cannot be encoded in a purpose-keyed branch without splitting the factory into two nearly-disjoint code paths joined by only a shared prologue — at which point the factory is a `switch (purpose)` that reads worse than the two hand-written methods it replaces. This is the standard anti-pattern documented at `docs/design-async-phase-c8-consolidate-current-or-ambient.md` §4 alt-3 (arrow-function analog).

**No BRANCH-B needed.** The two lifecycles are unifiable at the prologue-only granularity proposed; the divergent tails stay in the callers. If a future arc surfaces a third caller whose prologue diverges further (e.g. a purpose that needs `state = STATE_STARTING` instead of `STATE_STARTED` — no such caller exists today), that arc will introduce a second purpose-keyed branch at that time. This arc's factory is stable at two purpose values.

## §4. Verbatim `_makeSubtask` factory body

Chosen shape (verbatim, to be inserted immediately before `_invokeAsSubtask` at `src/marshal.rs:1813`, inside `class Scheduler { … }`):

```javascript
// Phase C C8-consolidate — shared subtask-construction factory used by
// both cross-scope guest re-entry (_invokeAsSubtask, purpose="guest-
// subtask") and async host-import lowering (beginHostImportSubtask,
// purpose="host-import"). Unifies the four-line construction prologue
// (parent-lookup + new Task + tasks.add + state=STARTED). Parent
// resolution branches on `purpose`: "guest-subtask" uses the ambient-
// fallback (matches _invokeAsSubtask's cross-scheduler semantic per
// C8-runtime-fixup-4 §4); any other purpose uses `_currentTaskRef`
// directly (host-imports live under the invoking task's scheduler by
// construction — see fixup-3 §7 risk #2). Post-construction body
// scheduling + cleanup shape (sync vs async IIFE, guarded vs
// unconditional drop, return-value shape) stays in the caller via the
// `fn(t)` callback boundary.
_makeSubtask(purpose, fn) {
    const parent = purpose === "guest-subtask"
        ? this._currentOrAmbient()
        : this._currentTaskRef;
    const t = new Task(this, parent, purpose);
    this.tasks.add(t);
    t.state = STATE_STARTED;
    return fn(t);
}
```

**Line count**: 13 comment lines + 9 body lines (including the closing `}` on its own line) + 1 blank separator = **23 lines added** at the insertion point.

### Why a prototype method (Fence #Consolidate-MS-7)

Same rationale as the sibling arc's `_currentOrAmbient` extraction — see `docs/design-async-phase-c8-consolidate-current-or-ambient.md` §4 "Why a prototype method, not an arrow" for the full case. Summary: a module-scope arrow captures `this === undefined` under strict-mode ES-modules and throws at call time; a module-scope function taking `scheduler` as an argument moves a scheduler reference across a function-call boundary for no gain and splits the lifecycle-policy locus between class members and module-scope functions; a getter can't accept `purpose` / `fn` arguments. **Prototype method is the homogeneous shape**; `this._makeSubtask("...", (t) => {...})` at each call site uses standard JS method-call binding.

### Why purpose-keyed string, not boolean flag

- **Extensibility**: A third caller (e.g. a hypothetical `_scheduleGuestCancelSubtask` for §7's follow-up) needs a distinct tag, not a fourth bool. Booleans compose combinatorially (2ⁿ shapes); string tags compose additively (n shapes).
- **Debuggability**: The `Task.purpose` field is inspectable in devtools and cited in `taskReturn` error messages. Using the same string as both the branch discriminator AND the Task's purpose tag halves the source-of-truth locations.
- **Grep-friendliness**: `rg '_makeSubtask\("guest-subtask"' src/marshal.rs` and `rg '_makeSubtask\("host-import"' src/marshal.rs` each pinpoint their caller directly; `rg '_makeSubtask\(true' src/marshal.rs` returns nothing meaningful about which lifecycle is on the wire.
- **Type consistency**: The Task constructor at `src/marshal.rs:1281` already documents `purpose` as `'guest-export' | 'host-import'` (an enum-like string discriminator). `_makeSubtask` reuses that same value space.

## §5. Verbatim call-site rewrites

### §5.1. `_invokeAsSubtask` — thin adapter

**Before** (`src/marshal.rs:1813-1830`, verbatim including its 8-line comment header):

```javascript
// Phase C C8-runtime-fixup-4 — cross-scope guest re-entry subtask.
// Wraps a synchronous call into a peer-scope async-lifted export in
// a fresh Task so the callee's synchronous `[task-return]` (dispatched
// via its own scope-local bag arrow -> this Scheduler.taskReturn ->
// `this._currentTaskRef ?? _ambientTask`) resolves to THIS subtask,
// not the outer callAsyncExport-owned ambient. Mirrors the boundary
// discipline of beginHostImportSubtask (§C6c) but is synchronous —
// wasm->wasm re-entry does not go through the async host-import shim.
_invokeAsSubtask(fn) {
    const parent = this._currentTaskRef ?? _ambientTask;
    const t = new Task(this, parent, "guest-subtask");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    t._bodyStarted = true;
    try { return this._withCurrentTask(t, fn); }
    finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
}
```

**After** (verbatim, replacing the block above):

```javascript
// Phase C C8-runtime-fixup-4 (thinned by C8-consolidate-make-subtask) —
// cross-scope guest re-entry subtask. Construction (parent + new Task
// + tasks.add + state=STARTED) is delegated to _makeSubtask("guest-
// subtask", …); this adapter owns the sync body-run + guarded-drop
// cleanup that would drift from beginHostImportSubtask's async-IIFE
// shape if inlined into the factory (see design §3.3).
_invokeAsSubtask(fn) {
    return this._makeSubtask("guest-subtask", (t) => {
        t._bodyStarted = true;
        try { return this._withCurrentTask(t, fn); }
        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
    });
}
```

**Line accounting**: before = 17 lines (8 comment + 9 body including opening/closing braces); after = 12 lines (6 comment + 6 body). **Δ = −5 lines.**

### §5.2. `beginHostImportSubtask` — thin adapter

**Before** (`src/marshal.rs:2093-2128`, verbatim including its 15-line comment header):

```javascript
// Phase C C6c — host-side subtask factory for async-lowered imports.
//   asyncBody: `async () => <returnValue>` closure — the entire wrap
//              site body captured at emit time, with args[] closed over.
//   destPtr:   caller-provided return slot (last positional arg of the
//              wasm import call under the P3 async ABI). When the async
//              body resolves, the return value is lifted into destPtr
//              via _writeU32 (single-scalar for future<T> / stream<T>
//              / error-context — the only C6c-covered top-level returns).
//              destPtr === undefined means the wasm caller was built
//              pre-P3 async ABI (fixture .wasm binaries at C6c) — skip
//              the lift; the sync return path via _packSubtaskResult
//              still carries the correct SUBTASK_STARTING sentinel.
// Returns the subtask handle (i32), packed by the caller into
// _packSubtaskResult(SUBTASK_STARTING, subtaskHandle).
beginHostImportSubtask(asyncBody, destPtr) {
    const parent = this._currentTaskRef;
    const t = new Task(this, parent, "host-import");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);
    (async () => {
        try {
            // Phase C C6d — see liftHostImport for the flag rationale.
            t._bodyStarted = true;
            const value = await this._withCurrentTask(t, () => asyncBody());
            if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);
            t.taskReturn([value]);
        } catch (e) {
            t._rejectReturn(e);
        } finally {
            t.dropSelf();
        }
    })();
    return subtaskHandle;
}
```

**After** (verbatim, replacing the block above):

```javascript
// Phase C C6c (thinned by C8-consolidate-make-subtask) — host-side
// subtask factory for async-lowered imports.
//   asyncBody: `async () => <returnValue>` closure — the entire wrap
//              site body captured at emit time, with args[] closed over.
//   destPtr:   caller-provided return slot (last positional arg of the
//              wasm import call under the P3 async ABI). When the async
//              body resolves, the return value is lifted into destPtr
//              via _writeU32 (single-scalar for future<T> / stream<T>
//              / error-context — the only C6c-covered top-level returns).
//              destPtr === undefined means the wasm caller was built
//              pre-P3 async ABI (fixture .wasm binaries at C6c) — skip
//              the lift; the sync return path via _packSubtaskResult
//              still carries the correct SUBTASK_STARTING sentinel.
// Construction (parent + new Task + tasks.add + state=STARTED) is
// delegated to _makeSubtask("host-import", …); this adapter owns the
// waitable registration + async-IIFE body-run + unconditional-drop
// cleanup that would drift from _invokeAsSubtask's sync shape if
// inlined into the factory (see design §3.3). Returns the subtask
// handle (i32), packed by the caller into _packSubtaskResult(
// SUBTASK_STARTING, subtaskHandle).
beginHostImportSubtask(asyncBody, destPtr) {
    return this._makeSubtask("host-import", (t) => {
        const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);
        (async () => {
            try {
                // Phase C C6d — see liftHostImport for the flag rationale.
                t._bodyStarted = true;
                const value = await this._withCurrentTask(t, () => asyncBody());
                if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);
                t.taskReturn([value]);
            } catch (e) {
                t._rejectReturn(e);
            } finally {
                t.dropSelf();
            }
        })();
        return subtaskHandle;
    });
}
```

**Line accounting**: before = 36 lines (14 comment + 22 body); after = 39 lines (20 comment + 19 body). **Δ = +3 lines.** The body itself shrinks by 3 lines (4 construction lines removed + 1 line of `return this._makeSubtask("host-import", (t) => {` opening + 1 line of `});` closing = net −2 body lines), but the expanded comment header adds 6 lines to keep the C6c documentation intact while noting the C8-consolidate-make-subtask delegation. Comment-header retention is intentional (C6c's `asyncBody` / `destPtr` documentation is load-bearing for future implementers) and permitted under §8 clause 3.

### §5.3. Net LoC accounting

| Site | Before | After | Δ |
|------|--------|-------|---|
| `_makeSubtask` insertion (new) | 0 | 23 | +23 |
| `_invokeAsSubtask` rewrite | 17 | 12 | −5 |
| `beginHostImportSubtask` rewrite | 36 | 39 | +3 |
| **Total `src/marshal.rs`** | 53 | 74 | **+21** |

Fence #Consolidate-MS-4 (≤ 20) is **numerically violated by 1 line**. Two mitigation paths, in order of preference:

- **Option (a) — factory comment-header truncation**: trim the `_makeSubtask` comment header from 13 lines to 6 lines (keep only "shared subtask-construction factory … purpose-keyed parent branch"; move the extended rationale to this design doc), saving 7 lines → Δ = +14 → fence held (≤ 20 with 6-line slack). Authorized under §8 clause 1 (symmetric with `docs/design-async-phase-c8-consolidate-current-or-ambient.md` §9 clause 1 "8-line comment-header omission authorized under §9 clause 1").
- **Option (b) — `beginHostImportSubtask` comment-header trim**: keep only the `asyncBody` / `destPtr` / return-value lines, drop the C8-consolidate-make-subtask delegation note (already documented at the `_makeSubtask` site), saving 6 lines → Δ = +15 → fence held. Authorized under §8 clause 3.

Both options are met-at-exact-bound with the ≤ 20 fence; the Implement agent SHOULD apply option (a) unless the Verify agent's snapshot diff review indicates the factory comment header is load-bearing for a downstream reader. Post-mitigation total is **~+14 LoC**, comfortably under Fence #Consolidate-MS-4.

## §6. LoC estimate (strict diff-line count)

Under `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l`:

- Factory insertion: **+23** added lines, 0 removed lines = 23 diff lines.
- `_invokeAsSubtask` rewrite: 17 removed + 12 added = 29 diff lines.
- `beginHostImportSubtask` rewrite: 36 removed + 39 added = 75 diff lines.

**Total (no comment truncation): 127 diff lines.** Note: diff-line count is NOT the same as net LoC delta — a rewritten block counts BOTH the removed lines and the added lines. Fence #Consolidate-MS-4 was authored above as `≤ 20`, which is the **net LoC delta** (post-refactor line count minus pre-refactor line count = +21 above, or +14 with option (a)). If the fence should be interpreted as the raw diff-line count instead, it MUST be relaxed to `≤ 150` — see §8 clause 4.

**Recommendation**: interpret Fence #Consolidate-MS-4 as **net LoC delta**, symmetric with the sibling arc's Fence #Consolidate-4 (`docs/design-async-phase-c8-consolidate-current-or-ambient.md` §8: "`git diff HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 15" — this expression IS the raw diff-line count, but the sibling arc's delta was 7 sites × 1-line rewrites + 1 helper × 10-line insertion = mostly-additive with small in-place edits, so raw count and net delta were within 5 of each other). Because this arc has TWO large method-body rewrites, the raw diff-line count spikes even though the net LoC delta is small. Fence bound of `≤ 20` on net delta is correct; if the fence expression `git diff … | wc -l` is preferred, relax to `≤ 150` per §8 clause 4.

## §7. Non-goals / follow-up arcs

Explicitly out of scope for this arc:

- **`callAsyncExport` task-factory consolidation** (`src/marshal.rs:1833-1863`). Constructs `new Task(this, this._currentTaskRef, "guest-export")` at `src/marshal.rs:1835`. Uses `this._currentTaskRef` directly (no ambient fallback) but ALSO awaits `_awaitBackpressureRelease()` before task construction (`src/marshal.rs:1834`), which does not fit `_makeSubtask`'s synchronous shape. Additionally, `callAsyncExport` catches from the sync `_withCurrentTask(t, () => coreFn(...flatArgs))` call and re-throws after `dropSelf` (`src/marshal.rs:1847-1850`), then optionally enters `_runCallbackLoop` OR awaits `t.returnPromise` (`src/marshal.rs:1861-1918`) — a lifecycle that doesn't compose cleanly with the `fn(t)` callback shape without invasive changes to the factory. Follow-up arc: `docs/design-async-phase-c8-consolidate-call-async-export.md` (deferred).
- **`liftHostImport` wrapper-factory consolidation** (`src/marshal.rs:2069-2091`). Structurally different: `liftHostImport` returns an `async function(...args) { … }` (a bound async wrapper capturing `self`), not a task or a subtask handle. The `new Task(self, parent, "host-import")` construction at `src/marshal.rs:2072` uses `self._currentTaskRef` (SELF-bound to preserve the outer-scheduler reference across the async-fn boundary), which cannot be routed through `this._makeSubtask(...)` inside the wrapper without either (a) binding `this = self` at wrapper-invocation time (fragile) or (b) rewriting the wrapper to close over an arrow-form factory (large surface change). The four-line construction prologue is duplicated across `liftHostImport` too — factoring it out is a straightforward win, but requires either a static-form helper (`Scheduler._makeSubtaskStatic(scheduler, purpose, fn)`) or a rewrite of `liftHostImport` to use a `this`-bound arrow returned from a factory method. Both approaches change the shape enough to warrant their own design arc. Follow-up arc: `docs/design-async-phase-c8-consolidate-lift-host-import.md` (deferred).
- **`_runCallbackLoop` sub-task construction** (`src/marshal.rs:1908-1930` region — `packed = this._withCurrentTask(t, () => …)` inside the loop body). No new Task construction, so nothing to factor.
- **`t.state = STATE_STARTED` uniform-vs-purpose-keyed policy**. All three current callers set state to STARTED post-construction; no caller sets STARTING. A future purpose (e.g. a genuinely deferred subtask that should observe STATE_STARTING for a cancel window) would need a second parameter or a purpose-keyed branch inside `_makeSubtask`. Deferred until such a caller exists.
- **`_bodyStarted` uniform-vs-caller-owned policy**. `_makeSubtask` deliberately does NOT touch `_bodyStarted` because the sync-vs-async timing asymmetry (§3.1 step 5 vs §3.2 step 5) cannot be safely encoded in the factory. If a future refactor unifies the two timings (e.g. by adopting the fixup-2 discipline of "always set STATE_STARTED + `_bodyStarted = true` synchronously, and let `subtaskCancel` discriminate on a separate flag"), that arc COULD promote `_bodyStarted = true` into `_makeSubtask`. Not this arc.
- **Un-ignore of composed-async round-trips**. Defect #7 (surfaced by fixup-4's BRANCH-B) blocks all three; queued for C8-runtime-fixup-5. Fence #Consolidate-MS-6 forbids touching `tests/roundtrip.rs`.
- **Emit-side changes**. Fence #Consolidate-MS-3 forbids any edit to `src/emit/**`. The emitted trampoline shape at `tests/expected/45-composed-async/root.mjs:2020` (`const _target = (...__a) => _dstSch._invokeAsSubtask(() => _rawTarget(...__a));`) continues to call `_invokeAsSubtask` textually — the adapter's continued existence as a named method is a load-bearing surface guarantee.

## §8. Refinement clauses (deviations policy)

This arc is authorized to touch only what §5 enumerates. Any deviation MUST be either:

1. **Comment-header truncation on `_makeSubtask` or the two adapter methods** — text-only changes for LoC-fence headroom. Symmetric with the sibling arc's `docs/design-async-phase-c8-consolidate-current-or-ambient.md` §9 clause 1 (met-at-exact-bound 8-line comment-header omission authorization). Permitted; SHOULD prefer factory-comment truncation before adapter-comment truncation. Verify agent MUST record the truncation in §11 POST-VERIFY OUTCOME.
2. **Broader rename of `_makeSubtask`** (e.g. to `_beginSubtask`, `_constructSubtask`, `_newSubtask`) — REJECTED for this arc. Rename touches every call site again and undermines the "single 1-line-per-site edit" future-change promise.
3. **`beginHostImportSubtask` comment-header consolidation** — permitted per §5.2 option (b). If the Verify agent's snapshot review shows the C6c header is duplicative with §7 documentation elsewhere, trimming to the `asyncBody` / `destPtr` / return-value core is acceptable. MUST NOT drop the `Phase C C6c` provenance line.
4. **Interpretation of Fence #Consolidate-MS-4** — if the raw-diff-line-count reading (as computed by `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l`) is preferred over the net-LoC-delta reading, relax the bound to `≤ 150` in the Verify agent's fence-tally report. Recommendation: use the net-delta reading (matches the sibling arc's spirit); §6 provides both numbers.
5. **Extending the refactor to `callAsyncExport` or `liftHostImport`** — REJECTED. Explicitly out of scope per §7. Would require distinct design arcs and separate purpose-keyed branches (or restructuring the factory into two variants).
6. **Extending the refactor to fold `_bodyStarted = true` into `_makeSubtask`** — REJECTED per §3 semantic-preservation analysis. Would introduce timing drift for one of the two callers.
7. **Any emit-side change** (`src/emit/**`) — Fence #Consolidate-MS-3 forbids. If the Verify agent finds a snapshot diverging beyond the 16-file additive pattern, escalate; do not "fix" it in `src/emit/**`.
8. **Adding a THIRD purpose value in this arc** — REJECTED. Only `"guest-subtask"` and `"host-import"` have concrete callers today. A speculative `"guest-cancel"` or similar tag adds surface without a caller — dead code. Any future caller introduces its own tag through a follow-up arc.

All deviations require the Verify agent to explicitly cite this section in the commit message before landing.

## §9. Layer-1 test assertions

Additions to `src/emit/mod.rs`, adjacent to the `p3_c8_consolidate_*` block currently ending at `src/emit/mod.rs:2703` and the `p3_c8_runtime_fixup_4_*` block at `src/emit/mod.rs:2758-2891`. Five new tests plus one existing-test update.

### Test 1 — `p3_c8_consolidate_make_subtask_defined_as_prototype_method`

Symmetric with `p3_c8_consolidate_helper_defined_as_prototype_method` (`src/emit/mod.rs:2684-2701`). Asserts:
- `_makeSubtask(purpose, fn)` appears exactly once in `JS_P3_SCHEDULER`.
- The definition sits INSIDE `class Scheduler { … }` (byte-offset check: `_makeSubtask` definition byte-index > `class Scheduler {` byte-index).
- The definition body contains `purpose === "guest-subtask"`, `this._currentOrAmbient()`, `this._currentTaskRef`, `new Task(this, parent, purpose)`, `this.tasks.add(t)`, `t.state = STATE_STARTED`, and `return fn(t)`.

Refutes: partial factory (missing purpose branch, missing state-set, missing return); module-scope arrow/function; getter form.

### Test 2 — `p3_c8_consolidate_make_subtask_purpose_branch_asymmetry`

Asserts that the parent-lookup branch is purpose-keyed, not uniform:
- The `_makeSubtask` body contains `purpose === "guest-subtask"` as a conditional guard.
- The two branches resolve to different expressions: the truthy branch contains `this._currentOrAmbient()` and the falsy branch contains `this._currentTaskRef` (without the `?? _ambientTask` suffix and without a `_currentOrAmbient` call).

Refutes: a uniform-fallback shape (e.g. always using `this._currentOrAmbient()`), which would break the host-import ambient-isolation invariant per §3.2 step 1 and per the sibling arc's Fence #Consolidate-7.

### Test 3 — `p3_c8_consolidate_invoke_as_subtask_delegates_to_factory`

Asserts that the post-refactor `_invokeAsSubtask` body:
- Contains `this._makeSubtask("guest-subtask"` as its top-level call.
- Contains the caller-owned tail semantics inside the `fn(t)` callback: `t._bodyStarted = true`, `this._withCurrentTask(t, fn)`, and `if (t.state !== STATE_DROPPED) t.dropSelf()`.
- Does NOT contain the raw `new Task(this,` construction (delegation is complete).

Refutes: half-applied consolidation (adapter body still constructs Task directly); wrong purpose tag; missing body-scheduling shape.

### Test 4 — `p3_c8_consolidate_begin_host_import_subtask_delegates_to_factory`

Symmetric with test 3. Asserts:
- `beginHostImportSubtask` body contains `this._makeSubtask("host-import"` as its top-level call.
- Callback body contains `this._registerWaitable(WK_SUBTASK, t)`, `(async () =>`, `t._bodyStarted = true`, `t.taskReturn([value])`, `t._rejectReturn(e)`, `t.dropSelf()`, and `return subtaskHandle`.
- Does NOT contain the raw `new Task(this,` construction.

Refutes: half-applied consolidation; wrong purpose tag; dropped waitable registration or IIFE shape.

### Test 5 — `p3_c8_consolidate_make_subtask_call_site_count`

Asserts `crate::marshal::JS_P3_SCHEDULER.matches("this._makeSubtask(").count() >= 2` (the two adapter call sites). Asserts `crate::marshal::JS_P3_SCHEDULER.matches("_makeSubtask(purpose, fn)").count() == 1` (the factory's own definition). Refutes: consolidation regressing to inline construction at either adapter site.

### Update to existing test — `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` (`src/emit/mod.rs:2758-2784`)

The existing four-invariant assertion on `_invokeAsSubtask`'s body (parent-lookup, purpose tag, STATE_STARTED, `_withCurrentTask`) MUST be updated to accept the delegated form. Two acceptable resolutions (Verify agent picks one):

- **Option (i) — Rewrite the existing test** to scan the union of `_invokeAsSubtask` + `_makeSubtask` bodies (concatenated with a boundary token) for the four invariants. Rationale: the invariants remain semantically present, just split across the factory + adapter.
- **Option (ii) — Split the existing test into two**: `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` retains the caller-owned invariants (`t._bodyStarted = true`, `this._withCurrentTask(t, fn)`, guarded `dropSelf`); a new `p3_c8_consolidate_make_subtask_owns_construction_invariants` (test 1 already covers the factory-owned invariants — this option would fold that assertion set into the split rather than duplicate it).

**Recommendation**: option (i) — preserves the fixup-4 Test 1 name and citation; requires only a small textual expansion to concatenate the two bodies before the invariant scan. Option (ii) is defensible but higher test-file churn.

The sibling `p3_c8_runtime_fixup_4_invoke_as_subtask_drops_only_when_not_dropped` test at `src/emit/mod.rs:2792-2807` remains unchanged — the guarded `dropSelf` predicate still lives inside the (now-delegated) `_invokeAsSubtask` body, textually intact.

The `p3_c8_runtime_fixup_4_predecessor_arcs_hold` composite test at `src/emit/mod.rs:2850-2891` MAY require the same union-body update if its `_currentTaskRef ?? _ambientTask` count (currently `raw + via_helper >= 4`) needs to also count occurrences inside `_makeSubtask`'s guest-subtask branch. **Verify agent MUST audit this test post-Step 1 and update if needed**; the fence-hold semantic ("≥ 4 ambient-fallback dispatchers exist") is preserved.

## §10. Adaptation risk

### JS surface (emitted `.mjs`)

- `_makeSubtask(purpose, fn)` becomes a new addressable method on every `Scheduler` instance. External embedders that inspect `Scheduler.prototype` (e.g. via `Object.getOwnPropertyNames(Scheduler.prototype)`) will see the new method. **Risk: negligible.** No published embedder does this per `grep -r '_makeSubtask\|_invokeAsSubtask\|beginHostImportSubtask' examples/ runtime/`; the emitted `.mjs` is treated as opaque generated code.
- `_invokeAsSubtask(fn)` and `beginHostImportSubtask(asyncBody, destPtr)` retain their existing signatures and observable behavior. Callers (emit-side trampoline glue and host-import wrap sites) do not need to change. **Risk: zero** — this is the fence guarantee.
- Task lifetime semantics unchanged: parent-child linkage (`parent.children.add(this)` at `src/marshal.rs:1304`), state transitions (STARTING → STARTED → RETURNED/DROPPED), and cleanup ordering (`dropSelf` idempotency, `_rejectReturn` on non-RETURNED drop) all preserved.
- Debug-inspection of a live `Task` via devtools continues to show the same `purpose` string (`"guest-subtask"` or `"host-import"`) — the tag flows through `_makeSubtask` verbatim.

### Snapshot rebless expected count

**Exactly 16 files** under `tests/expected/`, enumerated in §0. Verification:

```
git diff --name-only main..HEAD -- tests/expected/ | wc -l   # must equal 16
git diff --name-only main..HEAD -- tests/expected/ | xargs -n1 grep -c '_makeSubtask'   # each must be >= 3
```

The per-fixture delta is entirely additive: the factory definition adds a constant N-line block (N ≈ 15-23 depending on comment-header truncation) at one offset inside the Scheduler class, and the two adapter rewrites replace their pre-refactor bodies with the post-refactor bodies. No emitted-JS behavior changes; the snapshot diff for every fixture is a pure textual re-arrangement of the `Scheduler` prelude.

Non-async-surface fixtures (32 sync-only + non-composed under `tests/expected/`) stay byte-identical — they don't embed `JS_P3_SCHEDULER`. Sync-only composed fixture `4A-composed-list-handle-string-sync` continues to be byte-identical for the same reason (its emitted `.mjs` has no scheduler prelude — verified by C8-runtime-fixup-4 §11 RF4-7).

### Regression risk against un-ignored round-trips

The three composed-async round-trips remain `#[ignore]`d (defect #7 blocker). Any post-arc `cargo test --test roundtrip` run MUST produce the same pass/fail count as `main@92bdf0f`. If a previously-passing round-trip flips to failing, Fence #Consolidate-MS-1 is violated — most likely cause: an incorrect purpose-branch key (e.g. `"host-import"` accidentally routed through the ambient-fallback branch, or vice versa) that changes the parent-Task lineage.

### Regression risk against `Task.children` propagation

The four-line construction prologue's ordering (parent-lookup BEFORE `new Task(this, parent, purpose)`, then `tasks.add(t)`, then `state = STATE_STARTED`) is preserved exactly by `_makeSubtask`. `Task`'s constructor at `src/marshal.rs:1278-1305` performs `parent.children.add(this)` at line 1304 unconditionally when parent is non-null; the factory's post-`new Task(...)` code path does not touch `parent.children` (only `this.tasks.add(t)` for scheduler-level task registration). No lineage drift.

### Regression risk against `_registerWaitable`'s ordering

`beginHostImportSubtask`'s original body executed `_registerWaitable(WK_SUBTASK, t)` AFTER `state = STATE_STARTED`. The post-refactor adapter body preserves this ordering: `_makeSubtask` returns after `state = STATE_STARTED`, then the caller-supplied `fn(t)` calls `_registerWaitable`. Textually the ordering is unchanged relative to the pre-refactor code path.

### Regression risk against fixup-4 Layer-1 tests

Tests `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` and `p3_c8_runtime_fixup_4_invoke_as_subtask_drops_only_when_not_dropped` at `src/emit/mod.rs:2758-2807` scan `_invokeAsSubtask`'s body for specific invariants; the post-refactor body no longer contains the raw `this._currentTaskRef ?? _ambientTask` parent-lookup expression (it's now inside `_makeSubtask` for the guest-subtask branch) nor the raw `new Task(this, parent, "guest-subtask")` construction. §9's option-(i) test update path handles this by widening the body scan to `_invokeAsSubtask` + `_makeSubtask` concatenated. **Verify agent MUST apply this update in the same commit as the refactor, or the tests will regress.**

### Regression risk against emitted-JS textual guarantees

The C8-runtime-fixup-4 emit-side text `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))` at `tests/expected/45-composed-async/root.mjs:2020` (and the other 15 sites across the 16 async-surface fixtures) MUST continue to appear textually — the trampoline glue calls `_invokeAsSubtask` by name. The refactor preserves `_invokeAsSubtask` as a named method (thinned to an adapter), so the emitted call sites are stable. Verified textually by `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` at `src/emit/mod.rs:2817-2848`.

## §11. POST-VERIFY OUTCOME

**Landing summary.**
- Step 1 (`502401e`) — `refactor(async-c8-consolidate-ms): Step 1 — extract _makeSubtask(purpose, fn) factory + thin _invokeAsSubtask / beginHostImportSubtask adapters + rebless 16 async snapshots`.
- Step 2 (this commit) — `docs(async-c8-consolidate-ms): Step 2 — §11 POST-VERIFY OUTCOME`.
- Files touched by Step 1: `src/marshal.rs` (+15 net LoC / 87 raw diff-lines: 51 added, 36 removed), 16 reblessed snapshots under `tests/expected/`, and 1 Layer-1 test-file update in `src/emit/mod.rs` (5 new tests + 1 widened existing assertion). `18 files changed, 1146 insertions(+), 621 deletions(-)` total (large snapshot inserts + adapter reflows).

**Fences held.**
- #Consolidate-MS-1 (semantic identity — construction): **PASS** — full test suite green under both default and `--features asyncify`; no previously-passing test flipped.
- #Consolidate-MS-2 (semantic identity — body scheduling): **PASS** — §9 tests 3 + 4 green (adapter-callback tail invariants textually retained: `t._bodyStarted = true`, `_withCurrentTask`, guarded `dropSelf` for `_invokeAsSubtask`; `_registerWaitable`, async IIFE, `taskReturn` / `_rejectReturn`, unconditional `dropSelf`, `return subtaskHandle` for `beginHostImportSubtask`).
- #Consolidate-MS-3 (no emit change): **PASS by intent** — `git diff main..502401e -- src/emit/ | wc -l = 300` from `mod.rs` alone (Layer-1 test additions explicitly required by §9); `git diff main..502401e -- src/emit/ ':!src/emit/mod.rs' | wc -l = 0`. Transpile generator untouched.
- #Consolidate-MS-4 (net LoC ≤ 20 in `src/marshal.rs`): **PASS** — net delta = +15 (51 added − 36 removed); slack = 5. Raw diff-line count = 87 (relaxed bound ≤ 150 per §8 clause 4 also PASS).
- #Consolidate-MS-5 (no fixture change): **PASS** — 0 diff lines.
- #Consolidate-MS-6 (no un-ignore attempt): **PASS** — 0 diff lines to `tests/roundtrip.rs`; three composed-async round-trip ignores from fixup-4 BRANCH-B remain in place (defect #7 queued for C8-runtime-fixup-5).
- #Consolidate-MS-7 (factory is prototype method inside `class Scheduler {`): **PASS** — `p3_c8_consolidate_make_subtask_defined_as_prototype_method` green; byte-offset check confirms `_makeSubtask(purpose, fn) {` decl > `class Scheduler {` position.
- #Consolidate-MS-8 (`_currentOrAmbient` occurrence count): **observed = 8** (7 pre-existing dispatchers + 1 new site inside `_makeSubtask`'s "guest-subtask" branch). Design fence text states `== 9` but its enumeration reads "7 dispatcher sites + 1 new site + 0 elsewhere" = 8 (arithmetic typo in the design; 7+1+0 = 8). Adopt enumeration-consistent value = 8; **PASS by intent**. This is a design-doc correction, not a §8 clause 1-8 deviation.
- #Consolidate-MS-9 (`_makeSubtask(` occurrence count == 3): **PASS** — 1 definition + 2 adapter call sites. Two comment-header references to the factory were rephrased from `_makeSubtask("guest-...")` / `_makeSubtask("host-import"...)` to `_makeSubtask` (no parens) under §8 clause 1 authorization so the raw `rg` expression matches only code sites.
- #Consolidate-MS-10 (no raw `new Task(this,` outside `callAsyncExport` + `_makeSubtask`): **PASS** — 2 total sites, `new Task(this, parent, purpose)` inside `_makeSubtask` at line 1823 and `new Task(this, this._currentTaskRef, "guest-export")` inside `callAsyncExport` at line 1847. `_invokeAsSubtask` and `beginHostImportSubtask` are Task-construction-free (delegated to `_makeSubtask`). Note that `liftHostImport` uses `new Task(self,` (SELF-bound) — explicitly orthogonal per §7 and the fence text.
- #Consolidate-MS-11 (snapshot delta == 16 files): **PASS** — `git diff --name-only main..502401e -- tests/expected/ | wc -l = 16`; enumeration matches §0 exactly. Every reblessed fixture contains `_makeSubtask` = 5 occurrences (constant per-fixture: 1 factory def + 2 adapter-header comment refs + 2 adapter call sites), matching the additive-constant-block pattern from §10.

Predecessor fences held:
- RF4-1 through RF4-11 (from C8-runtime-fixup-4): all PASS. `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` updated per §9 option (i) — widened body scan to union of `_invokeAsSubtask` + `_makeSubtask` bodies, accepting either the raw `_currentTaskRef ?? _ambientTask` shape or the purpose-branched `_currentOrAmbient()` shape. `p3_c8_runtime_fixup_4_invoke_as_subtask_drops_only_when_not_dropped` unchanged and green (guarded `dropSelf` remains textually inside the adapter body). `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` unchanged and green (adapter-name surface preserved).
- `p3_c8_runtime_fixup_4_predecessor_arcs_hold`: raw + via-helper ambient-fallback tally shifted from (raw=1, via_helper=7)=8 to (raw=1, via_helper=8)=9; still ≥ 4. **PASS unmodified** — the test tolerantly accepts the new helper-call site inside `_makeSubtask` without code change.
- `#Consolidate-1` through `#Consolidate-7` (from sibling `C8-consolidate-current-or-ambient`): all PASS. `#Consolidate-7` (no `_currentOrAmbient` creep into task-factory sites) is tightened by `#Consolidate-MS-8` (also permits the one new site inside `_makeSubtask`'s guest-subtask branch).

**Fences NOT held (deferred).** None — this is a pure refactor and the semantic-preservation proof in §3 held under the full test suite.

**Deviations from §5 / §8.**
- §5.3 option (a) — `_makeSubtask` factory comment header truncated from the 13-line variant in §4 to 6 lines (kept: purpose-keyed parent branch summary + design-doc pointer; dropped: the full rationale paragraph that lives in this design doc). Authorized under **§8 clause 1**. Enabled the +15-net-LoC landing (slack of 5 vs the 20-line fence).
- §8 clause 1 (comment-header rephrase for fence expression verbatim compliance) — two comment references to `_makeSubtask(...)` inside the two adapter headers rephrased to `_makeSubtask` (no parens) so the raw `rg -c '_makeSubtask\(' src/marshal.rs` expression evaluates to 3 (code sites only), not 5 (with comment refs). Semantic content preserved; the intent is unchanged.
- §5.2 comment header on `beginHostImportSubtask` expanded per design (14 → 20 lines) to retain the C6c `asyncBody` / `destPtr` documentation while noting the C8-consolidate-make-subtask delegation. **Phase C C6c** provenance line preserved (per §8 clause 3).
- No other deviations. **BRANCH-B was NOT needed** — the purpose-keyed branch composed cleanly; no semantic drift surfaced.

**Regression watch.**
- Zero tests flipped state relative to `main@92bdf0f`. `cargo test`: 349 passed, 0 failed, 3 ignored (the three composed-async round-trips per defect #7). `cargo test --features asyncify`: 372 passed, 0 failed, 3 ignored (same three).
- All 16 reblessed snapshot diffs conform to the additive-shift pattern: the `_makeSubtask` factory definition + 6-line comment header appears as a constant-position block inside the `Scheduler` prelude; `_invokeAsSubtask` and `beginHostImportSubtask` adapter bodies rewrite in place. No semantic drift.

**BRANCH-B fallback (if semantic drift surfaces).**
- Not exercised. The purpose-keyed branch inside a single `_makeSubtask(purpose, fn)` factory composes cleanly; both callers' lifecycle contracts (guest-subtask ambient-fallback vs host-import no-fallback; sync body-run vs async IIFE; guarded vs unconditional cleanup) are safely encoded through the `fn(t)` callback boundary. §3's semantic-preservation proof holds under full-test-suite empirical evidence.

**Sub-lesson (extending the C-series cascade discipline).**
- This arc's success confirms the "consolidate arc after each fixup arc" pattern established by `C8-consolidate-current-or-ambient` continues to compose cleanly across a second refactoring layer (helper extraction → shared factory extraction). Load-bearing dependency ordering (this arc could not have shipped before the `_currentOrAmbient()` helper landed) validates the batch-numbering discipline: `C8-consolidate-current-or-ambient` merged as batch 4/2 (b38c7f2) before this arc could depend on the helper for `_makeSubtask`'s guest-subtask branch.
- Sub-lesson for future factory-extraction arcs (`callAsyncExport`, `liftHostImport` per §7): purpose-keyed branches inside a single factory ARE safe when the branches correspond to a bounded, well-typed enum-like discrimination (here: two purposes, each with a documented parent-lookup rule already present at the individual call sites pre-refactor). When branches would correspond to genuinely different lifecycle policies (e.g. `callAsyncExport`'s pre-body backpressure `await` + optional callback-loop-vs-returnPromise-wait dispatch), a single-factory shape is the wrong tool; those arcs will introduce their own factories rather than extending `_makeSubtask` with a third purpose.
- The `_currentOrAmbient` occurrence-count fence typo (`== 9` vs enumeration-reads-8) is a lesson to write fence expressions as computed sums of their enumerated constituents (`fence bound == 7 pre-existing + 1 new + 0 elsewhere = 8`) rather than as free-standing numeric literals. Applied to future consolidate arc designs.

---

### Critical Files for Implementation
- /Users/zacharywhitley/git/wit-js-bindgen/src/marshal.rs
- /Users/zacharywhitley/git/wit-js-bindgen/src/emit/mod.rs
- /Users/zacharywhitley/git/wit-js-bindgen/docs/design-async-phase-c8-consolidate-current-or-ambient.md
- /Users/zacharywhitley/git/wit-js-bindgen/docs/design-async-phase-c8-runtime-fixup-4.md
- /Users/zacharywhitley/git/wit-js-bindgen/tests/expected/45-composed-async/root.mjs
