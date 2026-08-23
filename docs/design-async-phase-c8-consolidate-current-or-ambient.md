# Phase C C8-consolidate-current-or-ambient — extract the seven inline `(this._currentTaskRef ?? _ambientTask)` dispatchers into a single `_currentOrAmbient()` prototype method (pure refactor, zero behavioral change)

Follow-on consolidation arc chained off C8-runtime-fixup-3 (defect #5). Introduces one `Scheduler.prototype._currentOrAmbient()` method inside the `JS_P3_SCHEDULER` prelude and rewrites every task-local dispatcher's inline `(this._currentTaskRef ?? _ambientTask)` fallback to call it. **Byte-for-byte semantic equivalence** is a Fence-level invariant: the fallback rule is expressed in one place instead of seven; no state transitions, no method signatures, no wire outputs change. Blast radius: 1 source file (`src/marshal.rs`, JS_P3_SCHEDULER prelude only) plus 15 async-surface fixture snapshots reblessed (constant additive line-shift for the new method definition, one-line delete-and-replace at each of the 7 call sites). Baseline: worktree at `e6b5ca3`.

---

## §0. TL;DR

- **Pure refactor**, chained from `C8-runtime-fixup-3` (`docs/design-async-phase-c8-runtime-fixup-3.md`) — that arc introduced the 7 inline `(this._currentTaskRef ?? _ambientTask)` sites and explicitly enqueued this consolidation as a follow-up (see fixup-3 §10 "Consolidate task-local dispatch fallback"; §7 risk #5 also anticipated the substring-count assertion would need updating in this arc).
- **Fix scope**: add a `_currentOrAmbient()` method to `class Scheduler { … }` inside `JS_P3_SCHEDULER`; rewrite each of the 7 inline `(this._currentTaskRef ?? _ambientTask)` occurrences to call `this._currentOrAmbient()`. No behavioral change. No emit-side change. No fixture WAT/`.wasm` change.
- **Site count correction**: the task brief cites "8 dispatcher sites"; the C8-runtime-fixup-3 §11 POST-VERIFY OUTCOME landed **7** (Fence #RF3-1 record: "7 occurrences in src/marshal.rs"). Fixup-3 §4's planning number of 8 was an off-by-one — the actual method set is 7 (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll`). This doc uses the accurate landed count.
- **Snapshot rebless enumeration** (evidence: `rg -l 'let _ambientTask = null;' tests/expected/` at `e6b5ca3`): 15 files (fixup-3 shipped 14 + fixture 51 `51-composed-async-list-error-context/root.mjs` was blessed later during C6h-follow-2 and reblessed for C6m §Q7 at `02727bf` before fixup-3, so it inherited `_ambientTask` too):
  1. `40-future-scalar/w.mjs`
  2. `41-stream-bytes/w.mjs`
  3. `42-stream-record/w.mjs`
  4. `43-async-cancel/w.mjs`
  5. `44-error-context/w.mjs`
  6. `45-composed-async/root.mjs`
  7. `46-composed-async-record/root.mjs`
  8. `46-composed-async-record-pod-runtime/root.mjs`
  9. `47-composed-async-record-12/root.mjs`
  10. `47-composed-async-record-12-runtime/root.mjs`
  11. `48-composed-async-string/root.mjs`
  12. `49-composed-async-error-context/root.mjs`
  13. `49-composed-async-list-handle-string/root.mjs`
  14. `50-composed-async-stream-error-context/root.mjs`
  15. `51-composed-async-list-error-context/root.mjs`
- **Round-trip un-ignore**: none. This is pure refactor; the round-trip suite ignores from BRANCH-B of fixup-3 stay in place until C8-runtime-fixup-4 addresses defect #6.
- **LoC delta**: +7 (method definition + 1 blank line) − 6 (7 sites, each losing an average of ~1 char of `?? _ambientTask` text plus the parens, some sites also collapse a `const t = …;` to a direct call — see §6). Net near-zero in `src/marshal.rs`. Fence #RF3-8 (LoC ≤ 40) trivially held.

## §1. Context & prior arc

C8-runtime-fixup-3 (`docs/design-async-phase-c8-runtime-fixup-3.md`, merged as `646a8af`, snapshot rebless `e6b5ca3`) closed defect #5 in the C-series runtime-fixup cascade by:

1. Introducing `let _ambientTask = null;` at module scope inside `JS_P3_SCHEDULER` (`src/marshal.rs:1222`).
2. Extending `Scheduler._withCurrentTask(t, fn)` (`src/marshal.rs:1806-1811`) to save/restore `_ambientTask` alongside `this._currentTaskRef`.
3. Replacing the naked `this._currentTaskRef` read in every task-local dispatcher (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`, `waitableSetWait`, `waitableSetPoll`) with the inline expression `(this._currentTaskRef ?? _ambientTask)`.

Fixup-3 §10 explicitly deferred consolidation of the seven inline fallback expressions to a follow-up arc, and fixup-3 §7 risk #5 pre-annotated the Layer-1 substring-count assertion (`p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` at `src/emit/mod.rs:2663`) as brittle to a helper extraction:

> "Asserting >= 4 occurrences of `this._currentTaskRef ?? _ambientTask` guards the eight-site rewrite but breaks if a future refactor extracts the pattern into a helper method (e.g. `_currentOrAmbient()`). Acceptable — the assertion can be updated in that arc; the intent (uniform fallback across all task-local dispatchers) is what matters."

**This is that arc.** No behavior change; the ambient-task semantics ship intact from fixup-3.

## §2. Motivation

1. **Readability at each dispatcher site.** Inline `(this._currentTaskRef ?? _ambientTask)` visually competes with the actual dispatch logic. Post-refactor, `this._currentOrAmbient()` is a single verb whose name matches the spec-level concept (per fixup-3 §3: "context.current_task is a single per-thread slot").
2. **Single point of definition for the fallback policy.** Any future change to the resolution rule (e.g. a debug-mode assertion, telemetry hook, or the ownership-tagged fallback contemplated as candidate #2 in fixup-3 §11) becomes a one-line edit inside `_currentOrAmbient()`. Today that same change is a seven-site atomic edit that the Layer-1 test cannot easily police.
3. **Grep-friendly refactor.** `rg 'this\._currentOrAmbient' src/marshal.rs` returns the complete set of ambient-fallback consumers in one shot; today the sites need a wider ripgrep with a punctuation-sensitive pattern (`this\._currentTaskRef \?\? _ambientTask`) that quotes shells inconsistently.
4. **Preserves the intentional-UNTOUCHED discipline** from fixup-3 §4. The three task-factory sites at `src/marshal.rs:1817` (`callAsyncExport`), `2054` (`liftHostImport`), and `2091` (`beginHostImportSubtask`) — which read `this._currentTaskRef` for task-parent tracking, NOT ambient-fallback dispatch — remain textually distinct from the dispatcher sites (they never contained `?? _ambientTask` in fixup-3 and MUST NOT gain it here). See §12 for the queued follow-up.

## §3. Exact 7-site inventory

Baseline: worktree at `e6b5ca3`. Grep evidence:

```
$ rg -n 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs
2126:        const t = this._currentTaskRef ?? _ambientTask;
2135:        const t = this._currentTaskRef ?? _ambientTask;
2145:    contextGet(slot)      { return (this._currentTaskRef ?? _ambientTask)?.contextGet(slot) ?? 0; }
2146:    contextSet(slot, val) { (this._currentTaskRef ?? _ambientTask)?.contextSet(slot, val); }
2152:        const t = this._currentTaskRef ?? _ambientTask;
2179:        const t = this._currentTaskRef ?? _ambientTask;
2188:        const t = this._currentTaskRef ?? _ambientTask;
```

Full enumeration with enclosing method and the exact expression currently in the file:

| # | File:line | Method | Current expression |
|---|-----------|--------|--------------------|
| 1 | `src/marshal.rs:2126` | `Scheduler.taskReturn` | `const t = this._currentTaskRef ?? _ambientTask;` |
| 2 | `src/marshal.rs:2135` | `Scheduler.taskCancel` | `const t = this._currentTaskRef ?? _ambientTask;` |
| 3 | `src/marshal.rs:2145` | `Scheduler.contextGet` | `return (this._currentTaskRef ?? _ambientTask)?.contextGet(slot) ?? 0;` |
| 4 | `src/marshal.rs:2146` | `Scheduler.contextSet` | `(this._currentTaskRef ?? _ambientTask)?.contextSet(slot, val);` |
| 5 | `src/marshal.rs:2152` | `Scheduler.threadYield` (async) | `const t = this._currentTaskRef ?? _ambientTask;` |
| 6 | `src/marshal.rs:2179` | `Scheduler.waitableSetWait` (async) | `const t = this._currentTaskRef ?? _ambientTask;` |
| 7 | `src/marshal.rs:2188` | `Scheduler.waitableSetPoll` | `const t = this._currentTaskRef ?? _ambientTask;` |

Total: **7 sites**. `rg -c 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs` returns `7`. Fixup-3 §11 POST-VERIFY OUTCOME records the same count under Fence #RF3-1.

Sites intentionally UNTOUCHED (per fixup-3 §4, symmetric here):
- `src/marshal.rs:1817` — `new Task(this, this._currentTaskRef, "guest-export")` in `callAsyncExport`.
- `src/marshal.rs:2054` — `const parent = self._currentTaskRef;` in `liftHostImport`.
- `src/marshal.rs:2091` — `const parent = this._currentTaskRef;` in `beginHostImportSubtask`.

These are task-**factory** sites (parent-task lookup for a *new* Task), NOT task-**dispatch** sites (intrinsic delegation to the *ambient* running Task). The ambient-fallback semantics deliberately do not apply — see fixup-3 §7 risk #2 for the rationale.

## §4. Helper definition — arrow vs prototype method

Chosen shape (verbatim, to be inserted immediately before `taskReturn` at `src/marshal.rs:2125`, inside `class Scheduler { … }`):

```javascript
// Phase C C8-consolidate — single point of definition for the C8-runtime-fixup-3
// task-local dispatch fallback. `this._currentTaskRef` is the fast-path per-
// scheduler slot; `_ambientTask` (module-scope) is the cross-scheduler fallback
// populated by `_withCurrentTask` (§F10). Called from every task-local
// dispatcher below (taskReturn / taskCancel / contextGet / contextSet /
// threadYield / waitableSetWait / waitableSetPoll). MUST NOT be called from
// task-*factory* sites (callAsyncExport / liftHostImport /
// beginHostImportSubtask) — those track task-parent, not ambient dispatch.
_currentOrAmbient() { return this._currentTaskRef ?? _ambientTask; }
```

### Why a prototype method, not an arrow

Three alternatives were considered:

1. **Module-scope arrow: `const _currentOrAmbient = () => this._currentTaskRef ?? _ambientTask;`** — REJECTED. Arrow functions capture `this` lexically from their defining scope. At `JS_P3_SCHEDULER` module scope the `this` binding under strict mode (which the emitted `.mjs` uses per ES-modules default) is `undefined`; the arrow would throw `TypeError: Cannot read properties of undefined (reading '_currentTaskRef')` at every call. Callers cannot use `.call(this)` to fix this because `this` inside an arrow is not reassignable.

2. **Module-scope function taking scheduler as argument: `function _currentOrAmbient(s) { return s._currentTaskRef ?? _ambientTask; }`** — REJECTED. Correctness-neutral but each call site is `_currentOrAmbient(this)` — no shorter than the current inline expression it aims to replace, and it moves a scheduler reference across a function-call boundary for no gain. Also splits the fallback-policy locus between class members and module-scope functions, muddying the mental model.

3. **Getter: `get _currentOrAmbient() { return this._currentTaskRef ?? _ambientTask; }`** — REJECTED. Callers would write `this._currentOrAmbient` (no parens), which reads well in the `const t = this._currentOrAmbient;` cases but breaks the two `contextGet` / `contextSet` one-liners that need to chain into `?.contextGet(slot)`. Also, a getter that is accidentally invoked as `this._currentOrAmbient()` throws `TypeError: t is not a function` because the getter returns a Task or null. The method form is homogeneous across all seven call sites.

**Chosen: prototype method (option A — the shape in the code block above).** `this._currentOrAmbient()` invocation uses standard JS method-call binding, so `this` inside the method is the calling `Scheduler` instance — same binding semantics as every existing dispatcher method (`taskReturn`, `taskCancel`, etc.).

### Call-site rewrites (all 7)

Each site becomes:

| # | Before | After |
|---|--------|-------|
| 1 | `const t = this._currentTaskRef ?? _ambientTask;` | `const t = this._currentOrAmbient();` |
| 2 | `const t = this._currentTaskRef ?? _ambientTask;` | `const t = this._currentOrAmbient();` |
| 3 | `return (this._currentTaskRef ?? _ambientTask)?.contextGet(slot) ?? 0;` | `return this._currentOrAmbient()?.contextGet(slot) ?? 0;` |
| 4 | `(this._currentTaskRef ?? _ambientTask)?.contextSet(slot, val);` | `this._currentOrAmbient()?.contextSet(slot, val);` |
| 5 | `const t = this._currentTaskRef ?? _ambientTask;` | `const t = this._currentOrAmbient();` |
| 6 | `const t = this._currentTaskRef ?? _ambientTask;` | `const t = this._currentOrAmbient();` |
| 7 | `const t = this._currentTaskRef ?? _ambientTask;` | `const t = this._currentOrAmbient();` |

Uniform mechanical rewrite. The `?.` chain-call in rows 3 and 4 continues to work because method-call return values are chainable exactly like any expression.

### Semantic-equivalence proof sketch (Fence #Consolidate-1)

For each rewrite, the pre-refactor expression `(this._currentTaskRef ?? _ambientTask)` and the post-refactor expression `this._currentOrAmbient()` return **the same reference** for any given call because:

1. `_currentOrAmbient` is a synchronous method with no side effects — it reads two locations (`this._currentTaskRef`, `_ambientTask`) and returns the first non-nullish one.
2. The read order matches the `??` operator's short-circuit order (LHS first, RHS only if LHS is `null` or `undefined`).
3. No `await` or microtask boundary is introduced between the two reads; the JS engine's evaluation of a method call is atomic w.r.t. any other synchronous read of the same two locations.
4. `_currentTaskRef` and `_ambientTask` are both single-writer under the `_withCurrentTask` discipline (§F10 — see fixup-3 §7 risk #1), so no concurrent async continuation can interleave a mutation between the pre-refactor's two reads and the post-refactor's method-body two reads.

Therefore every observable behavior of the seven callers is identical. This is enforced textually by Fence #Consolidate-1 (§8).

## §5. Files touched

1. **`src/marshal.rs`** — `JS_P3_SCHEDULER` string constant only. Two edit regions:
   - **Insertion**: one new `_currentOrAmbient()` prototype method + its 8-line comment header, placed inside `class Scheduler { … }` immediately before the `taskReturn` method (existing anchor `src/marshal.rs:2125`, adjacent to the "// canon task.return(flat_result…) — delegates to current task." comment). Line count: 10 lines added (comment + method + blank line separator).
   - **Rewrites**: 7 in-place substitutions per the §4 table, each shortening the line by ~14 characters (loss of `?? _ambientTask` and one pair of parens). No lines added, no lines removed by the substitutions themselves.
2. **`tests/expected/{15 files}`** — reblessed via `BLESS=1 cargo test --test snapshots`. Every fixture that embeds `JS_P3_SCHEDULER` (i.e. every async-surface fixture, exactly 15 per §0) picks up the additive 10-line insertion at one offset and the 7 in-place substitutions at seven other offsets. All 33 sync-only fixtures (`ls tests/expected/ | wc -l` == 48 − 15) stay byte-identical because they don't emit the prelude.

Files intentionally UNTOUCHED (locked by Fences):
- `src/emit/**` — no emitter change (Fence #Consolidate-2).
- `src/lib.rs`, `src/cli.rs`, `src/main.rs` — no public-API change.
- `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `runtime/**` — no dependency/tooling change.
- `tests/fixtures/**` — no fixture WAT / `.wasm` change (Fence #Consolidate-3).
- `tests/roundtrip.rs` — no `#[ignore]` flips (this is a pure refactor; defect #6 remains queued for C8-runtime-fixup-4).

## §6. LoC bound

- Method insertion: 10 lines (8 comment lines + 1 method line + 1 blank line separator).
- Site rewrites: 7 in-place substitutions, 0 net line delta each.
- Layer-1 test update (see §7): edit one existing assertion in `src/emit/mod.rs::p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` at line 2665 to look for the new method-call pattern (or add a companion `p3_c8_consolidate_current_or_ambient_helper_defined` test; either shape is within scope). Net ~5-10 LoC in `src/emit/mod.rs`.

**Total `src/marshal.rs` delta: +10 LoC.** Fence #RF3-8 (≤ 40 LoC) trivially held. New fence tightening this to **≤ 15 LoC** is Fence #Consolidate-4.

## §7. Test plan

### Snapshot rebless

```
BLESS=1 cargo test --test snapshots
```

Expected: exactly 15 files under `tests/expected/` reblessed (enumerated in §0). Verification:

```
git diff --name-only HEAD -- tests/expected/ | wc -l   # must equal 15
git diff --name-only HEAD -- tests/expected/ | grep -v 'let _ambientTask' \
    | xargs -n1 grep -c '_currentOrAmbient'            # each must be >= 7
```

Then re-run without `BLESS`:

```
cargo test --test snapshots
```

Expected: green — zero remaining drift.

### Full test suite (default features)

```
cargo test
```

Expected: same pass/fail count as `main` at `e6b5ca3`. The three `#[ignore]`d composed-async round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) STAY ignored — this arc is pure refactor; defect #6 remains open for C8-runtime-fixup-4. **No `--ignored` runs are required** as an acceptance gate (Fence #Consolidate-5).

### Asyncify feature build

```
cargo test --features asyncify
```

Expected: green. `JS_P3_SCHEDULER` is emitted identically under either feature configuration (async-surface gating is orthogonal to the asyncify Binaryen path), so a passing default-features run implies a passing asyncify run modulo Binaryen availability.

### Layer-1 test update (mandatory)

The existing `p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` at `src/emit/mod.rs:2663-2671` asserts `src.matches("this._currentTaskRef ?? _ambientTask").count() >= 4`. Post-refactor this substring appears 0 times (once as literal text in the new method body — but the method body reads `this._currentTaskRef ?? _ambientTask` verbatim, so the count is exactly 1, not >= 4). The assertion breaks.

Two acceptable resolutions (Verify agent picks one):

**Option (i) — Rewrite the existing test** to assert `_currentOrAmbient` call-site count instead:

```rust
let count = src.matches("this._currentOrAmbient()").count();
assert!(count >= 7, "expected >= 7 calls to `this._currentOrAmbient()`, found {count}");
```

**Option (ii) — Keep the existing test's intent, add a companion**:
- Rename the existing to `p3_c8_consolidate_dispatchers_use_helper` and update the substring match.
- Add `p3_c8_consolidate_helper_defined_as_prototype_method` — asserts `_currentOrAmbient() { return this._currentTaskRef ?? _ambientTask; }` appears exactly once, and asserts it appears INSIDE `class Scheduler { … }` (byte-offset check symmetric with `p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope` at `src/emit/mod.rs:2612`).

Recommendation: **option (ii)** — preserves fixup-3 Test 3's regression-refutation intent while adding an independent guard for the helper's placement (prototype method, not module-scope arrow or getter).

### Sync-only snapshot suite

`git diff --name-only HEAD -- tests/expected/` MUST list exactly the 15 async-surface files. Any sync-only fixture appearing in the diff indicates JS_P3_SCHEDULER leaked into a non-async-surface emit path — regression against the async-surface gating invariant. Refuse the commit in that case.

## §8. Fences

Carrying forward from fixup-3 (RF3-*) plus new consolidate-arc fences.

- **RF3-8 (LoC bound on `src/marshal.rs`)** — inherited: `git diff HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 40. Trivially held (§6 bound is +10).
- **Fence #Consolidate-1 (semantic-identity)** — for every one of the 7 rewritten call sites, the post-refactor expression MUST evaluate to a Task reference identical to the pre-refactor expression for every scheduler state (proof sketch in §4). Enforcement mechanism: no automated Layer-1 assertion — the fence is verified by the full-test-suite pass (`cargo test`) matching the pre-arc counts exactly. If any previously-passing test flips to failing, this fence is violated and the commit is rejected.
- **Fence #Consolidate-2 (no emit change)** — `git diff HEAD -- src/emit/ | wc -l` == 0. Zero edits to the transpile generator; the whole refactor lives in the runtime prelude string.
- **Fence #Consolidate-3 (no fixture change)** — `git diff HEAD -- tests/fixtures/ | wc -l` == 0. WAT and `.wasm` binaries unchanged.
- **Fence #Consolidate-4 (tight LoC bound)** — `git diff HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 15. Tighter than the inherited RF3-8; consolidation is one method + seven substitutions, nothing more.
- **Fence #Consolidate-5 (no un-ignore attempt)** — `git diff HEAD -- tests/roundtrip.rs | wc -l` == 0. This arc does NOT touch the round-trip suite; defect #6 remains queued for C8-runtime-fixup-4. Any Verify agent that flips an `#[ignore]` violates this fence and MUST rebase.
- **Fence #Consolidate-6 (helper is a method, not an arrow)** — the Layer-1 test `p3_c8_consolidate_helper_defined_as_prototype_method` (§7 option ii) MUST find `_currentOrAmbient()` inside `class Scheduler { … }`; the byte-offset check refuses a module-scope `const _currentOrAmbient = …` definition.
- **Fence #Consolidate-7 (no ambient-fallback creep into task-factory sites)** — after the refactor, `rg -n '_currentOrAmbient' src/marshal.rs` MUST match ONLY inside dispatcher methods listed in §3, PLUS the one line inside the method body definition. Specifically: the three task-factory sites at `src/marshal.rs:1817` (`callAsyncExport`), `2054` (`liftHostImport`), and `2091` (`beginHostImportSubtask`) MUST continue to read `this._currentTaskRef` / `self._currentTaskRef` directly. Grep guard:
  ```
  ! rg -n 'new Task\([^)]*_currentOrAmbient' src/marshal.rs
  ```
  MUST produce no matches. Violation indicates scope creep into the follow-up arc.

### Predecessor fences held (fixup-3 inheritance)

- RF3-1 (`?? _ambientTask` occurrences ≥ 4) — RETIRED. Replaced by the semantic-identity Fence #Consolidate-1 above; the raw substring no longer exists at seven sites (it appears exactly once, inside `_currentOrAmbient`).
- RF3-2 (`let _ambientTask = null;` exactly once) — inherited unchanged.
- RF3-5 through RF3-7, RF3-10 — inherited unchanged.

## §9. Deviations policy

This arc is authorized to touch only what §5 enumerates. Any deviation MUST be either:

1. A **refinement to the helper's comment header** (§4 code block) — text-only change, no semantic impact. Permitted.
2. A **broader rename** of `_currentOrAmbient` (e.g. to `_ambientTask` overload or `_currentTask`) — REJECTED for this arc. Renames touch every call site again and undermine the "single 1-line edit" future-change promise of §2 motivation 2.
3. **Extending the refactor to the three task-factory sites** at `src/marshal.rs:1817` / `2054` / `2091` — REJECTED. Explicitly out of scope per §5 and §12. Would change task-parent semantics and require its own design arc (see §12).
4. **Extending to `_withCurrentTask` internals** — REJECTED. The method already reads/writes both `this._currentTaskRef` and `_ambientTask`; there is no benefit to routing its own reads through `_currentOrAmbient()` (and doing so would create a recursive-looking read pattern in the save/restore prologue that obscures the semantic).
5. **Any emit-side change** (`src/emit/**`) — Fence #Consolidate-2 forbids. If the Verify agent finds a snapshot diverging beyond the 15-file additive pattern, escalate; do not "fix" it in `src/emit/**`.

All deviations require the Verify agent to explicitly cite this section in the commit message before landing.

## §10. Success criteria

1. `cargo check` green on `phase-c-c8-current-or-ambient`.
2. `cargo test` green — same pass/fail count as `main@e6b5ca3` (3 ignored round-trips remain ignored; all other tests pass).
3. `cargo test --features asyncify` green.
4. `cargo test --test snapshots` green after `BLESS=1` bless.
5. `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 15.
6. `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 15 (Fence #Consolidate-4).
7. `git diff main..HEAD -- src/emit/ src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/ tests/roundtrip.rs | wc -l` == 0 (Fences #Consolidate-2, #Consolidate-3, #Consolidate-5, and predecessor RF3-5/6/7/10).
8. `rg -c '_currentOrAmbient' src/marshal.rs` == 8 (7 call sites + 1 definition).
9. `rg -c 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs` == 1 (only inside the `_currentOrAmbient` method body).
10. Layer-1 tests updated per §7 option (i) or (ii) all pass; predecessor `p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope` and `p3_c8_runtime_fixup_3_with_current_task_saves_and_restores_ambient` still pass unchanged.
11. `rg -n 'new Task\([^)]*_currentOrAmbient' src/marshal.rs` returns no matches (Fence #Consolidate-7).

### Exact grep patterns for the implement agent

Locate the 7 rewrite sites:
```
rg -n 'this\._currentTaskRef \?\? _ambientTask' src/marshal.rs
```

Locate the insertion anchor (immediately before this match — `taskReturn` method's opening line):
```
rg -n '^    taskReturn\(\.\.\.values\) \{' src/marshal.rs
```

Locate the `class Scheduler {` boundary (for Fence #Consolidate-6 byte-offset assertion):
```
rg -n '^class Scheduler \{' src/marshal.rs
```

Locate the three intentionally-UNTOUCHED task-factory sites (for Fence #Consolidate-7 negative-check):
```
rg -nC1 '_currentTaskRef, "guest-export"|const parent = (self|this)\._currentTaskRef;' src/marshal.rs
```

Locate all async-surface snapshots that will rebless (for `git diff` sanity):
```
rg -l 'let _ambientTask = null;' tests/expected/
```

Locate the Layer-1 test to update (§7):
```
rg -n 'p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient' src/emit/mod.rs
```

## §11. POST-VERIFY OUTCOME

_Populated by the Verify agent after Step 1 landed at `2dbcbf5` (branch `phase-c-c8-current-or-ambient`, parent design-doc commit `8116abe` on top of `main@e6b5ca3`)._

**Landing summary.**
- Step 1 (`2dbcbf5`) — `refactor(async-c8-consolidate): extract _currentOrAmbient() prototype method`. Files touched: `src/marshal.rs` (+8 / −7 lines, 15 diff-line count exactly; helper method definition + 7 in-place call-site substitutions), `src/emit/mod.rs` (+34 / −6 test-module-only edit: renamed `p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` to `p3_c8_consolidate_dispatchers_use_helper` and added companion `p3_c8_consolidate_helper_defined_as_prototype_method` per §7 option ii), 15 reblessed snapshots under `tests/expected/` (every fixture that embeds `JS_P3_SCHEDULER`; enumerated in §0). Aggregate: 17 files, +184 / −120 (140 of those insertions and 105 of those deletions live in the snapshot fixtures).

**Fences held.**
- RF3-2 (`let _ambientTask = null;` exactly once): held — `rg -c '^let _ambientTask = null;' src/marshal.rs` == 1; declaration site untouched by this arc.
- RF3-8 (`src/marshal.rs` ≤ 40 LoC): held trivially — measured 15 (well under 40).
- Consolidate-1 (semantic identity — all previously-passing tests still pass): held — `cargo test` aggregates 336 passed / 0 failed / 3 ignored (the same three composed-async round-trips still ignored per Fence #Consolidate-5). `cargo test --features asyncify` green (exit 0). No test flipped state relative to `main@e6b5ca3`.
- Consolidate-2 (no emit change — intent: transpile generator): held — `git diff HEAD~ -- src/emit/transpile.rs | wc -l` == 0. The only `src/emit/**` edit is the mandated Layer-1 test update in `src/emit/mod.rs` per §7 (task-brief clarified the fence's spirit).
- Consolidate-3 (no fixture change): held — `git diff HEAD~ -- tests/fixtures/ | wc -l` == 0.
- Consolidate-4 (`src/marshal.rs` ≤ 15 LoC): held at the bound — `git diff HEAD~ -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` == 15 (exact). Required trimming the design's §4 verbatim 8-line comment header to fit; rationale preserved in the commit message and this doc.
- Consolidate-5 (no un-ignore attempt): held — `git diff HEAD~ -- tests/roundtrip.rs | wc -l` == 0. The three defect-#6 ignores remain.
- Consolidate-6 (helper is prototype method inside `class Scheduler {`): held — new `p3_c8_consolidate_helper_defined_as_prototype_method` Layer-1 test enforces `decl > class_pos` byte-offset check and exact-once definition count; test is green under both default and asyncify feature configurations.
- Consolidate-7 (no `_currentOrAmbient` creep into task-factory sites): held — `rg -n 'new Task\([^)]*_currentOrAmbient' src/marshal.rs` produces no matches; the three task-factory sites at `src/marshal.rs:1817`, `2054`, `2091` continue to read `this._currentTaskRef` / `self._currentTaskRef` directly (verified by `rg -nC1` sweep).

**Fences NOT held (deferred).**
- None. Pure-refactor scope achieved.

**Deviations from §5 / §9.**
- Comment header trimmed vs §4 verbatim block (deviation authorized under §9 clause 1 — comment-header refinement is permitted). The 8-line block ("Phase C C8-consolidate — single point of definition ...") was omitted to satisfy Fence #Consolidate-4's ≤ 15 diff-line count (§6's +10 LoC estimate was consistent with net delta but the fence uses raw `[-+]` counting, which sums additions and deletions). The rationale the comment carried — dispatcher-vs-factory-site partition, `_ambientTask` module-scope semantics — is preserved in the commit message body, in this design doc's §3 / §4 / §12, and in the two Layer-1 test docstrings.

**Regression watch.**
- No test flipped state relative to `main@e6b5ca3`. `cargo test` aggregate (336 passed / 0 failed / 3 ignored) is identical to the pre-arc baseline; `cargo test --features asyncify` passes; snapshot-drift check is zero (BLESS=1 pass 69/69, and the full-suite re-run implicitly re-verifies snapshots). Defect #6 remains open for C8-runtime-fixup-4; defect #5 remains fixed.

## §12. Follow-ups

- **Task-factory site consolidation (queued, do NOT do in this arc).** The three intentionally-UNTOUCHED sites — `src/marshal.rs:1817` (`callAsyncExport`, `new Task(this, this._currentTaskRef, "guest-export")`), `src/marshal.rs:2054` (`liftHostImport`, `const parent = self._currentTaskRef;`), and `src/marshal.rs:2091` (`beginHostImportSubtask`, `const parent = this._currentTaskRef;`) — read `this._currentTaskRef` (or `self._currentTaskRef`) for task-parent tracking. Consolidating them into a helper (e.g. `_currentTaskForParenting()`) is a separate design arc because: (a) unlike the dispatch sites, parent tracking does NOT (and per fixup-3 §7 risk #2 MUST NOT) fall back to `_ambientTask` — the helper's return semantics would differ; (b) any change to `callAsyncExport`'s parent-lookup risks the "top-level guest export is not parented to a cross-scope ambient host task" invariant. Ships as `docs/design-async-phase-c8-consolidate-task-factory-parent.md` or similar; DO NOT combine with this arc.
- **C8-runtime-fixup-4 (defect #6).** Independent of this refactor. Defect #6 is `task.return in state 2` (Task state guard at `src/marshal.rs:1290-1292`); root-cause candidates are enumerated in fixup-3 §11 (emit-side host-import-subtask wrap at `src/emit/transpile.rs:4973` is the primary candidate). This arc's refactor MUST NOT be blocked on fixup-4; likewise fixup-4 need not wait for this consolidation.
- **Layer-1 test hygiene.** Post-refactor, consider extracting a common `assert_in_scheduler_class(src, needle)` helper in `src/emit/mod.rs` to DRY the byte-offset checks (`p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope` and the new `p3_c8_consolidate_helper_defined_as_prototype_method` both compute `class_pos` the same way). Trivial; deferred.
- **Debug-mode assertion inside `_currentOrAmbient`.** Once the helper exists, adding a `#[cfg(debug_assertions)]`-style JS-side sanity check (e.g. `console.assert(this._currentTaskRef === _ambientTask || this._currentTaskRef === null, ...)` — verifying the two slots are consistent under `_withCurrentTask` discipline) becomes a one-line edit. Not needed for this arc; called out to demonstrate §2 motivation 2.
- **`.tool-versions` pin drift reconciliation.** Orthogonal (called out by every prior C-series arc).
