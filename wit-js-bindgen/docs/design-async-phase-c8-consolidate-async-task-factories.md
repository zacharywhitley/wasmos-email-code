# Phase C C8-consolidate-async-task-factories — fold `callAsyncExport` and `liftHostImport` construction prologues through the existing `_makeSubtask(purpose, fn)` factory (Option C, pure refactor, zero behavioral change)

Follow-on consolidation arc chained off C8-consolidate-invoke-reading (batch-6 arc-2, `d0fb262`) and the original C8-consolidate-make-subtask (batch-5 arc-2). Introduces zero new methods, deletes zero methods, and does NOT touch the `_makeSubtask(purpose, fn)` factory body. Rewrites `Scheduler.callAsyncExport(coreFn, flatArgs, liftReturn)` (`src/marshal.rs:1867-1912`) and `Scheduler.liftHostImport(impl)` (`src/marshal.rs:2103-2126`) from hand-written bodies (each with its own copy of the four-line construction prologue) into thin adapters that delegate construction to the already-landed `_makeSubtask("<purpose>", (t) => { … })` factory, using the else-branch (no ambient fallback). **Byte-for-byte semantic equivalence** is a Fence-level invariant: the four-line construction prologue (parent-lookup + `new Task` + `this.tasks.add` + `state = STATE_STARTED`) is expressed in ONE place instead of THREE (was: `_makeSubtask` + `callAsyncExport` + `liftHostImport`; becomes: `_makeSubtask` only); every divergent tail (async body wrap, callback-loop dispatch, returnPromise-await, `taskReturn`/`_rejectReturn` cleanup) stays in the caller via `fn(t)`; no state transitions, no method signatures, no emit-side output, no wire outputs change. `liftHostImport` requires a co-incident shape shift from `async function(...args) { … }` to `async (...args) => …` so `this` lexically resolves to the Scheduler (obviating the `const self = this` capture); the change is semantically equivalent for every consumer (no `arguments`, no `new`, no `this` inside the returned wrapper — pre-refactor `this` inside the function form was already `undefined` under strict-mode ES-modules, so no consumer can depend on it). Blast radius: 1 source file (`src/marshal.rs`, `JS_P3_SCHEDULER` prelude only) plus 16 async-surface fixture snapshots reblessed. Baseline: main at `b76c5ef` (batch-6 tip). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-consolidate-async-task-factories/`.

---

## §0. TL;DR

- **Pure refactor**, chained from `C8-consolidate-invoke-reading` (`docs/design-async-phase-c8-consolidate-invoke-reading.md`, LANDED as `d0fb262`) and the original `C8-consolidate-make-subtask` (`docs/design-async-phase-c8-consolidate-make-subtask.md`, LANDED as batch-5 arc-2). Both predecessors explicitly enumerated `callAsyncExport` and `liftHostImport` as deferred follow-up consolidations. Make-subtask §7: *"`callAsyncExport` task-factory consolidation … Does not fit `_makeSubtask`'s synchronous `fn(t)` shape without invasive changes."* and *"`liftHostImport` wrapper-factory consolidation … requires either a static-form helper … or a rewrite of `liftHostImport` to use a `this`-bound arrow returned from a factory method."* Invoke-reading §10 restated the same two as items 1 and 2. This arc re-weighs both concerns and finds:
  - `callAsyncExport`'s async tail composes cleanly through the `fn(t)` boundary — `_makeSubtask` returns `fn(t)`'s return value unchanged, and if `fn` is an `async` arrow, its promise flows through the synchronous factory into the outer `async callAsyncExport` transparently. Make-subtask §7's "invasive changes" concern is refuted by the pattern that batch-5 arc-2 already established for `beginHostImportSubtask`'s async IIFE tail.
  - `liftHostImport`'s `self`-capture is an incidental consequence of using `async function(...args)` instead of `async (...args) =>`; converting to arrow-form eliminates the capture and enables the `this._makeSubtask(...)` delegation. Shape-shift safety is proven in §3.2 by exhaustive `this`/`arguments`/`new.target`/`.length`/`.name` analysis.
- **Fix scope**: rewrite `callAsyncExport` (`src/marshal.rs:1867-1912`) and `liftHostImport` (`src/marshal.rs:2103-2126`) as thin adapters that call `this._makeSubtask("<purpose>", async (t) => { … })`. No `_makeSubtask` factory body change. No `_invokeAsSubtask` / `_invokeAsSubtaskReadingReturn` / `beginHostImportSubtask` change (already thin adapters). No emit-side change. No fixture WAT / `.wasm` change.
- **Purpose values**: `callAsyncExport` uses `"guest-export"` (new to `_makeSubtask`, routes through the existing else-branch → `this._currentTaskRef`, semantically identical to the raw form). `liftHostImport` uses `"host-import"` (already used by `beginHostImportSubtask`). No new purpose branches added to `_makeSubtask`.
- **Snapshot rebless enumeration** (evidence: `grep -rln "let _ambientTask" tests/expected/ | wc -l` at `b76c5ef` returns 16): **16 files** — same async-surface set that reblessed at every prior consolidate arc (JS_P3_SCHEDULER embedded verbatim in all 16):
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
- **Round-trip un-ignore**: none. Pure refactor; the three composed-async round-trip ignores from the fixup-5 → fixup-6 → fixup-7 cascade remain in their current state (BRANCH-B on `b76c5ef` from batch-6 arc-1 handoff).
- **Expected LoC delta**: negative. Individual candidate accounting in §5. Total expected: **−8 to −10 net** in `src/marshal.rs` (callAsyncExport ≈ −2, liftHostImport ≈ −8; comment-header touches +1 to +2). Falls within CATF-3 bound (`abs(δ) ≤ 20 AND δ ≤ −4`).

## §1. Context & prior arcs

Three predecessor arcs shipped the `_makeSubtask` factory and progressively consolidated the four subtask-lifecycle-owning methods in `src/marshal.rs`:

1. **`C8-consolidate-make-subtask`** (batch-5 arc-2, LANDED as batch-5 tip): introduced `_makeSubtask(purpose, fn)` at `src/marshal.rs:1820-1828` and rewrote `_invokeAsSubtask` (`src/marshal.rs:1836-1842`) and `beginHostImportSubtask` (`src/marshal.rs:2148-2166`) as thin adapters. §7 explicitly deferred `callAsyncExport` and `liftHostImport` on complexity grounds.
2. **`C8-consolidate-invoke-reading`** (batch-6 arc-2, LANDED as `d0fb262`): rewrote `_invokeAsSubtaskReadingReturn` (`src/marshal.rs:1853-1863`) as a third thin adapter — Option C thin-adapter pattern established here as the canonical consolidation shape. §10 re-enumerated `callAsyncExport` and `liftHostImport` as items 1 and 2 of the deferred queue, restating the concerns from make-subtask §7.
3. **`C8-runtime-fixup-6`** (batch-6 arc-1, LANDED as `b76c5ef`, BRANCH-B): defect #9 (canon `lower(async)` retPtr write in cross-scope trampoline). Handoff to fixup-7. Orthogonal to this arc's refactor.

**Current state on `b76c5ef`** — `grep -n "new Task(" src/marshal.rs` shows exactly THREE construction sites:
- `src/marshal.rs:1824` — `new Task(this, parent, purpose)` — inside `_makeSubtask` factory (the ONE canonical construction site).
- `src/marshal.rs:1869` — `new Task(this, this._currentTaskRef, "guest-export")` — inside `callAsyncExport` (this arc's candidate A).
- `src/marshal.rs:2107` — `new Task(self, parent, "host-import")` — inside `liftHostImport`'s returned async function (this arc's candidate B).

Post-refactor target: **ONE** raw `new Task(...)` construction site (inside `_makeSubtask`).

**This is that arc.** The prior arcs established the pattern; this arc completes the enumeration.

## §2. Current shape (verbatim from `src/marshal.rs` @ `b76c5ef`)

### §2.1. `_makeSubtask(purpose, fn)` factory — `src/marshal.rs:1814-1828` (UNTOUCHED by this arc)

```javascript
// Phase C C8-consolidate-make-subtask — shared subtask-construction
// factory. Unifies the four-line prologue used by _invokeAsSubtask
// (purpose="guest-subtask", ambient-fallback parent) and
// beginHostImportSubtask (purpose="host-import", no-fallback parent).
// Body scheduling + cleanup shape stays in caller via `fn(t)` — see
// design-async-phase-c8-consolidate-make-subtask.md §3.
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

**Key semantic** — `_makeSubtask` is synchronous and returns exactly `fn(t)`. If `fn` is an `async` arrow, `fn(t)` returns a Promise, which `_makeSubtask` returns unmodified. The caller (an outer `async` method) awaits that Promise transparently. This closes the "invasive changes" concern raised in make-subtask §7 for the `callAsyncExport` case — no factory rewrite is needed to route async-tail callers through the factory.

### §2.2. `callAsyncExport(coreFn, flatArgs, liftReturn)` — `src/marshal.rs:1865-1912`

```javascript
// Async-lifted export entry — called from _exports[name] wrapper
// at C5a. Not wired at C3.
async callAsyncExport(coreFn, flatArgs, liftReturn) {
    if (this.backpressure > 0) await this._awaitBackpressureRelease();
    const t = new Task(this, this._currentTaskRef, "guest-export");
    this.tasks.add(t);
    // Phase C C8-runtime-fixup-2 — advance STARTING → STARTED
    // BEFORE coreFn so a callback-lifted guest whose entry body
    // synchronously invokes canon task.return (fixture 45-runtime
    // $produce) satisfies Task.taskReturn's state guard. Matches
    // liftHostImport / beginHostImportSubtask ordering.
    t.state = STATE_STARTED;
    t._bodyStarted = true;
    let packed;
    try {
        packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
    } catch (e) {
        t.dropSelf();
        throw e;
    }
    // §F2 — two-mode dispatch. If the guest was lifted WITH a
    // Callback canonical option, drive the callback loop.
    // Otherwise (no-callback lift), the guest ran to task.return
    // synchronously (or via its own scheduler-owned waitables) and
    // there is nothing to loop — just wait on returnPromise. The
    // pre-critique draft always invoked this.callbackFn(...) and
    // null-crashed on non-callback lifts.
    if (this.callbackFn !== null) {
        await this._runCallbackLoop(t, packed);
    } else if (packed !== 0) {
        // No-callback lift: guest shape is `func() -> future<T>`
        // at the wire and must not return a non-zero packed value.
        // Fail loud rather than silently drop callback state.
        throw new WebAssembly.RuntimeError(
            "async lift without Callback returned non-zero packed value " + packed);
    }
    // Phase C C5a — resolve returnPromise's values through the
    // caller-supplied liftReturn closure. Prior to C5a this method
    // accepted `liftReturn` as an unused parameter (surface-only at
    // C3). The emitted wrapper at C5a passes a `(values) => _lift…
    // (values[0])` closure to unwrap the single-return array back
    // to the caller's expected scalar (see wrapper emit in
    // src/emit/js.rs `emit_async_export_body`). Missing closure →
    // no-op identity so ad-hoc callers stay backwards-compatible.
    const values = await t.returnPromise;
    return liftReturn ? liftReturn(values) : values;
}
```

### §2.3. `liftHostImport(impl)` — `src/marshal.rs:2099-2126`

```javascript
// Host-import wrapper factory — invoked by the emitted per-import
// glue at C5b. Not wired at C3. Every re-entry into guest / user
// code that could itself invoke a scheduler intrinsic goes through
// `_withCurrentTask` (§F10).
liftHostImport(impl) {
    const self = this;
    return async function(...args) {
        const parent = self._currentTaskRef;
        const t = new Task(self, parent, "host-import");
        self.tasks.add(t);
        t.state = STATE_STARTED;
        try {
            // Phase C C6d — the async body has actually begun
            // (past the microtask boundary). subtaskCancel keys off
            // this flag to discriminate CANCELLED_BEFORE_STARTED
            // vs CANCELLED_BEFORE_RETURNED.
            t._bodyStarted = true;
            const result = await impl(...args, { signal: t.abort.signal });
            t.taskReturn(result);
            return result;
        } catch (e) {
            t._rejectReturn(e);
            throw e;
        } finally {
            t.dropSelf();
        }
    };
}
```

**Note on `liftHostImport` wire status** — `grep -rn "liftHostImport" src/` at `b76c5ef` returns ZERO emit-side call sites (only comment references in `src/marshal.rs` and one comment in `src/emit/mod.rs:2390`). The method is DECLARED in `JS_P3_SCHEDULER` but NOT invoked by any generated JS — the async-lower emit path goes through `_scheduler.beginHostImportSubtask(async () => { … })` per `src/emit/js.rs:2508`. `liftHostImport` remains a declared-but-unwired API surface (marshal.rs:1161 notes "C5b wires async-lower emit onto `Scheduler.liftHostImport`" as an unfulfilled intent). This arc does NOT delete it — deletion would be a semantic API change; consolidation is a shape-preserving DRY win. See §8 for the non-goal.

## §3. Candidate scoring

Two direct candidates surveyed. No divergent-tail candidates (both consolidation shapes fit make-subtask §3.3 "divergent tails stay in caller" cleanly through `async` arrow `fn(t)` callbacks). One adjacent refactor discovered en route.

### §3.1. Candidate A — `callAsyncExport` (DIRECT, RECOMMENDED)

**Duplication inventory** — the four-line construction prologue between `_makeSubtask("<no-fallback>", …)`'s effect and `callAsyncExport`'s current body:

| Concern | `_makeSubtask(purpose, fn)` else-branch produces | `callAsyncExport` currently duplicates |
|---|---|---|
| Parent lookup | `parent = this._currentTaskRef` (else-branch when purpose ≠ "guest-subtask") | `this._currentTaskRef` inlined into `new Task` arg |
| Task construction | `new Task(this, parent, purpose)` with caller-supplied purpose | `new Task(this, this._currentTaskRef, "guest-export")` |
| Registration | `this.tasks.add(t)` | `this.tasks.add(t)` (verbatim) |
| State advance | `t.state = STATE_STARTED` | `t.state = STATE_STARTED` (verbatim) |
| Return-value flow | `return fn(t)` | Wrapped as `fn(t)` if this arc lands |

**Divergent-tail inventory** (stays in adapter body per make-subtask §3.3):

| Concern | Adapter-owned tail |
|---|---|
| Pre-construction | `if (this.backpressure > 0) await this._awaitBackpressureRelease();` (BEFORE `return this._makeSubtask(...)`) |
| Body flag (sync) | `t._bodyStarted = true` |
| Body execution + drop-on-throw | `let packed; try { packed = this._withCurrentTask(t, () => coreFn(...flatArgs)); } catch (e) { t.dropSelf(); throw e; }` |
| Two-mode dispatch (§F2) | `if (this.callbackFn !== null) { await this._runCallbackLoop(t, packed); } else if (packed !== 0) { throw new WebAssembly.RuntimeError(...); }` |
| returnPromise-await + liftReturn (§C5a) | `const values = await t.returnPromise; return liftReturn ? liftReturn(values) : values;` |

**Semantic-identity proofs**:

1. **Parent lookup**: `_makeSubtask`'s else-branch (i.e. any purpose ≠ "guest-subtask") uses `parent = this._currentTaskRef`. Pre-refactor `callAsyncExport` inlines the exact same expression. Byte-for-byte equivalent.
2. **Purpose tag**: `"guest-export"` is passed to `new Task(this, parent, purpose)`. Task's `purpose` field is set to `"guest-export"` — same tag as pre-refactor. Devtools inspection unchanged.
3. **Async return-value flow**: `_makeSubtask` is synchronous and does `return fn(t)`. `fn` is now `async (t) => { … }` — invocation returns a Promise. `_makeSubtask` returns that Promise. `callAsyncExport` is `async`, and its `return this._makeSubtask(...)` returns a Promise which resolves to `fn(t)`'s eventual value. The outer `await callAsyncExport(...)` at the emit-site (`_scheduler.callAsyncExport(...)`) unwraps that Promise. Semantically identical to pre-refactor where the whole body was in one `async` function.
4. **Pre-construction backpressure `await`**: the `await _awaitBackpressureRelease()` happens BEFORE `return this._makeSubtask(...)` — outside the factory. Zero interaction with `_makeSubtask`'s synchronous prologue. Preserved verbatim.
5. **§C5a `t.returnPromise` resolution**: `t` inside the `fn(t)` callback is the same Task instance the factory created. `t.returnPromise` was populated at Task construction (`src/marshal.rs:1291-1298` region). Its resolution path (`taskReturn` / `_rejectReturn`) is unchanged. Byte-for-byte equivalent.

**Conclusion — Candidate A is a CLEAN OPTION-C consolidation.** No factory change. No new purpose branch. Score: **DIRECT, RECOMMENDED, ~−2 net LoC.**

**Refutation of make-subtask §7's concern** — make-subtask §7 wrote: *"[callAsyncExport] Does not fit `_makeSubtask`'s synchronous `fn(t)` shape without invasive changes."* This is FALSE. `_makeSubtask` is synchronous in the sense that its own body executes synchronously, but it returns `fn(t)` unchanged — including any Promise `fn` might return. The `async (t) => { … }` callback pattern is exactly what `beginHostImportSubtask` already uses (batch-5 arc-2 established this shape at `src/marshal.rs:2149`, where `(t) => { … (async () => {…})(); return subtaskHandle; }` internally launches an async IIFE). Candidate A uses a slightly different shape (an outer `async` callback) that composes cleanly because `_makeSubtask` doesn't `await` — it just returns.

### §3.2. Candidate B — `liftHostImport` (DIRECT with shape-shift, RECOMMENDED)

**Duplication inventory** — the four-line construction prologue between `_makeSubtask("host-import", …)`'s effect and `liftHostImport`'s current returned-wrapper body:

| Concern | `_makeSubtask` else-branch produces | `liftHostImport`'s wrapper currently duplicates |
|---|---|---|
| Parent lookup | `parent = this._currentTaskRef` (via factory else-branch) | `const parent = self._currentTaskRef;` |
| Task construction | `new Task(this, parent, purpose)` | `const t = new Task(self, parent, "host-import");` |
| Registration | `this.tasks.add(t)` | `self.tasks.add(t);` |
| State advance | `t.state = STATE_STARTED` | `t.state = STATE_STARTED;` |
| Return-value flow | `return fn(t)` | Wrapped as `fn(t)` if this arc lands |

**Divergent-tail inventory**:

| Concern | Adapter-owned tail |
|---|---|
| Body flag (sync at first await) | `t._bodyStarted = true` |
| Body execution + result unwrap | `const result = await impl(...args, { signal: t.abort.signal }); t.taskReturn(result); return result;` |
| Catch → reject-and-rethrow | `catch (e) { t._rejectReturn(e); throw e; }` |
| Finally → unconditional drop | `finally { t.dropSelf(); }` |

**Shape-shift required**: `async function(...args) { … }` → `async (...args) => …`. The `self = this` capture at `src/marshal.rs:2104` exists ONLY because `async function(...args)` has its own `this` binding (which is `undefined` under strict-mode ES modules when the wrapper is called as a free function by the emit-side glue). Converting to arrow-form makes `this` inherit lexically from the enclosing `liftHostImport` method → `this === Scheduler` → the `self` capture is redundant → the wrapper body can call `this._makeSubtask("host-import", async (t) => { … })` directly.

**Shape-shift safety proof** — exhaustive enumeration of every observable difference between `async function(...args) { body }` and `async (...args) => { body }`:

| Property | `async function(...args)` | `async (...args) =>` | Impact on `liftHostImport` |
|---|---|---|---|
| `this` binding | Own; `undefined` in strict-mode ES modules when called as free function | Lexical (inherits from enclosing method) | Wrapper body does NOT reference `this` (uses `self`) — arrow-form's inherited `this === Scheduler` is exactly what `self` was capturing. **Semantically identical.** |
| `arguments` object | Available | Not available | Wrapper body uses `...args` rest parameter, NOT `arguments`. **Semantically identical.** |
| `new.target` | Available (undefined outside `new`) | Not available | Wrapper is never called with `new` (returned to emit-side glue as a plain callable). **Semantically identical.** |
| `.name` property | `""` (anonymous) | `""` (anonymous) | Neither form has a name. **Semantically identical.** |
| `.length` property | 0 (rest param has no arity contribution) | 0 (same) | **Semantically identical.** |
| `.prototype` property | Present (unused for `async` — always `undefined`-like) | Absent | No consumer uses `.prototype` on this wrapper. **Semantically identical.** |
| `Function.prototype.call/apply/bind` | Rebinds `this` | Ignores `this` rebinding | No consumer rebinds `this` on this wrapper. **Semantically identical.** |
| Constructibility (`new`) | Not constructible (`async function` throws) | Not constructible (arrow throws) | Neither is constructible; no consumer attempts it. **Semantically identical.** |
| First-await microtask timing | Sync execution until first `await`; then microtask suspend | Sync execution until first `await`; then microtask suspend | Identical. **Semantically identical.** |

**Wire safety** — `grep -rn "liftHostImport" src/emit/` at `b76c5ef` returns exactly ONE occurrence (`src/emit/mod.rs:2390`, a comment reference). `liftHostImport` is NOT invoked by any generated JS on `b76c5ef` — see §2.3 note. Any future emit-side wire-up (fulfilling the "C5b wires async-lower emit onto `Scheduler.liftHostImport`" intent at `src/marshal.rs:1161`) that treats the returned value as a plain awaitable callable is unaffected by the shape shift.

**Conclusion — Candidate B is a DIRECT consolidation requiring a small shape shift.** The shape shift is safe under exhaustive property-by-property enumeration. Score: **DIRECT, RECOMMENDED, ~−8 net LoC.**

**Refutation of make-subtask §7's concern** — make-subtask §7 wrote: *"Uses `self`-bound task construction (`new Task(self, parent, "host-import")`) to preserve the outer-scheduler reference across an async-fn boundary."* This is TRUE-but-incidental. The `self` capture exists because of the `async function` shape choice, not because of a fundamental lifecycle constraint. Converting to `async` arrow eliminates the need for the capture, making `this._makeSubtask(...)` viable. Make-subtask §7's "requires either a static-form helper … or a rewrite" — this arc chooses the "rewrite" path, and finds it small (7 lines removed, 0 lines added at the wrapper) rather than "invasive".

### §3.3. Candidate C — adjacent refactor: `_makeSubtask` comment header re-enumeration

The `_makeSubtask` factory comment header at `src/marshal.rs:1814-1819` currently enumerates TWO consumers (`_invokeAsSubtask` and `beginHostImportSubtask`). Post-arc there are FOUR (`_invokeAsSubtask`, `_invokeAsSubtaskReadingReturn`, `beginHostImportSubtask`, `callAsyncExport`, `liftHostImport` — actually FIVE). Two options:

- **Option (a) — condense to purpose-list format**: rewrite the header to enumerate PURPOSES (guest-subtask / host-import / guest-export) rather than METHODS. Yields a stable header that doesn't drift as adapters are added.
- **Option (b) — enumerate all five adapters**: extends the current form.

Option (a) is preferred for future-proof stability. Estimated header delta: +1 line (adds "guest-export" purpose citation; condenses adapter enumeration).

### §3.4. Non-candidates (divergent or already-consolidated)

| Site | `src/marshal.rs` | Status | Reason |
|---|---|---|---|
| `_makeSubtask` | `:1820-1828` | Factory | THE factory — construction lives here. Untouched by this arc. |
| `_invokeAsSubtask` | `:1836-1842` | Already thin adapter | Batch-5 arc-2 landing. Untouched. |
| `_invokeAsSubtaskReadingReturn` | `:1853-1863` | Already thin adapter | Batch-6 arc-2 landing. Untouched. |
| `beginHostImportSubtask` | `:2148-2166` | Already thin adapter | Batch-5 arc-2 landing. Untouched. |

**Total `new Task(this,` sites post-arc**: 1 (the `_makeSubtask` factory only). The `new Task(self, ...)` in `liftHostImport` disappears via the arrow-form shape shift. **All raw `new Task(...)` construction is consolidated to the factory.**

No `_scheduler.spawn(...)` sites exist in `src/marshal.rs` (`grep -n "_scheduler\.spawn" src/marshal.rs` returns nothing) — the "spawn" language was scratched during batch-5 design and never landed.

## §4. Consolidation decisions

### §4.1. Candidate A — Option C (thin adapter, caller-side name preserved) — CHOSEN

Symmetric with `_invokeAsSubtask` / `_invokeAsSubtaskReadingReturn` / `beginHostImportSubtask` — the three prior consolidations. `callAsyncExport` remains named `callAsyncExport` on the emit-side call surface (`_scheduler.callAsyncExport(...)` at `src/emit/js.rs:2237, 2244, 2251` unchanged). Its body becomes a two-line adapter around `this._makeSubtask("guest-export", async (t) => { … })`.

Options A (mode parameter) and B (new purpose value semantic overload) refuted for reasons identical to invoke-reading §4 — Option A violates make-subtask §3.3 "divergent tails stay in caller" by pulling body scheduling into the factory; Option B overloads the `purpose` string with routing semantics that grep loses.

### §4.2. Candidate B — Option C-with-shape-shift — CHOSEN

Distinct sub-decision because of the `async function` → `async` arrow shape shift. Alternatives weighed:

- **Option B-α (chosen)**: convert `async function(...args)` to `async (...args) =>`, drop `self = this`, use `this._makeSubtask("host-import", async (t) => { … })`. Safety analysis in §3.2 (property-by-property enumeration).
- **Option B-β (rejected)**: keep `async function(...args)`, introduce a static-form helper `Scheduler._makeSubtaskStatic(scheduler, purpose, fn)`. Rejected because: (i) it doubles the factory API surface; (ii) it violates the "prototype method" invariant established by fence `#Consolidate-MS-7`; (iii) makes future call-site auditing harder (two forms to grep for).
- **Option B-γ (rejected)**: leave `liftHostImport` untouched. Rejected because: (i) leaves the last remaining raw `new Task(...)` construction site outside the factory; (ii) invoke-reading §10 item 2 explicitly enqueues this consolidation as a follow-up; (iii) the shape-shift risk is empirically zero under §3.2's exhaustive property enumeration.

### §4.3. Combined arc scope

Both candidates land atomically in this arc. Rationale: (i) both are small (single-file, ≤ 15 diff-lines each in `src/marshal.rs` excluding fixtures); (ii) both rebless the same 16 fixtures — combining halves the CI cost; (iii) a mid-arc BRANCH-B rollback (§9) permits per-candidate isolation if either surfaces an unexpected issue during Verify.

## §5. Per-candidate numeric fences (CATF-*)

Fence naming: **CATF** = **C**onsolidate-**A**sync-**T**ask-**F**actories.

- **CATF-1 (helper-count fence).**
  - `grep -c "async callAsyncExport(coreFn, flatArgs, liftReturn) {" src/marshal.rs` == 1 BEFORE and == 1 AFTER (method not deleted, only thinned).
  - `grep -c "liftHostImport(impl) {" src/marshal.rs` == 1 BEFORE and == 1 AFTER (method not deleted, only thinned).
  - `grep -c "_makeSubtask(" src/marshal.rs` code-site occurrence count: **4 BEFORE** (1 def + 3 call sites: `_invokeAsSubtask`, `_invokeAsSubtaskReadingReturn`, `beginHostImportSubtask`) and **6 AFTER** (1 def + 5 call sites: adds `callAsyncExport` and `liftHostImport`). Note: comment-header text-matches may inflate raw grep count by up to +3 (as observed in invoke-reading §11 for the 5-vs-4 discrepancy); assess CATF-1's semantic intent via CATF-8's call-site count, not raw grep.

- **CATF-2 (single-file blast fence).** `git diff main..HEAD --name-only -- src/ | grep -v tests/expected | wc -l` == 1 (post Step 1). Only `src/marshal.rs` is touched by the refactor. `src/emit/mod.rs` may be touched by Step 2 (Layer-1 test additions + widening) — that touch is authorized and does NOT count against this fence per invoke-reading CIR-6's precedent (test-scaffolding-only src/emit/mod.rs edits are permitted).

- **CATF-3 (LoC net delta fence — target: net negative).** `git diff main..HEAD -- src/marshal.rs | grep -E '^[-+][^-+]' | awk '/^-/{r++} /^+/{a++} END{print a-r}'` shows a NET NEGATIVE delta. Per-candidate contribution:
  - `callAsyncExport` refactor: body shrinks by ~2 code lines (removes 3 construction lines; adds 2 wrapper lines: `return this._makeSubtask("guest-export", async (t) => {` and `});`); comment header rewords by ~+1 line to cite this arc. Net: **~−1**.
  - `liftHostImport` refactor: body shrinks by ~8 code lines (removes 6 construction + capture lines: `const self = this;`, `const parent = self._currentTaskRef;`, `const t = new Task(self, parent, "host-import");`, `self.tasks.add(t);`, `t.state = STATE_STARTED;`, and unwraps `async function(...args)` → `async (...args) =>`); adds 2 wrapper lines (`return this._makeSubtask("host-import", async (t) => {` and `});`); comment header rewords by ~+1 line to cite this arc. Net: **~−7**.
  - `_makeSubtask` comment-header re-enumeration (Candidate C): net **+1**.
  - **Total expected**: **~−7 net** (range: −4 to −10).
  - Fence bound: **`abs(δ) ≤ 20 AND δ ≤ −4`**. Rationale for lower bound: both consolidations are known-clean; a net delta above −4 signals a botched adapter (extra scaffolding). Rationale for upper bound: `abs(δ) ≤ 20` accommodates comment-header expansion / truncation slack without hiding a runaway refactor.

- **CATF-4 (snapshot rebless slack fence).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 16, exactly matching the §0 enumeration. Each of the 16 fixtures sees the same uniform net LoC shift at the two adapter body offsets. Non-async-surface fixtures (all sync-only fixtures) stay byte-identical (they don't embed `JS_P3_SCHEDULER`).

- **CATF-5 (Layer-1 test-count monotone-non-decreasing).** `cargo test --lib p3_c8_` — pre-arc count on `b76c5ef` must be recorded at Step 0; post-arc count must be **pre-arc count + 2** (the two new §8 delegation-shape tests). If any pre-arc test flips from PASS to FAIL, this fence is violated and Verify rolls back. Widening of `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` (`src/emit/mod.rs:2540-2558`) is authorized per §8.3 and does NOT change the pass count.

- **CATF-6 (no emit-side transpile change).** `git diff main..HEAD -- src/emit/transpile.rs | wc -l` == 0. `src/emit/js.rs` (async-export wrap-site emit at `:2237, 2244, 2251` and async-lower wrap-site emit at `:2508`) UNCHANGED. `src/emit/mod.rs` touch limited to test additions + widening (Step 2 only).

- **CATF-7 (no fixture / WAT change).** `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.

- **CATF-8 (`_makeSubtask` call-site count monotone-tightened).** `#Consolidate-MS-9` from batch-5 arc-2 asserts `>= 2` `this._makeSubtask(` call sites; batch-6 arc-2 arrived at 3; post-arc there are **5**. The existing `>= 2` assertion continues to pass. Optional test tightening (recommended): update `p3_c8_consolidate_make_subtask_call_site_count` at `src/emit/mod.rs:2963-2976` to assert `>= 5` (still monotone-safe against future consolidations). Deferred if the assertion widening surfaces friction — the `>= 2` bound is monotone-safe alone.

- **CATF-9 (raw `new Task(this,` count reduced to exactly 1).** `grep -c "new Task(this," src/marshal.rs` == 3 PRE-ARC (`_makeSubtask:1824`, `callAsyncExport:1869`, plus `_invokeAsSubtaskReadingReturn`'s absence was CIR-9's post-arc goal for batch-6 arc-2, which achieved count 2). Batch-6 arc-2 achieved `count == 2` (per invoke-reading §11 CIR-9 outcome). This arc drives it to **`count == 1`** (only the `_makeSubtask` factory contains the raw construction; `callAsyncExport` migrates to `_makeSubtask("guest-export", ...)`). Post-arc: `grep -c "new Task(this," src/marshal.rs` MUST equal 1.

- **CATF-10 (raw `new Task(self,` count reduced to zero).** PRE-ARC: `grep -c "new Task(self," src/marshal.rs` == 1 (`liftHostImport:2107`). POST-ARC: MUST equal 0. Absence of `new Task(self,` is the surface-level marker that Candidate B's shape shift landed correctly (arrow inherits `this` → no `self` capture → no `Task(self, ...)`).

- **CATF-11 (round-trip status preserved).** `grep -c '^#\[ignore' tests/roundtrip.rs` unchanged pre- vs post-arc (currently 3 per invoke-reading §11 CIR-10 and fixup-6 handoff). This arc does NOT flip any ignore; defect #9 remains queued for fixup-7.

- **CATF-12 (`_currentOrAmbient` occurrence-count fence unchanged).** Pre-arc: 8 (7 dispatchers + 1 in `_makeSubtask` guest-subtask branch, per make-subtask §11 arithmetic correction). Post-arc: MUST remain 8. Neither Candidate A nor Candidate B introduces or removes `_currentOrAmbient` call sites. Guards against accidental ambient-fallback creep into the guest-export or host-import parent-lookup path — both correctly use raw `this._currentTaskRef` (via `_makeSubtask`'s else-branch).

- **CATF-13 (`async function` textual absence in `JS_P3_SCHEDULER`).** POST-ARC: `crate::marshal::JS_P3_SCHEDULER.matches("async function(").count() == 0`. Enforces Candidate B's shape shift. Refutes: half-applied shape shift where `liftHostImport` still uses `async function` but adds a `_makeSubtask` delegation (would break `this` binding at runtime).

### §5.1. Per-candidate CATF fence summary

| Fence | Candidate A (callAsyncExport) | Candidate B (liftHostImport) | Shared |
|---|---|---|---|
| CATF-1 | callAsyncExport count == 1 | liftHostImport count == 1 | `_makeSubtask` code-site count == 6 |
| CATF-3 | ~−1 LoC | ~−7 LoC | Combined ≤ −4 |
| CATF-9 | `new Task(this,` count −1 (3 → 2 → 1) | — | == 1 |
| CATF-10 | — | `new Task(self,` count 1 → 0 | == 0 |
| CATF-13 | — | `async function(` count 1 → 0 | == 0 |

## §6. Verbatim edit plan

### §6.1. `src/marshal.rs:1867-1912` — `callAsyncExport` rewrite

**Before** (verbatim from `b76c5ef`):

```javascript
// Async-lifted export entry — called from _exports[name] wrapper
// at C5a. Not wired at C3.
async callAsyncExport(coreFn, flatArgs, liftReturn) {
    if (this.backpressure > 0) await this._awaitBackpressureRelease();
    const t = new Task(this, this._currentTaskRef, "guest-export");
    this.tasks.add(t);
    // Phase C C8-runtime-fixup-2 — advance STARTING → STARTED
    // BEFORE coreFn so a callback-lifted guest whose entry body
    // synchronously invokes canon task.return (fixture 45-runtime
    // $produce) satisfies Task.taskReturn's state guard. Matches
    // liftHostImport / beginHostImportSubtask ordering.
    t.state = STATE_STARTED;
    t._bodyStarted = true;
    let packed;
    try {
        packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
    } catch (e) {
        t.dropSelf();
        throw e;
    }
    // §F2 — two-mode dispatch. [remaining body unchanged …]
    …
    const values = await t.returnPromise;
    return liftReturn ? liftReturn(values) : values;
}
```

**After** (verbatim, adapter form):

```javascript
// Async-lifted export entry — called from _exports[name] wrapper
// at C5a. Not wired at C3. Thinned by C8-consolidate-async-task-
// factories: construction (parent-lookup + new Task + tasks.add +
// state=STARTED) delegated to _makeSubtask("guest-export", …); the
// pre-construction backpressure await, sync `_bodyStarted = true`
// set, sync coreFn dispatch under `_withCurrentTask`, §F2 two-mode
// callback-loop dispatch, and §C5a `returnPromise` resolution stay
// in the adapter body (divergent tails per make-subtask §3.3). The
// C8-runtime-fixup-2 STATE_STARTED-before-coreFn discipline now
// lives inside _makeSubtask's factory body — see design §3.
async callAsyncExport(coreFn, flatArgs, liftReturn) {
    if (this.backpressure > 0) await this._awaitBackpressureRelease();
    return this._makeSubtask("guest-export", async (t) => {
        t._bodyStarted = true;
        let packed;
        try {
            packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
        } catch (e) {
            t.dropSelf();
            throw e;
        }
        // §F2 — two-mode dispatch. If the guest was lifted WITH a
        // Callback canonical option, drive the callback loop.
        // Otherwise (no-callback lift), the guest ran to task.return
        // synchronously (or via its own scheduler-owned waitables) and
        // there is nothing to loop — just wait on returnPromise. The
        // pre-critique draft always invoked this.callbackFn(...) and
        // null-crashed on non-callback lifts.
        if (this.callbackFn !== null) {
            await this._runCallbackLoop(t, packed);
        } else if (packed !== 0) {
            // No-callback lift: guest shape is `func() -> future<T>`
            // at the wire and must not return a non-zero packed value.
            // Fail loud rather than silently drop callback state.
            throw new WebAssembly.RuntimeError(
                "async lift without Callback returned non-zero packed value " + packed);
        }
        // Phase C C5a — resolve returnPromise's values through the
        // caller-supplied liftReturn closure. Prior to C5a this method
        // accepted `liftReturn` as an unused parameter (surface-only at
        // C3). The emitted wrapper at C5a passes a `(values) => _lift…
        // (values[0])` closure to unwrap the single-return array back
        // to the caller's expected scalar (see wrapper emit in
        // src/emit/js.rs `emit_async_export_body`). Missing closure →
        // no-op identity so ad-hoc callers stay backwards-compatible.
        const values = await t.returnPromise;
        return liftReturn ? liftReturn(values) : values;
    });
}
```

**Line-by-line delta**:
- **Removed** (3 code lines): `const t = new Task(this, this._currentTaskRef, "guest-export");`, `this.tasks.add(t);`, `t.state = STATE_STARTED;`.
- **Removed** (5 comment lines): the "Phase C C8-runtime-fixup-2" comment block at pre-arc lines 1871-1875 (rationale migrates to `_makeSubtask` provenance — the invariant it enforced lives in the factory now).
- **Added** (2 wrapper lines): `return this._makeSubtask("guest-export", async (t) => {`, `});`.
- **Added** (~9 comment lines): expanded header noting the delegation, the divergent-tails owned by the adapter, and the C8-consolidate-async-task-factories arc citation.
- **Retained, re-indented +4 spaces** (~35 lines): `t._bodyStarted = true;` through `return liftReturn ? liftReturn(values) : values;`, all comments intact.

**Net code-line delta**: **~−1 line** (3 removed + 2 added + 5 comment-migration removed − ~9 comment expansion added). Comment vs code accounting varies with the header rewording; §5 CATF-3 bound accommodates ±3 slack.

### §6.2. `src/marshal.rs:2099-2126` — `liftHostImport` rewrite

**Before** (verbatim from `b76c5ef`):

```javascript
// Host-import wrapper factory — invoked by the emitted per-import
// glue at C5b. Not wired at C3. Every re-entry into guest / user
// code that could itself invoke a scheduler intrinsic goes through
// `_withCurrentTask` (§F10).
liftHostImport(impl) {
    const self = this;
    return async function(...args) {
        const parent = self._currentTaskRef;
        const t = new Task(self, parent, "host-import");
        self.tasks.add(t);
        t.state = STATE_STARTED;
        try {
            // Phase C C6d — the async body has actually begun
            // (past the microtask boundary). subtaskCancel keys off
            // this flag to discriminate CANCELLED_BEFORE_STARTED
            // vs CANCELLED_BEFORE_RETURNED.
            t._bodyStarted = true;
            const result = await impl(...args, { signal: t.abort.signal });
            t.taskReturn(result);
            return result;
        } catch (e) {
            t._rejectReturn(e);
            throw e;
        } finally {
            t.dropSelf();
        }
    };
}
```

**After** (verbatim, adapter form + arrow shape shift):

```javascript
// Host-import wrapper factory — invoked by the emitted per-import
// glue at C5b. Not wired at C3. Every re-entry into guest / user
// code that could itself invoke a scheduler intrinsic goes through
// `_withCurrentTask` (§F10). Thinned by C8-consolidate-async-task-
// factories: `async function(...args)` → `async (...args) =>` (arrow
// inherits `this` lexically from liftHostImport → Scheduler, removing
// the `const self = this` capture); construction delegated to
// _makeSubtask("host-import", …); adapter owns the sync `_bodyStarted`
// set + impl-await + `taskReturn` on success + `_rejectReturn` on
// throw + unconditional `dropSelf` in `finally` (divergent tails per
// make-subtask §3.3). See design §3.2 for `async function` → arrow
// shape-shift safety proof.
liftHostImport(impl) {
    return async (...args) => this._makeSubtask("host-import", async (t) => {
        try {
            // Phase C C6d — the async body has actually begun
            // (past the microtask boundary). subtaskCancel keys off
            // this flag to discriminate CANCELLED_BEFORE_STARTED
            // vs CANCELLED_BEFORE_RETURNED.
            t._bodyStarted = true;
            const result = await impl(...args, { signal: t.abort.signal });
            t.taskReturn(result);
            return result;
        } catch (e) {
            t._rejectReturn(e);
            throw e;
        } finally {
            t.dropSelf();
        }
    });
}
```

**Line-by-line delta**:
- **Removed** (5 code lines): `const self = this;`, `const parent = self._currentTaskRef;`, `const t = new Task(self, parent, "host-import");`, `self.tasks.add(t);`, `t.state = STATE_STARTED;`.
- **Changed** (1 line): `return async function(...args) {` → `return async (...args) => this._makeSubtask("host-import", async (t) => {` (single-expression arrow with implicit return — no `{` wrapping needed).
- **Removed** (1 line): the outer `};` closing the returned function.
- **Added** (1 line): `});` closing the `_makeSubtask` + arrow.
- **Added** (~9 comment lines): shape-shift rationale + delegation citation.
- **Retained, re-indented** (~14 lines): the `try / catch / finally` block with C6d body-flag comment.

**Net code-line delta**: **~−7 lines** (6 removed − 1 shape-shift line-shape rewrite − 1 added wrapper = 6 code lines net removed; +1 comment inflation ≈ −5 to −8 total). §5 CATF-3 bound accommodates.

### §6.3. `src/marshal.rs:1814-1819` — `_makeSubtask` comment header re-enumeration (Candidate C)

**Before**:

```javascript
// Phase C C8-consolidate-make-subtask — shared subtask-construction
// factory. Unifies the four-line prologue used by _invokeAsSubtask
// (purpose="guest-subtask", ambient-fallback parent) and
// beginHostImportSubtask (purpose="host-import", no-fallback parent).
// Body scheduling + cleanup shape stays in caller via `fn(t)` — see
// design-async-phase-c8-consolidate-make-subtask.md §3.
```

**After** (verbatim):

```javascript
// Phase C C8-consolidate-make-subtask (widened by
// C8-consolidate-invoke-reading and C8-consolidate-async-task-factories) —
// shared subtask-construction factory. Parent-lookup branches on
// purpose: "guest-subtask" uses `_currentOrAmbient()` (ambient fallback,
// cross-scheduler semantic); every other purpose uses `_currentTaskRef`
// directly. Callers: _invokeAsSubtask, _invokeAsSubtaskReadingReturn
// (both "guest-subtask"); beginHostImportSubtask and liftHostImport
// (both "host-import"); callAsyncExport ("guest-export"). Body
// scheduling + cleanup stays in caller via `fn(t)` — see
// design-async-phase-c8-consolidate-make-subtask.md §3.
```

**Delta**: 6 lines → 10 lines. **Δ = +4 lines.** Absorbs the new-caller enumeration + arc-provenance citation into the factory header (matches invoke-reading §6.1's precedent of comment expansion at the touched adapter). The Implement agent MAY compress to +2 lines if CATF-3 headroom is tight; the minimum-viable compression keeps the enumeration of consumers + the "see design" citation.

### §6.4. `src/emit/transpile.rs` — NO CHANGE

Fence CATF-6: zero delta. `src/emit/js.rs` (async-export wrap-site + async-lower wrap-site) — NO CHANGE. The emit-side call surfaces `_scheduler.callAsyncExport(...)` (`src/emit/js.rs:2237, 2244, 2251`) and `_scheduler.beginHostImportSubtask(...)` (`src/emit/js.rs:2508`) continue to emit verbatim. This is the essence of Option C — caller-side name preserved for both candidates.

### §6.5. `src/emit/mod.rs` — Layer-1 test additions + widening (Step 2, per §8)

See §8 for details. Adds two `p3_c8_consolidate_*_delegation_shape` tests. Widens `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` to union-scan `callAsyncExport` + `_makeSubtask` bodies.

## §7. Duplication elimination summary

**Pre-arc `new Task(...)` construction sites in `src/marshal.rs`** (evidence: `grep -n "new Task(" src/marshal.rs` at `b76c5ef`):

| Site | `src/marshal.rs` | Purpose | Parent expression | Post-arc |
|---|---|---|---|---|
| `_makeSubtask` factory | `:1824` | `purpose` (arg) | branch on purpose | UNCHANGED (the canonical site) |
| `callAsyncExport` | `:1869` | `"guest-export"` | `this._currentTaskRef` | DELEGATED to `_makeSubtask("guest-export", …)` |
| `liftHostImport` (wrapper body) | `:2107` | `"host-import"` | `self._currentTaskRef` | DELEGATED to `_makeSubtask("host-import", …)` via arrow-shape shift |

**Post-arc**: raw `new Task(...)` appears ONLY inside `_makeSubtask` factory body (`src/marshal.rs:~1824`). Fence CATF-9 (count `new Task(this,` == 1) + CATF-10 (count `new Task(self,` == 0) codify this outcome.

## §8. Layer-1 tests

Adds TWO new `p3_c8_consolidate_*_delegation_shape` tests (following the naming convention specified by the parent orchestrator). WIDENS ONE existing test (`p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn`) to union-scan the factory body. LEAVES UNCHANGED all other predecessor-arc tests.

### §8.1. NEW — `p3_c8_consolidate_call_async_export_delegation_shape` (`src/emit/mod.rs`, added after §7.2's `p3_c8_consolidate_invoke_reading_delegates_to_factory`)

**Purpose**: mirrors `p3_c8_consolidate_invoke_reading_delegates_to_factory` (batch-6 arc-2 test at `src/emit/mod.rs:2868-2903`). Locks the delegation shape for Candidate A and refutes half-applied consolidation.

```rust
/// Phase C C8-consolidate-async-task-factories Test 1 — the post-refactor
/// `callAsyncExport` adapter body MUST delegate construction to
/// `_makeSubtask("guest-export", …)` (top-level call within the adapter,
/// AFTER the pre-construction backpressure await); retain the caller-
/// owned tail semantics in its async `fn(t)` callback (`t._bodyStarted =
/// true` + sync `_withCurrentTask(t, () => coreFn(...))` under try/catch
/// with drop-on-throw + §F2 two-mode dispatch + `t.returnPromise` await
/// + `liftReturn` unwrap); and MUST NOT itself construct a Task inline.
/// Refutes: half-applied consolidation / wrong purpose tag / dropped
/// backpressure prelude / dropped §F2 dispatch / dropped liftReturn.
#[test]
fn p3_c8_consolidate_call_async_export_delegation_shape() {
    let src = crate::marshal::JS_P3_SCHEDULER;
    let start = src
        .find("async callAsyncExport(coreFn, flatArgs, liftReturn) {")
        .expect("callAsyncExport method missing from JS_P3_SCHEDULER");
    // The adapter body includes the outer async method + the async (t)
    // callback + the entire §F2 dispatch. Slice generously to the next
    // top-level `\n    }\n` (matches beginHostImportSubtask's slice
    // pattern at :2922-2927).
    let end = src[start..]
        .find("\n    }\n\n    // §F1")  // callAsyncExport is immediately followed by the §F1 _runCallbackLoop method
        .or_else(|| src[start..].find("\n    }\n\n    "))
        .expect("callAsyncExport closing brace / next-method boundary not found")
        + start;
    let body = &src[start..end];
    // Pre-construction backpressure await stays in the OUTER adapter,
    // BEFORE the `return this._makeSubtask(...)` call.
    let makesubtask_pos = body
        .find("this._makeSubtask(\"guest-export\"")
        .expect("callAsyncExport must delegate to `this._makeSubtask(\"guest-export\", …)`");
    let prefix = &body[..makesubtask_pos];
    assert!(
        prefix.contains("if (this.backpressure > 0) await this._awaitBackpressureRelease();"),
        "callAsyncExport must preserve backpressure await BEFORE the _makeSubtask delegation \
         (prefix: {prefix})"
    );
    // Adapter-owned tail invariants live inside the async (t) callback.
    for needle in [
        "t._bodyStarted = true",
        "this._withCurrentTask(t, () => coreFn(...flatArgs))",
        "t.dropSelf()",
        "await this._runCallbackLoop(t, packed)",
        "async lift without Callback returned non-zero packed value",
        "const values = await t.returnPromise",
        "return liftReturn ? liftReturn(values) : values",
    ] {
        assert!(
            body.contains(needle),
            "callAsyncExport callback must contain caller-owned tail invariant \
             `{needle}` (body: {body})"
        );
    }
    assert!(
        !body.contains("new Task(this,"),
        "callAsyncExport adapter MUST NOT construct `new Task(this, …)` directly; \
         delegation to _makeSubtask is required (body: {body})"
    );
    assert!(
        body.contains("async (t) =>") || body.contains("async(t) =>"),
        "callAsyncExport callback must be `async (t) =>` so the tail's await composes \
         through _makeSubtask's synchronous `return fn(t)` (body: {body})"
    );
}
```

### §8.2. NEW — `p3_c8_consolidate_lift_host_import_delegation_shape` (`src/emit/mod.rs`, added below §8.1)

**Purpose**: mirrors §8.1 for Candidate B. Additionally locks the `async function` → `async` arrow shape shift (CATF-13).

```rust
/// Phase C C8-consolidate-async-task-factories Test 2 — the post-refactor
/// `liftHostImport` returned wrapper MUST be an `async` ARROW (not
/// `async function`), MUST delegate construction to `_makeSubtask(
/// "host-import", …)`, MUST retain the caller-owned tail (sync
/// `t._bodyStarted = true` + `await impl(...)` + `t.taskReturn(result)`
/// on success + `t._rejectReturn(e); throw e;` on catch + unconditional
/// `t.dropSelf()` in finally), and MUST NOT reference `self` (arrow
/// inherits `this` lexically from the enclosing `liftHostImport` method,
/// obviating the pre-refactor `const self = this;` capture). Refutes:
/// half-applied shape shift / dropped `self` without arrow conversion
/// (would break at runtime) / dropped tail invariants.
#[test]
fn p3_c8_consolidate_lift_host_import_delegation_shape() {
    let src = crate::marshal::JS_P3_SCHEDULER;
    let start = src
        .find("liftHostImport(impl) {")
        .expect("liftHostImport method missing from JS_P3_SCHEDULER");
    let end = src[start..]
        .find("\n    }\n")
        .expect("liftHostImport closing brace not found")
        + start;
    let body = &src[start..end];
    assert!(
        body.contains("return async (...args) =>"),
        "liftHostImport wrapper MUST be an `async` arrow `async (...args) =>` \
         (not `async function(...args)` — arrow inherits `this` lexically; see \
         design §3.2 shape-shift safety proof) (body: {body})"
    );
    assert!(
        !body.contains("async function"),
        "liftHostImport MUST NOT retain `async function` shape (CATF-13) (body: {body})"
    );
    assert!(
        !body.contains("const self = this"),
        "liftHostImport MUST NOT retain the `const self = this` capture \
         (obviated by arrow-form shape shift) (body: {body})"
    );
    assert!(
        !body.contains("new Task(self,"),
        "liftHostImport MUST NOT construct `new Task(self, …)` directly; \
         delegation to _makeSubtask is required (CATF-10) (body: {body})"
    );
    assert!(
        body.contains("this._makeSubtask(\"host-import\""),
        "liftHostImport must delegate to `this._makeSubtask(\"host-import\", …)` \
         (body: {body})"
    );
    for needle in [
        "t._bodyStarted = true",
        "await impl(...args, { signal: t.abort.signal })",
        "t.taskReturn(result)",
        "t._rejectReturn(e)",
        "throw e",
        "t.dropSelf()",
    ] {
        assert!(
            body.contains(needle),
            "liftHostImport callback must contain caller-owned tail invariant \
             `{needle}` (body: {body})"
        );
    }
}
```

### §8.3. UPDATE — `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` (`src/emit/mod.rs:2540-2558`)

**Reason for widening**: post-refactor, `t.state = STATE_STARTED;` MOVES OUT of `callAsyncExport`'s prefix (before `_withCurrentTask(t, () => coreFn`) into `_makeSubtask`'s factory body. The existing prefix-only scan for `t.state = STATE_STARTED;` will FAIL. `t._bodyStarted = true;` REMAINS in the adapter prefix (still before the `_withCurrentTask(t, () => coreFn` call site inside the callback) — the callback body executes synchronously up to that call, and the callback runs inside `_makeSubtask`'s synchronous return path.

Apply the same union-scan widening pattern that batch-5 arc-2 applied to `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` and batch-6 arc-2 applied to `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return`:

```rust
#[test]
fn p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn() {
    // Post-C8-consolidate-async-task-factories: `t.state = STATE_STARTED`
    // lives inside `_makeSubtask`'s factory body (accessed BEFORE `fn(t)`
    // runs). `t._bodyStarted = true` stays in the adapter callback, still
    // synchronously before the `_withCurrentTask(t, () => coreFn(...))`
    // call. Scan the union of the two bodies for the two semantic
    // invariants (STATE_STARTED via factory; _bodyStarted via adapter).
    let src = crate::marshal::JS_P3_SCHEDULER;
    let call_start = src
        .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
        .expect("callAsyncExport method not found");
    let corefn_pos = src[call_start..]
        .find("_withCurrentTask(t, () => coreFn")
        .expect("_withCurrentTask(t, () => coreFn call site not found");
    let adapter_prefix = &src[call_start..call_start + corefn_pos];
    // Widened invariant: _bodyStarted MUST appear in the adapter prefix
    // (callback runs synchronously up to _withCurrentTask). STATE_STARTED
    // MAY live in the adapter prefix (pre-refactor) OR the _makeSubtask
    // factory body (post-refactor).
    assert!(
        adapter_prefix.contains("t._bodyStarted = true;"),
        "callAsyncExport adapter callback must set t._bodyStarted = true BEFORE coreFn \
         (adapter_prefix: {adapter_prefix})"
    );
    let factory_start = src
        .find("_makeSubtask(purpose, fn) {")
        .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
    let factory_end = src[factory_start..]
        .find("\n    }\n")
        .expect("_makeSubtask closing brace not found")
        + factory_start;
    let factory_body = &src[factory_start..factory_end];
    let union = format!("{adapter_prefix}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
    assert!(
        union.contains("t.state = STATE_STARTED"),
        "callAsyncExport (union with _makeSubtask factory) must synchronously advance \
         t.state = STATE_STARTED BEFORE coreFn (union: {union})"
    );
}
```

**Refutation surface preserved**: revert to post-hoc state advance (would fail — no `t.state = STATE_STARTED` in either the adapter prefix or the factory body); dropping `_bodyStarted` (would fail — adapter prefix scan); accidental `STATE_STARTING` advance (would fail — text-mismatch).

### §8.4. UPDATE (OPTIONAL) — `p3_c8_consolidate_make_subtask_call_site_count` (`src/emit/mod.rs:2963-2976`)

Currently asserts `call_sites >= 2`. Post-arc: `call_sites == 5`. `>= 2` still holds — test passes unmodified. Optional tightening: change to `>= 5` (locks the two new delegations against regression). RECOMMENDED but deferrable — `>= 2` is monotone-safe alone.

If tightened, also add an assertion enumerating the five expected call sites:

```rust
for expected_call in [
    "this._makeSubtask(\"guest-subtask\",",     // _invokeAsSubtask + _invokeAsSubtaskReadingReturn
    "this._makeSubtask(\"host-import\",",       // beginHostImportSubtask + liftHostImport
    "this._makeSubtask(\"guest-export\",",      // callAsyncExport
] {
    assert!(
        src.contains(expected_call),
        "expected `_makeSubtask` call site `{expected_call}` (widened by \
         C8-consolidate-async-task-factories) — missing signals a regressed \
         adapter (src excerpt around `_makeSubtask`: {})",
         &src[..src.find("_makeSubtask").map(|p| p+400).unwrap_or(0).min(src.len())]
    );
}
```

### §8.5. UNCHANGED — remaining predecessor-arc tests

- `p3_c8_consolidate_dispatchers_use_helper` (`src/emit/mod.rs:2666`): counts `_currentOrAmbient` occurrences ≥ 7. Post-arc count unchanged at 8 (CATF-12). PASS.
- `p3_c8_consolidate_helper_defined_as_prototype_method` (`src/emit/mod.rs:2684`): asserts `_currentOrAmbient()` definition exists as prototype method. Untouched. PASS.
- `p3_c8_consolidate_make_subtask_defined_as_prototype_method` (`src/emit/mod.rs:2715`): asserts `_makeSubtask(purpose, fn) {` decl exists exactly once inside `class Scheduler`. Untouched by this arc (factory body unchanged). PASS.
- `p3_c8_consolidate_make_subtask_purpose_branch_asymmetry` (`src/emit/mod.rs:2766`): asserts the truthy/falsy branch structure of `_makeSubtask`. Factory body unchanged — PASS.
- `p3_c8_consolidate_invoke_as_subtask_delegates_to_factory` (`src/emit/mod.rs:2826`): asserts `_invokeAsSubtask` delegates to `_makeSubtask("guest-subtask", …)`. Untouched. PASS.
- `p3_c8_consolidate_invoke_reading_delegates_to_factory` (`src/emit/mod.rs:2868`): asserts `_invokeAsSubtaskReadingReturn` delegates. Untouched. PASS.
- `p3_c8_consolidate_begin_host_import_subtask_delegates_to_factory` (`src/emit/mod.rs:2914`): asserts `beginHostImportSubtask` delegates. Untouched. PASS.
- `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask`, `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return`: already union-scan factory + adapter bodies. Untouched. PASS.
- `p3_c8_runtime_fixup_2_call_async_export_has_no_post_hoc_state_guard` (`src/emit/mod.rs:2569`): scans full `JS_P3_SCHEDULER` for the absence of `if (t.state === STATE_STARTING) t.state = STATE_STARTED;`. Untouched (factory body still uses `t.state = STATE_STARTED;` unconditionally, not the post-hoc guard shape). PASS.
- `p3_c6d_task_body_started_flag_toggled_in_scheduler_entry_points` (`src/emit/mod.rs:2383`): counts `t._bodyStarted = true;` ≥ 2. Post-arc: 4 (`_invokeAsSubtask`, `_invokeAsSubtaskReadingReturn`, `callAsyncExport`, `liftHostImport`) + 1 (`beginHostImportSubtask` IIFE) = 5. `>= 2` holds. PASS.
- `p3_c5a_async_export_wrapper_uses_call_async_export` (`src/emit/mod.rs:1668`): scans emit output for `_scheduler.callAsyncExport(_instance.exports[...]`. Emit-side call surface preserved (CATF-6). PASS.
- `p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40` (`src/emit/mod.rs:2245`): scans for `_scheduler.beginHostImportSubtask(async () => {` at wrap sites. Emit-side preserved. PASS.

## §9. BRANCH-A / BRANCH-B / BRANCH-C contingents

### BRANCH-A (default, expected) — clean two-candidate refactor with byte-uniform snapshot rebless

**Definition**: both Candidate A and Candidate B land cleanly. The 16 snapshot fixtures rebless with a uniform net LoC shift at the `callAsyncExport` + `liftHostImport` body offsets. All Layer-1 tests pass (2 new + 1 widened + all predecessor tests green). Fence CATF-3 net delta lands in `[−4, −20]` range; CATF-9, CATF-10, CATF-13 all hold at their post-arc target values.

**Rebless expected shape** — each of the 16 fixtures shows two localized diffs (one for `callAsyncExport`, one for `liftHostImport`) plus the shared `_makeSubtask` comment header update. Every downstream `_scheduler.callAsyncExport(...)` and per-import wrap-site (which does NOT use `liftHostImport` on `b76c5ef`) stays byte-identical.

**Verify agent proceeds**: cargo test, snapshot bless, commit.

### BRANCH-B — one candidate exposes a divergent tail; roll back that candidate

**Trigger conditions**:
- **B-α (Candidate A defect)**: `p3_c8_consolidate_call_async_export_delegation_shape` fails; OR the widened `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` fails; OR any composed-async runtime test regresses (i.e. a previously-PASS test flips to FAIL). Rollback: revert ONLY the `callAsyncExport` rewrite; keep Candidate B and the `_makeSubtask` comment header update.
- **B-β (Candidate B defect)**: `p3_c8_consolidate_lift_host_import_delegation_shape` fails; OR a test outside the enumerated set asserts against the `async function` form of the returned wrapper (unlikely — none exists per §3.2 analysis); OR any consumer of the returned wrapper regresses (very unlikely — no consumer on `b76c5ef`). Rollback: revert ONLY the `liftHostImport` rewrite; keep Candidate A and the `_makeSubtask` comment header update.
- **B-γ (both defect)**: both delegation-shape tests fail. Fall to BRANCH-C.

**Response**: Verify agent HALTS and reworks the design. Do NOT proceed silently. Rollback the failing candidate at the git level (Step 1 has TWO logical edits — split into two commits at Step 1a / Step 1b to enable atomic rollback). BRANCH-B accepts partial landings: the remaining candidate + `_makeSubtask` comment header update still yield ~−1 to ~−7 net LoC.

**Design accepts BRANCH-B when**: exactly ONE candidate is rolled back AND the other's fence outcomes match §5's expectations. Under BRANCH-B, CATF-9 or CATF-10 may not reach their target of 1 or 0 — record the actual value in §11 POST-VERIFY OUTCOME.

### BRANCH-C — zero consolidatable candidates surface

**Trigger conditions**: both Candidate A and Candidate B expose a semantic drift (extremely unlikely — §3.1 and §3.2 present exhaustive semantic-identity proofs). Would indicate a fundamental miscount of the divergent-tail decomposition.

**Response**: convert this design doc to a "why these can't consolidate" documentation arc. Preserve §3.1's and §3.2's tables (they document the shape mismatches that thwarted the arc). Update §0 TL;DR to note zero-candidate outcome. Land as documentation-only commit; no code change. Enqueue a follow-up arc that re-scopes the consolidation from a different angle (e.g. a static-form `_makeSubtaskStatic(scheduler, purpose, fn)` helper for the `liftHostImport` `self`-capture concern raised in make-subtask §7; OR a `_makeSubtaskAsync(purpose, fn)` variant that internally `await`s for `callAsyncExport`'s tail).

## §10. Non-goals / scope guards

- **NO `_makeSubtask` factory body change.** `_makeSubtask(purpose, fn)` at `src/marshal.rs:1820-1828` — body UNTOUCHED. Only the comment header at `:1814-1819` re-enumerates consumers (Candidate C).
- **NO new purpose values / new branches in `_makeSubtask`.** `"guest-export"` (new to `_makeSubtask` at this arc) routes through the existing else-branch that already handles `"host-import"`. Both use `parent = this._currentTaskRef` (no ambient fallback). No `_currentOrAmbient` creep into `guest-export` (fence CATF-12).
- **NO deletion of `liftHostImport`.** Despite being unwired by any emit path on `b76c5ef` (§2.3 note), the method is a public runtime API and deletion is a semantic change out of scope for a pure refactor. Follow-up arc: `docs/design-async-phase-c8-lift-host-import-audit.md` (deferred, low ROI — either wire it up in a fresh C5b arc, or delete it in a separate documentation-first arc).
- **NO emit-side change.** Fence CATF-6 zeroes out `src/emit/transpile.rs` diff. `src/emit/js.rs` call surfaces (`_scheduler.callAsyncExport(...)`, `_scheduler.beginHostImportSubtask(...)`) UNCHANGED.
- **NO WAT / fixture change.** Fence CATF-7 zeroes out `tests/fixtures/` diff.
- **NO round-trip un-ignore attempt.** Fence CATF-11 keeps ignore count at 3. Defect #9 remains queued for fixup-7.
- **NO semantic change to `callAsyncExport`'s async / callback-loop / returnPromise flow.** The `try / catch { t.dropSelf(); throw e; }` drop-on-throw, the `if (this.callbackFn !== null)` two-mode dispatch, the "async lift without Callback returned non-zero packed value" throw, the `t.returnPromise` await, and the `liftReturn` unwrap all preserved BYTE-IDENTICAL modulo whitespace re-indent.
- **NO semantic change to `liftHostImport`'s abort-signal / catch-and-rethrow / finally-drop discipline.** The `{ signal: t.abort.signal }` options object, the `t.taskReturn(result)` success path, the `t._rejectReturn(e); throw e;` catch path, and the unconditional `t.dropSelf()` finally-drop all preserved.
- **NO change to `_bodyStarted` semantics.** All four consumers (`_invokeAsSubtask`, `_invokeAsSubtaskReadingReturn`, `callAsyncExport`, `liftHostImport`) set `t._bodyStarted = true` INSIDE their adapter callbacks (matches pre-arc timing). `beginHostImportSubtask` sets it inside the async IIFE (matches pre-arc timing per make-subtask §3.2). `_makeSubtask` does NOT touch `_bodyStarted` (per make-subtask §7's "would introduce timing drift for one of the callers" argument, still valid).
- **NO static-form `_makeSubtaskStatic(scheduler, purpose, fn)` helper.** Rejected under §4.2 Option B-β. If a future arc surfaces a caller that genuinely cannot bind `this` lexically (none exists today), that arc will introduce the static form as a distinct method.
- **NO fold of `_bodyStarted = true` into `_makeSubtask`.** Same argument as make-subtask §7 — the sync-vs-post-microtask timing asymmetry with `beginHostImportSubtask`'s IIFE cannot be safely encoded in the factory.

## §11. POST-VERIFY OUTCOME

*(To be filled in by the Verify agent after Step 1 (refactor + snapshot rebless), Step 2 (Layer-1 test additions + widening), and Step 3 (this section's placeholder replaced with observed outcome).*

**BRANCH taken**: _(BRANCH-A / BRANCH-B-α / BRANCH-B-β / BRANCH-C)_

**Commit SHAs** (branch `phase-c-c8-consolidate-async-task-factories`, base `b76c5ef`):
- Step 1a (Candidate A refactor + partial rebless): _(sha)_ — `refactor(async-c8-consolidate-async-task-factories): Step 1a — callAsyncExport delegates to _makeSubtask + rebless 16`
- Step 1b (Candidate B refactor + partial rebless): _(sha)_ — `refactor(async-c8-consolidate-async-task-factories): Step 1b — liftHostImport arrow-form + delegates to _makeSubtask + rebless 16`
- Step 1c (`_makeSubtask` comment header re-enumeration + rebless 16): _(sha)_ — `refactor(async-c8-consolidate-async-task-factories): Step 1c — _makeSubtask header re-enumeration + rebless 16`
- Step 2 (Layer-1 tests): _(sha)_ — `test(async-c8-consolidate-async-task-factories): Step 2 — 2 new delegation-shape tests + widen fixup-2 test`
- Step 3 (this doc update): _(sha)_ — `docs(async-c8-consolidate-async-task-factories): Step 3 — §11 POST-VERIFY OUTCOME`

**Actual LoC delta**: _(record `git diff main..HEAD -- src/marshal.rs | awk '/^-[^-]/{r++} /^\+[^+]/{a++} END{print a-r}'` here; expected in [−10, −4] range per CATF-3)_

**Actual snapshot rebless count**: _(record `git diff --name-only main..HEAD -- tests/expected/ | wc -l` here; expected == 16 per CATF-4)_

**Layer-1 pass count**: _(record `cargo test --lib p3_c8_ 2>&1 | tail -3` here; expected == pre-arc count + 2)_

**Fence-by-fence outcomes**:
- **CATF-1** (helper counts): _(PASS/FAIL — record actual counts)_
- **CATF-2** (single-file blast): _(PASS/FAIL)_
- **CATF-3** (LoC net delta in [−20, −4]): _(PASS/FAIL — record actual delta)_
- **CATF-4** (snapshot rebless == 16): _(PASS/FAIL)_
- **CATF-5** (Layer-1 test count monotone-non-decreasing + 2 new): _(PASS/FAIL)_
- **CATF-6** (no emit-side transpile change): _(PASS/FAIL)_
- **CATF-7** (no fixture / WAT change): _(PASS/FAIL)_
- **CATF-8** (`_makeSubtask` call-site count): _(PASS/FAIL — record actual)_
- **CATF-9** (`new Task(this,` count == 1): _(PASS/FAIL)_
- **CATF-10** (`new Task(self,` count == 0): _(PASS/FAIL)_
- **CATF-11** (round-trip ignore count unchanged at 3): _(PASS/FAIL)_
- **CATF-12** (`_currentOrAmbient` count unchanged at 8): _(PASS/FAIL)_
- **CATF-13** (`async function(` count in JS_P3_SCHEDULER == 0): _(PASS/FAIL)_

**Deviations from §5 / §6 / §8**: _(enumerate any deltas; e.g. comment header truncation, test-scan slice adjustment, unexpected snapshot drift)_

**Follow-up spawns** (from §10 non-goals): _(enumerate any newly-surfaced follow-up arcs; expected: possibly `docs/design-async-phase-c8-lift-host-import-audit.md` if the unwired-liftHostImport question is escalated)_
