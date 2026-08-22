# Phase C C8-runtime-fixup-2 — advance callee `Task` state STARTING → STARTED BEFORE running the guest export body inside `Scheduler.callAsyncExport`

Scope-focused distilled design for defect #4 in the C-series runtime-fixup cascade, surfaced by C8-runtime-fixup-1's §11 POST-VERIFY OUTCOME the moment the wire-boundary BigInt pack (`docs/design-async-phase-c8-runtime-fixup-1.md`) landed and the un-ignore-round-trip experiment tripped `Error: task.return in state 0` at `Task.taskReturn` (`src/marshal.rs:1284`). Root cause is a task-lifecycle ordering asymmetry in `Scheduler.callAsyncExport` (`src/marshal.rs:1790-1808`): the callee `Task` is left in `STATE_STARTING` while `_withCurrentTask(t, () => coreFn(...flatArgs))` runs, but callback-lifted guests whose export body synchronously invokes canon `task.return` — fixture 45-runtime's `$produce` at `tests/fixtures/wat/45-runtime.wat:71-109`, fixture 46-runtime's `$produce` symmetrically — hit that guard while state is still `0`. Both sibling factories `liftHostImport` (`src/marshal.rs:2032`) and `beginHostImportSubtask` (`src/marshal.rs:2069`) already advance state to `STATE_STARTED` BEFORE running their bodies; `callAsyncExport` is the outlier. Fix: move the advance to BEFORE `_withCurrentTask` and delete the obsolete post-hoc `if (t.state === STATE_STARTING)` guard at L1807 (plus the six-line §F9 rationale block above it at L1801-1806). Blast radius: exactly one file (`src/marshal.rs`, JS_P3_SCHEDULER prelude at `pub const JS_P3_SCHEDULER: &str = r#"…"#` starting L1158) plus a constant additive line-shift rebless of exactly 12 async-surface snapshots (`rg -l 'async callAsyncExport' tests/expected/` → 12 hits — the same file set as C8-runtime-fixup-1's Fence #RF-4 vacuous case, but this arc DELIBERATELY reblesses them). Baseline: `main` at `580de9f`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-2/`.

## §0. TL;DR

- **Defect**: `Scheduler.callAsyncExport` creates a `Task` (`STATE_STARTING = 0`), invokes `coreFn` while state is still `0`, then post-hoc advances to `STATE_STARTED`. A guest whose entry body synchronously invokes `[task-return]` (fixture 45-runtime's `$produce` — write payload, `[future.new]`, `[future.write]`, `[task-return]`, return `CALLBACK_EXIT`) hits `Task.taskReturn`'s state guard (`marshal.rs:1283`) with state == `0` → throws `Error: task.return in state 0`.
- **Reproduce**: `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -80` — stderr `ROUNDTRIP_FAIL exception: Error: task.return in state 0 at Task.taskReturn (…:842:19) at Scheduler.taskReturn (…:1659:30) at _bag.[task-return] (…:1971) at prod_mod.produce (wasm-function[4]:0xd0) … at Scheduler.callAsyncExport (…:1354:27)`. Confirmed on this worktree at 580de9f.
- **Root cause file:line**: `src/marshal.rs:1790-1808` — post-hoc state advance at L1807 is spec-nonconformant AND asymmetric with `liftHostImport` (L2032) and `beginHostImportSubtask` (L2069) which both advance BEFORE running the body.
- **Fix**: replace L1801-1807 (six-line §F9 comment + one-line `if` guard = 7 lines removed) with a five-line pre-`_withCurrentTask` advance block (`t.state = STATE_STARTED; t._bodyStarted = true;` + three-line inline rationale = ~5 lines added) INSIDE the `pub const JS_P3_SCHEDULER: &str = r#"…"#` prelude at `src/marshal.rs:1158`. Net delta: approximately -2 lines in the runtime prelude; each of the 12 async-surface snapshots shifts by that same constant additive line count.
- **Blast radius**: 1 source file (`src/marshal.rs` only — zero emit-side changes, zero `src/emit/**` edits, zero fixture WAT/`.wasm` edits) + 12 snapshot files reblessed via `BLESS=1 cargo test --test snapshots` (constant additive line-shift, all identical delta).
- **Snapshot rebless enumeration** (evidence: `rg -l 'async callAsyncExport' tests/expected/` at 580de9f): `tests/expected/40-future-scalar/w.mjs`, `41-stream-bytes/w.mjs`, `42-stream-record/w.mjs`, `43-async-cancel/w.mjs`, `44-error-context/w.mjs`, `45-composed-async/root.mjs`, `46-composed-async-record/root.mjs`, `46-composed-async-record-pod-runtime/root.mjs`, `47-composed-async-record-12/root.mjs`, `48-composed-async-string/root.mjs`, `49-composed-async-error-context/root.mjs`, `49-composed-async-list-handle-string/root.mjs` — 12 files, one per async-surface fixture.
- **Un-ignore**: `#[ignore]` attributes on BOTH `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` (L88-93) AND `composed_async_record_pod_round_trip` (L244-249) removed atomically as Step 2 — but ONLY if Step 1 verifiably drives BOTH tests to green under `cargo test --test roundtrip` (Step 2 is an "un-ignore-if-clean" contingent branch per §8 discipline).

## §1. Context

The C-series defect cascade discipline (documented in prior C8-runtime-fixup-1 §11 POST-VERIFY OUTCOME sub-lesson at `docs/design-async-phase-c8-runtime-fixup-1.md:383`) has now surfaced its fourth link:

- **Defect #1 (transpile-stage)**: fixed by `docs/design-async-phase-c8-emit-fixup.md` — `extract_instance_indices` late-bound-closure skip. LANDED on main.
- **Defect #2 (WAT-stage)**: fixed by `docs/design-async-phase-c8-wat-fixup.md` — shared imported-memory pattern. LANDED on main.
- **Defect #3 (runtime-stage, JS/wasm marshaling)**: fixed by `docs/design-async-phase-c8-runtime-fixup-1.md` — i64 BigInt pack at the `[future.new]` / `[stream.new]` wire boundary. LANDED on main (`ee24058`, `a7fdb6f`, `104d657`, `44e9fd8`).
- **Defect #4 (runtime-stage, task lifecycle)**: THIS ARC. `Task.taskReturn` state guard rejects state `0`; `Scheduler.callAsyncExport` leaves callee tasks in state `0` while guest coreFn runs.

Stack trace from the reproduction:

```
Error: task.return in state 0
    at Task.taskReturn (…/45-runtime.mjs:842:19)               ← throws (marshal.rs:1284)
    at Scheduler.taskReturn (…/45-runtime.mjs:1659:30)         ← dispatch (marshal.rs:2101)
    at _bag.[task-return] (…/45-runtime.mjs:1971:107)          ← emit arrow (transpile.rs:6714)
    at prod_mod.produce (wasm-function[4]:0xd0)                ← guest synchronously calls [task-return]
    at …/45-runtime.mjs:2003:48                                ← lowered-produce trampoline body
    at cons_mod.do_work (wasm-function[3]:0x9e)
    at …/45-runtime.mjs:2053:23                                ← _withCurrentTask arrow body
    at …/45-runtime.mjs:1354:53                                ← callAsyncExport's coreFn(...) call
    at Scheduler._withCurrentTask (…/45-runtime.mjs:1342:22)   ← marshal.rs:1781
    at Scheduler.callAsyncExport (…/45-runtime.mjs:1354:27)    ← marshal.rs:1790 (OUTLIER)
```

The state guard at `marshal.rs:1283-1284`:

```javascript
if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
    throw new Error("task.return in state " + this.state);
```

is spec-conformant (reference `canonical-abi/definitions.py` `canon_task_return` traps on `task.state != Started`). What is NOT spec-conformant is `callAsyncExport`'s post-hoc advance at `marshal.rs:1801-1807`:

```javascript
// §F9 — only advance to STARTED if the guest hasn't already
// driven the task through task.return synchronously (which
// would put us in RETURNED). Blindly overwriting clobbers a
// valid RETURNED and causes downstream state-machine checks
// (subtask.drop trap, wasmtime-parity assertions) to see the
// wrong state.
if (t.state === STATE_STARTING) t.state = STATE_STARTED;
```

The §F9 rationale is INTERNALLY INCONSISTENT with the guest calling `[task-return]` before `coreFn` returns: the guard fires at state `STARTING` (0), not `STARTED` (1) or later. The comment ("the guest hasn't already driven the task through task.return synchronously") assumes the guest CAN call `task.return` synchronously — but the state machine PROHIBITS it (throws at `1284`) unless state has been pre-advanced.

Both sibling factories already do the correct thing:

- `liftHostImport` (`marshal.rs:2026-2049`): `t.state = STATE_STARTED;` at L2032, BEFORE the async body runs at L2039.
- `beginHostImportSubtask` (`marshal.rs:2065-2085`): `t.state = STATE_STARTED;` at L2069, BEFORE the async IIFE runs at L2071.

`callAsyncExport` is the outlier. Symmetrizing it is the minimum-blast-radius fix.

## §2. Scope

**In scope.** Exactly ONE runtime-side change plus its snapshot rebless plus its Layer-1 coverage plus its atomic BOTH-tests un-ignore:

1. Modify `Scheduler.callAsyncExport` inside `pub const JS_P3_SCHEDULER` at `src/marshal.rs:1158-…` (the block at L1790-1808 within that string constant) to advance `t.state = STATE_STARTED` + `t._bodyStarted = true` BEFORE `_withCurrentTask(t, () => coreFn(...flatArgs))`, and delete the obsolete post-hoc guard at L1801-1807.
2. Rebless the 12 async-surface snapshots via `BLESS=1 cargo test --test snapshots` — constant additive line-shift; every drift is the same delta at the same offset.
3. Add three Layer-1 `p3_c8_runtime_fixup_2_*` unit tests: (a) `JS_P3_SCHEDULER` prelude string contains `t.state = STATE_STARTED;` followed by `t._bodyStarted = true;` BEFORE the `_withCurrentTask(t, () => coreFn` substring; (b) no lingering post-hoc guard `if (t.state === STATE_STARTING) t.state = STATE_STARTED;` remains; (c) negative regression asserting C8-runtime-fixup-1's BigInt pack and C8-emit-fixup / C8-wat-fixup fences remain unchanged.
4. Un-ignore BOTH `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` (L88-93) AND `composed_async_record_pod_round_trip` (L244-249) atomically — ONLY IF Step 1's local verification proves both round-trips execute to green sentinels (`ROUNDTRIP_OK 42` and `ROUNDTRIP_OK 42,100` respectively). If defect #5 surfaces, Step 2 keeps both tests `#[ignore]`d, updates their attribute wording to cite C8-runtime-fixup-3 instead of C8-runtime-fixup-1, and Step 3 (§11 POST-VERIFY OUTCOME) documents the defect #5 handoff.

**Out of scope.** Everything else — see §6 Non-goals.

## §3. Fences (numbered — referenced by later steps)

Carries forward every C8 / C8-emit-fixup / C8-wat-fixup / C8-runtime-fixup-1 / C8-stacking-a fence UNCHANGED except Fence #RF-4 from C8-runtime-fixup-1 ("Every existing snapshot BYTE-IDENTICAL") which is EXPLICITLY RELAXED to the new Fence #RF2-4 below (this arc DELIBERATELY reblesses 12 snapshots). Adds nine fixup-specific fences.

**Fence #RF2-1 (CONTRACT).** `Scheduler.callAsyncExport` MUST advance the newly-constructed `Task`'s `state` to `STATE_STARTED` and `_bodyStarted` to `true` BEFORE invoking `_withCurrentTask(t, () => coreFn(...flatArgs))`. Tripwire: `cargo test --lib p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` passes; the substring assertion `JS_P3_SCHEDULER.find("t.state = STATE_STARTED;") < JS_P3_SCHEDULER.find("_withCurrentTask(t, () => coreFn")` holds.

**Fence #RF2-2 (NO REGRESSION of prior C8 arcs).** Every prior arc's tripwire remains green.
  - C8-emit-fixup: `rg -n 'LATE_BOUND_PREFIX: &str = "_lookupScheduler\(_schedulers, "' src/emit/transpile.rs` returns exactly 1 hit; `cargo test --lib p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure` passes.
  - C8-wat-fixup: `rg -c '\(import "mem" "memory" \(memory 1\)\)' tests/fixtures/wat/45-runtime.wat` == 2; `rg -c 'canon\s+(task\.return|future\.write|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat` == 0.
  - C8-runtime-fixup-1: `cargo test --lib p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64 p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64 p3_c8_runtime_fixup_1_predecessor_arcs_hold` — 3 pass. `rg -c '\(BigInt\(_p\[1\]\) << 32n\) | BigInt\(_p\[0\]\)' src/emit/transpile.rs` >= 1 (evidence the pack survived).
  - C8-stacking-a: `rg -c '#\[test\] fn composed_async_record_pod_' tests/roundtrip.rs` == 2 and `ls tests/expected/46-composed-async-record-pod-runtime/root.mjs` present.

**Fence #RF2-3. Symmetry with sibling factories.** After the fix, `liftHostImport` (L2032), `beginHostImportSubtask` (L2069), and `callAsyncExport` all follow the same pre-body pattern: `Task` construction → `this.tasks.add(t)` → `t.state = STATE_STARTED` → `t._bodyStarted = true` → invoke body. Tripwire: `rg -n 't\.state = STATE_STARTED;' src/marshal.rs | wc -l` == 3 (was 2 pre-arc).

**Fence #RF2-4 (RELAXES C8-runtime-fixup-1 Fence #RF-4). Snapshot rebless is bounded and uniform.** Exactly the 12 async-surface snapshots listed in §0 rebless with an IDENTICAL additive line-shift; NO other snapshot in `tests/expected/` drifts. Tripwire:
  - `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 12.
  - `git diff main..HEAD -- tests/expected/40-future-scalar/w.mjs | rg -c '^\+[^+]' ` == `git diff main..HEAD -- tests/expected/49-composed-async-error-context/root.mjs | rg -c '^\+[^+]'` (equal insertion counts — proof of uniform shift).
  - `rg -l 'async callAsyncExport' tests/expected/` returns EXACTLY the 12 files listed in §0; no additional snapshot dirs.
  - `git diff main..HEAD -- tests/expected/03-string-in tests/expected/60-record tests/expected/80-primitives-all tests/expected/9X-consumer-jspi-asyncify` empty (sync/JSPI fixtures untouched).

**Fence #RF2-5. Zero emit-side edits.** `src/emit/**` untouched EXCEPT the additive Layer-1 tests. Tripwire: `git diff main..HEAD -- src/emit/ | rg '^[-+][^-+]' | rg -v 'p3_c8_runtime_fixup_2_' | wc -l` == 0.

**Fence #RF2-6. Zero fixture WAT / `.wasm` edits.** No `tests/fixtures/**` changes. Tripwire: `git status tests/fixtures/` clean; `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.

**Fence #RF2-7. Zero public API edits.** `transpile_component_with_options`, `EmitOptions`, `Role`, CLI flags — all byte-identical. Tripwire: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty.

**Fence #RF2-8. LoC bound on the runtime edit.** The `src/marshal.rs` diff on the `JS_P3_SCHEDULER` string is small and localized. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 20.

**Fence #RF2-9 (CONTINGENT). Un-ignore-if-clean.** Step 2 removes `#[ignore]` from BOTH `composed_async_scalar_u32_round_trip` (L88-93) AND `composed_async_record_pod_round_trip` (L244-249) ONLY if both `cargo test --test roundtrip composed_async_scalar_u32_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42'` AND `cargo test --test roundtrip composed_async_record_pod_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42,100'` produce >= 1 sentinel line each when the driver scripts are re-run against the freshly-Step-1'd emit. If EITHER round-trip still fails, `#[ignore]` stays on BOTH (Fence #SA-6 atomic-flip discipline from C8-stacking-a is preserved) and the `#[ignore]` message string is updated in-place from `blocked on C8-runtime-fixup-1` to `blocked on C8-runtime-fixup-3 (defect #5, surfaced by C8-runtime-fixup-2's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-2.md §11)`. Tripwire (clean branch): `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0. Tripwire (defect-#5 branch): `rg 'C8-runtime-fixup-3' tests/roundtrip.rs | wc -l` == 2.

**Fence #RF2-10. `Cargo.toml` / `Cargo.lock` untouched.** No new dev-deps. Tripwire: `git diff main..HEAD -- Cargo.toml Cargo.lock | wc -l` == 0.

## §4. Layer-1 tests

Three additions in `src/emit/mod.rs`, adjacent to the `p3_c8_runtime_fixup_1_*` block that this arc chains from. All tests read `crate::marshal::JS_P3_SCHEDULER` directly — no file I/O, no `.wasm` blob dependency (mirrors Fence #SA-15 from C8-stacking-a).

### `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn`

Locks Fence #RF2-1 CONTRACT. Refutes:
- Regression that reverts the state advance to the post-`coreFn` position.
- Regression that drops `_bodyStarted = true` (would silently break `subtaskCancel`'s STARTED/CANCELLED_BEFORE_STARTED discrimination at `marshal.rs:2193-2200`).

```rust
    /// Phase C C8-runtime-fixup-2 Test 1 — Scheduler.callAsyncExport
    /// MUST advance the callee Task to STATE_STARTED (and set
    /// _bodyStarted = true) BEFORE invoking _withCurrentTask(t, () =>
    /// coreFn(...flatArgs)). Callback-lifted guests whose entry body
    /// synchronously invokes canon task.return (e.g. fixture 45-runtime's
    /// $produce) require this so Task.taskReturn's state guard at
    /// marshal.rs:1283 accepts the call. Refutes:
    ///   * revert to post-hoc state advance;
    ///   * dropping _bodyStarted, which would silently break subtaskCancel's
    ///     STARTED / CANCELLED_BEFORE_STARTED discrimination (marshal.rs:2193).
    #[test]
    fn p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let call_start = src.find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
            .expect("callAsyncExport method not found");
        // Slice from the method start to the first coreFn invocation.
        let corefn_pos = src[call_start..].find("_withCurrentTask(t, () => coreFn")
            .expect("_withCurrentTask(t, () => coreFn call site not found");
        let prefix = &src[call_start..call_start + corefn_pos];
        assert!(prefix.contains("t.state = STATE_STARTED;"),
            "callAsyncExport must advance t.state = STATE_STARTED BEFORE coreFn (prefix: {prefix})");
        assert!(prefix.contains("t._bodyStarted = true;"),
            "callAsyncExport must set t._bodyStarted = true BEFORE coreFn (prefix: {prefix})");
    }
```

### `p3_c8_runtime_fixup_2_call_async_export_has_no_post_hoc_state_guard`

Locks the deletion of the obsolete guard block. Refutes: silent revert that adds BOTH pre- and post-advance (double-write would clobber a valid RETURNED transition mid-guest).

```rust
    /// Phase C C8-runtime-fixup-2 Test 2 — the post-hoc guard
    /// `if (t.state === STATE_STARTING) t.state = STATE_STARTED;`
    /// MUST be absent from callAsyncExport (was at marshal.rs:1807
    /// pre-arc). If both pre- and post- advances coexist, a guest
    /// that legitimately transitioned to RETURNED would be re-checked
    /// (harmless in practice — the guard's condition fails — but a
    /// signal that the fix is half-applied). Refutes:
    ///   * silent reintroduction of the post-hoc guard.
    #[test]
    fn p3_c8_runtime_fixup_2_call_async_export_has_no_post_hoc_state_guard() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        assert!(
            !src.contains("if (t.state === STATE_STARTING) t.state = STATE_STARTED;"),
            "obsolete post-hoc state guard must be deleted from callAsyncExport"
        );
    }
```

### `p3_c8_runtime_fixup_2_predecessor_arcs_hold`

Locks the C8-runtime-fixup-1 BigInt pack, C8-emit-fixup `LATE_BOUND_PREFIX`, and C8-wat-fixup imported-memory pattern against silent regression.

```rust
    /// Phase C C8-runtime-fixup-2 Test 3 — negative regression on all
    /// three predecessor arcs. If any of C8-emit-fixup / C8-wat-fixup /
    /// C8-runtime-fixup-1 regresses, defect #4's fix is necessary but
    /// not sufficient. Refutes silent revert of each predecessor.
    #[test]
    fn p3_c8_runtime_fixup_2_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing from src/emit/transpile.rs"
        );
        assert!(
            transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "C8-runtime-fixup-1 regressed: i64 pack of [future.new] return missing from src/emit/transpile.rs"
        );
        let wat = std::fs::read_to_string(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/wat/45-runtime.wat"),
        ).expect("read 45-runtime.wat");
        assert_eq!(wat.matches("      (import \"mem\" \"memory\" (memory 1))").count(), 2,
            "C8-wat-fixup regressed: expected 2 six-space-indented (import \"mem\" \"memory\") clauses");
    }
```

## §5. Fixture / snapshot impact

**Twelve snapshots rebless with an IDENTICAL additive line-shift.** Evidence:

- `rg -l 'async callAsyncExport' tests/expected/` at 580de9f returns exactly the 12 files enumerated in §0. Every one embeds `JS_RUNTIME` + `JS_P3_WAITABLES` + `JS_P3_SCHEDULER` verbatim, so the runtime prelude edit shifts each snapshot's line numbering by the same constant delta at the same offset.
- Spot-check anchor: `grep -n 'async callAsyncExport\|if (t.state === STATE_STARTING) t.state' tests/expected/40-future-scalar/w.mjs` → lines 1349 and 1366 (7-line span). The edit removes exactly those 7 lines (the §F9 comment block + the guard) and adds a small block earlier in the same method; the delta is uniform.
- All 36 non-async-surface snapshots (`ls tests/expected/ | wc -l` == 48 − 12 == 36) STAY byte-identical (`JS_P3_SCHEDULER` is gated on `async_surface_seen`; sync-only worlds never emit it).

**Runtime prelude edit summary** (single string constant `pub const JS_P3_SCHEDULER: &str = r#"…"#` starting `src/marshal.rs:1158`, target block L1790-1808):

Before (L1790-1808, verbatim):
```javascript
    async callAsyncExport(coreFn, flatArgs, liftReturn) {
        if (this.backpressure > 0) await this._awaitBackpressureRelease();
        const t = new Task(this, this._currentTaskRef, "guest-export");
        this.tasks.add(t);
        let packed;
        try {
            packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
        } catch (e) {
            t.dropSelf();
            throw e;
        }
        // §F9 — only advance to STARTED if the guest hasn't already
        // driven the task through task.return synchronously (which
        // would put us in RETURNED). Blindly overwriting clobbers a
        // valid RETURNED and causes downstream state-machine checks
        // (subtask.drop trap, wasmtime-parity assertions) to see the
        // wrong state.
        if (t.state === STATE_STARTING) t.state = STATE_STARTED;
```

After:
```javascript
    async callAsyncExport(coreFn, flatArgs, liftReturn) {
        if (this.backpressure > 0) await this._awaitBackpressureRelease();
        const t = new Task(this, this._currentTaskRef, "guest-export");
        this.tasks.add(t);
        // Phase C C8-runtime-fixup-2 — advance STARTING → STARTED
        // BEFORE coreFn so a callback-lifted guest whose entry body
        // synchronously invokes canon task.return (fixture 45-runtime
        // $produce) satisfies Task.taskReturn's state guard. Matches
        // liftHostImport (L2032) / beginHostImportSubtask (L2069).
        t.state = STATE_STARTED;
        t._bodyStarted = true;
        let packed;
        try {
            packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
        } catch (e) {
            t.dropSelf();
            throw e;
        }
```

Diff: `-7` (six-line §F9 comment + one-line guard) `+7` (five-line rationale comment + `t.state = STATE_STARTED;` + `t._bodyStarted = true;`) → net **0** lines. Constant line-shift on every snapshot: **0** (or ±1 depending on comment-line rounding; the fence tolerates ≤ 20 LoC drift). Even at zero net shift, the byte-level content INSIDE the callAsyncExport block changes, so the snapshots MUST rebless.

## §6. Non-goals

- **Emit-side change (`src/emit/**`).** Rejected — the defect is a runtime task-lifecycle asymmetry that lives in `JS_P3_SCHEDULER`. An emit-side workaround (e.g., wrapping every `_bag['[task-return]']` in a state-tolerant closure) would misplace the fix into the client of the state machine rather than fixing the state machine itself. Fence #RF2-5.
- **WAT fixture change (`tests/fixtures/wat/**`).** Rejected — asking the guest not to call `[task-return]` synchronously would be spec-nonconformant (jco-style callback-lifted guests routinely task-return before the initial callback code returns; the reference `canonical-abi/definitions.py` permits it once state is `Started`). Fence #RF2-6.
- **Modifying `Task.taskReturn`'s state guard.** Rejected — the guard is spec-conformant and matches wasmtime / reference-interpreter behavior. Weakening it (e.g., `if (this.state === STATE_STARTING) this.state = STATE_STARTED;` inside `taskReturn`) would silently mask ordering bugs in future call sites.
- **Migrating the state constants to a dedicated enum module.** Orthogonal cleanup; not required for correctness.
- **Un-ignoring only the scalar-u32 sibling.** Fence #SA-6 from C8-stacking-a requires atomic flip; both round-trips share the blocker.
- **Adding a wasmtime reference-host cross-check.** Deferred as C8b per the C8 landing design.
- **`.tool-versions` pin drift reconciliation.** Orthogonal (called out by every prior C-series arc).
- **Any `Cargo.toml` / `Cargo.lock` edit.** Fence #RF2-10.

## §7. Risks

1. **`_bodyStarted = true` set at task creation may perturb `subtaskCancel` semantics.** `subtaskCancel` at `marshal.rs:2173-2200` reads `_bodyStarted` to discriminate `CANCELLED_BEFORE_STARTED` vs `CANCELLED_BEFORE_RETURNED`. Setting the flag at callAsyncExport time means a subtask cancelled between task creation and the first coreFn invocation would report `CANCELLED_BEFORE_RETURNED` rather than `CANCELLED_BEFORE_STARTED`. **Mitigation**: this race is unobservable for guest-exports (they are top-level, not subtaskable — no external caller can cancel a guest-export between `Task` construction and coreFn invocation, since both happen synchronously in `callAsyncExport`). Symmetric with `liftHostImport` (L2038) and `beginHostImportSubtask` (L2074) which set the flag at IIFE construction anyway.

2. **Defect #5 surfaces after Step 1 lands.** The C-series pattern (defect-per-arc cascade — see C8-runtime-fixup-1 §11 sub-lesson) suggests each fix un-blocks the next symptom. Candidate defect #5 sites: (a) the nested `callAsyncExport` invocation on the producer scheduler (invoked via `beginHostImportSubtask`'s async IIFE) — its callback loop may deadlock on `t.returnPromise` if the bridge pump doesn't drive the future.write chain; (b) `_bridgeEndpoint`'s cross-memory pump may lose a race if the producer synchronously returns before the consumer registers a read intent; (c) `liftReturn`'s single-return unwrap may see an unexpected shape for the readable-future handle. **Mitigation**: Fence #RF2-9 (Un-ignore-if-clean) makes Step 2 a contingent branch — if defect #5 lands, Step 2 refuses the un-ignore commit and updates `#[ignore]` wording; the design still ships as a clean runtime-fixup for defect #4 alone. Step 3 documents the handoff to a new C8-runtime-fixup-3 arc.

3. **Snapshot rebless race with concurrent async-surface work.** If a maintainer merges an unrelated `JS_P3_SCHEDULER` edit between this arc's implement-time and its merge-time, `BLESS=1` under this arc would silently absorb the concurrent drift. **Mitigation**: Step 1's acceptance criterion runs `git diff main..HEAD -- tests/expected/ | rg '^\+[^+]' | wc -l` and manually cross-checks that the total additive-line count equals `12 * per-snapshot-delta`; asymmetric deltas fail the check.

4. **Symmetry claim depends on unread invariants inside `liftHostImport`.** The fence claim "matches liftHostImport ordering" is verifiable from marshal.rs but rests on the invariant that `liftHostImport` doesn't rely on `_bodyStarted` being unset at Task construction for downstream logic. `subtaskCancel`'s `priorBodyStarted` read at L2193 is the only consumer; guest-exports aren't subtaskable so this consumer never sees a guest-export task. Confirmed safe.

5. **Layer-1 test 1's substring ordering may be brittle to reformatting.** `find` returns byte offsets; a reformatting pass that inserts blank lines between `t.state = STATE_STARTED;` and `_withCurrentTask(...)` would still satisfy the ordering. Fragile only if a future maintainer intentionally reorders the two lines. Considered acceptable — the intent is precisely to lock ordering.

6. **Test #3's WAT-import assertion is six-space-indented (mirrors C8-runtime-fixup-1's Layer-1 Test 3 fix).** The raw substring `(import "mem" "memory" (memory 1))` also appears inside a header comment in `tests/fixtures/wat/45-runtime.wat:19` (part of the "Imported-memory pattern" comment block). Using the six-space prefix `      (import ...)` excludes the comment line and matches only the two real canon-import clauses. This mirrors the fix documented in C8-runtime-fixup-1's §11 for the same assertion.

7. **The `[task-return]` bag entry emits an arrow that captures `sched` by value, so nested-scheduler dispatch is correct.** Confirmed at `src/emit/transpile.rs:6714`: `(...args) => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).taskReturn(...args)`. `this` binding is preserved through the arrow's inline call to `.taskReturn(...args)`. This risk is retired but flagged to prevent a future reviewer from questioning whether the fix should also touch the arrow emit.

## §8. Sequenced step list (machine-consumable)

Each step self-contained with explicit acceptance criteria and a Conventional Commits subject line. Total: 3 steps.

### Step 1 — Runtime edit + snapshot rebless (atomic)

**Files:** `src/marshal.rs` (JS_P3_SCHEDULER string), plus reblessed `tests/expected/*/*.mjs` (12 files per §5).

**Anchor:** `src/marshal.rs:1790-1808` inside `pub const JS_P3_SCHEDULER: &str = r#"…"#`.

**Change:** per the "After" block in §5. Move `t.state = STATE_STARTED;` and `t._bodyStarted = true;` to BEFORE the `_withCurrentTask(t, () => coreFn(...flatArgs))` line; delete the §F9 comment block (L1801-1806) and the post-hoc guard (L1807); add the C8-runtime-fixup-2 rationale as a five-line comment above the new pre-advance lines.

**Rebless:** `BLESS=1 cargo test --test snapshots` — expect 12 snapshot files to rewrite; run `cargo test --test snapshots` (no BLESS) afterwards to confirm zero remaining drift.

**Acceptance criteria:**
- `cargo check` green.
- `cargo test --test snapshots` green after rebless (Fence #RF2-4).
- `git diff --name-only main..HEAD -- tests/expected/` returns exactly 12 paths, matching §0 enumeration.
- `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 20 (Fence #RF2-8).
- `git diff main..HEAD -- src/emit/ src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty (Fences #RF2-5, #RF2-6, #RF2-7, #RF2-10).
- `rg -n 't\.state = STATE_STARTED;' src/marshal.rs | wc -l` == 3 (Fence #RF2-3).
- Local dry-run under Node: `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | rg 'ROUNDTRIP_OK 42'` returns >= 1 (defect #4 gone; the earlier `task.return in state 0` error absent from stderr). Verify same for `composed_async_record_pod_round_trip`.

**Commit subject:** `fix(async-c8-runtime-fixup-2): Step 1 — advance callee Task state STARTING → STARTED before coreFn in Scheduler.callAsyncExport (+ rebless 12 async snapshots)`

### Step 2 — Layer-1 tests + un-ignore-if-clean branch

**Files:** `src/emit/mod.rs` (three tests), `tests/roundtrip.rs` (un-ignore or reword).

**Anchor (Layer-1):** end of `p3_c8_runtime_fixup_1_*` block in `src/emit/mod.rs` (adjacent to sibling tests).

**Change:** add three tests per §4.

**Anchor (un-ignore):** `tests/roundtrip.rs:88-93` (scalar) and `244-249` (POD-aggregate).

**Branch:**
- **BRANCH-A (CLEAN — both round-trips green under Step 1's fix):** DELETE the `#[ignore = "..."]` attribute from BOTH tests atomically. Optionally trim the pre-attribute POST-VERIFY OUTCOME doc-comment blocks to a compact single-line pointer (`/// Phase C C8 P3 async ABI round-trip harness — all four defects (#1-#4) resolved. See design docs docs/design-async-phase-c8-*.md.`).
- **BRANCH-B (DEFECT #5 surfaced):** UPDATE the `#[ignore]` message on BOTH tests to cite `C8-runtime-fixup-3 (defect #5, surfaced during C8-runtime-fixup-2's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-2.md §11)`. Preserve the `#[ignore]` attribute. Capture the defect #5 stack trace in the §11 slot of THIS design (Step 3).

**Acceptance criteria:**
- `cargo test --lib p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` passes.
- `cargo test --lib p3_c8_runtime_fixup_2_call_async_export_has_no_post_hoc_state_guard` passes.
- `cargo test --lib p3_c8_runtime_fixup_2_predecessor_arcs_hold` passes.
- Mutation check: reverting Step 1 causes Test 1 AND Test 2 to fail.
- BRANCH-A: `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0; `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 4 passed'` (all four roundtrip tests pass).
- BRANCH-B: `rg 'C8-runtime-fixup-3' tests/roundtrip.rs | wc -l` == 2; `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 2 passed'` (transpile-ok pair passes; round-trip pair ignored).

**Commit subject (BRANCH-A):** `test(async-c8-runtime-fixup-2): Step 2 — Layer-1 state-advance tests + un-ignore scalar + POD-aggregate round-trips atomically`

**Commit subject (BRANCH-B):** `test(async-c8-runtime-fixup-2): Step 2 — Layer-1 state-advance tests + reword #[ignore] to cite C8-runtime-fixup-3 (defect #5 surfaced)`

### Step 3 — Design close-out (this file's §11 POST-VERIFY OUTCOME)

After Steps 1-2 land, run the full §9 verification checklist and edit this design's §11 placeholder with the actual outcome. If BRANCH-B, capture the defect #5 stack trace verbatim and enumerate at least one candidate root cause (with `file:line` citation) so C8-runtime-fixup-3's design can start from an informed prior.

**Commit subject:** `docs(async-c8-runtime-fixup-2): Step 3 — §11 POST-VERIFY OUTCOME (all fences held / defect #5 handoff)`

## §9. Verification checklist

Post-arc discipline for the Verify agent:

1. **Runtime edit locked.** `rg -c 't\.state = STATE_STARTED;' src/marshal.rs` == 3 (was 2 pre-arc); `rg -c 'if \(t\.state === STATE_STARTING\) t\.state = STATE_STARTED;' src/marshal.rs` == 0 (was 1 pre-arc).
2. **Layer-1 tests pass.** `cargo test --lib p3_c8_runtime_fixup_2_` — 3 pass.
3. **Predecessor arcs preserved.** `cargo test --lib p3_c8_runtime_fixup_1_ p3_c8_extract_instance_indices_` — 6 pass (3+3).
4. **Sync/JSPI snapshot suite green** — untouched fixtures byte-identical.
5. **Async snapshot suite green after rebless.** `cargo test --test snapshots` green.
6. **Full test suite green.** `cargo test`.
7. **BRANCH-A only:** `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 4 passed'`.
8. **Asyncify suite green.** `cargo test --features asyncify`.
9. **Blast-radius bounded.** `git diff --name-only main..HEAD | wc -l` ≤ 16 (design.md + src/marshal.rs + src/emit/mod.rs + tests/roundtrip.rs + 12 snapshots).
10. **Public API untouched.** `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock tests/fixtures/` empty.

## §10. Deferred follow-ups (separate tickets)

- **C8-runtime-fixup-3 (contingent).** Only spawned if defect #5 surfaces. Design template SHOULD adopt the same "un-ignore-if-clean" contingent branch from Fence #RF2-9. This C-series arc discipline (one defect per arc, cascading; each fix un-blocks the next symptom) is now a proven pattern documented across three consecutive runtime-fixup arcs.
- **C8b: wasmtime reference-host cross-check.** Unblocked by this arc's completion of the pure-Node round-trip; a wasmtime invocation would provide a second execution profile.
- **Runtime state-machine hardening.** Add a compile-time assertion (or a `#[cfg(debug_assertions)]` runtime check in a wrapper) that all three task-factory sites (`callAsyncExport`, `liftHostImport`, `beginHostImportSubtask`) advance state BEFORE running their body. Would prevent defect #4 from recurring under future factory additions.
- **Consolidate the three factories.** Extract a shared `_makeTaskAndRun(purpose, body)` helper that unifies the pre-body state advance. ~30-line factoring; defer to prevent scope creep on this arc.
- **`.tool-versions` pin drift reconciliation.** Orthogonal.

## §11. POST-VERIFY OUTCOME

**Landing summary.** Steps 1 and 2 landed on branch `phase-c-c8-runtime-fixup-2`. Step 1 (`fix(async-c8-runtime-fixup-2): Step 1 -- advance callee Task state STARTING -> STARTED before coreFn in Scheduler.callAsyncExport (+ rebless 12 async snapshots)`) modified 13 files (`src/marshal.rs` + 12 async-surface snapshots) with +91/-91 lines; the `src/marshal.rs` slice within `JS_P3_SCHEDULER` (net 14 diff lines, well under the ≤20 Fence #RF2-8 bound) removed the seven-line §F9 comment + post-hoc guard and inserted a seven-line rationale comment + `t.state = STATE_STARTED;` + `t._bodyStarted = true;` BEFORE `_withCurrentTask(t, () => coreFn(...flatArgs))`. Each of the 12 snapshots picked up an identical +7-line insertion count (spot-checked `40-future-scalar/w.mjs` == `49-composed-async-error-context/root.mjs` == 7). Step 2 landed BRANCH-B (`test(async-c8-runtime-fixup-2): Step 2 -- Layer-1 state-advance tests + reword #[ignore] to cite C8-runtime-fixup-3 (defect #5 surfaced)`): the three `p3_c8_runtime_fixup_2_*` Layer-1 tests were added to `src/emit/mod.rs` and both `tests/roundtrip.rs` `#[ignore]` attributes were reworded to cite `C8-runtime-fixup-3` (defect #5). Step 3 (this close-out) is a doc-only edit. Total blast radius (Steps 1+2+3): 16 files — within the ≤16 target in §9 item 9.

**Fences held.**
- Fence #RF2-1 CONTRACT: `p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn` passes; the substring `t.state = STATE_STARTED;` precedes `_withCurrentTask(t, () => coreFn` inside `callAsyncExport`.
- Fence #RF2-2 NO REGRESSION: all three predecessor tripwires green (`p3_c8_runtime_fixup_2_predecessor_arcs_hold` passes, `LATE_BOUND_PREFIX` present, `(BigInt(_p[1]) << 32n) | BigInt(_p[0])` pack present, both `      (import "mem" "memory" (memory 1))` clauses present).
- Fence #RF2-3 SYMMETRY: `rg -c 't\.state = STATE_STARTED;' src/marshal.rs` == 3 (was 2 pre-arc).
- Fence #RF2-4 RELAXES-RF-4: `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 12; uniform +7-line drift confirmed on the min/max spot checks; `rg -l 'async callAsyncExport' tests/expected/` returns exactly the 12 files listed in §0.
- Fence #RF2-5 ZERO EMIT-SIDE EDITS: `src/emit/**` diff limited to the three `p3_c8_runtime_fixup_2_*` tests in `src/emit/mod.rs`.
- Fence #RF2-6 ZERO FIXTURE EDITS: `git diff main..HEAD -- tests/fixtures/` empty.
- Fence #RF2-7 ZERO PUBLIC API EDITS: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty.
- Fence #RF2-8 LOC BOUND: `src/marshal.rs` diff = 14 lines, within ≤20.
- Fence #RF2-10 CARGO UNTOUCHED: `git diff main..HEAD -- Cargo.toml Cargo.lock` empty.

**Fences NOT held (deferred).**
- Fence #RF2-9 CONTINGENT: BRANCH-B taken. Both round-trip tests remain `#[ignore]`d. The `#[ignore]` message strings were reworded to cite `C8-runtime-fixup-3`. Tripwire `rg 'C8-runtime-fixup-3' tests/roundtrip.rs | wc -l` == 2 (BRANCH-B tripwire satisfied). Un-ignore is deferred to C8-runtime-fixup-3.

**Defect #5 stack trace.** Verbatim from `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture`:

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

The `task.return in state 0` error is GONE (confirming defect #4 is resolved). The new failure mode is `task.return outside of any task` thrown by the guard at `Scheduler.taskReturn` (`src/marshal.rs:1658-1659`, the top-level canon-dispatch entry), which fires when `this._currentTaskRef` is null. Both round-trips reproduce the same symptom (scalar and POD-aggregate, verified independently).

**Defect #5 candidate root causes (starter set for C8-runtime-fixup-3):**

1. **Cross-scheduler `_currentTaskRef` bridge missing (most likely).** The composed-async fixture instantiates TWO schedulers — one per core module (`prod_mod` / `cons_mod`). `_withCurrentTask` in Step 1's fix sets `_currentTaskRef` on the CONSUMER scheduler (`callAsyncExport` is invoked via `_exports.do-work` which resolves to the consumer's `_scheduler`). When `cons_mod.do_work` in turn calls into the producer's export shim (`_bag.[task-return]` at `2010:107` looks up the PRODUCER scheduler via `_lookupScheduler(_schedulers, _instances[G])`), the producer scheduler's `_currentTaskRef` is still `null`. Candidate fix: at the `[task-return]` bag arrow emit site (`src/emit/transpile.rs:6714`, `(...args) => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).taskReturn(...args)`), pass the current ambient task from whichever scheduler DOES have one, or wrap producer-side re-entry into `_withCurrentTask` too so both schedulers see the same current-task while the guest coreFn runs. This maps to Risk #7 in §7 which was retired for THIS arc but is exactly where defect #5 lives.

2. **Missing top-level `Scheduler.taskReturn` fallback for cross-scheduler cases.** `Scheduler.taskReturn` at `marshal.rs:2098-2102` throws if `_currentTaskRef` is null. A per-scheduler task registry could fall back to "the task most recently registered on THIS scheduler" when the ambient reference lives on a sibling scheduler. Less spec-conformant than fix #1 but more localized.

3. **`beginHostImportSubtask` in the consumer's producer-side bridge doesn't invoke `_withCurrentTask` for the producer's inner callAsyncExport.** The producer's `$produce` is reached via a nested `callAsyncExport` on the producer scheduler (invoked from consumer-side import-wrap glue). If that nested call is emitted without a producer-scheduler `_withCurrentTask`, the producer scheduler never sees an ambient task even when its own guest is running.

Recommended next-step for C8-runtime-fixup-3: verify candidate #1 first by instrumenting the emitted `_bag.[task-return]` arrow to log `_lookupScheduler(_schedulers, _instances[G])._currentTaskRef` and comparing against the consumer scheduler's `_currentTaskRef`. If the producer's ref is null while the consumer's is populated, candidate #1 is confirmed and the fix belongs in either the bag-emit site or a shared bridge helper.

**Sub-lesson (extending C8-runtime-fixup-1's).** The C-series defect-per-arc cascade continues at converging depth but with a clear pattern: each fix un-blocks a NEW symptom that is DEEPER in the state machine (defect #3 was a wire-boundary datatype pack; defect #4 was single-scheduler task-lifecycle ordering; defect #5 appears to be cross-scheduler current-task threading). The cascade IS converging in the sense that each successive defect is more localized and better-instrumented — the stack trace here names exact lines and exact arrow-emit sites rather than a generic BigInt conversion. Count across the C-series: 4 defects surfaced, 4 defects fixed (#1 C8-emit-fixup, #2 C8-wat-fixup, #3 C8-runtime-fixup-1, #4 C8-runtime-fixup-2). Defect #5 surfaces one arc after its predecessor for the fourth consecutive round-trip un-ignore attempt — the pattern is a reliable signal that C8-runtime-fixup-3 should be spawned immediately with a design template that carries forward Fence #RF2-9's "un-ignore-if-clean" contingent-branch discipline.

**Recommended merge posture.** Ship Steps 1-3 as-is on `phase-c-c8-runtime-fixup-2`. All 10 fences except the contingent RF2-9 held; RF2-9's BRANCH-B tripwire (`rg 'C8-runtime-fixup-3' tests/roundtrip.rs == 2`) satisfied. Merge to `main` unblocks the C8-runtime-fixup-3 arc to start against a clean single-defect delta. Do NOT bundle candidate defect #5 fixes into this arc — the per-arc discipline is exactly what has made each cascade step reliably auditable.
