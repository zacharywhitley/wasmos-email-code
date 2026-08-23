# Phase C C8-runtime-fixup-7 — canon lower(async) OUTER trampoline task-return dispatch (defect #9)

Cascade link 10 of the C-series runtime-fixup arc. Closes defect #9, handed off from C8-runtime-fixup-6's §11 POST-VERIFY OUTCOME (BRANCH-B). Rewrites the OUTER (root-scope-sourced, JS-caller-via-`callAsyncExport`) branch of `emit_cross_scope_trampoline_body_ctx`'s Endpoint-return arm at `src/emit/transpile.rs:10434-10481` (and the symmetric sig-form branch at `:9705-9766` for defense-in-depth even though the current call graph does not reach it with `src_scope_path.is_empty()`) so that the top-level `_instance.exports["do-work"]` trampoline dispatches the bridged endpoint handle through the outer scheduler's `taskReturn` path instead of returning the handle as a wasm-shaped packed subtask status. Fixup-6's INNER fix stays untouched — this arc's edit is strictly OUTER. Runtime helpers (`_liftFuture` / `_futureTable` / `_bridgeEndpoint`) are left alone at this arc's primary Touch-points A + B; Touch-point C is a **contingent** marshal.rs (or emit-side) bridged-handle registration touch that only activates if BRANCH-B (defect #10) surfaces post-primary-fix. Baseline: `main` at `b76c5ef` (post batch-6 landing). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-7/`.

## §0. TL;DR

- **Defect #9**: Post-fixup-6 the OUTER top-level export trampoline (root → cN) still returns the bridged endpoint handle as its wasm-shaped return value. But `Scheduler.callAsyncExport` at `src/marshal.rs:1867-1912` treats that return as `packed`; with `callbackFn === null` (async-lift-without-Callback shape used by all top-level `func() -> future<T>` exports), any non-zero `packed` throws `"async lift without Callback returned non-zero packed value <N>"` at `src/marshal.rs:1900`. Reproducer trace captured verbatim at fixup-6 §11: `packed === 3` for `composed_async_scalar_u32_round_trip`, matching the `_bridged` handle allocated by `_bridgeEndpoint`'s `dstScheduler.futureNew(elemDesc)` at `src/marshal.rs:1004`.

- **Fix (in-arc scope, OUTER only)**: In the ctx-form Endpoint-return arm at `src/emit/transpile.rs:10434-10481`, add a `src_scope_path.is_empty()` branch that, after computing `_bridged`, emits `_lookupScheduler(_schedulers, _instances[<src_g>]).taskReturn(_bridged); return 0;`. This resolves `outerT.returnPromise` synchronously to `[_bridged]` and returns packed status `0` so `callAsyncExport` skips the throw at `:1900` and falls through to `await t.returnPromise` at `:1910`. Symmetric branch added in sig-form Endpoint arm at `:9705-9766` as defense-in-depth — no current call site invokes sig-form with `src_scope_path.is_empty()` (per `emit_cross_scope_func_ref` at `:5028` always passing non-empty `current_scope` and `maybe_wrap_top_level_export` at `:5079` routing exclusively through ctx-form), but the branch keeps the two forms shape-parallel so a future call-graph addition stays sound.

- **Reproduce**: `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -60`. Verbatim trace (fixup-6 §11): `ROUNDTRIP_FAIL exception: RuntimeError: async lift without Callback returned non-zero packed value 3 at Scheduler.callAsyncExport (…45-runtime.mjs:1458:19) at _exports.do-work (…45-runtime.mjs:2163:27)`. All three ignored round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) throw with identical shape.

- **Contingent Touch-point C (may activate mid-arc)**: The primary fix passes `_bridged` (a `Scheduler._waitables`-registered handle) up through `taskReturn` → `returnPromise` → `callAsyncExport`'s `liftReturn` closure `(values) => _liftFuture(values[0])` at emitted `_exports["do-work"]` (see `src/emit/js.rs:2244`). `_liftFuture` at `src/marshal.rs:136` looks up in the **module-scope** `_futureTable` (`src/marshal.rs:116`), not in per-scheduler `_waitables`. If the bridged handle is not registered in `_futureTable`, `_liftFuture(_bridged)` will fall through the `try {...} catch {…}` at `:138-139` and return `Promise.reject(new Error("future#<N> not registered"))`. Touch-point C addresses this by either (option C.1) extending `_liftFuture` at `src/marshal.rs:136-140` to accept an optional `_schedulers` map and scan waitables on miss, or (option C.2) emit-side wrap of `_bridged` into a JS Promise via `_srcSch.futureRead(_bridged, scratchPtr, 1)` + `_lowerFuture(promise)` before the `taskReturn`. Deferred until empirical evidence — Step 1 lands primary A+B, Step 1.5 runs `cargo test --test roundtrip -- --include-ignored`; if `future#N not registered` surfaces, apply C.1 as the smallest-diff option in Step 1.5. If C.1 is inadequate (e.g. requires pump ordering guarantees `_liftFuture` can't offer), escalate to C.2.

- **Blast radius**: **1-2 src files** — `src/emit/transpile.rs` (Touch-points A + B), and OPTIONALLY `src/marshal.rs` (Touch-point C.1 if activated). One Layer-1 test file (`src/emit/mod.rs`), one contingent-branch test file (`tests/roundtrip.rs`), and a bounded snapshot rebless of the same 11 composed-async fixtures fixup-6 reblessed (per `rg -l '_invokeAsSubtaskReadingReturn\(\(\) =>' tests/expected/ | wc -l == 11`).

## §1. Discovery

**Files/line ranges actually read** on branch base `b76c5ef`:

- `docs/design-async-phase-c8-runtime-fixup-6.md` L1-829 (full doc including §11 POST-VERIFY OUTCOME BRANCH-B). Fixup-6 defect #9 hypothesis verbatim at §7 BRANCH-B and §11 "Defect #9 hypothesis (primed for fixup-7 design)".
- `src/emit/transpile.rs`:
  - L8748-8807 (both trampoline entry points `emit_cross_scope_trampoline_from_sig` at L8751 and `emit_cross_scope_trampoline` at L8772 — confirms ctx-form is the ONLY path called from `maybe_wrap_top_level_export` at L5079 with `src_scope_path = &[]`; sig-form is only called from `emit_cross_scope_func_ref` at L5028 with a non-empty `current_scope`).
  - L4949-5046 (`emit_cross_scope_func_ref` dispatch — confirms sig-form's src_scope_path is always non-empty in the current call graph).
  - L5056-5093 (`maybe_wrap_top_level_export` — the OUTER-forming call path; passes `&[]` as src_scope_path at L5082).
  - L8961-9310 (sig-form param loop, src_ret_area block at L9292-9302, and post-fixup-6 canon_lower_async_endpoint gate at L9303-9320).
  - L9686-9776 (sig-form Endpoint arm at L9705-9766 — the `if let Some(ret_ptr) = &endpoint_ret_ptr_name { ... } else { ... }` split fixup-6 added at L9740).
  - L10255-10506 (ctx-form full body including param loop at L10306-10330, src_ret_area computation at L10385-10405 with fixup-6's canon_lower_async_endpoint gate, and Endpoint arm at L10434-10481 with fixup-6's `if canon_lower_async_endpoint { ... } else { ... }` split at L10453).
- `src/marshal.rs`:
  - L100-156 (`_makeHandleTable`, `_futureTable`/`_streamTable`/`_errCtxTable` module-scope tables, `_liftFuture` at L136-140, `_lowerFuture` at L141-144).
  - L946-1090 (`_bridgeEndpoint` — confirmed handles allocated via `dstScheduler.futureNew(elemDesc)` at L1004 live on `Scheduler._waitables`, NOT `_futureTable`).
  - L1275-1319 (`Task` constructor + `taskReturn` at L1307-1319 — confirmed `_returnValues` synchronous side-channel from fixup-5 at L1316; confirmed `_resolveReturn(values)` at L1317 resolves `returnPromise`).
  - L1479-1560 (`Scheduler` constructor + `_waitables` init at L1512).
  - L1867-1912 (`Scheduler.callAsyncExport` — the throw at L1899-1901 is `"async lift without Callback returned non-zero packed value " + packed`; `await t.returnPromise` at L1910; `liftReturn(values)` at L1911).
  - L2180-2188 (`Scheduler.taskReturn(...values)` — delegates to `this._currentOrAmbient().taskReturn(values)`).
  - L2400-2414 (`_lookupScheduler(schedulers, instance)` — returns `schedulers.get(instance) ?? null`; safe to chain `?? _scheduler`).
- `src/emit/js.rs`:
  - L2182-2255 (`emit_async_export_body` — the JS-facing `_exports["do-work"]` wrapper, emits `_scheduler.callAsyncExport(coreFn, args_list, (values) => _liftFuture(values[0]))` at L2244).
- `tests/expected/45-composed-async/root.mjs`:
  - L2097-2117 (OUTER trampoline at L2097-2109 with pre-fix `return _bridgeEndpoint(...)`; JS wrapper at L2111-2113).
  - L2050-2063 (INNER trampoline post-fixup-6 with `const _bridged = ...; _writeU32(srcMem, _a0, _bridged); return 0;` at L2061-2063).
- `tests/expected/46-composed-async-record-pod-runtime/root.mjs` L2161-2177 — confirms all 11 fixtures share the identical OUTER shape (verbatim `return _bridgeEndpoint(_schedulers, _instances[<dst>], _retH, _schedulers, _instances[0], "future.readable", ...)` with only `_instances[<dst>]` and elemDesc differing per fixture).
- `tests/roundtrip.rs` L88-102, L253-262, L389-398 — confirmed 3 `#[ignore]` attributes cite `C8-runtime-fixup-7 (defect #9, surfaced during C8-runtime-fixup-6's un-ignore attempt; …)` per fixup-6 Step 2 (commit `c4441cb`), and each `#[ignore]` message names the fix locus: "OUTER trampoline (ctx-form's `src_scope_path.is_empty()` branch) must emit `_lookupScheduler(_schedulers, _instances[<src_g>]).taskReturn(_bridged); return 0;`".
- `src/emit/mod.rs` L3920-3948 (`p3_c8_runtime_fixup_6_predecessor_arcs_hold`) — insertion anchor for the fixup-7 predecessor-hold test.
- `tests/expected/40-future-scalar/w.mjs` L2005-2022 (non-composed baseline — `_liftFuture(values[0])` works because the callee itself calls `_lowerFuture(promise)` via task.return under a callback-lifted shape; the composed case has NO such registration for the bridged handle).

**Fixup-6 hypothesized vs I confirmed**:

- **Hypothesis (fixup-6 §11)**: OUTER trampoline (ctx-form's `src_scope_path.is_empty()` branch) needs `_lookupScheduler(_schedulers, _instances[<src_g>]).taskReturn(_bridged); return 0;`. Related: `_liftFuture` at `src/marshal.rs:136` may need bridged-handle registration.
- **Confirmed**: The primary fix locus is CORRECT and line-range-accurate. The `else` arm of fixup-6's split at `src/emit/transpile.rs:10471-10481` (which currently emits `return _bridgeEndpoint(...)`) is exactly the OUTER path.
- **Confirmed**: `callAsyncExport` at `src/marshal.rs:1899` throws with `packed=3` matching the emitted `_instances[0]._waitables` handle number for a first-invoked `_bridgeEndpoint(..., dstInstance=_instances[0], ...)` call. The `1`, `2`, `3` slots on the c0 scheduler's `_waitables` are consumed by pre-do-work bridge pump setup and stream-buffer setup, so `_bridged` lands at slot 3 exactly.
- **Refined**: The **detection gate** is `src_scope_path.is_empty()` (mirror-image of fixup-6's `!src_scope_path.is_empty()` gate). This gates ON the OUTER path only. Combined with fixup-6's INNER path, the two branches partition the Endpoint-return space exhaustively.
- **Refined**: `src_g` for the OUTER path resolves via `resolve_scope_primary_global_ci(wiring, src_scope_path)` where `src_scope_path == &[]` → resolves to the **root scope**'s primary global CI, which is `_instances[0]` in fixture 45 (per the snapshot `_bridgeEndpoint(..., _instances[0], "future.readable", ...)` at L2108). This is emitted verbatim in the `_bridged` expression's `_instances[{src_g}]` slot already; the new `taskReturn` emit reuses the same `_instances[{src_g}]` literal.
- **Refined**: The task.return payload must be the **bridged (src-scope)** handle — NOT the dst-scope `_retH`. The bridged handle is the value `callAsyncExport`'s `liftReturn(values)` sees as `values[0]` and passes to `_liftFuture`. Any downstream `_liftFuture` fix (Touch-point C) must consult the SAME handle-space `_bridged` lives in.
- **Refined**: `_lookupScheduler(_schedulers, _instances[{src_g}])` cannot return `null` for the OUTER case because the OUTER trampoline is emitted INSIDE the scope where `_schedulers.set(_instances[0], _makeScheduler(...))` at line 2091 has already executed (the scheduler map is populated for every non-null core instance). Chaining `?? _scheduler` mirrors the pattern used by INNER's `_dstSch = _lookupScheduler(...) ?? _scheduler` at L2104, and stays safe under the same invariant.
- **Refined**: The sig-form OUTER analog is defensive only — the call-graph audit confirmed no current site invokes sig-form with empty src_scope_path. Adding the branch keeps sig-form's `else { return _bridgeEndpoint(...) }` (added by fixup-6 at L9755-9765) shape-parallel with ctx-form so future call-graph changes stay sound; the emitted code is unreachable in current fixtures.

**Verbatim excerpts of the current emit (post-fixup-6)**:

Ctx-form Endpoint arm (`src/emit/transpile.rs:10434-10481`):
```rust
            } else if let Some((side, payload_prim)) =
                try_endpoint_from_wit_type(ctx, ret)
            {
                // Phase C C6f — future/stream endpoint direct RETURN.
                // Phase C C8-runtime-fixup-6 — canon lower(async) shape
                // split (see sig-form Touch-point A). INNER trampolines
                // (wasm caller) write the bridged handle to `srcMem[retPtr]`
                // and return `0`; OUTER trampolines (JS caller via
                // `callAsyncExport`, `src_scope_path.is_empty()`) return
                // the bridged handle as the JS value (unchanged shape).
                let src_g =
                    resolve_scope_primary_global_ci(wiring, src_scope_path).unwrap_or(0);
                let elem_desc = element_descriptor_pair_for_prim(&payload_prim);
                let side_lit = side.side_literal();
                writeln!(
                    &mut return_stmts,
                    "        const _retH = _target({});",
                    translated_arg_exprs.join(", ")
                )?;
                if canon_lower_async_endpoint {
                    let ret_ptr = src_ret_area_name
                        .as_deref()
                        .expect("canon_lower_async_endpoint requires src_ret_area_name to be set");
                    writeln!(
                        &mut return_stmts,
                        "        const _bridged = _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                    writeln!(
                        &mut return_stmts,
                        "        _writeU32(srcMem, {ret_ptr}, _bridged);"
                    )?;
                    writeln!(&mut return_stmts, "        return 0;")?;
                } else {
                    writeln!(
                        &mut return_stmts,
                        "        return _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                }
```

Current OUTER snapshot output (`tests/expected/45-composed-async/root.mjs:2097-2109`):
```javascript
_instance.exports["do-work"] = (function(..._a) {
    // Phase 2h cross-scope trampoline: root -> c1 :: do-work
    const srcMem = _scopeMem["root"];
    const srcRealloc = _scopeRealloc["root"];
    const dstMem = _scopeMem["c1"];
    const dstRealloc = _scopeRealloc["c1"];
    const _rawTarget = _instances[3]["do-work"];
    const _dstSch = _lookupScheduler(_schedulers, _instances[3]) ?? _scheduler;
    const _target = (...__a) => _dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a));
    const _cabiPost = _instances[3]["cabi_post_do-work"];
    const _retH = _target();
    return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) });
});
```

## §2. Root cause

Canonical ABI (P3 async) — for a top-level export `func() -> future<T>` under the **no-callback async lift** shape (which is what wit-bindgen emits for all `func() -> future<T>` exports whose lifting side does NOT declare a `callback`), the JS-side dispatch is:

1. `_exports["do-work"]()` → `_scheduler.callAsyncExport(coreFn, [], liftReturn)` (`src/emit/js.rs:2244`, emitted at `tests/expected/45-composed-async/root.mjs:2112`).
2. `callAsyncExport` at `src/marshal.rs:1867` creates a fresh `Task t`, advances `STARTING → STARTED` (fixup-2 discipline), and invokes `packed = this._withCurrentTask(t, () => coreFn(...flatArgs))`.
3. `coreFn` is the OUTER trampoline. In wit-bindgen's spec-conformant lift shape, this synchronous invocation returns a **packed subtask status** i32: `0` if the callee ran to `task.return` synchronously (this fixture's case — the callee is a bridge that computes `_retH` synchronously via fixup-5's `_invokeAsSubtaskReadingReturn`), or `STARTING | (subtask_handle << 4)` if the callee is asynchronously in-flight.
4. `callAsyncExport` at `src/marshal.rs:1893-1901` checks: if `callbackFn !== null`, drive the callback loop; else if `packed !== 0`, THROW `"async lift without Callback returned non-zero packed value " + packed`. This throw is the reproducer's terminal state.
5. Only when both conditions are satisfied (`packed === 0`) does execution reach `await t.returnPromise` at `:1910`, which awaits some prior call to `t.taskReturn(values)` to resolve.

The current OUTER trampoline emit at `src/emit/transpile.rs:10471-10481` fails on both fronts of that contract:

- **Fails contract step 3 (return-value semantics)**: emits `return _bridgeEndpoint(...)` — a plain JS handle-number `N` (typically 1-4 for early bridge calls in composed fixtures). Anything non-zero triggers the throw at `src/marshal.rs:1900`.
- **Fails contract step 5 (task-return semantics)**: never invokes `t.taskReturn(...)` — the callee's `[task-return]` fires inside CONSUMER wasm (which is a canon-lift(async) side), not inside PRODUCER's outer task. The outer `Task`'s `_returnValues` never gets populated, `returnPromise` never resolves, and `await t.returnPromise` at `:1910` would deadlock even if the throw at `:1900` were somehow bypassed.

The fix must satisfy both: dispatch the bridged handle through `_lookupScheduler(...).taskReturn(_bridged)` to resolve `returnPromise` (step 5), and return `0` so `callAsyncExport` sees synchronous completion (step 3). Reference: canonical ABI `canon_lift(async, callback=None)` (see `wasmtime`'s `crates/wasmtime/src/runtime/vm/component/async/lift.rs`) which formalizes the sync-return-zero-and-taskReturn-populates-returnPromise contract for no-callback async lifts.

## §3. Numeric fences (RF7-*)

Carries forward every C-series fence UNCHANGED (RF-*, RF2-*, RF3-*, RF4-*, RF5-*, RF6-*, Consolidate-*). Adds fixup-7-specific fences.

- **RF7-1 (CONTRACT — ctx-form OUTER emits taskReturn).** `rg -c 'taskReturn\(_bridged\)' src/emit/transpile.rs` >= 1 (ctx-form's `src_scope_path.is_empty()` branch emits the `_lookupScheduler(...).taskReturn(_bridged);` line).
- **RF7-2 (CONTRACT — ctx-form OUTER emits return 0).** `rg -c '        return 0;' src/emit/transpile.rs` >= 3 (both fixup-6 arms emit `return 0;` PLUS the new OUTER ctx-form arm — count grows from post-fixup-6 baseline of 2 to 3; if sig-form OUTER defense-in-depth branch is also added, 3 → 4).
- **RF7-3 (CONTRACT — sig-form OUTER symmetry).** `rg -c 'taskReturn\(_bridged\)' src/emit/transpile.rs` >= 2 iff sig-form defense-in-depth branch is included (both sig-form + ctx-form OUTER arms); >= 1 otherwise. Design commits to including both, so target `>= 2`.
- **RF7-4 (CONTRACT — OUTER snapshot shape).** For the OUTER trampoline in `tests/expected/45-composed-async/root.mjs`:
  ```
  awk '/_instance.exports\["do-work"\] = \(function/,/^    }\);/' tests/expected/45-composed-async/root.mjs \
    | grep -Ec '(const _bridged = _bridgeEndpoint\(|_lookupScheduler\(_schedulers, _instances\[0\]\)\.taskReturn\(_bridged\);|        return 0;)' == 3
  ```
- **RF7-5 (NO REGRESSION — INNER trampoline unchanged, fixup-6 preserved).** `rg -c '_writeU32\(srcMem, _a0, _bridged\);' tests/expected/45-composed-async/root.mjs` == 1 AND `rg -c '        return 0;' tests/expected/45-composed-async/root.mjs` >= 2 (INNER's `return 0;` from fixup-6 + OUTER's new `return 0;` from fixup-7).
- **RF7-6 (NO REGRESSION — non-composed async fixture unchanged).** `git diff main..HEAD -- tests/expected/40-future-scalar/ tests/expected/41-stream-bytes/ tests/expected/42-stream-record/ tests/expected/43-async-cancel/ tests/expected/44-error-context/ | wc -l` == 0 (no cross-scope trampolines in non-composed fixtures → emit-diff zero → snapshot byte-identical).
- **RF7-7 (NO REGRESSION — sync-only fixture unchanged).** `git diff main..HEAD -- tests/expected/4A-composed-list-handle-string-sync/ | wc -l` == 0 (sync composed fixture's callee returns are non-Endpoint; async-lifted arm not taken).
- **RF7-8 (NO fixture / WAT change).** `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.
- **RF7-9 (NO public API change — CONDITIONAL on Touch-point C activation).** `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs Cargo.toml Cargo.lock | wc -l` == 0 unconditionally. `git diff main..HEAD -- src/marshal.rs | wc -l` == 0 iff Touch-point C is NOT activated (BRANCH-B'; primary fix suffices). If Touch-point C.1 activates, `src/marshal.rs` diff is bounded to `<= 25` lines (`_liftFuture` fallback + comment) with NO signature change (backward-compatible additive optional param OR module-scope schedulers registry).
- **RF7-10 (LoC bound — transpile.rs).** `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` <= 100 (two arms edited, each adding ~20 lines for `_bridged` compute + taskReturn dispatch + return 0 + comment block + condition split). Slack widened from RF6-9's overrun-observed 70 to 100 per §5 comment-clarity balance and fixup-6's sub-lesson-2 documented recommendation. Semantic code delta estimated ~45 lines; the remainder is design-rationale comments carried verbatim per fence discipline.
- **RF7-11 (Snapshot rebless slack fence).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 11 (the exact set enumerated at RF6-10, all sharing the identical OUTER shape: `45-composed-async`, `46-composed-async-record`, `46-composed-async-record-pod-runtime`, `47-composed-async-record-12`, `47-composed-async-record-12-runtime`, `48-composed-async-string`, `49-composed-async-error-context`, `49-composed-async-list-handle-string`, `50-composed-async-stream-error-context`, `51-composed-async-list-error-context`, `52-composed-async-stream-list-error-context`). Non-composed async surface stays byte-identical per RF7-6.
- **RF7-12 (CONTINGENT — un-ignore-if-clean, "3 previously-ignored round-trips now pass").** Iff Step 1 verifiably drives ALL THREE composed-async round-trips to green under `cargo test --test roundtrip`, then `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0 AND all three fixtures print `ROUNDTRIP_OK 42` / `ROUNDTRIP_OK 42,100` / `ROUNDTRIP_OK 42,100,7`. Otherwise BRANCH-B → `rg 'C8-runtime-fixup-8' tests/roundtrip.rs | wc -l` == 3.
- **RF7-13 (NO NEW ignores).** `rg '^#\[ignore' tests/roundtrip.rs tests/asyncify.rs tests/jspi.rs tests/snapshots.rs | wc -l` <= 3 (never grows above the pre-arc baseline of 3 in `tests/roundtrip.rs`; if BRANCH-A, drops to 0).
- **RF7-14 (Layer-1 tests pass).** `cargo test --lib p3_c8_runtime_fixup_7_ 2>&1 | rg 'test result: ok\. [3-9] passed'` matches.
- **RF7-15 (Layer-1 predecessor arcs hold).** `cargo test --lib p3_c8_runtime_fixup_6_ p3_c8_runtime_fixup_5_ p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_1_ p3_c8_consolidate_ p3_c8_extract_instance_indices_ 2>&1 | rg 'test result: ok\.' | wc -l` >= 8 (all predecessor test groups still green — includes the new fixup-6 group).
- **RF7-16 (asyncify parity).** `cargo test --features asyncify --test roundtrip 2>&1 | tail -5` shows same pass count under asyncify config as default (BRANCH-A: 6 passed; BRANCH-B: 3 passed + 3 ignored).

## §4. Verbatim edit plan

### Touch-point A — `emit_cross_scope_trampoline_body` (sig-form) — extend Endpoint arm with OUTER (empty-src_scope_path) branch

**Anchor**: `src/emit/transpile.rs:9705-9766` (Endpoint arm inside the direct-return match; post-fixup-6 the arm has the `if let Some(ret_ptr) = &endpoint_ret_ptr_name { INNER } else { OUTER-fallback }` split at L9740).

**Before** (post-fixup-6; excerpt of the `else` branch at L9755-9765):
```rust
                        } else {
                            writeln!(
                                &mut return_stmts,
                                "        return _bridgeEndpoint(_schedulers, \
                                 _instances[{dst_g}], _retH, _schedulers, \
                                 _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                                dst_g = dst_global_ci,
                                src_g = src_g,
                                side_lit_lit = js_string(side_lit),
                            )?;
                        }
```

**After**:
```rust
                        } else {
                            // Phase C C8-runtime-fixup-7 — OUTER trampoline
                            // (root scope, sig-form path). Defense-in-depth
                            // symmetric branch to the ctx-form OUTER fix at
                            // Touch-point B. In the current call graph
                            // `emit_cross_scope_trampoline_from_sig` is only
                            // reached from `emit_cross_scope_func_ref` at
                            // src/emit/transpile.rs:5028 with a non-empty
                            // `current_scope`, so `src_scope_path.is_empty()`
                            // is unreachable via sig-form at the time of this
                            // arc. The branch is kept shape-parallel with
                            // ctx-form so future call-graph additions that
                            // route JS-caller boundaries through sig-form
                            // stay sound. See design docs/design-async-phase-
                            // c8-runtime-fixup-7.md §1 + §7 BRANCH-B for the
                            // OUTER contract rationale.
                            if src_scope_path.is_empty() {
                                writeln!(
                                    &mut return_stmts,
                                    "        const _bridged = _bridgeEndpoint(_schedulers, \
                                     _instances[{dst_g}], _retH, _schedulers, \
                                     _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                                    dst_g = dst_global_ci,
                                    src_g = src_g,
                                    side_lit_lit = js_string(side_lit),
                                )?;
                                writeln!(
                                    &mut return_stmts,
                                    "        (_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged);",
                                    src_g = src_g,
                                )?;
                                writeln!(&mut return_stmts, "        return 0;")?;
                            } else {
                                writeln!(
                                    &mut return_stmts,
                                    "        return _bridgeEndpoint(_schedulers, \
                                     _instances[{dst_g}], _retH, _schedulers, \
                                     _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                                    dst_g = dst_global_ci,
                                    src_g = src_g,
                                    side_lit_lit = js_string(side_lit),
                                )?;
                            }
                        }
```

### Touch-point B — `emit_cross_scope_trampoline_body_ctx` (ctx-form) — extend Endpoint arm with OUTER (empty-src_scope_path) branch

**Anchor**: `src/emit/transpile.rs:10453-10481` (post-fixup-6 the arm has `if canon_lower_async_endpoint { INNER } else { OUTER-fallback }` split).

**Before** (post-fixup-6; excerpt of the `else` branch at L10471-10481):
```rust
                } else {
                    writeln!(
                        &mut return_stmts,
                        "        return _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                }
```

**After**:
```rust
                } else if src_scope_path.is_empty() {
                    // Phase C C8-runtime-fixup-7 — OUTER trampoline
                    // (root scope, ctx-form path — the ONLY path reached
                    // for top-level exports via `maybe_wrap_top_level_export`
                    // at src/emit/transpile.rs:5079 with `src_scope_path = &[]`).
                    // The JS caller invokes `_scheduler.callAsyncExport(
                    // this_trampoline, [], (values) => _liftFuture(values[0]))`
                    // (emitted by `emit_async_export_body` at
                    // src/emit/js.rs:2244). Per no-callback async-lift contract
                    // (`Scheduler.callAsyncExport` at src/marshal.rs:1867-1912):
                    //   1. Trampoline MUST return `0` — any non-zero triggers
                    //      the throw at src/marshal.rs:1900 (`"async lift
                    //      without Callback returned non-zero packed value <N>"`).
                    //   2. Trampoline MUST invoke `taskReturn(<value>)` on the
                    //      outer scheduler's current task so `t.returnPromise`
                    //      at src/marshal.rs:1910 resolves; `_currentOrAmbient()`
                    //      at src/marshal.rs:2184 falls back to `_ambientTask`
                    //      per fixup-3 discipline so this dispatch works even
                    //      if the trampoline runs off the `_withCurrentTask`
                    //      stack.
                    // The value passed to taskReturn is the BRIDGED (src-scope)
                    // handle — `callAsyncExport`'s `liftReturn(values)` closure
                    // sees it as `values[0]` and passes to `_liftFuture`.
                    // Related: if `_liftFuture` fails to resolve the bridged
                    // handle from `_futureTable` (defect #10 followup at
                    // fixup-8), Touch-point C activates — see design §4
                    // Touch-point C + §7 BRANCH-B'.
                    writeln!(
                        &mut return_stmts,
                        "        const _bridged = _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                    writeln!(
                        &mut return_stmts,
                        "        (_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged);",
                        src_g = src_g,
                    )?;
                    writeln!(&mut return_stmts, "        return 0;")?;
                } else {
                    writeln!(
                        &mut return_stmts,
                        "        return _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                }
```

Note: the trailing `else` branch is preserved even though under current call-graph invariants it is now dead (ctx-form is either INNER `canon_lower_async_endpoint == true` OR OUTER `src_scope_path.is_empty() == true` — those two conditions are exhaustive because `canon_lower_async_endpoint = !src_scope_path.is_empty() && Endpoint`). Kept as a belt-and-braces fallback in case a future arc introduces a third caller-shape (e.g., a wasm-caller-but-non-canon-lower-async path). Optionally elide with `unreachable!("ctx-form Endpoint arm is exhausted by INNER + OUTER splits")` — deferred to a follow-up simplification arc.

### Touch-point C (CONTINGENT — only if Step 1.5 empirically shows `_liftFuture` failure) — bridged-handle registration in `_futureTable`

**Activation condition**: After Steps 1 + 2 land the primary Touch-points A + B edits, run `cargo test --release --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture 2>&1 | tail -60`. If the test now prints `ROUNDTRIP_OK 42`, primary fix suffices — DO NOT activate Touch-point C, close as BRANCH-A. If the test prints `ROUNDTRIP_FAIL exception: Error: future#3 not registered` (or similar `_liftFuture`-sourced diagnostic), activate Touch-point C.

**Option C.1 (marshal.rs — smallest diff)**: Extend `_liftFuture` at `src/marshal.rs:136-140` to scan schedulers' `_waitables` on `_futureTable` miss. Requires exposing `_schedulers` to `_liftFuture` — cleanest approach is a module-scope weak registry.

**Anchor**: `src/marshal.rs:116-144` (handle table declarations + `_liftFuture` / `_lowerFuture`).

**Before**:
```javascript
const _futureTable = _makeHandleTable();
const _streamTable = _makeHandleTable();
const _errCtxTable = _makeHandleTable();

...

function _liftFuture(handle) {
    if (handle === 0) return Promise.resolve(undefined);
    try { return _futureTable.get(handle); }
    catch { return Promise.reject(new Error("future#" + handle + " not registered")); }
}
```

**After** (option C.1):
```javascript
const _futureTable = _makeHandleTable();
const _streamTable = _makeHandleTable();
const _errCtxTable = _makeHandleTable();
// Phase C C8-runtime-fixup-7 — module-scope registry of live scheduler
// maps so `_liftFuture` / `_liftStream` can fall back to per-scheduler
// `_waitables` when a bridged endpoint handle (from `_bridgeEndpoint`)
// is passed through `Task.taskReturn` and eventually reaches the JS
// caller via `callAsyncExport`'s `liftReturn` closure. Populated at
// scheduler-map construction time in the emitted `instantiate()` body
// via `_registerSchedulers(_schedulers)`. Set (weak-ish — we hold a
// hard ref because scheduler maps are program-lifetime in practice)
// so the OUTER trampoline's `_lookupScheduler(...).taskReturn(_bridged)`
// dispatch stays functional under the module-scope `_liftFuture` API.
const _liveSchedulerMaps = new Set();
function _registerSchedulers(schedulers) { _liveSchedulerMaps.add(schedulers); }

...

function _liftFuture(handle) {
    if (handle === 0) return Promise.resolve(undefined);
    try { return _futureTable.get(handle); } catch { /* fallthrough */ }
    // Phase C C8-runtime-fixup-7 — bridged-endpoint fallback. Scan every
    // registered scheduler map's schedulers' `_waitables` for the handle,
    // and if found, wrap the Waitable's read side in a Promise via a
    // fresh scratch slot on that scheduler's memory. See design docs/
    // design-async-phase-c8-runtime-fixup-7.md §4 Touch-point C.1.
    for (const schedulers of _liveSchedulerMaps) {
        for (const s of schedulers.values()) {
            let entry = null;
            try { entry = s._waitables.get(handle); } catch { continue; }
            if (!entry) continue;
            // Found a bridged future — wrap read side as a Promise.
            return new Promise((resolve, reject) => {
                const scratch = s.realloc(0, 0, 8, 8);
                s.futureRead(handle, scratch, 1).then(r => {
                    if (r.closed || r.aborted) { reject(new Error("bridged future#" + handle + " closed/aborted")); return; }
                    // Payload copy is scheduler-side; the read leaves the
                    // value at `s.memory[scratch]`. Resolve with the raw
                    // pointer — the caller's higher-level `liftReturn`
                    // closure lifts the actual scalar/compound.
                    resolve(scratch);
                }).catch(reject);
            });
        }
    }
    return Promise.reject(new Error("future#" + handle + " not registered"));
}
```

**Corresponding emit-side one-liner** in `src/emit/transpile.rs` at the top-of-instantiate-body (after `const _schedulers = new Map(); … _scheduler = _schedulers.get(_instances[0]);`) — invoke `_registerSchedulers(_schedulers);` so the fallback registry sees the map. This edit lives inside `emit_schedulers_map_block` (grep for `const _schedulers = new Map()` in `src/emit/transpile.rs`) — bound the diff to +1 line per emit site.

**Option C.2 (emit-side — no marshal.rs change)**: Wrap the bridged handle as a JS Promise in the OUTER trampoline itself. Complexity balloons because the read requires a scratch slot + payload lift that depends on the WIT element type. Not preferred; kept as a fallback if C.1 exposes scheduler-lifetime aliasing issues.

**Option C.3 (js.rs — modify liftReturn closure emit)**: Change `emit_async_export_body` at `src/emit/js.rs:2244` to emit a scheduler-aware lift `(values) => _liftBridgedFuture(_schedulers, values[0], <elemLift>)`. Requires plumbing scheduler map + element lift through the async-export emit path — largest diff surface, deferred.

**Design recommendation**: If C activates, prefer C.1. Bounded LoC delta (`+30` lines in marshal.rs, `+1` line per emit site in transpile.rs). No signature-breaking changes.

### Snapshot ripple (rebless — evidence-driven)

Rebless set = the same 11 fixtures fixup-6 reblessed (per §3 RF7-11). Each fixture picks up per OUTER trampoline (exactly one per fixture):
- Insert `const _bridged = _bridgeEndpoint(...);` (new line; the current single-line `return _bridgeEndpoint(...)` becomes multi-line: +1)
- Insert `(_lookupScheduler(_schedulers, _instances[<src_g>]) ?? _scheduler).taskReturn(_bridged);` (+1)
- Convert `return _bridgeEndpoint(...)` to `return 0;` (net 0, in-place substitution)

Estimated per-fixture net delta: **+2 lines per OUTER trampoline** (one bridged decl + one taskReturn line). All 11 fixtures have 1 OUTER: total snapshot delta ~22 additive lines across 11 files.

If Touch-point C.1 activates, add one line per fixture: `_registerSchedulers(_schedulers);` right after the `const _schedulers = new Map();` block → net +1 line per fixture, all 11 fixtures → +11 lines total. If the emit site is in a shared helper, this is a single emit edit.

## §5. Touch points (summary table)

| File | Line range (post-fixup-6) | Kind | Delta est. |
|------|-----------|------|-----------|
| `src/emit/transpile.rs` | 9755-9765 | sig-form Endpoint arm, extend `else` branch with `src_scope_path.is_empty()` split (defense-in-depth) | +25 |
| `src/emit/transpile.rs` | 10471-10481 | ctx-form Endpoint arm, extend `else` branch with `src_scope_path.is_empty()` split (primary fix) | +30 |
| `src/emit/mod.rs` | after L3948 (`p3_c8_runtime_fixup_6_predecessor_arcs_hold`) | 4 new Layer-1 tests + 1 predecessor-hold test | +~160 |
| `tests/roundtrip.rs` | L88-102, L253-262, L389-398 | BRANCH-A: delete `#[ignore]` × 3; BRANCH-B: reword to cite `C8-runtime-fixup-8` | ±30 |
| `tests/expected/**/*.mjs` | (11 files) | snapshot rebless (+2 lines per file for OUTER) | +~22 total |
| `docs/design-async-phase-c8-runtime-fixup-7.md` | new file | design + §11 POST-VERIFY OUTCOME | ~750 |
| **CONTINGENT — Touch-point C.1** | | | |
| `src/marshal.rs` | L116-144 | `_liveSchedulerMaps` + `_registerSchedulers` + `_liftFuture` fallback | +~30 |
| `src/emit/transpile.rs` | ~emit_schedulers_map_block | +1 line `_registerSchedulers(_schedulers);` | +1 |

Total source LoC delta (excluding tests + snapshots + docs, Touch-point C NOT activated): +55 lines in `src/emit/transpile.rs`. Fits within RF7-10 bound of ≤ 100 lines. If Touch-point C.1 activates: +55 + 31 = +86 lines split across two files. Still fits within RF7-10 (transpile.rs alone) and RF7-9 conditional (marshal.rs ≤ 25 with commentary).

## §6. Layer-1 tests to add (in `src/emit/mod.rs`)

Insert after `p3_c8_runtime_fixup_6_predecessor_arcs_hold` at `src/emit/mod.rs:3948`.

### `p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch`

Locks Fence #RF7-1 + RF7-2. Static-string assertion on the ctx-form emit shape.

```rust
#[test]
fn p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch() {
    let transpile_src = include_str!("transpile.rs");
    let body_start = transpile_src
        .find("fn emit_cross_scope_trampoline_body_ctx(")
        .expect("emit_cross_scope_trampoline_body_ctx not found");
    let body_end = transpile_src[body_start..]
        .find("fn is_indirect_return_type(")
        .expect("is_indirect_return_type follows ctx body in file order")
        + body_start;
    let body = &transpile_src[body_start..body_end];
    // The OUTER branch must be gated on src_scope_path.is_empty().
    assert!(
        body.contains("} else if src_scope_path.is_empty() {"),
        "ctx-form Endpoint arm must add an `else if src_scope_path.is_empty()` OUTER branch (Fence #RF7-1)"
    );
    // Must emit the taskReturn dispatch.
    assert!(
        body.contains("_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged)"),
        "ctx-form OUTER branch must emit `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` (Fence #RF7-1)"
    );
    // Must emit `return 0;`.
    assert!(
        body.matches("\"        return 0;\"").count() >= 2,
        "ctx-form Endpoint arm must emit `return 0;` in BOTH the fixup-6 INNER branch and the fixup-7 OUTER branch (Fence #RF7-2)"
    );
}
```

### `p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive`

Locks Fence #RF7-3. Static-string assertion on the sig-form defense-in-depth emit shape.

```rust
#[test]
fn p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive() {
    let transpile_src = include_str!("transpile.rs");
    let body_start = transpile_src
        .find("fn emit_cross_scope_trampoline_body(")
        .expect("emit_cross_scope_trampoline_body not found");
    let body_end = transpile_src[body_start..]
        .find("fn write_cross_scope_target_binding")
        .expect("write_cross_scope_target_binding follows body in file order")
        + body_start;
    let body = &transpile_src[body_start..body_end];
    // sig-form defense-in-depth OUTER branch present.
    assert!(
        body.contains("if src_scope_path.is_empty() {"),
        "sig-form Endpoint arm must include defense-in-depth `if src_scope_path.is_empty()` OUTER branch (Fence #RF7-3)"
    );
    assert!(
        body.contains("_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged)"),
        "sig-form OUTER branch must emit `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` (Fence #RF7-3)"
    );
    // Total taskReturn(_bridged) emits >= 2 (sig-form + ctx-form).
    assert!(
        transpile_src.matches("taskReturn(_bridged)").count() >= 2,
        "transpile.rs must emit `taskReturn(_bridged)` at both sig-form and ctx-form OUTER branches (Fence #RF7-3)"
    );
}
```

### `p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero`

Locks Fence #RF7-4. Snapshot spot-check on `45-composed-async/root.mjs`.

```rust
#[test]
fn p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero() {
    let snap = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/expected/45-composed-async/root.mjs"
    ))
    .expect("read tests/expected/45-composed-async/root.mjs");
    // Locate the OUTER trampoline (`_instance.exports["do-work"] = (function(..._a)`).
    let outer_start = snap
        .find("_instance.exports[\"do-work\"] = (function(..._a)")
        .expect("OUTER root->c1 trampoline not found");
    // Widen the slice-end pattern per fixup-6 sub-lesson 3 — `});` inside
    // the _bridgeEndpoint object literal's `serialize` lambda false-matches
    // `.find("});\n")`. The actual trampoline close indent is 4 spaces.
    let outer_end = snap[outer_start..]
        .find("\n    });\n")
        .expect("OUTER trampoline closing (4-space-indent) not found")
        + outer_start;
    let outer = &snap[outer_start..outer_end];
    assert!(
        outer.contains("const _bridged = _bridgeEndpoint("),
        "OUTER trampoline must compute const _bridged = _bridgeEndpoint(...) before dispatching taskReturn \
         (Fence #RF7-4). Body: {outer}"
    );
    assert!(
        outer.contains("_lookupScheduler(_schedulers, _instances[0]) ?? _scheduler).taskReturn(_bridged);"),
        "OUTER trampoline must dispatch bridged handle through `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` \
         (Fence #RF7-4). Body: {outer}"
    );
    assert!(
        outer.contains("        return 0;"),
        "OUTER trampoline must return 0 (packed subtask status for synchronously-returned callee under no-callback \
         async lift shape). Body: {outer}"
    );
    // The pre-fixup-7 shape `return _bridgeEndpoint(...)` must be gone.
    assert!(
        !outer.contains("return _bridgeEndpoint("),
        "OUTER trampoline MUST NOT retain the pre-fixup-7 `return _bridgeEndpoint(...)` shape — that value \
         would be misinterpreted as `packed` by callAsyncExport and throw at src/marshal.rs:1900. Body: {outer}"
    );
}
```

### `p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape`

Locks Fence #RF7-5. Refutes: accidental regression of fixup-6's INNER fix while patching OUTER.

```rust
#[test]
fn p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape() {
    let snap = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/expected/45-composed-async/root.mjs"
    ))
    .expect("read tests/expected/45-composed-async/root.mjs");
    let inner_start = snap
        .find("_bag[\"produce\"] = (function(")
        .expect("INNER _bag[\"produce\"] trampoline not found");
    let inner_end = snap[inner_start..]
        .find("\n    });\n")
        .expect("INNER trampoline closing (4-space-indent) not found")
        + inner_start;
    let inner = &snap[inner_start..inner_end];
    // Fixup-6 shape must persist.
    assert!(
        inner.contains("const _bridged = _bridgeEndpoint("),
        "INNER trampoline must preserve fixup-6's `const _bridged = _bridgeEndpoint(...)` (Fence #RF7-5)"
    );
    assert!(
        inner.contains("_writeU32(srcMem, _a0, _bridged);"),
        "INNER trampoline must preserve fixup-6's retPtr write `_writeU32(srcMem, _a0, _bridged);` (Fence #RF7-5)"
    );
    assert!(
        inner.contains("        return 0;"),
        "INNER trampoline must preserve fixup-6's `return 0;` packed status (Fence #RF7-5)"
    );
    // Signature must remain `function(_a0)` from fixup-6.
    let sig_line = inner.lines().next().expect("inner has at least one line");
    assert!(
        sig_line.contains("function(_a0)"),
        "INNER trampoline signature must remain `function(_a0)` from fixup-6, got: {sig_line}"
    );
    // OUTER's taskReturn dispatch MUST NOT leak into INNER.
    assert!(
        !inner.contains("taskReturn(_bridged)"),
        "INNER trampoline MUST NOT emit `taskReturn(_bridged)` — that's OUTER-only (Fence #RF7-5). Body: {inner}"
    );
}
```

### `p3_c8_runtime_fixup_7_predecessor_arcs_hold`

Extends the widening pattern of `p3_c8_runtime_fixup_6_predecessor_arcs_hold`. Adds the fixup-6 endpoint-write assertion + confirms both fixup-5's `_invokeAsSubtaskReadingReturn` and fixup-6's `_writeU32(srcMem, {ret_ptr}, _bridged)` survive.

```rust
#[test]
fn p3_c8_runtime_fixup_7_predecessor_arcs_hold() {
    let transpile_src = include_str!("transpile.rs");
    assert!(transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""));
    assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
    let scheduler = crate::marshal::JS_P3_SCHEDULER;
    assert!(scheduler.contains("let _ambientTask = null;"));
    assert!(scheduler.contains("_invokeAsSubtask(fn) {"),
        "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing");
    assert!(scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
        "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing");
    assert!(scheduler.contains("this._returnValues = values;"),
        "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing");
    // Fixup-6 emit shape still present.
    assert!(transpile_src.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
        "C8-runtime-fixup-6 regressed: `_writeU32(srcMem, {{ret_ptr}}, _bridged)` emit missing");
    assert!(transpile_src.contains("canon_lower_async_endpoint"),
        "C8-runtime-fixup-6 regressed: `canon_lower_async_endpoint` detection gate missing");
    // Trampoline emit helper still present (unchanged shape).
    assert!(transpile_src.contains("fn write_cross_scope_target_binding("),
        "C8-runtime-fixup-4 regressed: write_cross_scope_target_binding helper missing");
    let wat = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/wat/45-runtime.wat"
    )).expect("read 45-runtime.wat");
    assert_eq!(
        wat.matches("      (import \"mem\" \"memory\" (memory 1))").count(),
        2,
        "C8-wat-fixup regressed: expected 2 six-space-indented imported-memory clauses"
    );
}
```

## §7. BRANCH-A / BRANCH-B / BRANCH-C contingents

### BRANCH-A (CLEAN — all 3 round-trips green under Step 1)

Primary Touch-points A + B suffice. `_liftFuture` fallback is unnecessary (either bridged handles happen to resolve through an unforeseen path, or the JS caller's driver script never invokes `_liftFuture(bridged)`). Delete `#[ignore = "..."]` attributes from all three tests atomically. Round-trip suite grows from 3 passing (transpile-ok trio) to 6 passing.

**Acceptance:**
- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`
- Individual: `rg 'ROUNDTRIP_OK 42$'` / `ROUNDTRIP_OK 42,100` / `ROUNDTRIP_OK 42,100,7` all >= 1

**Commit subject**: `test(async-c8-runtime-fixup-7): Step 2 — Layer-1 OUTER task-return dispatch tests + un-ignore all three composed-async round-trips atomically`

### BRANCH-B (defect #10 surfaced — likeliest outcome; sub-branch on whether Touch-point C activates in-arc)

Primary A+B lands but `_liftFuture` fails to resolve the bridged handle. Expected trace shape: `ROUNDTRIP_FAIL exception: Error: future#N not registered at _liftFuture (…:139:XX)` where N is the bridged handle number (typically 3 for the u32 fixture, matching `_bridged`'s slot in `_scheduler._waitables`).

**Sub-branch BRANCH-B.C-in-arc (Touch-point C.1 activates)**: Land marshal.rs `_liveSchedulerMaps` registry + `_liftFuture` fallback + emit-side `_registerSchedulers(_schedulers);` insertion. Re-run round-trips. If green, un-ignore all three (converges to BRANCH-A acceptance).

**Sub-branch BRANCH-B'.defer-to-fixup-8 (Touch-point C deferred)**: If C.1 exposes secondary issues (scheduler-lifetime aliasing, futureRead ordering, cross-memory payload lift complexity), do NOT land C in this arc. Update `#[ignore]` message on all three tests to cite `C8-runtime-fixup-8 (defect #10, surfaced during C8-runtime-fixup-7's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-7.md §11)`. Preserve `#[ignore]`. Capture defect #10 stack trace in §11.

**Expected defect #10 shape (single hypothesis, primed for fixup-8 design or BRANCH-B.C-in-arc fix)**:

> **`_liftFuture` at `src/marshal.rs:136-140` cannot resolve bridged-endpoint handles from the module-scope `_futureTable` because `_bridgeEndpoint` at `src/marshal.rs:1004` registers handles via `dstScheduler.futureNew(elemDesc)` which populates `Scheduler._waitables` — a separate handle-table space from `_futureTable`.** Post-fixup-7 the OUTER trampoline correctly dispatches `_bridged` through `Task.taskReturn`, `returnPromise` resolves to `[_bridged]`, and `callAsyncExport`'s `liftReturn` closure `(values) => _liftFuture(values[0])` at `src/emit/js.rs:2244` invokes `_liftFuture(_bridged)`. Lookup misses `_futureTable`, catch arm at `src/marshal.rs:139` returns `Promise.reject(new Error("future#" + _bridged + " not registered"))`. Fix locus for fixup-8 (or BRANCH-B.C-in-arc): register a `_liveSchedulerMaps` module-scope registry that `_liftFuture` scans on `_futureTable` miss, wrapping the found `_waitables` entry as a Promise via `s.futureRead(handle, scratch, 1)`. See design §4 Touch-point C.1 for the exact edit.

**Acceptance (BRANCH-B.C-in-arc):**
- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`

**Acceptance (BRANCH-B'.defer-to-fixup-8):**
- `rg 'C8-runtime-fixup-8' tests/roundtrip.rs | wc -l` == 3
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 3 passed'`

**Commit subject (BRANCH-B.C-in-arc)**: `test(async-c8-runtime-fixup-7): Step 2 — Layer-1 OUTER task-return + Touch-point C.1 _liftFuture bridged-handle fallback + un-ignore all three composed-async round-trips atomically`

**Commit subject (BRANCH-B'.defer-to-fixup-8)**: `test(async-c8-runtime-fixup-7): Step 2 — Layer-1 OUTER task-return dispatch tests + reword #[ignore] to cite C8-runtime-fixup-8 (defect #10 surfaced)`

### BRANCH-C (zero-src fixture-only root cause — DISARMED)

RESERVED per fixup-6 §7 discipline. Triggers ONLY if the initial diagnostic run under this arc reveals the failure is fixture-side (driver script race, WAT mistake, test harness bug). Fixup-6 §11's POST-VERIFY trace and this arc's §1 discovery both pin the defect to emit-side OUTER trampoline shape — the WAT is spec-conformant (fixup-6 confirmed), the driver just awaits `do-work()`, and the test harness merely execs `node`. **BRANCH-C is disarmed for this arc.** The design commits to BRANCH-A, BRANCH-B.C-in-arc, or BRANCH-B'.defer-to-fixup-8.

**Commit subject (if taken, unlikely)**: `test(async-c8-runtime-fixup-7): Step 2 — un-ignore composed-async round-trips atomically (fixture-only root cause; zero src change)`

## §8. Follow-ups (adjacent cleanup noticed, deferred)

- **`_liftFuture` / `_futureTable` vs scheduler `_waitables` bridge** (defect #10 if BRANCH-B triggers and Touch-point C is not landed in-arc). Blocked on empirical Step-1.5 evidence. See §7 BRANCH-B' for the fix locus. Bounded scope for fixup-8 or in-arc under BRANCH-B.C.
- **Dead `else` branches in Endpoint arm** (both sig-form and ctx-form). Post-fixup-7, the `else { return _bridgeEndpoint(...) }` fallback at both forms is unreachable under current invariants (sig-form: always has `endpoint_ret_ptr_name` set OR now enters the OUTER `if src_scope_path.is_empty()` branch; ctx-form: `canon_lower_async_endpoint` or `src_scope_path.is_empty()` are exhaustive). Elide with `unreachable!(...)` or drop entirely in a follow-up `-cleanup` arc. No functional impact.
- **`callAsyncExport` observability**. `Scheduler.callAsyncExport` at `src/marshal.rs:1867-1912` throws bare `WebAssembly.RuntimeError` with a stringified handle number — no context on which trampoline / which fixture / which task ID. A `-observability` arc could enrich the throw with the calling task's `purpose` (`"guest-export"`) and any `_debugTag` fields from the trampoline's local scope. Deferred pending BRANCH-A landing.
- **wasmtime reference-host cross-check** (see §10). Unblocked when BRANCH-A lands; blocked by fixup-8 if BRANCH-B'.
- **`.tool-versions` pin drift reconciliation.** Called out by every prior C-series arc; landed as `144fed1` (bump wasm-tools 1.230.0 → 1.254.0) but design reconciliation deferred.
- **Task #60 spec-review**: the task tracker entry explicitly named both `_lookupScheduler(...).taskReturn(_bridged); return 0;` AND "_liftFuture / _futureTable may need bridged-handle registration" — the tracker's forward-look aligns exactly with this design's Touch-point B primary + Touch-point C contingent split. Update tracker with the resolved BRANCH after §11 lands.

## §9. Non-goals (this arc will NOT touch — unless Touch-point C activates)

- INNER trampoline behavior (fixup-6's canon_lower_async_endpoint branch). Preserved byte-identical per RF7-5. Any change here is regression territory.
- `_bridgeEndpoint`, `_makeSubtask`, `_invokeAsSubtask`, `_invokeAsSubtaskReadingReturn`, `Task.taskReturn` semantics.
- Any fixture WAT change. RF7-8 enforces `tests/fixtures/` == 0-diff.
- Any public API change. RF7-9 enforces `src/lib.rs`, `src/cli.rs`, `Cargo.toml` untouched. `src/marshal.rs` untouched **unless** Touch-point C.1 activates (BRANCH-B.C-in-arc); in that case bounded to ~30 lines additive with no signature change.
- Non-composed async fixtures (`40-future-scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`, `44-error-context`). No cross-scope trampolines → no emit-diff → byte-identical snapshots.
- Sync-only composed fixture (`4A-composed-list-handle-string-sync`). Trampolines' callee returns are non-Endpoint; async-lifted arm not taken.
- Modifying `emit_async_export_body` at `src/emit/js.rs:2244` (Touch-point C.3 candidate). Deferred unless C.1 proves insufficient.

## §10. Wasmtime cross-check plan

Same discipline as fixup-6 §10. Unblocked by BRANCH-A (or BRANCH-B.C-in-arc). Once all three round-trips pass under Node via the emitted JS bindings, cross-check the same three fixtures against a wasmtime reference host:

1. Build a small wasmtime host driver (Rust binary or `.rs` script) that loads each of `tests/fixtures/wasm/45-runtime.wasm`, `46-composed-async-record-pod-runtime.wasm`, `47-composed-async-record-12-runtime.wasm`; instantiates the composed component via `wasmtime::component::Linker` with a P3 async-enabled config; invokes `do-work()` and awaits its `future<u32>` (or `future<record>`) return; asserts the scalar payload matches `42` / `(42,100)` / `(42,100,7)`.
2. Anchor: `docs/design-async-phase-c8-wasmtime-round-trip.md` — extend §Q4 (added at fixup-6 §10) with a new §Q5 pointing at the three round-trips post-fixup-7.
3. Compare wasmtime's callAsyncExport-analog behavior — a spec-conformant wasmtime should NOT throw pre-fixup-7 because its Rust-side dispatch honors the no-callback lift's task.return contract natively (no equivalent to the JS-side `packed !== 0` throw). If wasmtime succeeds pre-fixup-7, this reinforces the diagnosis that the bug was strictly emit-side.
4. Add a `tests/roundtrip-wasmtime.rs` test file (out-of-arc, spawn a dedicated arc) that runs each round-trip under wasmtime as a companion to the Node-based `tests/roundtrip.rs`.

Deferred fully to a `docs/design-async-phase-c8-wasmtime-cross-check-post-fixup-7.md` arc once BRANCH-A or BRANCH-B.C-in-arc lands. No wasmtime work under this arc's scope.

## §11. POST-VERIFY OUTCOME

### Branch taken: BRANCH-B'.defer-to-fixup-8

Primary Touch-points A (sig-form) + B (ctx-form) landed. Round-trip re-run (Step 1.5) surfaced defect #10 exactly as design §7 BRANCH-B predicted; Touch-point C.1 was NOT landed in-arc because the design-authorized deferral condition triggered ("cross-memory payload lift complexity" — elemDesc carries only `copy` + `serialize`, no scalar/compound `deserialize`; landing C.1 correctly would require widening elemDesc emission across every composed fixture, which balloons scope well past this arc). Deferred to C8-runtime-fixup-8.

### Landing summary

- **Touch-point A** (sig-form OUTER, defense-in-depth): landed at `src/emit/transpile.rs` — else branch inside the sig-form Endpoint arm now splits on `src_scope_path.is_empty()`, emits the taskReturn dispatch + `return 0;`, retains the pre-fix fallback for the non-empty case (unreachable under current call graph).
- **Touch-point B** (ctx-form OUTER, primary fix): landed at `src/emit/transpile.rs` — `else if src_scope_path.is_empty()` branch inserted between the fixup-6 INNER branch and the (now-dead) fallback `else`. Emits `const _bridged = _bridgeEndpoint(...); (_lookupScheduler(_schedulers, _instances[<src_g>]) ?? _scheduler).taskReturn(_bridged); return 0;`.
- **Touch-point C.1** (marshal.rs `_liveSchedulerMaps` + `_liftFuture` fallback): **NOT landed** — deferred to fixup-8 (see BRANCH-B' below).
- **Snapshot rebless**: exactly the 11 composed-async fixtures enumerated at RF7-11 reblessed. Per-fixture net delta +2 lines. Total snapshot delta +33 / -11 = net +22. Non-composed async surface (40-44), sync-only composed (4A), fixtures/, marshal.rs, Cargo.toml, Cargo.lock, docs/ (except this file), and public API all byte-identical.
- **Layer-1 tests added**: 5 new tests in `src/emit/mod.rs` per design §6 — `p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch`, `p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive`, `p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero`, `p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape`, `p3_c8_runtime_fixup_7_predecessor_arcs_hold`.
- **Fixup-6 test update**: `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` inverted from a "witness of defect #9" assertion to an "attestation that defect #9 was fixed at fixup-7". Renaming deferred to a follow-up cleanup arc to keep this arc's diff surface bounded.
- **`#[ignore]` reword**: all 3 round-trip tests in `tests/roundtrip.rs` now cite `C8-runtime-fixup-8 (defect #10, ...)` with the full defect-#10 diagnosis carried in-message. `#[ignore]` count baseline preserved at 3.

### Per-fence pass/fail table

| Fence | Contract | Observed | Pass |
|-------|----------|----------|------|
| RF7-1 | `taskReturn(_bridged)` in transpile.rs >= 1 | 2 | ✓ |
| RF7-2 | `        return 0;` in transpile.rs >= 3 | 4 | ✓ |
| RF7-3 | `taskReturn(_bridged)` in transpile.rs >= 2 (sig + ctx) | 2 | ✓ |
| RF7-4 | fixture 45 OUTER shape (bridged + taskReturn + return 0) | present, verified by `p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero` | ✓ |
| RF7-5 | INNER shape preserved (`_writeU32(srcMem, _a0, _bridged);` == 1, fixture 45 `return 0` >= 2) | 1, 2 | ✓ |
| RF7-6 | non-composed async fixtures diff == 0 | 0 files changed | ✓ |
| RF7-7 | sync composed fixture (4A) diff == 0 | 0 files changed | ✓ |
| RF7-8 | fixtures/ diff == 0 | 0 files changed | ✓ |
| RF7-9 | marshal.rs / Cargo.toml / Cargo.lock diff == 0 (Touch-point C not activated) | 0 files changed | ✓ |
| RF7-10 | transpile.rs diff <= 100 lines | 93 | ✓ |
| RF7-11 | rebless == 11 files | 11 files | ✓ |
| RF7-12 | CONTINGENT — if all 3 round-trips green, `#[ignore]` count == 0 | BRANCH-B' path taken; contingent branch: `rg 'C8-runtime-fixup-8' tests/roundtrip.rs == 3` (3) | ✓ (contingent) |
| RF7-13 | Total `#[ignore]` count in test files <= 3 | 3 (unchanged from baseline) | ✓ |
| RF7-14 | fixup-7 Layer-1 tests pass, count in [3,9] | 5 passing | ✓ |
| RF7-15 | Predecessor arc test groups all green | All predecessor arcs (fixup-1..6, consolidate-*, extract-*) green | ✓ |
| RF7-16 | asyncify parity: same pass count as default | Default: 3 pass + 3 ignore; asyncify: 3 pass + 3 ignore | ✓ |

### Reproducer trace (defect #10)

`cargo test --release --test roundtrip -- --ignored --nocapture 2>&1 | tail -60` (all 3 fixtures — trace shape uniform):

```
thread 'composed_async_scalar_u32_round_trip' panicked at tests/roundtrip.rs:176:5:
C8 round-trip failed (exit Some(1)):
stdout:
stderr: ROUNDTRIP_FAIL exception: Error: future#3 not registered
    at _liftFuture (…/45-runtime.mjs:137:35)
    at …/45-runtime.mjs:2164:89
    at Scheduler.callAsyncExport (…/45-runtime.mjs:1469:29)
```

Compare with defect #9 (pre-fixup-7, per design §0 / §1) — that trace read `RuntimeError: async lift without Callback returned non-zero packed value 3 at Scheduler.callAsyncExport` and the throw origin was `src/marshal.rs:1900`. Post fixup-7 the packed-value throw is gone — `callAsyncExport` proceeds past `:1900`, awaits `t.returnPromise` at `:1910`, gets `values = [_bridged]`, invokes `liftReturn(values)` which is `(values) => _liftFuture(values[0])`, and `_liftFuture` at `src/marshal.rs:137` throws because the bridged handle lives on `Scheduler._waitables` (`_bridgeEndpoint` at `src/marshal.rs:1004` populates that table), not module-scope `_futureTable`. Trace stack line 137:35 is exactly the `try { return _futureTable.get(handle); }` catch fall-through.

### Defect #10 hypothesis (primed for fixup-8)

> **`_liftFuture` at `src/marshal.rs:136-140` cannot resolve bridged-endpoint handles from the module-scope `_futureTable`** because `_bridgeEndpoint` at `src/marshal.rs:1004` registers handles via `dstScheduler.futureNew(elemDesc)` which populates `Scheduler._waitables` — a separate handle-table space from `_futureTable`. Post-fixup-7 the OUTER trampoline correctly dispatches `_bridged` through `Task.taskReturn`, `returnPromise` resolves to `[_bridged]`, and `callAsyncExport`'s `liftReturn` closure `(values) => _liftFuture(values[0])` at `src/emit/js.rs:2244` invokes `_liftFuture(_bridged)`. Lookup misses `_futureTable`, catch arm at `src/marshal.rs:139` returns `Promise.reject(new Error("future#" + _bridged + " not registered"))`.

**Fix locus for fixup-8** (fixup-7 §4 Touch-point C.1 shape, plus an unavoidable widening):

1. `src/marshal.rs`: add `const _liveSchedulerMaps = new Set(); function _registerSchedulers(schedulers) { _liveSchedulerMaps.add(schedulers); }` after the handle-table triple; extend `_liftFuture` with a per-scheduler `_waitables` scan on `_futureTable` miss.
2. `src/emit/transpile.rs`: emit `_registerSchedulers(_schedulers);` at the tail of the scheduler-map block (`emit_schedulers_map_block` — `const _schedulers = new Map(); … const _scheduler = _schedulers.get(_instances[<primary>]);`).
3. **Widening (identified during fixup-7 impl audit)** — elemDesc currently carries only `copy` + `serialize` (per `element_descriptor_pair_for_prim` at `src/emit/transpile.rs`); it lacks a `deserialize(mem, ptr) -> value` closure. Without that, `_liftFuture`'s fallback cannot lift the scalar/compound value from the scratch pointer where `s.futureRead(handle, scratch, 1)` deposits the payload. Fixup-8 must widen elemDesc for at least the composed-async fixture set (u32 scalar → `_readU32(m, ptr)`; POD-record → tuple destructure; string / list / error-context → their per-type lift closures). This is the "cross-memory payload lift complexity" that justified BRANCH-B'.

**Estimated fixup-8 scope**: ~30 lines in marshal.rs (`_liveSchedulerMaps` + `_liftFuture` fallback + Promise wrap), ~1 line per emit site in transpile.rs (`_registerSchedulers(_schedulers);`), plus per-type deserialize widening in `element_descriptor_pair_for_prim` (est. +40 lines) and rebless of the same 11 composed-async fixtures (+~11 lines each — new `deserialize` field on every elemDesc literal). Total budget est. ~180 lines src + ~121 snapshot lines.

### Sub-lessons captured

1. **Cascade discipline**: defect #9 → defect #10 pattern held again — every runtime-fixup in the C-series that has landed since fixup-3 has exposed the next layer's bug on un-ignore. Fixup-8's design should assume the pattern continues (defect #11 may lurk in the deserialize widening — likely around scheduler-lifetime aliasing when `_liveSchedulerMaps` retains scheduler maps for the module's lifetime).
2. **Design pseudocode under-specification**: the fixup-7 design's Touch-point C.1 pseudocode assumed elemDesc carried a `deserialize` closure — it does not. Design-audit-vs-implementation discovery worked as intended (this was caught before landing a broken C.1). Fixup-8's design should include an explicit "elemDesc field enumeration" section to prevent the same class of oversight.
3. **Fixup-6 witness-inversion pattern**: `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` was intentionally written to LOCK defect #9's visible shape until fixed. On fixup-7 landing, the assertion had to be inverted (not deleted). This is the correct pattern — witness tests survive as attestation of predecessor defects being fixed, not silently dropped.
4. **Anchor-line drift**: design §1 cited `p3_c8_runtime_fixup_6_predecessor_arcs_hold` at `src/emit/mod.rs:3948`; actual location was `:3924` (test starts on 3924, ends on 3948). Not fence-breaking, but future designs should cite the FUNCTION-START line, not the closing brace, when specifying insertion anchors.
5. **Round-trip fence latency**: `cargo test --features asyncify` requires a 3-minute cold rebuild before the roundtrip subprogram even runs. RF7-16 evaluation cost ~5 min on a cold build. Fixup-8's design should pre-warm the asyncify build in Step 0 or drop RF7-16-analog for a lighter parity check.

### Deviations from §4

- **§4 Snapshot ripple estimate**: predicted "~22 additive lines across 11 files". Actual: `+33 -11` = net +22 (33 additions, 11 in-place substitutions of `return _bridgeEndpoint(...)` → `return 0;` counted as delete + add). Shape matches; delta accounting is consistent.
- **§4 Touch-point C.1 pseudocode**: the design's `resolve(scratch)` sketch would have deposited a raw pointer into the Promise chain; the driver script `tests/roundtrip/run-composed-async-scalar.mjs` expects `value === 42`. Confirmed on audit that the pseudocode is under-specified for actual lift semantics — see sub-lesson 2. NOT a "deviation" per se (Touch-point C.1 was not landed), but flagged for fixup-8 design accuracy.
- **§5 LoC budget**: transpile.rs actual diff was 93 lines, comfortably under the 100-line RF7-10 bound. The design's own §5 estimate said "+55 lines"; actual +93 reflects the fixup-7-specific comment blocks (Touch-point A defense-in-depth explainer at ~15 comment lines, Touch-point B contract explainer at ~25 comment lines). Design predicted "the remainder is design-rationale comments carried verbatim per fence discipline" — that prediction is validated.

### Recommended merge posture

- Merge fixup-7 in a single squashed commit (or a Step-1 fix commit + Step-2 test commit pair, per prior C-series arc convention). The primary fix is contained and the branch outcome is well-defined (BRANCH-B' with explicit fixup-8 handoff).
- Do NOT hold this arc for fixup-8 — the primary defect #9 is resolved and the round-trips remain `#[ignore]`d with clearly-documented fixup-8 pointers. Snapshot rebless is atomic across all 11 composed-async fixtures and the emit shape is now spec-conformant for the no-callback async-lift contract.
- Fixup-8 design doc should reference this §11's defect #10 hypothesis verbatim as its §0 TL;DR, matching the fixup-6 → fixup-7 handoff pattern (fixup-6 §11 → fixup-7 §0).
- Wasmtime cross-check (design §10) remains blocked on the round-trips going green, which now requires fixup-8 landing first. Update `docs/design-async-phase-c8-wasmtime-cross-check-post-fixup-7.md` to `-post-fixup-8` when spawned.
