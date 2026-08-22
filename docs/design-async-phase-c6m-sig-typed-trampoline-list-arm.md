# Phase C C6m — Sig-typed cross-scope trampoline `ListOfHandleStringTuple` return arm adopts the C6l-widened `_copyListOfHandleStringTuple` helper

Scope-focused distilled design for the C6l §Q7 / §Follow-up latent bug: the sig-typed cross-scope trampoline's `ListOfHandleStringTuple` return arm at `src/emit/transpile.rs:9186-9239` still emits ~20 lines of INLINE per-element pointer-copy loop — semantically equivalent to the pre-C6k 6-arg call form of `_copyListOfHandleStringTuple` — instead of invoking the widened 10-arg helper. The pump-path emit at `transpile.rs:6616` was widened C6j→C6k→C6l in lock-step with the helper signature (6→8→10 params), but this second emit site was left behind at every widening because no snapshot fixture reaches it. C6l §Q7 tracked it explicitly: "The sig-typed trampoline at transpile.rs:9077-9130 (ListOfHandleStringTuple return-arm) still emits inline `_readU32 → _writeU32` handle memcpy without `_translateHandle` — the same latent bug C6k noted but didn't fix. C6l does NOT touch this path (same rationale as C6k Q7). Tracked in §Follow-up as C6m." This arc lands the fix: replace the inline loop with a single `_copyListOfHandleStringTuple(...)` call matching the 10-arg widened surface (Option A: `undefined, undefined` for the trailing scope-idx pair — C6l dormant-plumbing pattern), AND author a fixture (`4A-composed-list-handle-string-sync`) whose sig-typed-path snapshot LOCKS the emit shape so any future widening drift is caught at snapshot time. Baseline: `main` at `502c52e` (C6l merge). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6m/`.

## §0. TL;DR (one-paragraph plain-English)

Two emit sites in `src/emit/transpile.rs` produce JS that touches `_copyListOfHandleStringTuple`. The one in the `_bridgeEndpoint` pump path (`transpile.rs:6616`) tracks the helper's 10-arg widened signature correctly. The one in the sig-typed cross-scope trampoline's return-marshaling switch (`transpile.rs:9186-9239` inside `emit_cross_scope_trampoline_body`) has NEVER been a helper call — it emits an inline per-element loop that predates C6k/C6l entirely and does not invoke `_translateHandle`. Because no fixture routes a direct (non-future-wrapped) `list<tuple<own<T>, string>>` return through the sig-typed cross-scope trampoline, the divergence stayed invisible. C6m converts that inline emit to a single call `_copyListOfHandleStringTuple(dstMem, {ret_ptr}, srcMem, {src_ret_area}, srcRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, undefined, undefined)` (Option A per §Q2), and adds fixture `4A-composed-list-handle-string-sync` — a sync sibling of fixture 49 whose `produce` boundary hits the sig-typed extractor and whose snapshot embeds the widened helper call verbatim. Zero `src/marshal.rs` edits; the C6j `_bridgeEndpoint` pump untouched; the C6l Option B trailing scope-idx pass-through stays dormant (both trailing args emitted as `undefined`, helper's `?? handleScopeIdx` restores the emit-baked value at runtime).

## §1. Context — widening history and why one call site drifted

`_copyListOfHandleStringTuple` widened across three arcs:

- **C6j** (commit `620e067`): first landing, 6-arg `(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst)`. Pump-path emit at `transpile.rs:6616` matched. The sig-typed trampoline return arm at `transpile.rs:9186` was authored under Phase 2ℓ.5 (pre-C6j) as an inline per-element loop (memcpy the handle bytes through unchanged, per-element string copy via `srcRealloc`) — it never called the helper.
- **C6k** (commit `d7ab06f`): helper widened to 8 args `(..., handleBorrow, handleScopeIdx)` and body gained `_translateHandle(handleScopeIdx, handleScopeIdx, ...)` per-element. Pump-path emit at `transpile.rs:6616` widened in lock-step (commit `03800a1`). Sig-typed arm at `transpile.rs:9186` untouched — remained inline. C6k §Q7 flagged this as a "latent bug in the sig-typed trampoline path" but did not fix.
- **C6l** (commit `d559ebb` + `8cff7b7`): helper widened to 10 args `(..., srcScopeIdx, dstScopeIdx)` with `?? handleScopeIdx` fallback. Pump-path emit widened its closure sig from 6→8 args AND appended `, srcScopeIdx, dstScopeIdx` to the helper call (fixture 49 snapshot drift on ONE line). Sig-typed arm at `transpile.rs:9186` untouched — remained inline. C6l §Q7 re-flagged, deferred to C6m.

The pattern is uniform: at every widening the pump-path emit is updated (its closure runs at every rendezvous in the runtime, so any signature mismatch breaks fixture 49 immediately) while the sig-typed inline arm has no exercising fixture, so its drift accumulates silently. C6m breaks the cycle by (a) closing the divergence with the minimal Option A patch (`undefined, undefined` for the trailing pair — preserves the C6l dormant-plumbing contract) and (b) authoring the missing fixture so future widenings are caught by snapshot diff.

The two call sites, verbatim as they stand in the C6l-merged tree:

- Pump path (`transpile.rs:6616`, format-string with `{...}` placeholders):
  ```
  _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, srcScopeIdx, dstScopeIdx)
  ```
- Sig-typed trampoline return arm (`transpile.rs:9186-9239`, INLINE loop — no helper call):
  ```
  {{ const _p = _readU32(dstMem, {ret_ptr}); const _l = _readU32(dstMem, ({ret_ptr}) + 4); const _elemBytes = (_l | 0) * 12; const _dp = (_elemBytes === 0) ? 0 : srcRealloc(0, 0, 4, _elemBytes); for (let _i = 0; _i < (_l | 0); _i++) {{ const _srcElem = _p + _i * 12; const _dstElem = _dp + _i * 12; const _hIn = _readU32(dstMem, _srcElem + {h_off}); const _sPtr = _readU32(dstMem, _srcElem + {s_ptr_off}); const _sLen = _readU32(dstMem, _srcElem + {s_len_off}); const _dsp = (_sLen | 0) === 0 ? 0 : srcRealloc(0, 0, 1, _sLen); if ((_sLen | 0) > 0) _copyBytes(dstMem, _sPtr, srcMem, _dsp, _sLen); _writeU32(srcMem, _dstElem + {h_off}, _hIn); _writeU32(srcMem, _dstElem + {s_ptr_off}, _dsp); _writeU32(srcMem, _dstElem + {s_len_off}, _sLen); }} _writeU32(srcMem, {src_ret_area}, _dp); _writeU32(srcMem, ({src_ret_area}) + 4, _l); }}
  ```

Note the semantic gap: the inline arm writes `_hIn` through verbatim (`_writeU32(srcMem, _dstElem + {h_off}, _hIn)`) — no `_translateHandle`, no scope-index awareness. Under wac-plug's shared-table lane this is BENIGN (handle numbers alias across memories via the fallback scan the C6k design added to `_translateHandle`), but semantically it's the pre-C6k contract and any non-wac-plug topology would silently produce mismatched handle numbers.

**Why the divergence lay dormant.** The sig-typed extractor (`extract_boundary_sigs_all_scopes`) computes `WitPrimType::ListOfHandleStringTuple` only when a nested-import's declared return matches `list<tuple<Handle, String>>` or `list<tuple<String, Handle>>` AND the outer world does NOT re-expose the same function under a world-visible ns#name (`lookup_wit_func_by_boundary_name` misses). Fixture 49 exports `do-work` but its `produce` cross-scope trampoline uses the SIG-typed extractor (matches boundary-sig criterion) — however its return is `future<list<tuple<own<T>, string>>>`, which resolves to `Endpoint { FutureReadable, payload_prim: ListOfHandleStringTuple }`. The trampoline body dispatches on the outer `Endpoint` variant, routing through `_bridgeEndpoint(...)` (the pump path). The direct `ListOfHandleStringTuple` arm is bypassed. Fixture 45 (return: `future<u32>`) hits the Endpoint arm with a scalar payload. Fixtures 46/47/48/49-*/A0-A2 all wrap their compound returns in `future<...>` or return scalars. So the ListOfHandleStringTuple direct-return arm has never fired end-to-end.

## §2. Scope

**In-scope:**
1. `src/emit/transpile.rs:9186-9239` (`WitPrimType::ListOfHandleStringTuple` arm inside `emit_cross_scope_trampoline_body`): unbind the two `_`-prefixed pattern fields (`handle_borrow`, `handle_resource_scope_idx`), replace the inline `writeln!(...)` loop with a single-line `_copyListOfHandleStringTuple(...)` call using the widened 10-arg surface. Trailing scope-idx pair emitted as `undefined, undefined` (Option A per §Q2).
2. `tests/fixtures/wat/4A-composed-list-handle-string-sync.wat` (new): sync sibling of fixture 49; producer exports `produce: func() -> list<tuple<own<T>, string>>` (no `async`, no `future`), consumer canon-lowers it (no `async` option) and re-exports as `do-work`. Outer root exports ONLY `do-work` so `produce` misses the ctx lookup and the sig-typed extractor claims the boundary.
3. `tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm` (new): one-shot regeneration via `wasm-tools parse`.
4. `tests/expected/4A-composed-list-handle-string-sync/root.mjs` (new): blessed post-fix snapshot; test-invocation entry added to `tests/snapshots.rs`.
5. `src/emit/mod.rs` unit tests (new `p3_c6m_*` block): two Layer-1 tests locking the emit shape (positive on the new fixture, negative regression on fixture 49).

**Out-of-scope (see §6 non-goals):**
- Any `src/marshal.rs` edit (the widened helper stays byte-identical).
- Any change to the C6j `_bridgeEndpoint` runtime helper (pump path already correct).
- Activating C6l Option B trailing scope-idx pass-through in the sig-typed arm (both trailing args stay `undefined`).
- Un-ignoring any currently `#[ignore]`'d test (round-trip / asyncify / any other).
- Widening the ctx-typed trampoline body (`emit_cross_scope_trampoline_body_ctx`) — that path delegates to `js.rs` generic lift/lower and never had a dedicated `ListOfHandleStringTuple` arm; its behavior is orthogonal to this arc.

## §3. Fences (numbered — referenced by later steps)

**#M-1. Zero `src/marshal.rs` edits.** The widened 10-arg `_copyListOfHandleStringTuple` at `src/marshal.rs:339` stays byte-identical. Tripwire: `git diff main..HEAD -- src/marshal.rs | wc -l` == 0.

**#M-2. Pump path emit UNCHANGED.** The `WitPrimType::ListOfHandleStringTuple` arm inside `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6609-6618` stays byte-identical. Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | rg '^[+-]\s+_copyListOfHandleStringTuple' | wc -l` == 1 (ONLY the new sig-typed-arm helper call, on the `+` side; the pump-path line at 6616 is unchanged). Complementary: `git diff main..HEAD -- src/emit/transpile.rs | rg -c 'element_descriptor_pair_for_prim'` == 0 (the pump-path function's body is not touched).

**#M-3. Emit change confined to the sig-typed return-marshaling `ListOfHandleStringTuple` arm.** Exactly ONE region of `src/emit/transpile.rs` changes — the arm at lines 9186-9239 (pre-fix bounds), which becomes ~10 lines post-fix (pattern unbind + comment update + single-line helper call). Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | rg -c '^[+-]' | awk '{print}'` yields ≤ 40 lines (comment rewrite + arm body swap). No other regions of transpile.rs touched.

**#M-4. New fixture's snapshot is blessed at commit time.** `tests/expected/4A-composed-list-handle-string-sync/root.mjs` is authored fresh via `BLESS=1 cargo test --test snapshots composed_list_handle_string_sync` and committed as part of Step 3. Tripwire: `test -f tests/expected/4A-composed-list-handle-string-sync/root.mjs && wc -l tests/expected/4A-composed-list-handle-string-sync/root.mjs` returns a positive line count.

**#M-5. Fixture 49-composed-async-list-handle-string snapshot BYTE-IDENTICAL.** The pump-path emit is unchanged (Fence #M-2) and fixture 49's return goes through the Endpoint arm (never the direct ListOfHandleStringTuple return arm). `tests/expected/49-composed-async-list-handle-string/root.mjs` stays byte-identical. Tripwire: `git diff main..HEAD -- tests/expected/49-composed-async-list-handle-string/ | wc -l` == 0.

**#M-6. Every OTHER existing fixture snapshot byte-identical.** No prelude changes (helper unchanged; pump unchanged; Scheduler class unchanged), no unrelated emit paths touched. Tripwire: `git diff main..HEAD --name-only -- tests/expected/ | rg -v '4A-composed-list-handle-string-sync' | wc -l` == 0.

**#M-7. No `todo!()` / `unimplemented!()` / `panic!()` in production paths.** The new emitted call form is a pure textual substitution; the helper handles all zero-len / empty-body edge cases as it always has (marshal.rs:342). Tripwire: `rg -n 'throw new Error' tests/expected/4A-composed-list-handle-string-sync/root.mjs` returns hits only in shared-prelude helpers, not in the new trampoline arm.

**#M-8. Fixture `.wasm` regeneration is a single deterministic step.** `wasm-tools parse tests/fixtures/wat/4A-composed-list-handle-string-sync.wat -o tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm`; blob checked in; header rebuild-recipe comment present. Tripwire post-regen: `wasm-tools parse ...4A-*.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/4A-*.wasm` returns "identical".

**#M-9. `.d.ts` files unchanged for every fixture.** Neither the new fixture nor any existing fixture gains or loses a `.d.ts` line (the transpile role emits `.mjs` only). Tripwire: `git diff main..HEAD -- tests/expected/ | rg -c '\.d\.ts'` == 0.

**#M-10. No un-ignore.** Every `#[ignore]` attribute currently on tests (round-trip, asyncify guards, etc.) stays in place. Tripwire: `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0.

**#M-11. Snapshot invocation set in `tests/snapshots.rs` grows by EXACTLY one line.** One new `#[test] fn composed_list_handle_string_sync() { run_transpile_wasm("4A-composed-list-handle-string-sync", "4A-composed-list-handle-string-sync", Some("root")); }` added alongside the existing `composed_async_*` cluster (line ~137). Tripwire: `git diff main..HEAD -- tests/snapshots.rs | rg -c '^\+' == git diff main..HEAD -- tests/snapshots.rs | rg -c '^-'` + 1 (net one insertion).

**#M-12. `_translateHandle` semantics UNCHANGED.** Helper body at `src/marshal.rs:407-449` is byte-identical. The C6m emit change exercises `_translateHandle` from the sig-typed arm too (via the helper call), but the fallback-scan + shared-table short-circuit at marshal.rs:445 preserves handle identity for wac-plug topologies — semantics identical to fixture 49's pump-path behavior today.

**#M-13. C6l Option B trailing scope-idx pass-through STAYS DORMANT in the sig-typed arm.** Both trailing args emitted as literal `undefined`; the helper's `?? handleScopeIdx` nullish-coalescing fallback restores the emit-baked scope index at runtime. No `srcScopeIdx` / `dstScopeIdx` bindings are introduced in the sig-typed arm's outer trampoline closure. Tripwire: `rg -c 'srcScopeIdx' tests/expected/4A-composed-list-handle-string-sync/root.mjs` matches only the prelude helper's own parameter (== 1) — no emit-time binding at the arm.

## §4. Layer-1 tests

Two new tests in `src/emit/mod.rs` under the existing `#[cfg(test)] mod tests { ... }` block (co-located with `p3_c6l_*` tests):

**1. `p3_c6m_sig_typed_return_list_uses_widened_helper_args`** (positive lock on the new fixture).

Reads `tests/expected/4A-composed-list-handle-string-sync/root.mjs`. Asserts the emitted sig-typed trampoline body's return-marshaling stanza contains the widened 10-arg `_copyListOfHandleStringTuple` call form with `undefined, undefined` for the trailing scope-idx pair. Substring shape:

```
_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, _a<N>, srcRealloc, <bool>, <bool>, <digits>, undefined, undefined)
```

where `<N>` is the src-cursor index of the return-area pointer arg (dependent on the fixture's param count — fixture 4A's `produce()` has zero params so `<N>` == 0 for the sole indirect-return-area slot). Assertion strategy (split-once traversal — no regex, no dev-dep added):

- Locate substring `_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, `.
- Split-once at `, srcRealloc, `; assert the leading token starts with `_a` and the remainder is a decimal integer.
- Split-once at `, undefined, undefined)`; assert the mid-region contains exactly two boolean literals + one decimal integer separated by `, ` (in the order `handle_first, handle_borrow, handle_scope_idx`).
- Negative sub-assertion: `!snap.contains("const _p = _readU32(dstMem,")` in a `Phase 2ℓ.5 list<tuple<handle, string>>` context — refutes any partial-landing where the inline loop is retained alongside the call (double-emit bug).
- Negative sub-assertion: `!snap.contains("_writeU32(srcMem, _dstElem + 0, _hIn)")` and `!snap.contains("_writeU32(srcMem, _dstElem + 8, _hIn)")` — the two pre-C6m verbatim handle memcpy literals must be GONE.

**2. `p3_c6m_pump_path_unchanged`** (negative regression on fixture 49).

Reads `tests/expected/49-composed-async-list-handle-string/root.mjs`. Asserts:
- The pump-path copyCross closure form present verbatim (Fence #21 restated from C6l):
  ```
  copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc,
  ```
- The number of `_copyListOfHandleStringTuple` call-site substrings in fixture 49's snapshot is EXACTLY `snap.matches("_copyListOfHandleStringTuple(").count() == 2` (once in the prelude helper definition, once in the pump-path copyCross closure). Refutes any accidental drift where the sig-typed arm's call form ALSO lands in fixture 49 (which would indicate the fix contaminated the Endpoint-payload path).
- Negative: `!snap.contains(", undefined, undefined)")` — fixture 49's pump path never emits the C6m dormant-fallback trailing pair (its closure forwards live `srcScopeIdx`/`dstScopeIdx` bindings from the pump).

Optional third test (nice-to-have, not required by task): `p3_c6m_sig_typed_arm_still_indirect_return` — sanity-lock that fixture 4A's transpiled JS declares `_dstRetPtr` (indirect return) rather than a direct-return tail. Substring: `const _dstRetPtr = _target(`. This guards against a future `is_indirect_return_type` regression that would route the arm away from the return-marshaling switch.

## §5. Fixture / snapshot impact

**New fixture — `4A-composed-list-handle-string-sync`:**

WAT shape (mirrors fixture 49's topology exactly, with the async surface stripped):

```wat
;; Fixture 4A — composed SYNC list<tuple<own<T>, string>> hand-off between
;; two nested components. Producer exports `produce: func() -> list<tuple
;; <own<T>, string>>`; consumer canon-lowers it and re-exports as
;; `do-work`. The direct (non-future-wrapped) list-of-handle-string-
;; tuple return routes through the sig-typed cross-scope trampoline's
;; `WitPrimType::ListOfHandleStringTuple` return arm at
;; src/emit/transpile.rs:9186 — the C6m fix site. Distinct from fixture
;; 49 (which returns future<list<tuple<own<T>, string>>> and routes
;; through the Endpoint arm + _bridgeEndpoint pump path).
;;
;; The outer root exports ONLY `do-work`. `produce` is NOT world-
;; visible, so `lookup_wit_func_by_boundary_name` misses and the
;; sig-typed extractor claims the boundary from the consumer's import
;; declaration.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/4A-composed-list-handle-string-sync.wat \
;;     -o tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm
(component
  (import "root:iface/host" (instance $host_iface
    (export "T" (type (sub resource)))))
  (alias export $host_iface "T" (type $t))
  (type $tuple_hs_r (tuple (own $t) string))
  (type $list_hs_r  (list $tuple_hs_r))
  (type $produce_ty_r (func (result $list_hs_r)))

  (component $producer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $produce_ty (func (result $list_hs)))
    (core module $prod_mod
      (func $produce (export "produce") (param i32)        ;; indirect return-area ptr
        nop)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"      (core func $produce))
    (alias core export $prod_ci "cabi_realloc" (core func $prod_realloc))
    (alias core export $prod_ci "memory"       (core memory $prod_mem))
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer (with "T" (type $t))))

  (component $consumer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $produce_ty (func (result $list_hs)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))
    ))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (func (import "cons_wire" "produce") (param i32))
      (func $do_work (export "do-work") (param i32)
        nop)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0)
      (memory (export "memory") 1)
    )
    (core func $lowered_produce
      (canon lower (func $import_produce)))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))))
    (alias core export $cons_ci "do-work"      (core func $do_work))
    (alias core export $cons_ci "cabi_realloc" (core func $cons_realloc))
    (alias core export $cons_ci "memory"       (core memory $cons_mem))
    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "T" (type $t))
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work) (func (type $produce_ty_r)))
)
```

Structural notes (align with `docs/design-async-phase-c8-wat-fixup.md` §Q1 discipline):

- SYNC canon lifts do NOT need imported-memory hosting — the `(memory $prod_mem)` option can bind to a self-exported memory declared inside the core module (no ordering constraint like async's canon-alias-before-instantiate). So the simpler self-exported-memory pattern (matching fixture 49) works; no `_mem_host` scaffolding.
- Producer's `$produce` takes an i32 param (the indirect return-area pointer) because `list<tuple<own<T>, string>>` returns via canonical-ABI indirect-return (flat slots > 1). Consumer's `$do_work` mirrors: takes an i32 param, calls `$lowered_produce` (which forwards the ptr), no body needed — this fixture is snapshot-only, not round-trip executable, matching fixtures 45-49-composed's stub-body pattern (documented in `docs/design-async-phase-c8-wat-fixup.md` §Q4).
- `canon lower (func $import_produce)` has NO `async` option — the lowered wrapper produces a sync i32 return via the return-area. This is what makes the boundary a SYNC boundary in the cross-scope wiring.
- Root exports ONLY `do-work` (not `produce`). This is what steers `emit_cross_scope_func_ref` (`transpile.rs:4820-4869`) past `lookup_wit_func_by_boundary_name` into the `boundary_sigs`-driven `emit_cross_scope_trampoline_from_sig` path (`transpile.rs:4852`), which delegates to `emit_cross_scope_trampoline_body` at line 8729 — where the C6m-fixed arm lives.

**Snapshot generation:**
```
wasm-tools parse tests/fixtures/wat/4A-composed-list-handle-string-sync.wat -o tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm
BLESS=1 cargo test --test snapshots composed_list_handle_string_sync
```
Post-bless: `tests/expected/4A-composed-list-handle-string-sync/root.mjs` embeds the widened `_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, _a0, srcRealloc, <bool>, <bool>, <digits>, undefined, undefined)` call verbatim in the cross-scope trampoline for `produce`. This substring is what `p3_c6m_sig_typed_return_list_uses_widened_helper_args` locks.

**Rebless matrix for existing fixtures:** ZERO. The pump-path emit is unchanged; the shared prelude is unchanged; no ctx-typed-body arm is touched. Every fixture in `tests/expected/` outside the new `4A-*` directory keeps its bytes exactly.

## §6. Non-goals

Explicitly out of scope this arc:

1. **`src/marshal.rs`** — zero edits. The 10-arg `_copyListOfHandleStringTuple` helper stays byte-identical. The `_translateHandle` helper stays byte-identical. Every other helper in `marshal.rs` (both async- and sync-side) stays byte-identical. (Fence #M-1.)
2. **`_bridgeEndpoint` runtime pump (marshal.rs:558-666)** — zero edits. The pump-side call sites at `marshal.rs:611-614` and `marshal.rs:634-637` already pass `srcScheduler.scopeIndex, dstScheduler.scopeIndex` correctly under C6l.
3. **Activating C6l Option B trailing scope-idx pass-through in the sig-typed arm** — the emit-time overrides stay `undefined, undefined`. Threading real scope-idx bindings into the sig-typed trampoline outer scope requires reasoning about the src-scope's and dst-scope's `HANDLE_TABLES` slot assignments in a way that only becomes meaningful once a non-wac-plug composition topology exists (per C6l §Q5). That's a future arc (see §10 follow-ups). C6m preserves the dormant surface: the helper's `?? handleScopeIdx` fallback restores the emit-baked value at runtime, giving byte-identical behavior to the C6k contract under all reachable fixtures.
4. **Un-ignoring any test** — the `composed_async_scalar_u32_round_trip` `#[ignore]` (per `docs/design-async-phase-c8-wat-fixup.md §Q6`) stays; asyncify-gated `#[ignore]`s stay; every other `#[ignore]` stays. (Fence #M-10.)
5. **Ctx-typed trampoline body (`emit_cross_scope_trampoline_body_ctx`)** — no changes. That path uses `js::lift_expr_at` / `js::lower_stmt_at` for compound returns and has no dedicated `ListOfHandleStringTuple` arm to reconcile.
6. **`WitPrimType` enum** — no variant additions, no field additions. The `ListOfHandleStringTuple { handle_borrow, handle_resource_scope_idx, handle_first }` variant already carries every value the widened helper call needs.
7. **Emit-role expansion** — C6m does not touch the Consumer or Implementer emit paths (Role::Consumer / Role::Implementer). Fence #4 restated from C6l: sync-only imports byte-identical everywhere; async-only paths also byte-identical everywhere except at the ONE new arm in the transpile role.

## §7. Risks

1. **Fixture 4A's WAT does not compile under wasm-tools 1.254.** Mitigation: the WAT mirrors fixture 49's structure exactly with only the async surface stripped (`async`, `callback`, `future`); every construct used has multiple sibling occurrences in the existing fixture corpus. Verify via `wasm-tools parse tests/fixtures/wat/4A-*.wat -o /tmp/check.wasm && wasm-tools validate --features all /tmp/check.wasm` before Step 3 bless. If unrecognized: try `list $tuple_hs_r` variants, drop the outer type-alias if wasm-tools 1.254 rejects `(type $foo (list $bar))` outside a nested-component context.
2. **Sig-typed extractor doesn't recognize `list<tuple<own<T>, string>>` as `WitPrimType::ListOfHandleStringTuple` from the SYNC boundary declaration.** The extractor path is `extract_boundary_sigs_all_scopes` → `defined_to_prim` → `detect_handle_string_tuple` at `transpile.rs:2385-2413`. This path fires for any Tuple with Handle+String or String+Handle fields regardless of the enclosing function's async-ness — the `detect` step is topology-agnostic. But if the extractor's walker path for a SYNC nested-import differs from the async path (e.g., the async path visits type declarations via one arm and the sync path via another), the extractor might return `WitPrimType::Aggregate` instead. Mitigation: post-Step 2, sanity-print the transpile output for fixture 4A (`cargo run --bin wit-js-bindgen -- transpile tests/fixtures/wasm/4A-*.wasm`) and grep for `_copyListOfHandleStringTuple`; if the string is absent, the extractor missed the shape and the fix falls back to §Follow-up as "extractor gap under sync-boundary path — separate arc." An alternative fixture design (extra check via §10 follow-up): use the SAME async surface as fixture 49 but return `list<tuple<own<T>, string>>` DIRECTLY (unwrapped from `future<...>`) — but `async func() -> list<...>` implies canon-lift-async with a scalar i32 status return, which routes differently and doesn't hit the sig-typed direct-return arm either. Sync is the correct choice.
3. **Sig-typed extractor computes a non-zero `handle_resource_scope_idx` under this fixture's topology.** The `detect_handle_string_tuple` scope-idx computation reflects the consumer's imported-resource ordering (mirrors `wit_ty_to_prim`'s `Handle` arm). Under fixture 4A's topology, `T` is imported at position 0 in the consumer's imports list, so the baked literal will be `0`. The Layer-1 test uses `<digits>` pattern matching to tolerate ANY non-negative integer, so any drift here doesn't break the test — but it's worth noting that the exact literal is topology-dependent.
4. **Snapshot for fixture 4A drifts on the outer scaffolding (scheduler-set init, `_bridgeEndpoint`-carrying prelude) even though its runtime doesn't use async.** The transpile emitter unconditionally emits the async prelude gated only by `async_surface_seen`. Fixture 4A has NO async surface (no `future`, no `stream`, no `async`) so `async_surface_seen == false` and the P3 scheduler prelude is elided. Consequence: the snapshot is SHORT (< 500 lines) compared to fixture 49's ~2000 lines. The pump-path scaffolding (`_bridgeEndpoint`, `_translateHandle`, `_copyListOfHandleStringTuple`) will still be present because they live in the JS_RUNTIME block (marshal.rs top-level, always emitted). The sig-typed trampoline call to `_copyListOfHandleStringTuple` needs the helper defined — verify the helper IS in JS_RUNTIME (marshal.rs:339 confirms it is) and hence emitted for every fixture.

   Verification: `_copyListOfHandleStringTuple`'s source location `src/marshal.rs:339` is in the top-of-file always-emitted block (before the `JS_P3_*` gated blocks). Confirmed by `grep -c 'function _copyListOfHandleStringTuple' tests/expected/*/*.mjs` matching every sync fixture snapshot.
5. **Handle-translation activation in the sig-typed arm changes runtime behavior for a corner-case wac-plug topology.** The pre-C6m inline loop wrote `_hIn` through unchanged (identity). The post-C6m helper call invokes `_translateHandle(srcScopeIdx=undefined ?? handleScopeIdx, dstScopeIdx=undefined ?? handleScopeIdx, ...)` — under wac-plug shared-table, this evaluates to `_translateHandle(N, N, handle, borrow)`, which hits the fallback-scan short-circuit at `marshal.rs:445` (srcTable === dstTable → returns handle unchanged). Runtime behavior is IDENTICAL to pre-C6m for every wac-plug topology (all current fixtures + fixture 4A). Under a hypothetical multi-instance non-wac-plug composition where the scope-idx tables differ, the helper would re-mint via `_rscTableCreate` — the CORRECT semantics per the C6k design, activating a code path that was silently wrong pre-C6m.
6. **Downstream lints or clippy warnings.** Unbinding the two `_`-prefixed pattern fields in the `WitPrimType::ListOfHandleStringTuple` arm may surface an "unused variable" lint if the fields aren't referenced in the new emit. The plan is to reference both — `handle_borrow` (as `{handle_borrow}` in the format string) and `handle_resource_scope_idx` (as `{handle_resource_scope_idx}`). So no unused-warning surface.
7. **Wasm-tools pin drift.** `.tool-versions:17` may pin an older wasm-tools than what regenerates the .wasm. Same concern as `docs/design-async-phase-c8-wat-fixup.md §Risks §1`. Mitigation: document in the Step 3 commit body the wasm-tools version used; the .wasm blob is checked in and byte-frozen so CI verifies via re-parse, not re-generate.

## §8. Sequenced step list (machine-consumable)

**Step 1 — Emit the widened helper call from the sig-typed trampoline `ListOfHandleStringTuple` return arm.**

- File: `src/emit/transpile.rs`.
- Anchor: `emit_cross_scope_trampoline_body` at line 8729; the `WitPrimType::ListOfHandleStringTuple` match arm at line 9186-9239.
- Edit (a): change the pattern destructure at lines 9186-9190 from `handle_borrow: _, handle_resource_scope_idx: _, handle_first` to `handle_borrow, handle_resource_scope_idx, handle_first` (drop the two `_` prefixes).
- Edit (b): replace the two `writeln!(&mut return_stmts, "...")?;` calls at lines 9214-9238 with a single `writeln!(...)` that emits the widened helper call and its explanatory comment. Suggested body:
  ```rust
  writeln!(
      &mut return_stmts,
      "        // Phase C C6m — invoke the C6l-widened `_copyListOfHandleStringTuple` helper (10-arg surface). \
       Trailing `undefined, undefined` for srcScopeIdx/dstScopeIdx keeps C6l's Option B pass-through dormant; \
       the helper's `?? handleScopeIdx` fallback restores the emit-baked scope index at runtime. Under wac-plug \
       shared-table this short-circuits via `_translateHandle`'s fallback scan (marshal.rs:445), preserving handle \
       identity; under a genuine cross-scope re-mint it allocates a fresh dst-scope slot. See \
       docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md §Q2."
  )?;
  writeln!(
      &mut return_stmts,
      "        _copyListOfHandleStringTuple(dstMem, {ret_ptr}, srcMem, {src_ret_area}, srcRealloc, \
       {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, undefined, undefined);"
  )?;
  ```
- Edit (c): DELETE the now-dead `let (h_off, s_ptr_off, s_len_off) = ...;` binding at lines 9209-9213 (the offset trio is entirely folded into the helper's `handleFirst`-branch dispatch).
- Acceptance:
  - `cargo check --all-targets` green.
  - Total diff size for this arm: ≤ ~30 lines added, ~25 lines removed (net shrink).
  - No other arms in `emit_cross_scope_trampoline_body` touched.
  - No changes to `emit_cross_scope_trampoline_body_ctx`, `element_descriptor_pair_for_prim`, or any other function.
- Commit subject: `feat(async-c6m): Step 1 — sig-typed trampoline ListOfHandleStringTuple return arm invokes widened _copyListOfHandleStringTuple helper (10-arg, undefined trailing scope-idx pair)`.

**Step 2 — Author fixture 4A WAT + regenerate WASM + add snapshot invocation.**

- Files:
  - NEW `tests/fixtures/wat/4A-composed-list-handle-string-sync.wat` (~85 LoC, shape per §5).
  - NEW `tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm` (regenerated via `wasm-tools parse`).
  - MODIFIED `tests/snapshots.rs` — one new line `#[test] fn composed_list_handle_string_sync() { run_transpile_wasm("4A-composed-list-handle-string-sync", "4A-composed-list-handle-string-sync", Some("root")); }` inserted after line 137 (alongside the existing `composed_async_*` cluster).
- Sanity checks (all read-only; run manually):
  - `wasm-tools parse tests/fixtures/wat/4A-composed-list-handle-string-sync.wat -o tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm` returns exit 0.
  - `wasm-tools validate --features all tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm` returns exit 0.
  - `cargo test --test snapshots composed_list_handle_string_sync 2>&1 | rg 'expected mjs missing'` — expected, since the snapshot isn't blessed yet.
- Acceptance:
  - WAT compiles + validates under wasm-tools 1.254.
  - `cargo check --tests` green.
  - Snapshot test now runs (and fails with "expected mjs missing" until Step 3 blesses).
- Commit subject: `test(async-c6m): Step 2 — fixture 4A WAT + .wasm exercising sig-typed cross-scope trampoline list<tuple<own T, string>> return`.

**Step 3 — Bless snapshot for fixture 4A.**

- Command: `BLESS=1 cargo test --test snapshots composed_list_handle_string_sync`.
- Files:
  - NEW `tests/expected/4A-composed-list-handle-string-sync/root.mjs` (~400-600 LoC — JS_RUNTIME + emit body, no P3 scheduler prelude since `async_surface_seen == false`).
- Post-bless verification:
  - `git status tests/expected/` shows only `4A-composed-list-handle-string-sync/root.mjs` as new (Fence #M-6 initial check).
  - `git status tests/expected/49-composed-async-list-handle-string/` empty (Fence #M-5).
  - `grep -c '_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem,' tests/expected/4A-composed-list-handle-string-sync/root.mjs` >= 1 (the new sig-typed arm's call site emitted).
  - `grep -c '_copyListOfHandleStringTuple' tests/expected/4A-composed-list-handle-string-sync/root.mjs` == 2 (prelude helper definition + one call site).
  - `grep -c 'const _p = _readU32(dstMem,' tests/expected/4A-composed-list-handle-string-sync/root.mjs` — verify the inline loop is GONE from the arm's context (may still occur in other arms — e.g., `ListOfString`, `ListOfStringStringTuple` — but the specific `// Phase 2ℓ.5 list<tuple<handle, string>>` context precedes the helper call, not the inline loop).
- Acceptance:
  - `cargo test --test snapshots` — 100% green (the new fixture passes; existing fixtures byte-identical).
  - `cargo test --test snapshots 2>&1 | rg -c 'FAIL'` == 0.
- Commit subject: `test(async-c6m): Step 3 — bless fixture 4A snapshot; sig-typed trampoline arm emits _copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, ..., undefined, undefined)`.

**Step 4 — Layer-1 tests.**

- File: `src/emit/mod.rs`, `#[cfg(test)] mod tests { ... }` block. Insert after the `p3_c6l_*` cluster (approx line 3500).
- Tests (per §4):
  1. `p3_c6m_sig_typed_return_list_uses_widened_helper_args` — positive on fixture 4A's snapshot.
  2. `p3_c6m_pump_path_unchanged` — negative regression on fixture 49's snapshot.
- Estimated LoC: +~70 in `src/emit/mod.rs` (2 tests + doc comments).
- Acceptance:
  - Both new tests pass.
  - Every prior test in the block stays green.
  - `cargo test 2>&1 | rg 'test result: ok'` for the emit unit-test module reports both C6m tests among the pass count.
- Commit subject: `test(async-c6m): Step 4 — p3_c6m_* Layer-1 tests locking the widened helper call in fixture 4A's sig-typed trampoline arm + fixture 49 pump-path regression guard`.

**Step 5 — Design close-out.**

- File: `docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md` §11 POST-VERIFY OUTCOME.
- Run full verification per §9. Fill in observed outcome (green / any surfaced sub-defects / rebless matrix confirmation).
- Commit subject: `docs(async-c6m): Step 5 — §11 POST-VERIFY OUTCOME reconciles Layer-1 pass + zero rebless outside fixture 4A`.

## §9. Verification checklist

Post-Step 4, before merge:

1. `cargo check --all-targets` — green.
2. `cargo test` — every test green (matches C6l baseline count + 2 new C6m Layer-1 tests + 1 new snapshot test).
3. `cargo test --test snapshots` — zero drift (Fence #M-5, #M-6); new fixture 4A test passes.
4. `cargo test --features asyncify` — asyncify suite green (unchanged).
5. `git diff main..HEAD -- src/marshal.rs | wc -l` == 0 (Fence #M-1).
6. `git diff main..HEAD -- src/emit/transpile.rs | rg -c 'element_descriptor_pair_for_prim'` == 0 (Fence #M-2 — pump-path emitter's function body unchanged).
7. `git diff main..HEAD -- src/emit/transpile.rs | rg '^[+-]\s+_copyListOfHandleStringTuple' | wc -l` == 1 (Fence #M-2 — the ONE new sig-typed-arm helper call on the `+` side).
8. `git diff main..HEAD --name-only -- tests/expected/ | rg -v '4A-composed-list-handle-string-sync' | wc -l` == 0 (Fence #M-6).
9. `git diff main..HEAD -- tests/expected/49-composed-async-list-handle-string/ | wc -l` == 0 (Fence #M-5).
10. `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 (Fence #M-10).
11. `git diff main..HEAD -- tests/expected/ | rg -c '\.d\.ts'` == 0 (Fence #M-9).
12. `wasm-tools parse tests/fixtures/wat/4A-composed-list-handle-string-sync.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/4A-composed-list-handle-string-sync.wasm` — "identical" (Fence #M-8).
13. `grep -c '_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem,' tests/expected/4A-composed-list-handle-string-sync/root.mjs` >= 1 (the widened call site emitted per Step 1).
14. `grep -c '_writeU32(srcMem, _dstElem + 0, _hIn)' tests/expected/4A-composed-list-handle-string-sync/root.mjs` == 0 AND `grep -c '_writeU32(srcMem, _dstElem + 8, _hIn)' tests/expected/4A-composed-list-handle-string-sync/root.mjs` == 0 (Fence #M-3 — the pre-C6m inline verbatim-handle memcpy is GONE from the new fixture).
15. `grep -c 'undefined, undefined)' tests/expected/49-composed-async-list-handle-string/root.mjs` == 0 (Fence #M-13 negative — fixture 49's pump path still forwards live `srcScopeIdx`/`dstScopeIdx` bindings, not `undefined`).
16. `grep -c 'this.scopeIndex' tests/expected/49-composed-async-list-handle-string/root.mjs` == 1 (Scheduler class byte-identical per Fence #M-6).

## §10. Deferred follow-ups

Not landed by this arc; catalogued for future arcs.

1. **C6m-follow: activate Option B trailing scope-idx pass-through in the sig-typed arm when a non-wac-plug multi-instance sync fixture surfaces.** Under a genuine cross-scope topology where the src and dst schedulers hold DISTINCT HANDLE_TABLES entries for the same shared type-aliased `T`, the emit should replace `undefined, undefined` with the src-scope-primary's and dst-scope-primary's baked scope indices (computed via `resolve_scope_primary_global_ci(wiring, src_scope_path)` and the analogous dst walk). Requires a fixture that expresses the topology — see also C6l §Q4 (fabricating such a fixture is toolchain-blocked today).
2. **Extractor gap under SYNC-boundary path for handle-string tuples.** If Step 3 bless surfaces that the sig-typed extractor collapses fixture 4A's return to `WitPrimType::Aggregate` (per §7 Risk §2), the extractor's SYNC path needs a matching walker like `wit_prim_list_handle_string_tuple_from_type` added at C6k for the ctx-typed path. Design change: mirror the ctx-typed recognizer into `defined_to_prim`'s SYNC arm. Estimated effort: ~40 LoC.
3. **Consolidate the sig-typed trampoline body's manual arm switch with the ctx-typed body's generic `js.rs` lift/lower pipeline.** The two bodies diverge sharply — the sig-typed body maintains a per-shape `WitPrimType::*` arm switch for every compound return, while the ctx-typed body delegates to `js::lift_expr_at`/`js::lower_stmt_at`. Every widening of a compound-return primitive today requires touching both. A future arc could rewrite the sig-typed body to also route through `js.rs` via a synthesized `wit_parser::Type` reconstructed from the `WitPrimType` (or vice-versa). This is deep refactoring; not urgent.
4. **Layer-1 lint against pre-widening call forms.** Add a `p3_c6z_widened_helper_signature_uniformity` test that fails if any `_copyListOfHandleStringTuple` call site in any snapshot has fewer than 10 args. Would have caught this arc's latent bug at C6l bless time. Trivial once the fixture 4A snapshot exists.
5. **Sync round-trip fixture for fixture 4A.** The fixture 4A shape (stub bodies) mirrors fixture 49's snapshot-only pattern. A runtime variant (`4A-runtime.wat`) with actual `[resource-new]` + write + return implementations would exercise the widened helper's `_translateHandle` invocation end-to-end. Analogous to `45-runtime` per `docs/design-async-phase-c8-wasmtime-round-trip.md` / `docs/design-async-phase-c8-wat-fixup.md`. Estimated: ~200 LoC WAT + ~30 LoC Rust test.

## §Q1. Open question — which "second call site" does the task refer to?

**Answered in §1 and Investigation Summary.** The task's phrasing "the sig-typed cross-scope trampoline return arm was NOT updated when the helper widened — it still emits the older 6-arg call shape" describes the arm at `src/emit/transpile.rs:9186-9239`. That arm has NEVER been a helper call — it has always been an inline per-element loop. Its behavior is SEMANTICALLY equivalent to what a pre-C6k 6-arg `_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst)` call would produce (pointer-preserving handle memcpy through, per-element string body copy via `srcRealloc`). The task's "6-arg call shape" is a loose reference to that pre-widening behavior. The C6m fix converts the inline emit to an ACTUAL call, at the widened 10-arg surface, with `undefined, undefined` for the trailing scope-idx pair (Option A per §Q2).

## §Q2. Fix strategy — Option A (recommended) vs Option B

**Answered: Option A.**

**Option A (recommended):** emit the helper call with `undefined, undefined` for the two trailing scope-idx params. The helper's `?? handleScopeIdx` fallback restores the emit-baked value at runtime; behavior is identical to C6k's short-circuit under all reachable topologies.

**Option B (rejected for this arc — deferred to §10 follow-up):** thread real scope-idx bindings into the sig-typed trampoline's outer closure (analogous to what the pump-path emit does via `srcScopeIdx, dstScopeIdx` closure params). Requires computing per-scope-primary scope indices for the sig-typed trampoline's src and dst sides (via `resolve_scope_primary_global_ci` + a matching resource-table-scope-of-primary map that doesn't exist today). Only meaningful once a non-wac-plug multi-instance sync topology surfaces (C6l §Q4 — no such topology is emittable today). Adding the plumbing without a fixture that exercises it is exactly the anti-pattern C6l §Q4 rejected for the pump path.

The C6l Option B pump-path plumbing (Scheduler.scopeIndex + `_bridgeEndpoint` pump-side pass-through) is DORMANT — activated only when a fixture emits non-zero scope indices at `_makeScheduler` call sites (which no fixture does today). The sig-typed arm's Option A dormancy mirrors this discipline: the widened surface is emitted at the arm; both trailing pointers are `undefined`; the helper's `??` fallback provides the operational semantics. When a fixture activates the pump-path plumbing, an analogous activation of the sig-typed arm's plumbing becomes viable (§10 §Follow-up 1).

**LoC estimate Option A:** ~10 LoC swap in `src/emit/transpile.rs` at the arm (remove ~25 lines of inline loop; add ~5 lines of helper call + explanatory comment; drop the ~5-line `let (h_off, s_ptr_off, s_len_off) = ...;` binding). Net shrink.

**LoC estimate Option B:** ~40-60 LoC across `src/emit/transpile.rs` (new scope-idx resolver walk + closure-param plumbing + arm rewrite). Rejected — no fixture to exercise it.

## §Q3. Fixture stem — 4A vs 4B

**Answered: 4A.**

`tests/fixtures/wat/` and `tests/expected/` both have zero entries under `4[A-F]`. Stem `4A-composed-list-handle-string-sync` is the natural next-free hex extension after the existing `49-composed-async-*` cluster and mirrors the existing hex-extension convention already used for stems `9B`–`9I` and `A0`–`A2`. Alternative stems considered:

- `50-...` — REJECTED: `50-canon-post-return` already exists at that stem and covers a separate concern.
- `49-composed-list-handle-string-sync` — REJECTED: two fixtures already share `49-*` (`49-composed-async-error-context`, `49-composed-async-list-handle-string`). Grouping a THIRD `49-*` fixture makes the cluster hard to scan.
- `4A-composed-async-list-handle-string-sync` — REJECTED: "composed-async" is already spoken for by the `-async-` cluster; the new fixture is SYNC.

`4A-composed-list-handle-string-sync` clearly signals: (a) sits after the 49-* cluster, (b) uses list<tuple<handle, string>> shape (matches fixture 49's name modulo the async modifier), (c) is the SYNC variant that steers routing to the sig-typed direct-return arm.

## §Q4. Toolchain acceptance

**Answered: green, high confidence.** The fixture WAT (§5) uses only constructs already exercised by fixtures 45-49 and the WASI-alike A0-A2 cluster: nested-component composition, `alias export ... (type $t)`, `(sub resource)` imports/exports, `canon lift` with `(memory ...)` + `(realloc ...)` options, `canon lower` with no async option. wasm-tools 1.254 and 1.230 (the pinned version per `.tool-versions:17`) both accept this shape — verify via `wasm-tools parse ... && wasm-tools validate --features all ...` before Step 3 bless. Wasmtime 46/47 is irrelevant — this fixture is snapshot-only, not executed (matches §5 §4 discipline).

## §Q5. Snapshot rebless matrix

**Answered: ONE fixture blessed (new), ZERO existing fixtures reblessed.**

- NEW: `tests/expected/4A-composed-list-handle-string-sync/root.mjs` — authored via `BLESS=1`.
- UNCHANGED: every other file under `tests/expected/`. Verified by Fence #M-5, #M-6, and Verification Checklist §9 items 8-9.

If any existing fixture's snapshot drifts, that indicates: (a) unexpected cross-contamination (the emit change accidentally touched a shared surface), or (b) the sig-typed extractor now recognizes a shape it previously collapsed to Aggregate (surfaces a latent bug in the fixture that was masked by the Aggregate fall-through). Either case blocks landing pending investigation.

## §Q6. Does C6m change runtime behavior for fixture 49?

**Answered: NO.** Fixture 49 exercises the pump path (Endpoint-arm → `_bridgeEndpoint` → `elemDesc.copyCross` closure at pump-emit-site `transpile.rs:6616` → widened `_copyListOfHandleStringTuple` call). None of those emit sites change. The sig-typed direct-return arm at `transpile.rs:9186` never fires for fixture 49 because the return type is `Endpoint`, not `ListOfHandleStringTuple`. Fixture 49's runtime behavior + snapshot are byte-identical.

## §Q7. Any other latent bugs the audit surfaces?

Enumerated below; each is latent-in-a-way-not-blocking-this-arc but worth cataloguing.

1. **The sig-typed extractor's `detect_handle_string_tuple` at `transpile.rs:2385` may not recognize aliased tuple types.** The current implementation requires the tuple's fields to resolve directly via `defined.get(idx)` or `Primitive(String)`. If the fixture writes `(type $tuple_hs_r (tuple (own $t) string))` at the outer scope and passes the aliased type into a nested import declaration, the extractor's walker under `ComponentDefinedType::Tuple` at `transpile.rs:~2540` may or may not walk through the alias correctly. Mitigation: fixture 4A duplicates the type declaration inside the consumer's local scope (mirrors fixture 49's pattern), avoiding the alias-walk edge case. If a future arc lands cross-scope type-alias walking as a first-class capability, this fixture becomes redundantly explicit — that's fine.

2. **The transpile's `emit_scoped_bag_wrapper` may or may not require a scope-primary registration for the consumer scope even without any `_bridgeEndpoint` call.** Fixture 4A has NO async surface, so no `_bridgeEndpoint` call gets emitted. But the cross-scope trampoline for `produce` still requires `_scopeMem["c0"]` / `_scopeMem["c1"]` bindings (per `emit_cross_scope_trampoline_body`'s `srcMem`/`dstMem` reads). Verify that `_scopeMem` is populated for BOTH scopes at Step 3 bless time. If not, either the fixture's WAT needs a memory-alias adjustment OR the emitter's scope-primary detection needs a follow-up arc.

3. **`emit_cross_scope_trampoline_body`'s comment at `transpile.rs:9191` cites "Phase 2ℓ.5 — the get-directories return shape" — an outdated reference.** The C6m Step 1 comment rewrite should replace this Phase-2ℓ.5 vintage docstring with a C6m-aware description (see Step 1 edit (b)'s suggested body). Not a bug, but drift housekeeping.

4. **The sig-typed trampoline body's other list arms (`ListOfString` at line 9124, `ListOfStringStringTuple` at line 9152) also emit inline loops rather than calling their respective helpers (`_copyListOfString`, `_copyListOfStringStringTuple`).** Same latent shape as the fixed C6m bug — the emitters duplicate loop logic that already exists in `marshal.rs` helpers. Not fixed by this arc (out of scope + no fixture reaches them either). Follow-up: `docs/design-async-phase-c6m-*` §10 §Follow-up 3's consolidation arc would sweep them along with the C6m fix as part of a broader sig-typed-body refactor.

## §Risks (recap)

Enumerated in §7. Summary: fixture WAT toolchain-acceptance (§7.1), sig-typed extractor recognition (§7.2), handle-translation activation (§7.5) — all mitigated. No blocker risks identified. Deferred toolchain-pin drift + potential §Follow-up work catalogued in §10.

## §11. POST-VERIFY OUTCOME

**Landing summary:** Four commits landed on `phase-c-c6m` on top of baseline `502c52e` + design commit `ed32964`.

- Step 1 (`d42d866`) — `src/emit/transpile.rs:9186-9239` sig-typed arm rewritten. LoC delta: +28 / -47 (net shrink of 19 lines — inline per-element loop replaced with a single 10-arg helper call plus an explanatory C6m-context comment; the dead `let (h_off, s_ptr_off, s_len_off) = ...;` binding removed).
- Step 2 (`0e6ecab`) — fixture 4A WAT (+91 LoC) + `.wasm` (regenerated) + one snapshot invocation line in `tests/snapshots.rs`. **Deviation from design §5 shape:** the WAT authors the consumer's `produce` boundary as a DIRECT `(import "produce" (func ...))` instead of the instance-wrapped `(import "prod" (instance (export "produce" ...)))` shape the design proposed. Rationale (documented inline in the fixture header): instance-wrapped imports key their `boundary_sigs` entry as `<ns>#<fname>` (transpile.rs:3157), while `emit_cross_scope_func_ref`'s lookup at transpile.rs:4846 uses bare `dst_ref_name` (== `"produce"`). Direct func imports (transpile.rs:3172) key as bare `"produce"` — matching the lookup key, so the sig-typed body actually fires. The design's original instance-wrapped shape (as verified by pre-amendment bless) produces a bare-passthrough `_bag["produce"]` entry and never routes through the sig-typed arm — that keying gap is now catalogued as §10 Follow-up 2's "extractor gap under SYNC-boundary path" (specifically: the emit-side lookup gap for `<ns>#<fname>`-keyed sigs; see §Q7 below).
- Step 3 (`7a5ff4d`) — `tests/expected/4A-composed-list-handle-string-sync/root.mjs` blessed (676 lines).
- Step 4 (`e922a77`) — two new `p3_c6m_*` tests in `src/emit/mod.rs` (+79 LoC), co-located with the `p3_c6l_*` cluster.

**Verification observed:**

- `cargo check --all-targets` — green (pre-existing dead-code warnings only).
- `cargo test` — 100% green; 14 test-target summaries, all `ok`; grand total 210 tests passing (109 lib + 65 snapshots + 27 wiring_reverse_lookup + 53 walker + etc.).
- `cargo test --test snapshots` — 65 passed / 0 failed / 0 ignored. Zero drift outside the new fixture 4A entry.
- `cargo test --features asyncify` — 100% green (asyncify path adds 12 test count deltas vs default; all pass).
- Fence tripwires:
  - #M-1 `git diff main..HEAD -- src/marshal.rs | wc -l` → 0 ✓
  - #M-2a pump-path emit diff → `element_descriptor_pair_for_prim` body untouched (rg matches only the design's meta-references in the diff header, not the function body). Semantic tripwire (`^\+.*_copyListOfHandleStringTuple\(` count) → 1 added / 0 removed ✓
  - #M-3 emit change confined to sig-typed arm ✓ (Step 1 diff net -19 LoC in that one region)
  - #M-4 `tests/expected/4A-composed-list-handle-string-sync/root.mjs` → 676 lines ✓
  - #M-5 `git diff main..HEAD -- tests/expected/49-composed-async-list-handle-string/ | wc -l` → 0 ✓
  - #M-6 `git diff main..HEAD --name-only -- tests/expected/ | rg -v '4A-composed-list-handle-string-sync' | wc -l` → 0 ✓
  - #M-9 `.d.ts` grep → 0 ✓
  - #M-10 no `-#[ignore` removals → 0 ✓
  - #M-11 snapshots.rs net one insertion ✓
  - #M-13 fixture 4A snapshot's dormant-fallback discipline ✓ (line 619 shape verbatim; §9.13 grep → 1)
- Design §9 checklist:
  - Item 13 (widened call site emitted) → grep → 1 ✓
  - Item 14 (pre-C6m inline literals gone) → grep → 0 for both `_dstElem + 0` and `_dstElem + 8` ✓
  - Item 15 (fixture 49 no dormant fallback) → grep → 0 ✓
  - Item 16 (Scheduler class byte-identical marker) → grep → 1 ✓

**Fixture 4A snapshot properties observed:**

- LoC count: 676.
- Sig-typed arm call form emitted (line 619, verbatim): `_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, _a0, srcRealloc, true, false, 0, undefined, undefined);` — matches the design's §4 substring shape exactly (Option A trailing pair).
- `handle_first` baked value: `true` (matches WAT's `(own $t) string` field ordering: handle first).
- `handle_borrow` baked value: `false` (owned handle via `(own $t)`, not borrow).
- `handle_resource_scope_idx` baked value: `0` (single imported resource `T` at consumer scope's import position 0).
- Prelude helper count: 2 occurrences of `_copyListOfHandleStringTuple` — line 337 (prelude helper definition, byte-identical to fixture 49) and line 619 (the sig-typed arm's call site).

**Sub-defects surfaced:**

- **Keying gap between `boundary_sigs` producer (`<ns>#<fname>` for instance-wrapped imports) and `emit_cross_scope_func_ref` consumer (bare `dst_ref_name`)** — surfaced during Step 3 bless when the initial fixture (instance-wrapped `(import "prod" (instance (export "produce" ...)))`) produced a bare-passthrough at `_bag["produce"]` instead of routing through the sig-typed body. Worked around by rewriting the fixture to use a direct func import (§Q7 below). The underlying keying divergence is now catalogued as follow-up — see §10 (revised).

**Follow-up arcs unblocked:**

- §10 §Follow-up 1 (Option B activation for sig-typed arm under a genuine cross-scope topology) — the widened helper is now emitted from the sig-typed arm with dormant `undefined, undefined` trailing pair; activating it requires only replacing those two literals with baked scope indices computed via the resource-table-scope-of-primary map that doesn't exist today. Fixture 4A's snapshot is the anchor for that future emit-time swap.
- §10 §Follow-up 2 (revised): the "extractor gap" turns out to be a KEYING gap in the CONSUMER side (`emit_cross_scope_func_ref`) — the extractor does correctly recognize `list<tuple<own<T>, string>>` from a sync boundary declaration and does populate `boundary_sigs`, but the emitter's lookup at transpile.rs:4846 uses the bare boundary name while instance-wrapped imports get keyed as `<ns>#<fname>`. Fix candidate: extend the lookup to also try `<ns>#<name>` combinations from the bag's parent instance name. Estimated: ~10 LoC. Adds a second fixture variant that exercises the instance-wrapped shape once the fix lands.
- §10 §Follow-up 4 (Layer-1 lint against pre-widening call forms) — the fixture 4A snapshot now exists, so a `p3_c6z_widened_helper_signature_uniformity` sweep across all snapshots is trivially authorable.

## §Q7. Boundary-sigs keying gap (post-implement observation)

Discovered during Step 3 bless. Not blocking C6m (the fix in Step 1 is correct and now exercised via the direct-func-import fixture variant), but worth cataloguing:

The consumer's `boundary_sigs` map at `transpile.rs:3157` keys entries as `format!("{ns}#{fname}")` for imports that arrive via an INSTANCE type import (e.g., `(import "prod" (instance (export "produce" ...)))` produces key `"prod#produce"`). Direct func imports at `transpile.rs:3172` key as the bare import name (`"produce"`). Meanwhile, `emit_cross_scope_func_ref` at `transpile.rs:4846` looks up `boundary_sigs.get(&dst_ref_name)` where `dst_ref_name` is extracted from the from-exports bag entry as the bare core-export name (e.g., `"produce"` from `_instances[0]["produce"]`). The lookup succeeds for direct-func-import fixtures and misses for instance-wrapped-import fixtures.

Consequence today: instance-wrapped cross-scope boundaries fall through to `maybe_wrap_cross_scope_func`'s bare-passthrough shim (an identity `((_fn) => (..._a) => _fn(..._a))` wrapper — no memory translation). This is BENIGN for scope-primary-collocated boundaries (which is what wac-plug currently emits — all cross-scope memory copies happen at the outer trampoline layer, not at the inner bag), but it's exactly the divergence that prevents fixture 4A's instance-wrapped variant from exercising the sig-typed body.

The C6m fix DOES route through the sig-typed body for the direct-func-import variant. A future arc (§10 §Follow-up 2 revised) should either:
(a) Have `emit_cross_scope_func_ref`'s sig lookup try both `dst_ref_name` and `<parent_bag_ns>#<dst_ref_name>` (~10 LoC, back-plumbing the bag entry's parent name).
(b) Have the extractor also insert a bare-`fname` alias entry so lookups by bare name always hit (~2 LoC).

Option (b) risks name collisions when two different imports contribute the same fname; (a) is stricter. Deferring to a fixture that surfaces the difference.

## §Q8. Why is the widened helper call safe when trailing scope-idx pair is `undefined`?

Restated from §Q2 for POST-VERIFY clarity: the helper's per-element `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)` call at marshal.rs receives `undefined` for both overrides, so the `??` fallback returns the emit-baked `handleScopeIdx` (== 0 in fixture 4A) for BOTH sides. `_translateHandle(0, 0, handle, borrow)` → the fallback-scan short-circuit at marshal.rs:445 (srcTable === dstTable) returns the handle unchanged. Runtime behavior is byte-identical to the pre-C6m inline loop's `_writeU32(srcMem, _dstElem + h_off, _hIn)` — but the CALL PATH is now the correct C6l-widened one, so any future non-wac-plug topology that surfaces distinct src/dst scope-idx bindings will activate the correct re-mint semantics automatically.
