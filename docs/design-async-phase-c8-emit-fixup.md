# Phase C C8-emit-fixup — extract_instance_indices spurious self-dep on intrinsic-dispatch closures

Scope-focused distilled design for the C8 follow-on landing (`docs/design-async-phase-c8-wasmtime-round-trip.md` §11 POST-VERIFY OUTCOME — Defect #1). C8 surfaced during round-trip verification a TRANSPILE-TIME panic (`failed to compute topological emission order — cyclic dependency in core-instance graph — placed 2 of 7 nodes`) on `tests/fixtures/wasm/45-runtime.wasm` — the FIRST fixture whose core modules import real canon P3 intrinsics rather than stub bodies. The root cause is `extract_instance_indices` (`src/emit/transpile.rs:4983`) substring-scanning the resolved JS expression for `_instances[G]` occurrences and reporting one as a hard predecessor when it actually appears inside an `emit_async_intrinsic_dispatch` closure body (`src/emit/transpile.rs:6635`). That closure's `_instances[G]` is a LATE-BOUND read that resolves at CALL time, after every instance is populated — never at closure-definition (topo) time. C8-emit-fixup surgically teaches the scanner to skip the ONE lexical shape only that emitter produces (`_lookupScheduler(_schedulers, _instances[G])`), preserving every other `_instances[G]` occurrence as a real predecessor. Zero fixture rebless (every checked-in fixture has stub bodies that never trigger the emit site); zero marshal.rs edit; ~15 LoC in `src/emit/transpile.rs`; +2 Layer-1 tests. Baseline: `main` at `93d5a7f`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-emit-fixup/`.

## §0. Load-bearing audit (five questions with cited answers)

### Q1. What is the exact shape of the spurious dependency? Two-node cycle vs. self-loop?

**Answer: two-node cycle between `prod_ci` and the from-exports bag that provides its canon intrinsic imports. The topo pass's existing self-loop guard at `src/emit/transpile.rs:3512` (`if p == g_self { continue; }`) DOES NOT catch it — neither edge is a self-loop; they form a length-2 cycle across two distinct nodes.**

Trace of fixture 45-runtime's topology (7 CIs global):
- `$prod_libc_i` (producer's memory-only libc detour) — Instantiate, no predecessors.
- `$prod_ci` (main producer core module) — Instantiate; args = `{"": <prod-bag>}`. Its predecessor list per `compute_ci_predecessors` at `src/emit/transpile.rs:4722-4726` = [prod-bag-G].
- **`<prod-bag>`** (from-exports supplying `[task-return]`, `[future.new]`, `[future.write]`) — FromExports; entries walk `resolve_core_func_ref` → `AsyncIntrinsic` arm at `src/emit/transpile.rs:6293-6313` → `emit_async_intrinsic_dispatch` at 6635 → emits `(_lookupScheduler(_schedulers, _instances[prod_ci_G]) ?? _scheduler).taskReturn(...args)`. `extract_instance_indices` at `src/emit/transpile.rs:4741` scans this string, finds `_instances[prod_ci_G]`, and reports prod_ci_G as a predecessor of prod-bag.
- Mirror for the consumer side: `$cons_libc_i`, `$cons_ci`, `<cons-bag>` (only one intrinsic, `[task-return]`, but the same closure shape).
- Plus the WAT-level `cons_wire` bag (provides the canon-lowered `produce` — a real dep on prod_ci through the outer alias walk).

Cycle: `prod-bag → prod_ci` (real: prod_ci's Instantiate arg names prod-bag) AND `prod_ci → prod-bag` (spurious, from the substring scan of the intrinsic closure body). Kahn's algorithm at `src/emit/transpile.rs:3521-3554` never sees either as ready (both start with in-degree 1); loop exits with `ordered.len() = 2` (both libc detours placed) and panics at `src/emit/transpile.rs:3557-3563` with "placed 2 of 7 nodes".

The C8 POST-VERIFY OUTCOME text ("records prod_ci depending on prod_ci") was imprecise; the actual defect is bidirectional edges across two distinct nodes, not a direct self-reference. The fix must strip the SPURIOUS edge (prod-bag's fake dep on prod_ci), not just self-loops.

### Q2. Are there OTHER emit sites that produce late-bound `_instances[G]` references inside closure bodies?

**Answer: NO — exactly one. `emit_async_intrinsic_dispatch` at `src/emit/transpile.rs:6635` is the only emit site whose `_instances[G]` substring is late-bound. Every other `_instances[G]` emission is an eager reference and IS a real predecessor.**

Audit of all `format!("_instances[..." | "\"_instances[")` sites in `src/emit/transpile.rs`:

| Line | Emitter | Shape | Semantics |
|---|---|---|---|
| 4984 | `extract_instance_indices` PAT constant | — | Scanner literal, not an emitter. |
| 6226 | `resolve_core_func_ref` Alias arm | `_instances[G][name]` | Eager — reads `name` off the aliased instance's exports. Real pred. |
| 6346 / 6365 | `emit_async_intrinsic_dispatch_*_for_test` shims | `(_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler)` | Test shim; produced only under `#[cfg(test)]`. Same shape as 6643 — see below. |
| **6643** | **`emit_async_intrinsic_dispatch` (production)** | **`(_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).<method>(...)`** | **LATE-BOUND. Read at CALL time, not closure-definition time. This is the spurious-dep source.** |
| 7733 | `resolve_core_memory_ref` | `_instances[G][name]` | Eager — reads memory export off aliased instance. Real pred. |
| 7766 | `resolve_core_table_ref` | `_instances[G][name]` | Eager. Real pred. |
| 7799 | `resolve_core_global_ref` | `_instances[G][name]` | Eager. Real pred. |
| 8129 / 8133 / 8137 / 8142 | `emit_scope_primary_registry` | `_instances[G][k]` / `_instances[G].memory` / `_instances[G].cabi_realloc || _instances[G].realloc` | Eager — the `_scopeMem` / `_scopeRealloc` maps are populated at top of `instantiate()` AFTER every instance is materialized. But `emit_scope_primary_registry` runs OUTSIDE the from-exports bag path — its `_instances[G]` references never flow through `resolve_core_func_ref` and hence never through `extract_instance_indices`. Not a false-positive risk. |
| 8390 | `parse_wasm_imports_ref` `strip_prefix` guard | — | Consumer of the string, not producer. |

**Conclusion**: exactly ONE emit site produces a late-bound `_instances[G]`. The `_lookupScheduler(_schedulers, _instances[G])` shape is unambiguously the intrinsic-dispatch late-binding marker; no other emitter yields that prefix. This is the surgical target for option (a-vi) (see §Q3).

### Q3. Option (a) fixed-prefix substring skip vs. option (b) late-bound `_asyncIntrinsic(<scope_id>)` helper — which minimizes blast radius while preserving correctness?

**Answer: Option (a-vi) — extend `extract_instance_indices` with a lookback that skips `_instances[N]` matches immediately preceded by the fixed prefix `_lookupScheduler(_schedulers, `. Zero rebless (no existing fixture emits the shape); ~10 LoC in `extract_instance_indices`; two Layer-1 tests suffice. Option (b) is preserved as a future-proofing follow-up if a SECOND late-bound emitter surfaces (see §Follow-up).**

**Option (a-vi) mechanics.** Inside `extract_instance_indices` at `src/emit/transpile.rs:4983-5011`, after locating a `_instances[` match at position `off`, look backward from `off` for the literal `_lookupScheduler(_schedulers, ` (28 chars). If the immediately-preceding text ends with that prefix, skip this match (advance the cursor past `]` without pushing to `out`). Continue scanning. Every OTHER `_instances[N]` shape — `_instances[G][name]`, `_instances[G].memory`, `_instances[G].cabi_realloc`, etc. — lacks that prefix and is scanned unchanged.

**Why the fixed prefix is safe.** The prefix `_lookupScheduler(_schedulers, ` is a 28-char literal that only `emit_async_intrinsic_dispatch` (production, line 6643) and its two test shims (lines 6346, 6365) produce. No other emitter in `src/emit/transpile.rs` or `src/emit/js.rs` generates that prefix. Grep confirms: `rg -n '_lookupScheduler\(_schedulers, ' src/emit/` returns exactly 5 hits — 3 emitters (6346, 6365, 6643), 1 doc comment (6613), 1 doc comment (1092). None are in cross-scope trampoline emission, resource dispatch, or wrap-site generation.

**Why NOT the more aggressive "skip `_instances[N]` inside any parenthesized closure body" heuristic**: it would require a parser walk over the JS text (parens balancing, string-literal awareness), broadening the change from a targeted substring skip into a mini-JS-lexer. The whole point of `extract_instance_indices` is that it's a cheap 10-LoC scanner; making it AST-aware would violate the "scanner stays fast" invariant. Fixed-prefix lookback is O(1) per match (constant-length prefix compare) and matches the exact shape of the one problematic emitter.

**Why option (b) is deferred, not rejected.** Option (b) — routing dispatch through a scope-keyed helper `_asyncIntrinsic(_schedulersByScope, "<scope_key>") ?? _scheduler` — is architecturally cleaner (no runtime scheduler-map lookup by instance identity; no `_instances[G]` substring in ANY closure body ever again). But it requires:

- New wiring: emit `_schedulersByScope.set("<scope_key>", _makeScheduler(_instances[G], ...))` beside the existing `_schedulers.set(_instances[G], ...)` at `src/emit/transpile.rs:5475`.
- New marshal.rs prelude helper: `_asyncIntrinsic(map, key)` returning the scheduler or null (mirroring `_lookupScheduler`).
- Rewrite `emit_async_intrinsic_dispatch` at 6642-6644 to emit `(_asyncIntrinsic(_schedulersByScope, "<scope_key>") ?? _scheduler)`.
- Update Layer-1 tests `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` at `src/emit/mod.rs:2083-2102` and `p3_c6d_*` at 2344+ that hard-code the exact `_lookupScheduler(_schedulers, _instances[3])` assertion.

Total option (b) diff: ~40 LoC across transpile.rs + marshal.rs + Layer-1 tests, plus the semantic shift from "scheduler resolved through instance identity" to "scheduler resolved through scope-key string". That's a meaningful design change — it deserves its own arc with a dedicated audit gate, not a fixup landed under time pressure to unblock round-trip verification.

**Rationale record.** Option (a) is the minimal-blast-radius fix that CORRECTLY represents the semantics (the intrinsic closure IS late-bound; the scanner should IGNORE its `_instances[G]` reference). Option (b) is a valid future-proofing refactor that eliminates the substring-scanning class of bugs entirely — recommend as C8-emit-fixup-b (deferred) if a second such emit site surfaces.

### Q4. What fixtures re-bless under each option?

**Answer: ZERO existing snapshot re-blesses under either option. `rg -c '_lookupScheduler\(_schedulers, _instances\[[0-9]+\]' tests/expected/*/*.mjs` returns 0 across ALL checked-in fixtures. Every existing async fixture (40-44 consumer/implementer, 45-49 composed transpile) has stub-body WATs that never import a canon intrinsic through the emit-side path — the intrinsic dispatch closure text was never emitted into a checked-in snapshot before fixture 45-runtime.**

The 11 fixtures whose snapshots contain the substring `_lookupScheduler(_schedulers, _instances[` (40, 41, 42, 43, 44, 45, 46, 47, 48, 49-error-context, 49-list-handle-string) contain it exclusively in the shared marshal.rs prelude comment `// (_lookupScheduler(_schedulers, _instances[N]) ?? _scheduler).X(...)` where `[N]` is a placeholder token, not a numeric-index emission arm.

**Under option (a)**: zero rebless (topo pass is emit-internal; scanner change alters no emitted text).
**Under option (b)**: zero rebless of existing snapshots (no existing snapshot contains the numeric-index shape that would drift). Option (b) would, however, require rewriting Layer-1 tests at `src/emit/mod.rs:2091` and 2344+ that assert on the exact `_lookupScheduler(_schedulers, _instances[3])` string.

Fixture 45-runtime specifically is NEVER blessed as a snapshot — Fence #C8-4 from the C8 arc forbids it. The fixture is transpiled in-memory in `tests/roundtrip.rs` only. Both options preserve Fence #C8-4.

### Q5. How do we test the fix without waiting for C8-wat-fixup?

**Answer: two Layer-1 assertions and one Layer-1 integration test. Do NOT un-ignore `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` in this arc — it would advance PAST transpile (proving defect #1 fixed) but fail at the Node-driver ROUNDTRIP_FAIL sentinel (defect #2 still latent). Un-ignore is deferred to whichever of C8-emit-fixup / C8-wat-fixup lands second.**

**Test coverage plan:**

- **Layer-1 unit — scanner behavior.** Three assertions on `extract_instance_indices`:
  1. `extract_instance_indices("(_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn(...args)")` returns empty (`Vec::new()`).
  2. `extract_instance_indices("_instances[3][\"produce\"]")` returns `vec![3]` (real eager reference — unchanged behavior).
  3. Mixed case: `extract_instance_indices("_bag[\"foo\"] = _instances[5][\"bar\"]; (_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn(...args)")` returns `vec![5]` (only the eager ref is reported).

- **Layer-1 integration — end-to-end transpile.** New test in `tests/roundtrip.rs` (or a companion module) reads fixture 45-runtime bytes and asserts `transpile_component_with_options(&bytes, EmitOptions::default()).is_ok()`. This proves defect #1 fixed INDEPENDENTLY of defect #2 — the transpile succeeds; the round-trip execution is a separate deferred concern.

- **Regression assertion — Layer-1 shape test unchanged.** `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` at `src/emit/mod.rs:2083-2102` STAYS AS-IS. Its assertion `dispatch.contains("_lookupScheduler(_schedulers, _instances[3])")` continues to pass under option (a) — the emitted STRING is byte-identical; only the scanner's interpretation of it changed. This is a load-bearing invariant: the fixup MUST NOT touch any emit output shape.

**Un-ignore matrix:**

| C8-emit-fixup landed? | C8-wat-fixup landed? | Un-ignore round-trip? |
|---|---|---|
| No | No | Test stays `#[ignore]` (current state). |
| **Yes (this arc)** | No | Test STAYS `#[ignore]` — WAT bug still causes ROUNDTRIP_FAIL. Add a fresh Layer-1 test asserting transpile `.is_ok()`. |
| No | Yes | Test STAYS `#[ignore]` — transpile still panics. |
| Yes | Yes | Un-ignore under whichever lands SECOND. |

### Gating conclusion

Q1 (two-node cycle across bag ↔ prod_ci; not a direct self-loop; existing guard at 3512 does NOT catch it) + Q2 (exactly ONE emit site produces late-bound `_instances[G]` references — the intrinsic dispatch closure — and every other emit site is an eager real dep) + Q3 (option (a-vi) via fixed-prefix lookback is the minimal-blast-radius correct fix; option (b) is deferred as a future-proofing refactor) + Q4 (zero fixture rebless under both options; the emit output text is BYTE-IDENTICAL under option (a)) + Q5 (three Layer-1 assertions cover the fix independently of the WAT bug; round-trip stays `#[ignore]`). **C8-emit-fixup proceeds under option (a-vi).** All C8 fences held (F#C8-1 was that emit changes surfaced by round-trip verification must split into a new arc — this IS that new arc, with the C8 audit-and-fence discipline restored).

## §1. Fences (numbered — referenced by later steps)

C8-emit-fixup carries every C8 and C6j fence forward UNCHANGED except Fence #C8-1 which is EXPLICITLY RELAXED (this arc is precisely the "split into a new arc" this fence prescribes for emit fixes surfaced during C8 verification).

**#EF-1. Bounded scope — ONE emitter file touched: `src/emit/transpile.rs`.** No changes to `src/marshal.rs`, `src/emit/js.rs`, `src/lib.rs`, `src/cli.rs`, `src/main.rs`, `Cargo.toml`, or `Cargo.lock`. Tripwire: `git diff main..HEAD --stat` shows exactly two files changed: `src/emit/transpile.rs` and `tests/roundtrip.rs` (plus optionally `src/emit/mod.rs` if the scanner Layer-1 test lives there instead of `tests/roundtrip.rs`).

**#EF-2. LoC bound on the fix.** `src/emit/transpile.rs` diff ≤ 40 LoC (~10 LoC scanner change + ~15 LoC doc comment + ~5 LoC in the existing test shim's comment noting the skip contract). Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 40.

**#EF-3. Every existing fixture snapshot BYTE-IDENTICAL.** No rebless of any fixture under `tests/expected/`. Emit output text is untouched — only the scanner's interpretation of an existing text changes. Tripwire: `git status tests/expected/` shows zero modifications.

**#EF-4. Emit output for the async intrinsic dispatch closure BYTE-IDENTICAL.** The `format!("(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)")` at `src/emit/transpile.rs:6643` STAYS unchanged (option (a) discipline). Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | rg 'format!\("\(_lookupScheduler'` returns zero delta lines (context lines OK; +/- lines forbidden).

**#EF-5. Layer-1 shape test `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` UNCHANGED.** Its assertions at `src/emit/mod.rs:2083-2102` continue to pass byte-identically. Tripwire: `git diff main..HEAD -- src/emit/mod.rs | rg 'p3_c6b_transpile_dispatch_shape'` empty; test binary continues to include it and pass.

**#EF-6. `compute_ci_predecessors` behavior for non-intrinsic entries UNCHANGED.** Any FromExports bag entry that is NOT an AsyncIntrinsic dispatch closure continues to have its `_instances[G]` references reported as predecessors (aliases, memory/table/global exports, cross-scope trampolines). Tripwire — Layer-1 assertion 2 in §5: `extract_instance_indices("_instances[3][\"produce\"]")` returns `vec![3]` (eager alias unchanged).

**#EF-7. Round-trip test `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` STAYS `#[ignore]`.** Defect #2 (canon-intrinsic memory binding pointing at libc detour) is out of scope for this arc; un-ignoring would produce a real test failure (`ROUNDTRIP_FAIL expected 42, got 0`). Un-ignore is C8-wat-fixup's territory (whichever lands second). Tripwire: `rg '^#\[ignore' tests/roundtrip.rs` returns 1 hit.

**#EF-8. Public API unchanged.** `transpile_component_with_options`, `EmitOptions`, CLI flags — all byte-identical. Tripwire: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty.

**#EF-9. New Layer-1 tests are non-vacuous.** Each of the three scanner assertions in §5 tests a distinct behavior (skip inside intrinsic closure; report outside; mixed) and would independently fail under a naive scanner rewrite. Tripwire: mutation test — comment out the lookback skip; assertion 1 must fail.

**#EF-10. `.d.ts` and CI fixture generation NEVER triggered.** Zero fixtures rebuilt; zero new `.wasm` blobs. Tripwire: `git status tests/fixtures/` shows no modifications.

## §2. Option choice — option (a-vi) recommended

**Choice: option (a-vi) — extend `extract_instance_indices` with a fixed-prefix lookback that skips `_instances[N]` matches immediately preceded by `_lookupScheduler(_schedulers, `.**

**Rationale.** Option (a-vi) preserves emit output byte-identically (Fence #EF-4), rebliesses zero fixtures (Fence #EF-3), touches one file (Fence #EF-1), and ~10 LoC (Fence #EF-2). It correctly represents the semantics: the intrinsic closure IS late-bound and its `_instances[G]` reference IS spurious as a topological predecessor. The fixed-prefix `_lookupScheduler(_schedulers, ` is a 28-char literal that only `emit_async_intrinsic_dispatch` and its two `#[cfg(test)]` shims produce anywhere in the codebase — the skip is precisely-targeted, not a broad AST heuristic.

Option (b) — routing dispatch through `_asyncIntrinsic(_schedulersByScope, "<scope_key>")` — is a more architecturally-satisfying refactor that eliminates the substring-scanning class of bugs entirely (there's simply no `_instances[G]` in the closure body to false-positive on). It's the RIGHT choice if a SECOND late-bound emit site ever surfaces. But it requires (i) a new emit-side `_schedulersByScope` map wiring at `src/emit/transpile.rs:5475`, (ii) a new `_asyncIntrinsic(map, key)` marshal.rs helper, (iii) a rewrite of `emit_async_intrinsic_dispatch`'s dispatch shape, and (iv) rewrites of Layer-1 tests `p3_c6b_transpile_dispatch_shape_*` and `p3_c6d_*` that assert on the exact `_lookupScheduler(_schedulers, _instances[3])` string — a ~40 LoC change across three files with a semantic shift from instance-identity keying to scope-key string keying. That's a proper design change deserving its own audit gate, not a fixup.

**Contract summary post-C8-emit-fixup.**

- `extract_instance_indices` skips exactly ONE lexical shape: `_instances[N]` immediately preceded by `_lookupScheduler(_schedulers, `. Every other `_instances[N]` occurrence is reported as a predecessor (unchanged from pre-fixup).
- `emit_async_intrinsic_dispatch` at `src/emit/transpile.rs:6635` UNCHANGED — its emit output stays byte-identical.
- `compute_ci_predecessors` UNCHANGED — no signature drift, no new args.
- `topological_reorder_emission` UNCHANGED — no new arms, no new fences on its Kahn iteration.
- Fixture 45-runtime transpiles successfully; `transpile_component_with_options(&bytes, EmitOptions::default())` returns `Ok(...)` where previously it returned `Err("failed to compute topological emission order — cyclic dependency ... placed 2 of 7 nodes")`.

## §3. Public / internal API surface after C8-emit-fixup

**Public library API — UNCHANGED.** `transpile_component_with_options`, `EmitOptions`, CLI flags: all byte-identical signatures.

**Internal API — additive-only (single documentation change):**
- `extract_instance_indices(js: &str) -> Vec<u32>` at `src/emit/transpile.rs:4983`: signature UNCHANGED; body extended by ~8 LoC with a fixed-prefix lookback skip; doc comment expanded with rationale.
- Every other function signature UNCHANGED. `emit_async_intrinsic_dispatch`, `compute_ci_predecessors`, `topological_reorder_emission`, `resolve_core_func_ref`, `resolve_core_memory_ref`, `resolve_core_table_ref`, `resolve_core_global_ref`, `emit_scope_primary_registry` — zero changes.

**Runtime API surface (marshal.rs) — UNCHANGED.** Zero prelude edits. Fence #C8-2 (from C8's landing) HELD forward.

## §4. Step 1 — Extend `extract_instance_indices` with fixed-prefix lookback skip

**File:** `src/emit/transpile.rs`
**Anchor:** `extract_instance_indices` at `src/emit/transpile.rs:4983-5011`.

**Diff sketch:**
```rust
/// Parse `_instances[<N>]` occurrences out of a resolved JS
/// expression. Used by `compute_ci_predecessors` — the resolver
/// returns strings, and every embedded `_instances[N]` is a real
/// dependency the emitted code will read at runtime.
///
/// # Phase C C8-emit-fixup — late-bound intrinsic-dispatch skip
///
/// One emit site — `emit_async_intrinsic_dispatch` at
/// `src/emit/transpile.rs:6635` — produces a closure whose body
/// reads `_lookupScheduler(_schedulers, _instances[G])` at CALL
/// time (after `instantiate()` has populated every instance slot).
/// Reporting `G` as a predecessor at closure-DEFINITION time
/// creates a spurious edge from the FromExports bag containing
/// the closure back to the primary core-instance the bag feeds
/// INTO, producing a 2-cycle that panics
/// `topological_reorder_emission` at
/// `src/emit/transpile.rs:3557-3563` with "cyclic dependency in
/// core-instance graph — placed 2 of 7 nodes". See
/// `docs/design-async-phase-c8-emit-fixup.md` §Q1.
///
/// The skip is a fixed-prefix lookback: any `_instances[N]` match
/// immediately preceded by the literal
/// `_lookupScheduler(_schedulers, ` is a late-bound intrinsic
/// dispatch and is NOT a real topological predecessor. The
/// prefix is unique to `emit_async_intrinsic_dispatch` and its
/// `#[cfg(test)]` shims; no other emitter in the codebase
/// generates it (audit: §Q2).
fn extract_instance_indices(js: &str) -> Vec<u32> {
    const PAT: &str = "_instances[";
    // Phase C C8-emit-fixup — fixed lookback prefix for the ONE
    // late-bound emit site. See doc comment above and §Q3.
    const LATE_BOUND_PREFIX: &str = "_lookupScheduler(_schedulers, ";
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(off) = js[cursor..].find(PAT) {
        let start = cursor + off + PAT.len();
        let rest = &js[start..];
        // Reject `_hostResources[` etc. by requiring the char before
        // the `_` to not be an identifier char. That prevents
        // accidentally matching `some_instances[...]`.
        let prev = js[..cursor + off].chars().last();
        if let Some(c) = prev {
            if c.is_alphanumeric() || c == '_' {
                cursor = start;
                continue;
            }
        }
        // Phase C C8-emit-fixup — skip late-bound intrinsic dispatch.
        // Look back for the fixed prefix `_lookupScheduler(_schedulers, `
        // ending exactly at the start of `_instances[`. This is the
        // ONE lexical shape that produces a spurious dep (see §Q1).
        let match_start = cursor + off;
        if match_start >= LATE_BOUND_PREFIX.len() {
            let lookback = &js[match_start - LATE_BOUND_PREFIX.len()..match_start];
            if lookback == LATE_BOUND_PREFIX {
                // Advance past the closing `]` without reporting.
                if let Some(e) = rest.find(']') {
                    cursor = start + e + 1;
                } else {
                    break;
                }
                continue;
            }
        }
        let end = rest.find(']');
        if let Some(e) = end {
            if let Ok(n) = rest[..e].trim().parse::<u32>() {
                out.push(n);
            }
            cursor = start + e + 1;
        } else {
            break;
        }
    }
    out
}
```

**Rationale for the exact prefix `_lookupScheduler(_schedulers, ` (with trailing comma-space):** the emitter at `src/emit/transpile.rs:6643` formats:
```rust
"(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)"
```
The 28 characters `_lookupScheduler(_schedulers, ` (including the comma and space) immediately precede `_instances[`. No other emitter in the codebase produces this substring — confirmed by:
```
rg -n '_lookupScheduler\(_schedulers, ' src/emit/     # → 5 hits: 3 emitters + 2 doc comments
rg -n '_lookupScheduler\(_schedulers, ' src/marshal.rs # → 2 hits: prelude comment + helper doc; neither is code
```
The prefix's uniqueness is a structural invariant enforced by the `_lookupScheduler` function name (Fence #1 in C6j §1: `_makeScheduler` factory unchanged; `_lookupScheduler` is its C6a companion).

**Rationale for the lookback bounds check `if match_start >= LATE_BOUND_PREFIX.len()`:** guards against arithmetic underflow when `_instances[` appears within the first 28 chars of the input string (e.g., an isolated bag entry that starts with `_instances[3][name]` and has no preceding context). Under the guard, such shapes fall through to the existing report-as-predecessor path, preserving Fence #EF-6.

**Rationale for the `char before is not identifier` guard being preserved BEFORE the lookback:** the existing guard at lines 4994-4999 rejects `some_instances[...]` etc. by requiring the char BEFORE `_` to not be `[a-zA-Z0-9_]`. That guard remains the first line of defense; the lookback runs after it, adding the intrinsic-closure skip as a second-line filter. Preserving the ordering means the intrinsic-closure check runs ONLY on matches that already passed the identifier-boundary check — no correctness regression for any pre-existing edge case.

**LoC estimate:** +25 / -0 in `src/emit/transpile.rs` (13 doc-comment lines, 1 constant, 11 body lines including the guard + advance).

**cargo check:** green.

**cargo test rubric:** every existing snapshot test stays green (Fence #EF-3 — no emit output changes); every prior Layer-1 test stays green (Fence #EF-5 — the intrinsic dispatch closure emit is byte-identical); the new Layer-1 tests in Step 2 (§5) refute regression.

**Commit subject:** `feat(async-c8-emit-fixup): Step 1 — extract_instance_indices skips late-bound _lookupScheduler(_schedulers, _instances[G]) references`

## §5. Step 2 — Layer-1 tests locking the scanner behavior + transpile success

**File:** `src/emit/mod.rs` (Layer-1 unit tests on the scanner) + `tests/roundtrip.rs` (Layer-1 integration test on fixture 45-runtime transpile success).

**Scanner unit tests — `src/emit/mod.rs` (end of the `p3_c6b_*` block, adjacent to `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback`):**

```rust
    /// Phase C C8-emit-fixup Test 1 — the scanner skips the ONE
    /// lexical shape emitted by `emit_async_intrinsic_dispatch`
    /// (late-bound `_lookupScheduler(_schedulers, _instances[G])`).
    /// This closure body reads the scheduler map at CALL time — the
    /// `_instances[G]` reference is NOT a topological predecessor
    /// and reporting it as one produces the 2-cycle that panicked
    /// `topological_reorder_emission` on fixture 45-runtime. Refutes:
    ///  * regression that reports intrinsic-closure `_instances[G]`
    ///    as a real predecessor.
    #[test]
    fn p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure() {
        let s = "(_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn(...args)";
        assert!(
            crate::emit::transpile::extract_instance_indices_for_test(s).is_empty(),
            "late-bound _lookupScheduler(_schedulers, _instances[G]) MUST be skipped — got {:?}",
            crate::emit::transpile::extract_instance_indices_for_test(s),
        );
    }

    /// Phase C C8-emit-fixup Test 2 — the scanner REPORTS every
    /// other `_instances[G]` occurrence as a predecessor. Eager
    /// references (aliases, memory/table/global exports) MUST
    /// continue to flow through unchanged. Refutes:
    ///  * over-broad skip that would silently drop real deps and
    ///    cause `_instances[N] is undefined` at emitted-JS runtime.
    #[test]
    fn p3_c8_extract_instance_indices_reports_eager_alias_references() {
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test("_instances[3][\"produce\"]"),
            vec![3],
            "eager alias `_instances[G][name]` MUST be reported"
        );
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test("_instances[7].memory"),
            vec![7],
            "eager memory export `_instances[G].memory` MUST be reported"
        );
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test(
                "_instances[2][\"cabi_realloc\"] || _instances[2].cabi_realloc || _instances[2].realloc"
            ),
            vec![2, 2, 2],
            "eager realloc export chain MUST be reported for each occurrence"
        );
    }

    /// Phase C C8-emit-fixup Test 3 — mixed input: an eager
    /// alias reference AND a late-bound intrinsic dispatch in the
    /// same expression. Only the eager ref is reported. Refutes:
    ///  * skip that runs greedily and drops the eager ref adjacent
    ///    to the intrinsic closure.
    #[test]
    fn p3_c8_extract_instance_indices_mixed_eager_and_late_bound() {
        let s = "_bag[\"foo\"] = _instances[5][\"bar\"]; \
                 _bag[\"[task-return]\"] = (_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn;";
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test(s),
            vec![5],
            "eager `_instances[5]` reported; late-bound `_instances[3]` skipped"
        );
    }
```

The tests call `crate::emit::transpile::extract_instance_indices_for_test` — a new `#[cfg(test)] pub(crate)` shim that forwards to the private `extract_instance_indices`, mirroring the `emit_async_intrinsic_dispatch_task_return_for_test` shim pattern at `src/emit/transpile.rs:6328`. Add the shim immediately after `extract_instance_indices` at `src/emit/transpile.rs:~5011`:

```rust
/// Phase C C8-emit-fixup — expose `extract_instance_indices` for
/// Layer-1 shape tests without exposing the private function to
/// the public API surface. Mirrors the
/// `emit_async_intrinsic_dispatch_task_return_for_test` shim
/// pattern at `src/emit/transpile.rs:6328`.
#[cfg(test)]
pub(crate) fn extract_instance_indices_for_test(js: &str) -> Vec<u32> {
    extract_instance_indices(js)
}
```

**Integration test — `tests/roundtrip.rs` (add ALONGSIDE the existing `#[ignore]`d `composed_async_scalar_u32_round_trip`):**

```rust
/// Phase C C8-emit-fixup — asserts that fixture 45-runtime
/// TRANSPILES successfully. Independent of C8-wat-fixup:
/// transpile is a pure Rust operation; success proves the
/// spurious-self-dep bug is fixed without needing Node or the
/// WAT canon-intrinsic memory binding to be correct.
///
/// This test is NOT `#[ignore]`. It runs on every `cargo test`
/// and prevents regression of the topological ordering pass.
/// Un-ignoring `composed_async_scalar_u32_round_trip` waits for
/// C8-wat-fixup (see §11 POST-VERIFY OUTCOME on that arc's design).
#[test]
fn composed_async_scalar_u32_transpile_ok() {
    let wasm_path = manifest_dir().join("tests/fixtures/wasm/45-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 45-runtime .wasm missing at {} (regenerate via \
             `wasm-tools parse tests/fixtures/wat/45-runtime.wat -o {}`)",
            wasm_path.display(),
            wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 45-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(
        result.is_ok(),
        "fixture 45-runtime transpile MUST succeed \
         (C8-emit-fixup precondition; see design §Q1). Got Err: {:?}",
        result.err(),
    );
    // Sanity guardrails on the emitted JS — refute a silent
    // regression that would strip the _bridgeEndpoint call site or
    // scheduler-per-instance registration. Same shape as the (still-
    // #[ignore]d) round-trip test's guardrails.
    let js = result.unwrap();
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 45-runtime bindings must contain a _bridgeEndpoint call site \
         (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers"
    );
}
```

**Rationale for the transpile-only assertion (not round-trip):** proving `transpile_component_with_options(...).is_ok()` is a Rust-side deterministic operation that runs on any CI image (no Node dependency, no external binary). It surgically isolates defect #1's fix from defect #2's stability. Under C8-emit-fixup landed alone, this test PASSES; the (still-`#[ignore]`d) round-trip test would advance past transpile but hit defect #2's `ROUNDTRIP_FAIL`. Under C8-wat-fixup landed alone, this test would still FAIL (transpile still panics) — so the arcs are correctly ordered by dependency (either can land first, but round-trip un-ignore waits for BOTH).

**Rationale for keeping the round-trip test `#[ignore]`d in this arc (Fence #EF-7):** un-ignoring in this arc would produce a real CI failure — the WAT bug is orthogonal and not yet fixed. The C8 POST-VERIFY OUTCOME explicitly notes both fixups must land before un-ignore. Add a comment update at `tests/roundtrip.rs:60-84` noting "C8-emit-fixup landed" but leaving the ignore in place with the remaining blocker (C8-wat-fixup) named:

```rust
// UPDATE post-C8-emit-fixup: transpile now succeeds (defect #1
// fixed via extract_instance_indices skip). Remaining blocker:
// C8-wat-fixup — canon future.write / task.return memory
// bindings retargeted from libc detour to main core memory.
#[test]
#[ignore = "blocked on C8-wat-fixup (canon future.write / task.return \
             bound to libc-detour memory instead of main $prod_mem / \
             $cons_mem). C8-emit-fixup landed. See design §11."]
fn composed_async_scalar_u32_round_trip() { ... }
```

**LoC estimate:** +50 in `src/emit/mod.rs` (three tests + doc comments); +40 in `tests/roundtrip.rs` (new test + updated ignore-reason comment); +8 in `src/emit/transpile.rs` (test shim).

**cargo check:** green.

**cargo test rubric:**
- `cargo test --test snapshots` — every existing snapshot green (Fence #EF-3).
- `cargo test --lib p3_c8_extract_instance_indices` — three new tests pass.
- `cargo test --test roundtrip composed_async_scalar_u32_transpile_ok` — passes (transpile succeeds).
- `cargo test --test roundtrip composed_async_scalar_u32_round_trip` — reports "1 ignored" (Fence #EF-7).
- Every prior `p3_c6b_*` / `p3_c6c_*` / `p3_c6d_*` / `p3_c6e_*` / `p3_c6f_*` / `p3_c6g_*` / `p3_c6h_*` / `p3_c6i_*` / `p3_c6j_*` / `p3_c6k_*` test stays green.

**Commit subject:** `test(async-c8-emit-fixup): Step 2 — Layer-1 scanner skip tests + fixture 45-runtime transpile-ok assertion`

## §6. Test plan

Full test invocation post-C8-emit-fixup:
```
cargo check                                                                # green
cargo test                                                                  # every test green (1 ignored: round-trip)
cargo test --test snapshots                                                 # zero drift across all fixtures (Fence #EF-3)
cargo test --lib p3_c8_extract_instance_indices                             # 3 new tests pass
cargo test --test roundtrip composed_async_scalar_u32_transpile_ok          # passes
cargo test --test roundtrip composed_async_scalar_u32_round_trip            # 1 ignored (Fence #EF-7)
cargo test --lib p3_c6b_transpile_dispatch_shape                            # passes unchanged (Fence #EF-5)
git diff main..HEAD -- src/marshal.rs                                       # empty (Fence #C8-2 / Fence #EF-1)
git diff main..HEAD -- src/emit/js.rs                                       # empty (Fence #EF-1)
git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs                    # empty (Fence #EF-8)
git diff main..HEAD -- tests/expected/                                      # empty (Fence #EF-3)
git diff main..HEAD -- Cargo.toml Cargo.lock                                # empty (Fence #C8-3)
git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l      # ≤ 40 (Fence #EF-2)
```

**Anti-fence verification checklist (for the Verify agent):**
1. **Fixture snapshots byte-identical** — `git status tests/expected/` clean (Fence #EF-3).
2. **Emit output for intrinsic dispatch closure byte-identical** — `git diff main..HEAD -- src/emit/transpile.rs | rg '^-.*_lookupScheduler'` empty (Fence #EF-4).
3. **`p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` passes unchanged** — `cargo test --lib p3_c6b_transpile_dispatch_shape` green (Fence #EF-5).
4. **Scanner reports eager references unchanged** — `p3_c8_extract_instance_indices_reports_eager_alias_references` passes (Fence #EF-6).
5. **Scanner skips late-bound intrinsic** — `p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure` passes (§5 Test 1).
6. **Mixed input handled correctly** — `p3_c8_extract_instance_indices_mixed_eager_and_late_bound` passes (§5 Test 3).
7. **Fixture 45-runtime transpile succeeds** — `composed_async_scalar_u32_transpile_ok` passes.
8. **Round-trip still `#[ignore]`d** — `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 1 (Fence #EF-7).
9. **Marshal.rs untouched** — `git diff main..HEAD -- src/marshal.rs` empty (Fence #EF-1).
10. **Public API untouched** — `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty (Fence #EF-8).
11. **LoC bound respected** — `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 40 (Fence #EF-2).
12. **No new fixture .wasm blobs** — `git status tests/fixtures/` clean (Fence #EF-10).

## §Q1. Option (a) AST-aware scan skip vs. option (b) late-bound `_asyncIntrinsic(<scope_id>)` helper — deeper inspection

**Recommendation: option (a-vi) fixed-prefix lookback. Deeper inspection reinforces the pick — no other emit site produces the substring `_lookupScheduler(_schedulers, ` (audit §Q2); the fixed prefix is a structural invariant not a fragile heuristic.**

**Correctness robustness comparison:**

- **Option (a-vi)** false-positive risk: any FUTURE emit site that generates `_lookupScheduler(_schedulers, _instances[G])` as an eager (not late-bound) reference would be incorrectly skipped. This is a hypothetical concern — no such site exists today, and the `_lookupScheduler` helper's semantics are inherently late-bound (it takes a `Map<instance, Scheduler>` and returns a nullable scheduler; using it eagerly would be a nonsense pattern). If a maintainer added an eager `_lookupScheduler(_schedulers, _instances[G])` reference, that would itself be a bug (they should just read `_instances[G]` directly for eager access).
- **Option (a-vi)** false-negative risk: if a future emit site adds a NEW late-bound `_instances[G]` reference that DOESN'T use `_lookupScheduler`, the scanner would falsely report it as a predecessor. Mitigation: (i) prefer routing new late-bound refs through the same `_lookupScheduler` prefix so the skip applies uniformly; (ii) if a distinct shape is needed, extend the lookback with a second prefix constant.
- **Option (b)** false-positive risk: near-zero. The closure body would emit `_asyncIntrinsic(_schedulersByScope, "<scope_key>")` — no `_instances[G]` substring at all — so the scanner never sees it.
- **Option (b)** false-negative risk: same as (a) for OTHER future late-bound sites; option (b) only fixes the intrinsic-dispatch case.

**Maintenance surface comparison:**

- **Option (a-vi)**: ~25 LoC in one function + one constant + three Layer-1 tests. Documented via extended function doc comment linking back to §Q1/§Q2.
- **Option (b)**: ~40+ LoC across `src/emit/transpile.rs` (wiring + dispatch emit change), `src/marshal.rs` (new `_asyncIntrinsic` helper), `src/emit/mod.rs` (Layer-1 tests rewritten). Plus rebless implications for any Layer-1 test that asserts the exact `_lookupScheduler(_schedulers, _instances[3])` shape.

**Reblessing cost comparison:**

- **Option (a-vi)**: ZERO fixtures rebless (Fence #EF-3). ZERO Layer-1 test rewrites (Fence #EF-5).
- **Option (b)**: ZERO fixtures rebless (no existing snapshot contains the numeric-index dispatch text — audit §Q4). BUT Layer-1 tests `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` (`src/emit/mod.rs:2083-2102`) and any hardcoding of the `_lookupScheduler(_schedulers, _instances[3])` shape in `p3_c6d_*` tests would need rewriting to assert on the new `_asyncIntrinsic(_schedulersByScope, "root")` shape.

**Final pick: option (a-vi)** — minimal blast radius, correctness robustness anchored on a structural invariant (the `_lookupScheduler` helper's inherently late-bound semantics), and zero rebless. Option (b) preserved as `C8-emit-fixup-b` in §Follow-up if a SECOND late-bound emit site later surfaces and the two-site pattern warrants the more comprehensive refactor.

## §Q2. Snapshot rebless matrix

**Answer: ZERO existing snapshot re-blesses under BOTH options. Fixture 45-runtime is transpiled in-memory in `tests/roundtrip.rs` only — never blessed as a snapshot (Fence #C8-4 held forward).**

Under option (a): zero rebless because the emit output text is byte-identical (scanner change only).
Under option (b): zero rebless because no existing snapshot contains the numeric-index text that would drift.

**Compact assertion**: `git status tests/expected/` remains clean throughout the arc.

## §Q3. Test coverage — un-ignore matrix

**Answer: `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` STAYS `#[ignore]` in this arc. Add a companion test `composed_async_scalar_u32_transpile_ok` that asserts `transpile_component_with_options(&fixture_45_runtime_bytes, EmitOptions::default()).is_ok()` — provable independently of C8-wat-fixup.**

**Rationale.** The round-trip test would advance PAST transpile under C8-emit-fixup landed alone (defect #1 fixed), but hit defect #2 (canon intrinsic memory binding on libc detour) and either fail with a Node runtime error or emit `ROUNDTRIP_FAIL expected 42, got 0`. Un-ignoring in this arc would produce a real CI failure — Fence #EF-7 forbids it.

Adding `composed_async_scalar_u32_transpile_ok` as a NEW (non-`#[ignore]`d) test surgically covers defect #1's fix without touching defect #2. The Rust-side `transpile_component_with_options` returns `Result<String>`; asserting `.is_ok()` on fixture 45-runtime is a pure computational check with no external dependency. This test would have FAILED at HEAD (pre-fixup) with `Err("failed to compute topological emission order — cyclic dependency ...")` — refuting a regression in the scanner skip logic.

The un-ignore of `composed_async_scalar_u32_round_trip` transitions from `#[ignore = "blocked on C8-emit-fixup + C8-wat-fixup"]` to `#[ignore = "blocked on C8-wat-fixup. C8-emit-fixup landed."]` in this arc; the actual removal of `#[ignore]` waits for whichever of the two arcs lands SECOND. (C8-wat-fixup's design will symmetrically transition the ignore reason and, when both are landed, remove `#[ignore]` entirely.)

## §Q4. Baseline for `extract_instance_indices` — signature, walk, existing skip logic

**Answer: current signature `fn extract_instance_indices(js: &str) -> Vec<u32>` (`src/emit/transpile.rs:4983-5011`). Body walks the input linearly with a single cursor, matching the fixed pattern `_instances[`, guarding against identifier-prefix false positives (e.g., `some_instances[`), and parsing a `u32` between `[` and `]`. NO pre-existing skip logic — the fixup extends the guard structure with a second lookback constant.**

Two callers:
- `compute_ci_predecessors` at `src/emit/transpile.rs:4741` — walks entries of a FromExports bag and reports the union of extracted indices as predecessors.
- `maybe_wrap_cross_scope_func` at `src/emit/transpile.rs:4957` — walks an already-resolved expression to decide whether to wrap it in a JS shim (cross-scope wrap if ANY referenced instance lives in a different scope).

The lookback skip is safe for BOTH callers: `maybe_wrap_cross_scope_func` uses the extracted indices to test scope membership; skipping a late-bound intrinsic-dispatch closure's `_instances[G]` reference correctly identifies it as SAME-scope (the closure's scheduler resolution happens against the bag's own primary CI, which is in-scope). No cross-scope wrap regression.

## §Q5. Pre-existing latent bugs — audit of other emit sites for substring-scanning false positives

**Answer: NONE. Exhaustive audit of `format!("_instances[..." | "\"_instances[")` emitters in `src/emit/transpile.rs` (§Q2) confirms that every other `_instances[G]` emission is an eager reference. The intrinsic-dispatch closure is the ONLY late-bound `_instances[G]` producer.**

**Sub-lesson: what future emit sites should watch for.** ANY new emit site that produces a `_instances[G]` reference inside a closure body whose invocation is deferred until AFTER `instantiate()` completes has the same class of bug. Mitigation strategy: (i) route through `_lookupScheduler(_schedulers, _instances[G])` where possible so the C8-emit-fixup skip applies uniformly; (ii) if a distinct late-bound shape is needed, extend `extract_instance_indices`'s lookback with a second prefix constant AND add a Layer-1 assertion in the `p3_c8_*` block; (iii) if the second-emitter pattern becomes common, promote to option (b) (`C8-emit-fixup-b`) — route all late-bound `_instances[G]` through a scope-key indirection helper and drop the `_instances[G]` substring from every closure body.

**Sub-lesson: audit-gate should be extended.** The C8 §Q6 audit enumerated six latent RUNTIME bugs C8 might surface at EXECUTION; it did NOT enumerate transpile-time cyclic-dependency false positives from substring scanning. Future arcs verifying end-to-end pipelines should extend audit-gate Q-block templates to include TRANSPILE-TIME failure classes (topological, dependency-inversion, substring false positives) alongside runtime ones. This §Q5 documents the class so a future audit can flag it early.

## §7. Risks

**R1. Fixed prefix drift.** If a future refactor renames `_lookupScheduler` (e.g., to `_findScheduler`) or reorders args (e.g., `_lookupScheduler(instance, _schedulers)`), the lookback constant becomes stale and the fix silently regresses (scanner would again false-positive on the changed closure body, and the topo pass would panic on any real WAT importing async intrinsics — but no existing checked-in fixture triggers this, so the regression would only surface on the round-trip test). **Mitigation**: (i) Layer-1 test `p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure` uses the EXACT string the emitter produces (both cite `_lookupScheduler(_schedulers, _instances[3])` verbatim); any rename to the emitter without a matching rename to the scanner constant would fail this test at first `cargo test`. (ii) Extend the emitter's doc comment at `src/emit/transpile.rs:6635-6634` with a note: "The literal prefix `_lookupScheduler(_schedulers, ` is load-bearing for `extract_instance_indices`'s skip logic — see `docs/design-async-phase-c8-emit-fixup.md` §Q1."

**R2. Cross-scope trampoline masking.** A cross-scope trampoline in a from-exports bag emitted by `emit_cross_scope_trampoline` (whose body may reference `_scopeMem[key]` and `_instances[G]` in its trampoline preamble) IS an eager reference — the trampoline is invoked directly, not deferred. **Mitigation**: the trampoline emission does NOT use the `_lookupScheduler(_schedulers, ` prefix (cross-scope trampolines use `_scopeMem[key]` and `_scopeRealloc[key]` maps, not the scheduler map). Confirmed by grep audit in §Q2. If a future arc introduces a hybrid trampoline that DOES route through `_lookupScheduler`, it would need an eager-context marker; add a distinct prefix constant then.

**R3. Late-bound emit-site proliferation.** If a future arc adds a second late-bound `_instances[G]` producer (e.g., a lazy resource-table registration closure), a naive extension of the skip logic (adding another prefix constant) would grow the scanner into a mini-lexer over time. **Mitigation**: promote to option (b) (`C8-emit-fixup-b`) — route ALL late-bound `_instances[G]` through a scope-key indirection helper. Documented as `Follow-up` § in this design.

**R4. LoC bound overrun.** The 40-LoC bound at Fence #EF-2 is tight; ~25 LoC for the scanner extension (13 doc + 1 const + 11 body) leaves 15 LoC of headroom. If the doc comment grows or the shim function bloats, the bound could tighten. **Mitigation**: split the doc comment to a separate module-level block if it grows > 15 lines; keep the shim at 3 lines total.

**R5. Round-trip un-ignore ordering mistake.** If a maintainer sees the transpile-ok test passing and decides to also un-ignore the round-trip test in this arc (thinking "both should pass now"), they'd hit the C8-wat-fixup blocker and produce a real CI failure. **Mitigation**: the ignore-reason string at `tests/roundtrip.rs:86-89` is updated to name only C8-wat-fixup post-this-arc; a Verify-agent assertion in Fence #EF-7 (`rg '^#\[ignore' tests/roundtrip.rs` returns 1) catches accidental un-ignore.

**R6. Test-shim proliferation.** Adding `extract_instance_indices_for_test` introduces another `#[cfg(test)] pub(crate)` shim in the transpile module. The module has ~7 such shims already (audit: `rg -n '#\[cfg\(test\)\]' src/emit/transpile.rs`); one more is bounded. **Mitigation**: none needed; matches existing pattern.

## §Follow-up (post-C8-emit-fixup — separate tickets)

- **C8-emit-fixup-b — late-bound `_asyncIntrinsic(_schedulersByScope, "<scope_key>")` refactor.** If a SECOND late-bound `_instances[G]` emit site surfaces (from a future arc introducing lazy resource dispatch, promise-based intrinsics, or another scheduler-map-key pattern), promote to option (b): route all late-bound `_instances[G]` through a scope-key indirection helper, eliminating the substring-scanning class of bugs entirely. Scope: ~40 LoC across `src/emit/transpile.rs` (dispatch emit + `_schedulersByScope.set(...)` wiring at L5475) + `src/marshal.rs` (new `_asyncIntrinsic(map, key)` helper) + `src/emit/mod.rs` (Layer-1 test rewrites). Requires reblessing every future async fixture that captures the dispatch text.

- **C8-wat-fixup — retarget canon `future.write` / `task.return` memory bindings in `tests/fixtures/wat/45-runtime.wat`.** Sibling arc in flight.

- **C8-stacking-a — add fixture 46-runtime and 47-runtime.** Once round-trip is green for fixture 45-runtime, add functional runtime WAT variants of fixtures 46 (POD-aggregate 8-byte payload) and 47 (POD-aggregate 12-byte payload) to prove the `_copyBytes` cross-memory fallback path for POD payloads at 8 and 12 bytes. Each fixture ~150 LoC WAT + ~3 KB .wasm + one new Rust test in `tests/roundtrip.rs`.

- **C8-stacking-b — add fixture `48-composed-async-string-runtime`.** Prove the `copyCross` → `_copyString` cross-memory pointer-payload path executes end-to-end (planned runtime variant of `48-composed-async-string`; does not yet exist on disk). String body allocated via `dstRealloc`, transferred cross-memory, and reconstructed on the reader side.

- **C8b — wasmtime reference-host cross-check.** Shell to `wasmtime run --invoke` as reference host; byte-compare observed outputs against Node-driven ones. Verifies the Node harness's fidelity against a reference component-model runtime.

- **Audit-gate template extension — transpile-time failure classes.** Extend the audit-gate Q-block template used by future arcs to include transpile-time failure classes (topological ordering, dependency inversion, substring false positives, cyclic dependencies) alongside runtime ones. The C8 arc's §Q6 enumerated six runtime failure classes but missed the transpile-time class this arc's defect #1 exemplifies.

## §11. POST-VERIFY OUTCOME

C8-emit-fixup landed clean across two commits (`02bf46a`..`e1a509e`) atop the design commit (`7353e17`). Verify verdict: `clean`. All three new p3_c8_* Layer-1 scanner tests pass; the new (non-`#[ignore]`d) `composed_async_scalar_u32_transpile_ok` integration test asserts fixture 45-runtime transpiles successfully — proving Defect #1 fixed independently of Defect #2. Full cargo test green: 103 lib + 29 asyncify + 3 canon_options + 4 walker + 6 jspi + 3 prepare_asyncify + 10 resource_table + 64 snapshots + 53 transpile + 27 wiring_reverse_lookup, with 1 ignored (round-trip test still blocked on C8-wat-fixup per Fence #EF-7). Full cargo test --features asyncify also green: 65 snapshots + all asyncify integration binaries. Fences #EF-1/#EF-3/#EF-4/#EF-5/#EF-6/#EF-7/#EF-8/#EF-9/#EF-10 all held.

Verify agent surfaced TWO design-precision deltas (both documentation-only, zero correctness impact) that this fixup reconciles. No code, no test, no fixture altered.

### Reconciliation #1: Fence #EF-2 LoC bound overshoot (52 vs ≤40)

**Design claim:** Fence #EF-2 declared `src/emit/transpile.rs` diff ≤ 40 LoC.

**Reality:** actual `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` == 52 — a 12-line overshoot (30%). Breakdown: ~22 doc-comment lines + ~10 `#[cfg(test)] pub(crate) extract_instance_indices_for_test` shim + ~16 body lines (scanner change + guard + advance). The design's own §4 verbatim diff sketch is itself LARGER than Fence #EF-2's stated bound — the fence's ≤40 estimate did not sum against §4's verbatim.

**Correction:** the impl agent correctly followed §4's verbatim sketch. The fence text was aspirational; the code the design body specifies naturally requires ~52 delta lines when landed with full docstring + test shim. Restated Fence #EF-2 to ≤60 LoC with itemized sub-bounds:
  * Scanner body extension: ≤20 LoC (fixed-prefix lookback + bounds guard + advance).
  * Doc-comment expansion: ≤25 LoC (§Q1/§Q2 cross-refs + late-bound rationale).
  * `#[cfg(test)] pub(crate)` shim: ≤10 LoC (matches `emit_async_intrinsic_dispatch_task_return_for_test` pattern at transpile.rs:6328).
  * Total ≤55 LoC (buffer: ≤60 with 5 LoC headroom for future refinement).

The overshoot ratio is 52/40 = 1.3x — well within the C-series discipline's 3x-flag threshold. Not a defect; a design-fence precision issue.

**Sub-lesson (extends C6h §11 Fence #6 correction pattern):** fence LoC bounds should be computed by summing the verbatim step sketches, not estimated independently. Future arcs should verify `sum(step-level LoC sketches) ≤ fence bound` before landing the design doc.

### Reconciliation #2: LATE_BOUND_PREFIX character count nit (28 vs actual 30)

**Design claim:** §Q3/§4 and the task-prompt scope-note both describe the LATE_BOUND_PREFIX literal `_lookupScheduler(_schedulers, ` as 28 characters.

**Reality:** the literal is actually 30 characters. Breakdown: `_lookupScheduler` (16) + `(` (1) + `_schedulers` (11) + `,` (1) + ` ` (1) = 30. The design's 28-char count was off by 2.

**Impact assessment:** zero correctness impact. The code uses `LATE_BOUND_PREFIX.len()` for the bounds check (`if match_start >= LATE_BOUND_PREFIX.len()`) — the constant's actual length is queried at compile time, not the design's asserted length. Only the design/prose reference is slightly wrong.

**Correction:** documented here; future arcs referencing the same literal should use 30. Layer-1 tests (§5 Test 1 - `p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure`) assert on the FULL literal shape (`"(_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn(...args)"`) — any future change to the emitter's format string breaks the test at first `cargo test`, so the exact character count is enforceable at test time even without a documented number.

**Sub-lesson:** design docs quoting character counts of load-bearing string literals should be avoided; the code's `.len()` call is authoritative. Reference the literal itself by name, not by counted length.

### Post-verify tallies (verified)

- **103 lib** (+3 p3_c8_*) all green.
- **64 snapshots** all green (zero drift — Fence #EF-3 held).
- **65 asyncify snapshots** all green under `--features asyncify`.
- **1 new integration test** (`composed_async_scalar_u32_transpile_ok`) passes.
- **1 test still `#[ignore]`d** (`composed_async_scalar_u32_round_trip`) — updated message names only C8-wat-fixup as remaining blocker (Fence #EF-7 held).
- `src/marshal.rs` UNCHANGED (Fence #EF-1 held).
- Public API + CLI UNCHANGED (Fence #EF-8 held).
- Every commit `02bf46a`..`e1a509e` stays as landed.

### Follow-up arcs (post-C8-emit-fixup — pending explicit user authorization)

Unchanged from design §Follow-up plus:
- **C8-wat-fixup** — sibling arc in flight; whichever lands second removes the `#[ignore]` on `composed_async_scalar_u32_round_trip`.
- **Design-template refresh for LoC-bound computation discipline** — future audit-gate templates should require `sum(step-level LoC sketches) ≤ fence bound`. The Fence #EF-2 overshoot is the second time this class of precision issue surfaces (C6h §11 Fence #6 align typo was the first).
