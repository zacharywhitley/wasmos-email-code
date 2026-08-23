# Phase C C8-consolidate-invoke-reading — fold `_invokeAsSubtaskReadingReturn(fn)`'s construction prologue into `_makeSubtask(purpose, fn)` via a thin-adapter rewrite (Option C, pure refactor, zero behavioral change)

Follow-on consolidation arc chained off C8-runtime-fixup-5 (defect #7) and C8-consolidate-make-subtask (batch-5 arc-2). Introduces zero new methods, deletes zero methods; rewrites `Scheduler._invokeAsSubtaskReadingReturn(fn)` (`src/marshal.rs:1852-1864`) from a hand-written 11-line body (with its own copy of the four-line construction prologue) into a thin adapter that delegates construction to the already-landed `_makeSubtask("guest-subtask", (t) => { … })` factory. **Byte-for-byte semantic equivalence** is a Fence-level invariant: the four-line construction prologue (parent-lookup + `new Task` + `this.tasks.add` + `state = STATE_STARTED`) is expressed in ONE place instead of two; the endpoint-handle read from `t._returnValues` (defect #7's fix) stays in the adapter tail; no state transitions, no method signatures, no emit-side output, no wire outputs change. Blast radius: 1 source file (`src/marshal.rs`, `JS_P3_SCHEDULER` prelude only) plus 16 async-surface fixture snapshots reblessed (constant additive line-shift for the thinned adapter body). Baseline: main at `b778ef4` (post batch-5 landing). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-consolidate-invoke-reading/`.

---

## §0. TL;DR

- **Pure refactor**, chained from `C8-consolidate-make-subtask` (`docs/design-async-phase-c8-consolidate-make-subtask.md`, LANDED). Fixup-5 §8 explicitly enqueued this consolidation as a follow-up: *"Consolidating `_invokeAsSubtask` + `_invokeAsSubtaskReadingReturn` + `beginHostImportSubtask` into a shared `_makeSubtask(purpose, fn, mode)` factory where `mode ∈ {"core-return", "task-return"}`."* The `beginHostImportSubtask` and `_invokeAsSubtask` legs of that three-way consolidation LANDED at batch-5 arc-2; the `_invokeAsSubtaskReadingReturn` leg is this arc. NOTE: this arc rejects fixup-5 §8's proposed `mode` parameter (Option A/B) in favor of Option C (adapter-side rewrite keeping the caller-side name identical) — see §3 for the weighing.
- **Fix scope**: rewrite `_invokeAsSubtaskReadingReturn(fn)` (`src/marshal.rs:1844-1864`) from a hand-written 11-line body into a 9-line body that delegates construction to `this._makeSubtask("guest-subtask", (t) => { … })` and owns only the sync-body-run + guarded-drop + endpoint-handle-read tail. No emit-side change. No `_makeSubtask` factory change. No `_invokeAsSubtask` adapter change. No fixture WAT/`.wasm` change.
- **Snapshot rebless enumeration** (evidence: `grep -rln "_invokeAsSubtaskReadingReturn(fn) {" tests/expected/` at `b778ef4`): **16 files** — same async-surface set that reblessed at fixup-5 (JS_P3_SCHEDULER embedded verbatim in all 16):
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
- **Round-trip un-ignore**: none. Pure refactor; fixup-5's three composed-async round-trip un-ignores stay in their current state (BRANCH-A or BRANCH-B, unchanged by this arc).
- **LoC delta**: −2 net in `src/marshal.rs` (body shrinks from 11 lines to 9 lines; comment header stays 8 lines with reworded delegation citation). Zero-line delta in `src/emit/transpile.rs`.

## §1. Context & prior arc

`C8-runtime-fixup-5` (`docs/design-async-phase-c8-runtime-fixup-5.md`, merged as `ba6b6ee`) closed defect #7 by adding a fresh `Scheduler._invokeAsSubtaskReadingReturn(fn)` prototype method (`src/marshal.rs:1852-1864`) whose body copy-pasted the four-line construction prologue from `_invokeAsSubtask` (also updated in that batch, `src/marshal.rs:1836-1842`). The two helpers were written in parallel (batch-5 arc-1 and batch-5 arc-2), so at merge time `_invokeAsSubtaskReadingReturn`'s prologue is a literal duplicate of what `_invokeAsSubtask` had immediately before batch-5 arc-2 collapsed it.

`C8-consolidate-make-subtask` (`docs/design-async-phase-c8-consolidate-make-subtask.md`, merged as batch-5 arc-2) introduced the `_makeSubtask(purpose, fn)` factory (`src/marshal.rs:1820-1828`) and rewrote both `_invokeAsSubtask` (`src/marshal.rs:1836-1842`) and `beginHostImportSubtask` (`src/marshal.rs:2149-2167`) as thin adapters. Because batch-5 arc-1 and arc-2 landed atomically at `b778ef4`, `_invokeAsSubtaskReadingReturn` did NOT get folded — it retained its hand-written prologue, becoming the last surviving inline-construction site inside `JS_P3_SCHEDULER`. Fixup-5 §8 identified this and enqueued the consolidation as a follow-up. Make-subtask §7 "Non-goals / follow-up arcs" also lists it implicitly ("consolidating additional callers").

**This is that arc.** The four-line construction prologue currently exists in two copies:
- `_makeSubtask("guest-subtask", …)` — invoked by `_invokeAsSubtask` (correct DRY delegation).
- `_invokeAsSubtaskReadingReturn` — hand-written, duplicate.

This arc collapses the duplicate into a third `_makeSubtask` call site.

## §2. Current shape (verbatim from `src/marshal.rs` @ `b778ef4`)

### §2.1. `_makeSubtask(purpose, fn)` factory — `src/marshal.rs:1814-1828`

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

### §2.2. `_invokeAsSubtaskReadingReturn(fn)` — `src/marshal.rs:1844-1864`

```javascript
// Phase C C8-runtime-fixup-5 (defect #7) — cross-scope guest
// re-entry subtask for an ASYNC-LIFTED callee whose return value
// is delivered via canon task.return, not the core wasm return
// slot. Same subtask boundary as _invokeAsSubtask (defect #6) but
// returns the endpoint handle from _returnValues (populated
// synchronously by Task.taskReturn). Falls back to fn()'s core
// return if the callee did not synchronously call task.return —
// preserves diagnostic signal. See design §3, §5; -fixup-4.md §11.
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

### §2.3. Sole emit-side call site — `src/emit/transpile.rs:9793-9820` (within `write_cross_scope_target_binding`)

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
        // Async-lifted callees deliver future/stream handles via canon
        // task.return, not via the core wasm return slot. See
        // docs/design-async-phase-c8-runtime-fixup-5.md §3 for defect #7.
        writeln!(
            out,
            "        const _rawTarget = _instances[{g}][{k}];\n\
             \x20       const _dstSch = _lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler;\n\
             \x20       const _target = (...__a) => _dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a));",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    } else {
        …
    }
    Ok(())
}
```

**Verified sole caller** (`grep -rn "_invokeAsSubtaskReadingReturn" src/` at `b778ef4`): the emit-side call site is exactly ONE — inside `write_cross_scope_target_binding`. All other matches in `src/emit/mod.rs` are Layer-1 test assertions that scan the emitted-JS. In fixtures, the substring appears in the 16 embedded `JS_P3_SCHEDULER` prelude copies plus per-trampoline `_dstSch.…` shims in 11 async-composed fixtures with Endpoint-returning trampolines — all of which trace back to the ONE `write_cross_scope_target_binding` call site.

**`beginHostImportSubtask` verification**: pre-existing at `src/marshal.rs:2149-2167`. Already consolidated (calls `this._makeSubtask("host-import", (t) => { … })` at line 2150). NOT a target for this arc — its consolidation shipped in batch-5 arc-2. Confirmed by grep: `grep -n "_makeSubtask" src/marshal.rs` shows the two thin-adapter call sites at lines 1837 (`_invokeAsSubtask`) and 2150 (`beginHostImportSubtask`) plus the factory definition at 1820. This arc adds a third call site at the same file/section.

## §3. Duplication inventory

Shared lines between `_makeSubtask("guest-subtask", …)`'s effect and `_invokeAsSubtaskReadingReturn`'s current body:

| Concern | `_makeSubtask("guest-subtask", …)` produces | `_invokeAsSubtaskReadingReturn` currently duplicates |
|---|---|---|
| Parent lookup | `parent = this._currentOrAmbient()` (via factory branch) | `const parent = this._currentTaskRef ?? _ambientTask;` (raw, provably identical per `#Consolidate-1` fence) |
| Task construction | `new Task(this, parent, "guest-subtask")` (via factory arg + branch) | `new Task(this, parent, "guest-subtask");` (raw) |
| Registration | `this.tasks.add(t)` (factory body) | `this.tasks.add(t);` (raw) |
| State advance | `t.state = STATE_STARTED` (factory body) | `t.state = STATE_STARTED;` (raw) |
| Return-value flow | `return fn(t)` (factory body) | Wrapped as `fn(t)` if this arc lands |

Distinct lines that MUST stay in `_invokeAsSubtaskReadingReturn`'s adapter body (per make-subtask §3.3 divergent-tails principle):

| Concern | Adapter-owned tail (SHARED with `_invokeAsSubtask` where applicable) |
|---|---|
| Body flag (sync) | `t._bodyStarted = true` |
| Body execution + cleanup | `try { coreRet = this._withCurrentTask(t, fn); } finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }` |
| Endpoint-handle read (UNIQUE to reading-return) | `let coreRet;` binding + `return (t._returnValues !== undefined && t._returnValues.length > 0) ? (t._returnValues[0] | 0) : (coreRet | 0);` |

**Conclusion**: 4 shared prologue lines are duplicated between the factory and this adapter. The rest of the body (5 lines) is unique to the endpoint-handle-read semantic and MUST stay in the adapter. The consolidation removes 4 raw prologue lines and adds 2 wrapping lines (`return this._makeSubtask("guest-subtask", (t) => { … });` + closing `});`) — net −2 lines.

## §4. Consolidation decision — **Option C (adapter-side rewrite, caller-side name preserved)**

Three options weighed:

### Option A: extend `_makeSubtask` with a `mode` parameter

```javascript
_makeSubtask(purpose, fn, mode) {  // mode ∈ {"core-return", "task-return"}
    const parent = purpose === "guest-subtask" ? this._currentOrAmbient() : this._currentTaskRef;
    const t = new Task(this, parent, purpose);
    this.tasks.add(t);
    t.state = STATE_STARTED;
    if (mode === "task-return") {
        t._bodyStarted = true;
        let coreRet;
        try { coreRet = this._withCurrentTask(t, fn); }
        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
        return (t._returnValues !== undefined && t._returnValues.length > 0)
            ? (t._returnValues[0] | 0) : (coreRet | 0);
    }
    return fn(t);
}
```

- **LoC**: +8 in factory / −11 in adapter (delete outright) = **−3 net**.
- **Problem 1**: Factory now owns BOTH construction AND body-scheduling / return-shaping. Violates make-subtask §3.3 "divergent tails stay in caller" — the design principle that authorized purpose-keyed prologue-only unification.
- **Problem 2**: `_invokeAsSubtask` (currently just calls `_makeSubtask("guest-subtask", (t) => { … })`) would need to be updated to `this._makeSubtask("guest-subtask", (t) => { … }, "core-return")` — spreads the new parameter across two call sites and requires touching an untouched adapter for a formal-parameter reason only.
- **Problem 3**: The `mode` branch inside the factory is a `switch (mode)` at the return-shaping level, which the make-subtask design REJECTED as an anti-pattern (§3.3 "Alternative refuted: fold body scheduling into the factory too").
- **Verdict**: rejected. Violates the design commitment established by the predecessor arc.

### Option B: new `purpose` value (e.g. `"guest-subtask-async-lifted"`) routing to reading-return codepath

```javascript
_makeSubtask(purpose, fn) {
    const parent = (purpose === "guest-subtask" || purpose === "guest-subtask-async-lifted")
        ? this._currentOrAmbient() : this._currentTaskRef;
    const t = new Task(this, parent, purpose);   // ← Task.purpose leaks new tag
    this.tasks.add(t);
    t.state = STATE_STARTED;
    if (purpose === "guest-subtask-async-lifted") {
        …  // same body as Option A's task-return branch
    }
    return fn(t);
}
```

- **LoC**: comparable to Option A.
- **Problem 1**: Overloads `purpose` (currently a Task tag inspectable in devtools and cited in `Task.taskReturn` error messages — see fixup-5 comment references to `t.purpose`). Introducing a NEW purpose value would silently change the tag on tasks in the reading-return codepath. Post-refactor, `_dstSch._invokeAsSubtaskReadingReturn(...)` would create tasks with `purpose = "guest-subtask-async-lifted"` instead of `"guest-subtask"` — a debuggability regression (grep-based investigations would miss these subtasks).
- **Problem 2**: Same design-principle violation as Option A (factory owns return-shaping).
- **Verdict**: rejected.

### Option C: keep `_invokeAsSubtaskReadingReturn` as a thin adapter that calls `_makeSubtask` internally — CHOSEN

```javascript
_invokeAsSubtaskReadingReturn(fn) {
    return this._makeSubtask("guest-subtask", (t) => {
        t._bodyStarted = true;
        let coreRet;
        try { coreRet = this._withCurrentTask(t, fn); }
        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
        return (t._returnValues !== undefined && t._returnValues.length > 0)
            ? (t._returnValues[0] | 0)
            : (coreRet | 0);
    });
}
```

- **LoC delta**: −2 net (11-line body → 9-line body; comment stays 8 lines).
- **Weighing**:
  - **(a) minimum LoC delta**: −2 net. Not as large as Option A/B's ~−3, but the delta is real and monotone-good.
  - **(b) readability at call sites**: EMIT SITE UNCHANGED. `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))` continues to read as one intent-clear call. Option A/B would either force the emit-side to switch to `_dstSch._makeSubtask("guest-subtask-async-lifted", ...)` (worse) or keep the wrapper but delete the fn parameter (invasive to swap).
  - **(c) risk of coupling the two purposes' parent-lookup branches**: ZERO. The factory stays untouched; the "guest-subtask" branch already routes to `_currentOrAmbient()`, which is exactly what the pre-refactor `_invokeAsSubtaskReadingReturn` did (raw form, semantically-equivalent per the `#Consolidate-1` fence proof).
  - **(d) preservation of make-subtask §3.3 design principle**: FULL. The adapter owns its divergent tail (including the return-value-shaping); the factory owns only the shared prologue. Symmetric with the `_invokeAsSubtask` and `beginHostImportSubtask` thin-adapter shape landed in batch-5 arc-2.
  - **(e) grep-friendliness**: `_invokeAsSubtaskReadingReturn` remains a distinct method name — semantic search continues to pin the endpoint-handle-read use case to a single method definition + a single call site. Options A/B would fold the semantic into a `mode` argument that grep loses.
- **Verdict**: **CHOSEN**. This is the design commitment.

**Refutation of the make-subtask design's implicit `mode`-parameter suggestion**: Fixup-5 §8 sketched an Option A/B-style `_makeSubtask(purpose, fn, mode)` factory. This arc supersedes that proposal after the fixup-5 §8 sketch is weighed against the make-subtask §3.3 "divergent tails stay in caller" principle that batch-5 arc-2 established. Option C respects both.

## §5. Numeric fences (CIR-*)

- **CIR-1 (helper-count fence).** `grep -c "_invokeAsSubtaskReadingReturn(fn) {" src/marshal.rs` == 1 BEFORE (defined once) and == 1 AFTER (still defined once, thinned body). The helper is NOT deleted. `grep -c "_makeSubtask(" src/marshal.rs` == 3 BEFORE (1 def + 2 call sites) and == 4 AFTER (1 def + 3 call sites, adding the new adapter delegation).
- **CIR-2 (single-caller migration fence).** `grep -rn "_invokeAsSubtaskReadingReturn" src/emit/` MUST show exactly ONE emit-side call site (`src/emit/transpile.rs:9810`) BOTH BEFORE AND AFTER this arc. Since Option C preserves the caller-side name, this fence is trivially held by not touching the emit side.
- **CIR-3 (LoC net delta fence — target: net negative).** `git diff main..HEAD -- src/marshal.rs | grep -E '^[-+][^-+]' | wc -l` shows a NET NEGATIVE delta: the adapter body shrinks by 2 lines (11 → 9). Exact expectation: `+9 −11 = −2 net`. If the comment header is also reworded to note the delegation without adding lines, the total delta is −2. If the comment gains 1 line (e.g. to preserve fixup-5 §3, §5 and add a citation to this arc's §5), delta may be −1. Fence bound: `abs(delta) ≤ 3 AND delta ≤ 0`.
- **CIR-4 (snapshot rebless slack fence).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 16, exactly matching the §0 enumeration. Each of the 16 fixtures sees the same uniform −2-line shift at the `_invokeAsSubtaskReadingReturn` body offset.
- **CIR-5 (Layer-1 test-count fence).** `cargo test --lib p3_c8_consolidate_ p3_c8_runtime_fixup_5_ p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_1_ p3_c8_extract_instance_indices_` — 17 pass pre-arc; must remain 17 pass post-arc. Test `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return` (currently at `src/emit/mod.rs:3193-3227`) is WIDENED (not added or removed) to accept the adapter-delegation shape. Test `p3_c8_runtime_fixup_5_predecessor_arcs_hold` (currently at `src/emit/mod.rs:3308-3357`) is UNCHANGED — its ambient-fallback union-count `raw + via_helper >= 4` already accommodates the shift (raw goes 2 → 1, via_helper goes 8 → 9; sum stays 10).
- **CIR-6 (no emit change).** `git diff main..HEAD -- src/emit/ | wc -l` MUST be 0 EXCLUDING `src/emit/mod.rs` test widening. `git diff main..HEAD -- src/emit/transpile.rs | wc -l` == 0.
- **CIR-7 (no fixture / WAT change).** `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.
- **CIR-8 (`_makeSubtask` call-site count widening).** `#Consolidate-MS-9` from batch-5 arc-2 asserts `>= 2` `this._makeSubtask(` call sites; post-arc there are 3. The existing `>= 2` assertion continues to pass. NO widening of `#Consolidate-MS-9` is needed by this arc — the existing fence is monotone.
- **CIR-9 (`#Consolidate-MS-10` factory-prologue eliminated at all reading-return sites too).** `grep -n "new Task(this," src/marshal.rs` MUST match at most 2 sites POST-ARC: `callAsyncExport` (`src/marshal.rs:1870`) and `_makeSubtask` (`src/marshal.rs:1824`). PRE-ARC there are 3 sites (the third being `_invokeAsSubtaskReadingReturn` at `:1854`). Post-arc, `_invokeAsSubtaskReadingReturn` MUST NOT contain the raw `new Task(this,` construction — it delegates through `_makeSubtask`.
- **CIR-10 (round-trip status preserved).** `rg '^#\[ignore' tests/roundtrip.rs | wc -l` unchanged pre- vs post-arc. This arc does NOT flip any ignore.

## §6. Verbatim edit plan

### §6.1. `src/marshal.rs:1844-1864` — `_invokeAsSubtaskReadingReturn` rewrite

**Before** (verbatim from `b778ef4`):

```javascript
// Phase C C8-runtime-fixup-5 (defect #7) — cross-scope guest
// re-entry subtask for an ASYNC-LIFTED callee whose return value
// is delivered via canon task.return, not the core wasm return
// slot. Same subtask boundary as _invokeAsSubtask (defect #6) but
// returns the endpoint handle from _returnValues (populated
// synchronously by Task.taskReturn). Falls back to fn()'s core
// return if the callee did not synchronously call task.return —
// preserves diagnostic signal. See design §3, §5; -fixup-4.md §11.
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

**After** (verbatim replacement, 8-line comment + 11-line method body incl. braces):

```javascript
// Phase C C8-runtime-fixup-5 (defect #7, thinned by C8-consolidate-invoke-reading) —
// cross-scope guest re-entry subtask for an ASYNC-LIFTED callee whose
// return is delivered via canon task.return. Construction (parent +
// new Task + tasks.add + state=STARTED) is delegated to
// _makeSubtask("guest-subtask", …); adapter owns t._bodyStarted, the
// sync body-run inside _withCurrentTask, guarded dropSelf, and the
// endpoint-handle read from _returnValues (populated synchronously by
// Task.taskReturn) — falls back to fn()'s core return to preserve the
// diagnostic signal. See design §3, §5; -fixup-4.md §11; this arc §5.
_invokeAsSubtaskReadingReturn(fn) {
    return this._makeSubtask("guest-subtask", (t) => {
        t._bodyStarted = true;
        let coreRet;
        try { coreRet = this._withCurrentTask(t, fn); }
        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
        return (t._returnValues !== undefined && t._returnValues.length > 0)
            ? (t._returnValues[0] | 0)
            : (coreRet | 0);
    });
}
```

**Line-by-line delta** (11-line body → 9-line body):
- **Removed** (4 lines): `const parent = this._currentTaskRef ?? _ambientTask;`, `const t = new Task(this, parent, "guest-subtask");`, `this.tasks.add(t);`, `t.state = STATE_STARTED;`.
- **Added** (2 lines): `return this._makeSubtask("guest-subtask", (t) => {` (opening), `});` (closing).
- **Retained, re-indented +4 spaces** (7 lines): `t._bodyStarted = true;`, `let coreRet;`, `try { … }`, `finally { … }`, three-line return expression.

**Comment header delta**: 8 lines pre-arc → 9 lines post-arc (adds citation of this arc; wording reflows to keep the delegation clause). The wording MAY be compressed to hold the header at 8 lines if the LoC fence needs the extra line — dropping the "Phase C" prefix or the citation to `-fixup-4.md §11` (both are traceable from the arc name). See §8 BRANCH-B.

### §6.2. `src/emit/transpile.rs` — NO CHANGE

Fence CIR-6: zero delta. The emit-side call site continues to emit `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))` verbatim. This is the essence of Option C — caller-side name preserved.

### §6.3. `src/marshal.rs:1830-1835` — `_invokeAsSubtask` adapter — NO CHANGE

The `_invokeAsSubtask` thin adapter (`src/marshal.rs:1836-1842`) already delegates to `_makeSubtask` via batch-5 arc-2. Untouched here. Symmetric with the reading-return adapter this arc creates.

### §6.4. `src/marshal.rs:1814-1828` — `_makeSubtask` factory — NO CHANGE

The factory is untouched. Its purpose-keyed branch (`"guest-subtask"` → `_currentOrAmbient()`) is exactly what this arc's new adapter delegates to. Zero factory-body edits.

## §7. Layer-1 tests

### §7.1. UPDATE — `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return` (`src/emit/mod.rs:3193-3227`)

**Reason for widening**: post-refactor, the four construction invariants (parent-lookup, `new Task(this, ...)`, `state = STATE_STARTED`) MOVE OUT of the adapter body into the factory body. The existing single-body `assert!(body.contains(...))` calls will fail. Apply the same widening pattern that batch-5 arc-2 applied to `p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask` (union-scan adapter + factory bodies).

**Widened test structure** (mirrors `src/emit/mod.rs:2985-3037`):

```rust
#[test]
fn p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return() {
    // Post-C8-consolidate-invoke-reading: construction invariants
    // (parent lookup, new Task with "guest-subtask" purpose,
    // STATE_STARTED advance) live inside `_makeSubtask`, while the
    // adapter owns body scheduling + endpoint-handle read + guarded
    // cleanup. Scan the union of the two bodies for the six semantic
    // invariants (this arc's §7.1).
    let src = crate::marshal::JS_P3_SCHEDULER;
    let adapter_start = src
        .find("_invokeAsSubtaskReadingReturn(fn) {")
        .expect("_invokeAsSubtaskReadingReturn method missing from JS_P3_SCHEDULER");
    let adapter_end = src[adapter_start..]
        .find("\n    }\n")
        .expect("_invokeAsSubtaskReadingReturn closing brace not found")
        + adapter_start;
    let adapter_body = &src[adapter_start..adapter_end];
    let factory_start = src
        .find("_makeSubtask(purpose, fn) {")
        .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
    let factory_end = src[factory_start..]
        .find("\n    }\n")
        .expect("_makeSubtask closing brace not found")
        + factory_start;
    let factory_body = &src[factory_start..factory_end];
    let body = format!("{adapter_body}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
    // Parent-lookup — accept either the raw pre-consolidate form OR
    // the purpose-branched factory form.
    assert!(
        body.contains("this._currentTaskRef ?? _ambientTask")
            || (body.contains("purpose === \"guest-subtask\"")
                && body.contains("this._currentOrAmbient()")),
        "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must resolve parent \
         as `this._currentTaskRef ?? _ambientTask` (or via `_makeSubtask` \
         purpose branch to `this._currentOrAmbient()`) (body: {body})"
    );
    assert!(
        body.contains("new Task(this,") && body.contains("\"guest-subtask\""),
        "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must construct \
         `new Task(this, parent, \"guest-subtask\")` — either inline or via \
         `_makeSubtask` with that purpose tag (body: {body})"
    );
    assert!(
        body.contains("t.state = STATE_STARTED"),
        "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must synchronously \
         advance the subtask to STATE_STARTED before invoking fn (body: {body})"
    );
    // Adapter-owned invariants: these MUST appear in the adapter body
    // even under the union-scan (a factory-side leakage would violate
    // the make-subtask §3.3 divergent-tails principle).
    assert!(
        adapter_body.contains("this._withCurrentTask(t, fn)"),
        "_invokeAsSubtaskReadingReturn adapter must invoke fn inside \
         `this._withCurrentTask(t, fn)` (adapter_body: {adapter_body})"
    );
    assert!(
        adapter_body.contains("t._returnValues"),
        "_invokeAsSubtaskReadingReturn adapter must read the endpoint handle \
         from t._returnValues (adapter_body: {adapter_body})"
    );
    assert!(
        adapter_body.contains("if (t.state !== STATE_DROPPED) t.dropSelf()"),
        "_invokeAsSubtaskReadingReturn adapter must guard t.dropSelf() on \
         `t.state !== STATE_DROPPED` (adapter_body: {adapter_body})"
    );
}
```

### §7.2. NEW — `p3_c8_consolidate_invoke_reading_delegates_to_factory` (`src/emit/mod.rs`, added below the sibling test at `:2826`)

**Purpose**: mirrors `p3_c8_consolidate_invoke_as_subtask_delegates_to_factory` (batch-5 arc-2 Test 3, `src/emit/mod.rs:2826-2857`). Locks the delegation shape and refutes half-applied consolidation.

```rust
/// Phase C C8-consolidate-invoke-reading Test 1 — the post-refactor
/// `_invokeAsSubtaskReadingReturn` adapter body MUST delegate
/// construction to `_makeSubtask("guest-subtask", …)` (top-level call),
/// retain the caller-owned tail semantics in its `fn(t)` callback
/// (`t._bodyStarted = true` + `_withCurrentTask` + guarded `dropSelf` +
/// endpoint-handle read from `t._returnValues`), and MUST NOT itself
/// construct a Task inline. Refutes: half-applied consolidation /
/// wrong purpose tag / dropped endpoint-handle read.
#[test]
fn p3_c8_consolidate_invoke_reading_delegates_to_factory() {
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
        body.contains("this._makeSubtask(\"guest-subtask\""),
        "_invokeAsSubtaskReadingReturn must delegate to \
         `this._makeSubtask(\"guest-subtask\", …)` (body: {body})"
    );
    for needle in [
        "t._bodyStarted = true",
        "this._withCurrentTask(t, fn)",
        "if (t.state !== STATE_DROPPED) t.dropSelf()",
        "t._returnValues",
        "(t._returnValues[0] | 0)",
        "(coreRet | 0)",
    ] {
        assert!(
            body.contains(needle),
            "_invokeAsSubtaskReadingReturn callback must contain caller-owned tail \
             invariant `{needle}` (body: {body})"
        );
    }
    assert!(
        !body.contains("new Task(this,"),
        "_invokeAsSubtaskReadingReturn adapter MUST NOT construct \
         `new Task(this, …)` directly; delegation to _makeSubtask is required \
         (body: {body})"
    );
}
```

### §7.3. UNCHANGED — `p3_c8_consolidate_make_subtask_call_site_count` (`src/emit/mod.rs:2917-2930`)

Currently asserts `call_sites >= 2`. Post-arc: `call_sites == 3`. `>= 2` still holds. Test passes without modification. Optional strengthening (not required): change to `>= 3` to lock the reading-return delegation. Deferred — the `>= 2` bound is monotone-safe and further tightening is cosmetic.

### §7.4. UNCHANGED — `p3_c8_runtime_fixup_5_predecessor_arcs_hold` (`src/emit/mod.rs:3308-3357`)

Union-check `raw + via_helper >= 4` where `raw = matches("this._currentTaskRef ?? _ambientTask")` and `via_helper = matches("this._currentOrAmbient()")`. Pre-arc: raw=2 + via_helper=8 = 10. Post-arc: raw=1 + via_helper=9 = 10. Sum unchanged (the pre-arc raw occurrence inside `_invokeAsSubtaskReadingReturn` migrates to a new `_currentOrAmbient()` via the factory call). Test passes without modification.

### §7.5. UNCHANGED — `p3_c8_runtime_fixup_5_task_taskreturn_captures_values_synchronously` (`src/emit/mod.rs:3237-3261`)

Asserts `Task.taskReturn` synchronously captures values in `this._returnValues = values;` before Promise resolution. This arc does NOT touch `Task.taskReturn`. Test passes without modification.

### §7.6. UNCHANGED — `p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant` (`src/emit/mod.rs:3271-3300`)

Asserts snapshot 45's emit-side call site continues to emit `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))`. Option C preserves the emit-side name. Test passes without modification.

### §7.7. UNCHANGED — `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` (`src/emit/mod.rs:3077-3108`)

Already widened at fixup-5 to accept both `_invokeAsSubtask(...)` and `_invokeAsSubtaskReadingReturn(...)` shapes. This arc doesn't touch the emit; test passes without modification.

## §8. Non-goals / scope guards

- **NO `beginHostImportSubtask` consolidation.** Already consolidated at batch-5 arc-2 (`docs/design-async-phase-c8-consolidate-make-subtask.md`). Verified via grep: `src/marshal.rs:2150` shows `this._makeSubtask("host-import", (t) => { … })`. Adding to this arc's scope would be a re-consolidation (no-op) and would blur the arc boundary.
- **NO factory-body change.** `_makeSubtask(purpose, fn)` at `src/marshal.rs:1820-1828` is UNTOUCHED. The purpose-keyed parent-lookup branch, the `new Task` construction, the `tasks.add` registration, and the `state = STATE_STARTED` advance all stay exactly where batch-5 arc-2 put them.
- **NO `mode` parameter added to the factory.** Rejected in §4 (Option A) on both LoC-neutral-at-best and design-principle-violation grounds.
- **NO new purpose values.** Rejected in §4 (Option B). `"guest-subtask"` is the sole purpose for the reading-return codepath — matches `_invokeAsSubtask` and preserves debuggability grep.
- **NO `_invokeAsSubtask` adapter change.** Symmetric sibling; already thin-adapter-form (`src/marshal.rs:1836-1842`). Left alone.
- **NO emit-side change.** Fence CIR-6 zeroes out `src/emit/transpile.rs` diff.
- **NO WAT / fixture change.** Fence CIR-7 zeroes out `tests/fixtures/` diff.
- **NO round-trip un-ignore attempt.** Fence CIR-10 keeps ignore count stable. Pure refactor; no behavior change to test.
- **NO semantic change.** The `t._returnValues` fallback semantics (endpoint handle from `_returnValues[0]` OR fall back to `coreRet`) is BYTE-IDENTICAL pre-vs-post. The `| 0` coercion on both paths is preserved verbatim.
- **NO new callers of `_invokeAsSubtaskReadingReturn`.** The sole emit-side caller (`src/emit/transpile.rs:9810` inside `write_cross_scope_target_binding`) is untouched.
- **NO `callAsyncExport` / `liftHostImport` task-factory consolidation.** Explicitly enqueued as follow-up arcs by make-subtask §7 (structural mismatches: `callAsyncExport` awaits `_awaitBackpressureRelease` pre-construction and has an `_runCallbackLoop` post-tail that doesn't compose with `fn(t)` cleanly; `liftHostImport` uses `self`-bound task construction that can't route through `this._makeSubtask` without a static-form helper). Deferred to their own arcs — out of scope here.

## §9. BRANCH-A / BRANCH-B contingents

### BRANCH-A (default, expected) — clean refactor with byte-uniform snapshot rebless

**Definition**: the 16 snapshot fixtures rebless with a uniform −2-line shift at the `_invokeAsSubtaskReadingReturn` body offset AND the swap does NOT change any emitted characters at any call site (emit-side name preserved by Option C).

**Rebless expected shape** — each of the 16 fixtures shows a diff like:

```
     _invokeAsSubtaskReadingReturn(fn) {
-        const parent = this._currentTaskRef ?? _ambientTask;
-        const t = new Task(this, parent, "guest-subtask");
-        this.tasks.add(t);
-        t.state = STATE_STARTED;
-        t._bodyStarted = true;
-        let coreRet;
-        try { coreRet = this._withCurrentTask(t, fn); }
-        finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
-        return (t._returnValues !== undefined && t._returnValues.length > 0)
-            ? (t._returnValues[0] | 0)
-            : (coreRet | 0);
+        return this._makeSubtask("guest-subtask", (t) => {
+            t._bodyStarted = true;
+            let coreRet;
+            try { coreRet = this._withCurrentTask(t, fn); }
+            finally { if (t.state !== STATE_DROPPED) t.dropSelf(); }
+            return (t._returnValues !== undefined && t._returnValues.length > 0)
+                ? (t._returnValues[0] | 0)
+                : (coreRet | 0);
+        });
     }
```

Plus the 8→9 (or 8→8) line comment-header reword. Every downstream `_dstSch._invokeAsSubtaskReadingReturn(...)` shim site stays byte-identical.

**Verify agent proceeds**: cargo test, snapshot bless, commit.

### BRANCH-B — swap changes emitted characters at some downstream site

**Trigger conditions**:
- The reworded comment header appearing verbatim in the 16 embedded prelude copies of `JS_P3_SCHEDULER` differs textually from what's in the fixtures — expected under BRANCH-A (the comment is part of the prelude). This is NOT a BRANCH-B trigger; snapshot rebless is expected.
- A test in `src/emit/mod.rs` beyond the six enumerated in §7 fails.
- The `beginHostImportSubtask` adapter is inadvertently touched.

**BRANCH-B response**: HALT and reword the design. Do NOT proceed silently. The Verify agent's escalation path is to spawn a follow-up arc, not to widen the fence unilaterally.

**Design accepts BRANCH-B when**: the new characters (e.g. a reworded comment line) are part of the intentional `JS_P3_SCHEDULER` prelude edit AND appear uniformly across all 16 fixtures. In that case, count the new characters as part of the CIR-4 slack allowance (fence bound remains `== 16` files; per-file diff LoC may grow by up to +3 lines beyond the uniform −2 body shift IF the comment header expands from 8 to a maximum of 10 lines).

## §10. Follow-ups

Remaining consolidation candidates enumerated at make-subtask §7 and fixup-5 §8, NOT addressed by this arc:

1. **`callAsyncExport` task-factory consolidation** (`src/marshal.rs:1868-1918`). Constructs `new Task(this, this._currentTaskRef, "guest-export")` at `src/marshal.rs:1870`. Structural mismatch: pre-construction `await _awaitBackpressureRelease()`; post-body `try {…} catch { t.dropSelf(); throw e; }` outside the `_withCurrentTask` boundary; optional `await _runCallbackLoop(t, packed)` OR `await t.returnPromise` tail. Does not fit `_makeSubtask`'s synchronous `fn(t)` shape without invasive changes. Follow-up arc: `docs/design-async-phase-c8-consolidate-call-async-export.md` (deferred, low ROI).
2. **`liftHostImport` wrapper-factory consolidation** (`src/marshal.rs:~2069-2091` per make-subtask §7). Uses `self`-bound task construction (`new Task(self, parent, "host-import")`) to preserve the outer-scheduler reference across an async-fn boundary. Requires either a static-form helper (`Scheduler._makeSubtaskStatic(scheduler, purpose, fn)`) or a rewrite of `liftHostImport` to route through a `this`-bound arrow returned from a factory method. Follow-up arc: `docs/design-async-phase-c8-consolidate-lift-host-import.md` (deferred, moderate ROI).
3. **Extend `Task._returnValues` to `Task._returnValuesResolved: boolean` for cleaner sentinel semantics.** Trivial 2-line addition (per fixup-5 §8); deferred as cosmetic.
4. **Elide `_invokeAsSubtaskReadingReturn` at emit time when the trampoline can statically prove the callee returns `null` from `[task-return]`.** Requires wire-level analysis; pure optimization, correctness unaffected. Deferred (fixup-5 §8).
5. **`.tool-versions` pin drift reconciliation.** Orthogonal, called out by every prior C-series arc. Landed at `144fed1` / `b778ef4` for wasm-tools; nodejs / rust pins remain unaddressed.

## §11. POST-VERIFY OUTCOME

**BRANCH taken**: **BRANCH-A** (clean refactor with byte-uniform snapshot rebless; no unexpected emit-side character changes; no tests beyond the six §7-enumerated failed; `beginHostImportSubtask` untouched).

**Commit SHAs** (branch `phase-c-c8-consolidate-invoke-reading`, base `b778ef4`):
- Step 1 (refactor + rebless 16): `5fad8fa` — `refactor(async-c8-consolidate-invoke-reading): Step 1 — _invokeAsSubtaskReadingReturn delegates to _makeSubtask + rebless 16`
- Step 2 (Layer-1 tests): `4b26da2` — `test(async-c8-consolidate-invoke-reading): Step 2 — widen fixup-5 test + add delegation-shape test`
- Step 3 (this doc update): filled in this commit.

**Actual LoC delta** (Step 1, `git diff HEAD~1..HEAD~0 -- src/marshal.rs`): **+18 / −19 = net −1 line** in `src/marshal.rs` (comment header grew by +1 line: 8→9; body shrank by −2 lines: 11→9). Falls within CIR-3's `abs(δ) ≤ 3 AND δ ≤ 0` bound. §6.1's "delta may be −1 or −2" alternative predicted this outcome (comment header expanded by 1 line to cite the delegation and this arc's §5).

**Actual snapshot rebless count**: **16 files** — exact match with §0 enumeration (`git diff --name-only HEAD~2..HEAD~1 -- tests/expected/ | wc -l == 16`). CIR-4 ✓.

**Layer-1 pass count**: **143 lib tests pass** at HEAD (Step 2). p3_c8_* subset: **34 pass** (up 1 from pre-arc 33 — the new `p3_c8_consolidate_invoke_reading_delegates_to_factory` test lands). Six §7-enumerated tests:
- §7.1 UPDATED: `p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return` — union-scan widening applied; PASS.
- §7.2 NEW: `p3_c8_consolidate_invoke_reading_delegates_to_factory` — PASS.
- §7.3 UNCHANGED: `p3_c8_consolidate_make_subtask_call_site_count` — still asserts `>= 2`; PASS (call sites now == 3).
- §7.4 UNCHANGED: `p3_c8_runtime_fixup_5_predecessor_arcs_hold` — union `raw + via_helper >= 4`; PASS (sum stayed 10; raw went 2→1, via_helper went 8→9).
- §7.5 UNCHANGED: `p3_c8_runtime_fixup_5_task_taskreturn_captures_values_synchronously` — PASS.
- §7.6 UNCHANGED: `p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant` — PASS.
- §7.7 UNCHANGED: `p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target` — PASS.

**cargo full-suite pass/fail** (`cargo test --no-fail-fast` at HEAD): all target binaries green. Totals: 143 lib + 70 snapshots + 53 emit-shape + 27 wiring-reverse-lookup + assorted small suites; 3 ignored (unchanged from pre-arc — CIR-10 ✓).

**Fence-by-fence outcomes**:
- **CIR-1** (helper counts): `_invokeAsSubtaskReadingReturn(fn) {` == 1 ✓. `_makeSubtask(` count observed **5** vs design-stated **4**. Discrepancy is benign: the +1 extra match is a text occurrence inside the reworded §6.1 comment header itself (`// _makeSubtask("guest-subtask", …); adapter owns t._bodyStarted, the`), which uses a literal `(` paren. Actual call-site count == 3 (1 def + 3 delegating adapters at lines 1837, 1854, 2149), which matches CIR-8's `>= 2` and the design's semantic intent for CIR-1. The design's CIR-1 numeric bound overlooked that its own §6.1 comment header adds a text-match; not a semantic violation, not a BRANCH-B trigger.
- **CIR-2** (single emit-side caller): `src/emit/transpile.rs:9810` remains the sole emit-side call site ✓ (Option C preserves caller-side name).
- **CIR-3** (LoC net delta ≤ 0, |δ| ≤ 3): net −1 ✓.
- **CIR-4** (snapshot rebless == 16): 16 files ✓.
- **CIR-5** (Layer-1 test count monotone): 34 p3_c8_* pass post-arc (was 33 pre-arc; +1 from the new §7.2 test) ✓.
- **CIR-6** (no emit change): `git diff HEAD~2..HEAD~1 -- src/emit/` == 0 (Step 1 touched only src/marshal.rs + 16 tests/expected/) ✓; `git diff HEAD~2..HEAD~1 -- src/emit/transpile.rs` == 0 ✓. (Step 2 touched src/emit/mod.rs test scaffolding only, which the CIR-6 exclusion allows.)
- **CIR-7** (no fixture change): `git diff HEAD~2..HEAD -- tests/fixtures/` == 0 ✓.
- **CIR-8** (`_makeSubtask` call-site count widening not needed): existing `>= 2` fence continues to pass with actual == 3 ✓.
- **CIR-9** (raw `new Task(this,` ≤ 2 post-arc): 2 sites — `_makeSubtask` (`:1824`) and `callAsyncExport` (`:1869`); `_invokeAsSubtaskReadingReturn` no longer contains raw construction ✓.
- **CIR-10** (round-trip ignore count unchanged): 3 ignored pre- and post-arc ✓.

**Deviations**: none material. Only observed non-strict-match: CIR-1's `_makeSubtask(` grep numeric bound is one higher than design-stated (5 vs 4) due to the §6.1 comment header itself containing the literal text `_makeSubtask(`. Preserving §6.1 verbatim text takes design priority; CIR-8's `>= 2` call-site bound (semantic-intent version of CIR-1) holds cleanly.

**Follow-up spawns**: none required for this arc. Remaining consolidation candidates enumerated at §10 (callAsyncExport, liftHostImport, Task._returnValuesResolved sentinel, static-elision opt) remain deferred with unchanged ROI; no new consolidation candidates surfaced.
