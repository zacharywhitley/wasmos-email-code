# Phase C C8-runtime-fixup-9 — `_liftFuture` bridged-handle fallback for pointer-carrying payloads (String + ListOfHandleStringTuple)

Cascade link 12 of the C-series runtime-fixup arc. Successor to `docs/design-async-phase-c8-runtime-fixup-8.md`. Fixup-8 landed the `_liveSchedulerMaps` registry, the `_liftFuture` bridged-endpoint fallback, and the elemDesc `deserialize` widening for scalar + uniform-width `RecordPod` arms (fixtures 45/46/47 round-trips went green). Fixup-9 targets the two payload shapes whose emit-side `deserialize` arms currently emit a fail-loud throw stub but whose emit-site fixtures 48-composed-async-string-runtime (batch-14 arc A) and 49-composed-async-list-handle-string-runtime (batch-14 arc B) already surface: `WitPrimType::String` and `WitPrimType::ListOfHandleStringTuple`. This arc (a) replaces those two throw-stub arms in `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6882` (String) and `:6902` (LOHST) with real per-shape lift closures, (b) OPTIONALLY threads a `_liftString` / `_liftListOfHandleStringTuple` helper family into `JS_RUNTIME` in `src/marshal.rs` if the closure bodies grow past the inline-arm threshold, and (c) authors the `48-composed-async-string` round-trip driver + `#[test]` entry that first activates the un-thrown fallback path end-to-end. Baseline: `main` at `d290134` (post batch-14 arcs A + B landing of the 48/49 runtime-suffix fixtures). No worktree yet — this arc's implement step spawns `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-9/`.

## §1. Goal

**One-sentence statement.** In the composed-async no-callback lift shape, replace the fail-loud `throw new Error("elemDesc.deserialize fallback: unhandled …")` stubs at the `String` and `ListOfHandleStringTuple` arms of `element_descriptor_pair_for_prim` with real `deserialize(mem, ptr) -> value` closures so `_liftFuture`'s fixup-8 bridged-endpoint fallback path can lift the payload for fixtures 48-composed-async-string-runtime and 49-composed-async-list-handle-string-runtime end-to-end.

**Defect #11 signature (extrapolated from batch-14 arc A/B snapshot output; live activation trace is what fixup-9's un-ignore step will produce)**:

```
thread 'composed_async_string_round_trip' panicked at tests/roundtrip.rs:…:
C8 round-trip failed (exit Some(1)):
stdout:
stderr: ROUNDTRIP_FAIL exception: Error: elemDesc.deserialize fallback: unhandled String at fixup-8 (no _liftString helper in scope)
    at rec.deserialize (…/48-composed-async-string-runtime/root.mjs:2145:126)
    at …/marshal.rs:197 (`return rec.deserialize(s.memory, scratch);` inside `_liftFuture`)
```

The exact activation trace is not observable until (a) a round-trip driver is authored for fixture 48-runtime and (b) `_liftFuture`'s fallback path fires with a String payload. Both are in-scope for this arc (§8 fixture activation plan).

**Live throw-stub text (verified in-tree, verbatim)**:

- **String stub** (`src/emit/transpile.rs:6886`):
  ```
  deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled String at fixup-8 (no _liftString helper in scope)\"); }
  ```
  Emitted verbatim into `tests/expected/48-composed-async-string/root.mjs` (2 sites) and `tests/expected/48-composed-async-string-runtime/root.mjs` (3 sites — one `futureNew` + two `_bridgeEndpoint`). Fixture 48-runtime's third site is the `[future.new]` dispatch inside the producer scope's bag-of-thunks.

- **ListOfHandleStringTuple stub** (`src/emit/transpile.rs:6911`):
  ```
  deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ListOfHandleStringTuple at fixup-8\"); }
  ```
  Emitted verbatim into `tests/expected/49-composed-async-list-handle-string/root.mjs` (2 sites) and `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs` (3 sites — same shape as fixture 48).

**Total live stub emission sites (grep-verified)**: 5 String-arm sites (2 fixture-48 bare + 3 fixture-48-runtime) + 5 LOHST-arm sites (2 fixture-49 bare + 3 fixture-49-runtime) = 10 stub occurrences. Both stubs fire under the fixup-8 `_liftFuture` bridged-endpoint fallback (the `_futureTable` miss → per-scheduler `_waitables` scan branch at `src/marshal.rs:159-198`) if and only if the round-trip driver actually awaits the return-position future. Today NO driver exists for either fixture — both are snapshot-only per `tests/snapshots.rs:137-143` — so the stubs are latent code paths that appear in the emitted `.mjs` but never execute. Fixup-9 lands the real deserializers AND at least the String round-trip driver, moving fixture 48-runtime from snapshot-only to end-to-end round-trip coverage.

## §2. Scope statement

**In-scope:**

1. `WitPrimType::String` arm of `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6882-6887` — replace the throw stub with a real `deserialize: (m, ptr) => _liftString(m, ptr)` closure (per-emit-arm decision: inline body vs `JS_RUNTIME` helper — §4 Touch-point A recommends `JS_RUNTIME` helper for symmetry with `_copyString`).
2. `WitPrimType::ListOfHandleStringTuple` arm at `src/emit/transpile.rs:6902-6913` — replace the throw stub with a real `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx})` closure. Scope index literal baked at emit time from `handle_resource_scope_idx`.
3. New `JS_RUNTIME` helpers `_liftString(m, ptr)` and `_liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx)` composed over existing `_readString` (`src/marshal.rs:37`), `_readU32` (`:17`), `_readList` (`:48`), and `_translateHandle` (`:473`).
4. Round-trip driver `tests/roundtrip/run-composed-async-string.mjs` (modeled on `run-composed-async-scalar.mjs`) that awaits `exports["do-work"]()`, asserts the resolved payload equals `"hello"`, and prints `ROUNDTRIP_OK hello`.
5. `#[test] fn composed_async_string_round_trip()` in `tests/roundtrip.rs` invoking the driver. Un-ignored on BRANCH-A landing; deferred to fixup-10 under BRANCH-B'.
6. Layer-1 witness family `p3_c8_runtime_fixup_9_*` (§6) locking the emit-arm shape + the `JS_RUNTIME` helper bodies.
7. Snapshot rebless of the affected fixtures (§5 F-series).

**Explicitly deferred (fixup-10 or later, name-checked so the cascade stays enumerated):**

- `WitPrimType::ListOfString` arm at `src/emit/transpile.rs:6896-6901` — no current fixture surfaces this arm past the batch-14 landing set. Deserialize stays a throw stub.
- `WitPrimType::ListPod { elem_size, elem_align }` arm at `:6888-6895` — no current fixture. Throw stub.
- `WitPrimType::ListOfStringStringTuple` arm at `:6914-6919` — no current fixture. Throw stub.
- `WitPrimType::ResultListErr { … }` arm at `:6920-6928` — no current fixture. Throw stub.
- `WitPrimType::ErrorContext` arm at `:6935-6940` — surfaces in `tests/expected/49-composed-async-error-context/root.mjs` (2 sites) and `50-composed-async-stream-error-context/root.mjs` (2 sites). Both are snapshot-only fixtures with no `-runtime` sibling that would activate the fallback. Throw stub retained; deferred to fixup-10 or slotted into a C6h-follow-3 slot.
- `WitPrimType::ListOfErrorContext` arm at `:6950-6955` — surfaces in fixture 51 + 52 snapshots; both snapshot-only. Throw stub retained; deferred.
- `WitPrimType::RecordAggregate` / `Variant` / `Flags` / `Enum` arms at `:6848-6875` — throw stubs for now; no `-runtime` sibling activates them past batch-14. Deferred.
- Mixed-width `RecordPod` (non-uniform slot widths) at `:6835-6839` — deferred by fixup-8 §8.5 sub-lesson; no current fixture. Retained.
- `WitPrimType::Handle` / `Aggregate` / `Endpoint` fallback arm at `:6960-6961` — retained as fail-loud stub per C6b discipline.
- **Fixture 49-runtime end-to-end round-trip** — the WAT header at `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` explicitly documents that end-to-end activation requires "(a) a live host-side T resource insertion via `_hostResources.insertT` and (b) the bridge pump's list-of-handle-tuple cross-mint path to survive; neither is exercised by `cargo test --lib`". Fixup-9 lands the LOHST deserializer's SHAPE (snapshot-visible) but does NOT author a fixture-49 round-trip driver. Snapshot-only for LOHST activation; fixup-10 slot when host-resource wiring is available.

The two-payload-shape scope is the minimum viable disposition of the two live throw stubs the batch-14 fixtures surface. Every other deserialize arm remains a fail-loud stub per C6b discipline; each becomes a follow-up fixup slot when a corresponding fixture emerges.

## §3. Anchor lines (function-START, per batch-7 lesson #4)

Baseline `d290134`:

- `src/emit/transpile.rs:~6743` — `pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` — the SINGLE widening site for BOTH deserialize arms this arc replaces. Function start line to be verified at implement-time via `rg -n "^pub\(crate\) fn element_descriptor_pair_for_prim" src/emit/transpile.rs`; current header comment banner precedes at line 6730 per fixup-8 anchor.
- `src/emit/transpile.rs:6882-6887` — `WitPrimType::String` arm. Emit-anchor for arc's Touch-point A1.
- `src/emit/transpile.rs:6902-6913` — `WitPrimType::ListOfHandleStringTuple { handle_first, handle_borrow, handle_resource_scope_idx }` arm. Emit-anchor for arc's Touch-point A2.
- `src/marshal.rs:37` — `function _readString(m, p, len) { return _td.decode(new Uint8Array(m.buffer, p, len)); }` — reference-only. Composed into the new `_liftString` helper.
- `src/marshal.rs:48` — `function _readList(m, p, len, size, align, readElem) { … }` — reference-only. NOT directly composed by the new `_liftListOfHandleStringTuple`, because the tuple elements have per-field lift semantics (handle + string) that need a per-slot walk not expressible via a single `readElem` callback carrying `_translateHandle` state.
- `src/marshal.rs:144` — `function _liftFuture(handle) { … }` — reference-only. Post-fixup-8 body at `:159-198` invokes `rec.deserialize(s.memory, scratch)` at `:197`. Fixup-9's replacement deserializers must satisfy the `(m, ptr) -> value` contract this call site enforces.
- `src/marshal.rs:335-344` — `function _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc) { … }` — reference-only. The design cousin of `_liftString`: `_copyString` reads `(ptr, len)` at `srcOff` and memcpys the body to a fresh `dstRealloc` allocation; `_liftString` reads the same `(ptr, len)` header and decodes UTF-8 into a JS string. Anchor for Touch-point B1's insertion location (immediately AFTER `_copyString`).
- `src/marshal.rs:403-420` — `function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx) { … }` — reference-only. The design cousin of `_liftListOfHandleStringTuple`: the copy walks per-element handles via `_translateHandle` and strings via `_copyString`; the lift walks per-element handles via `_translateHandle`-to-JS-value and strings via `_readString`. Anchor for Touch-point B2's insertion location (immediately AFTER `_copyListOfHandleStringTuple`).
- `src/marshal.rs:473-515` — `function _translateHandle(srcScopeIndex, dstScopeIndex, handle, borrowOverride) { … }` — reference-only. The lift path for the handle field inside each tuple element needs a JS-value handle representation. Under `_translateHandle`'s wac-plug shared-table discipline (`:511-513` short-circuits when srcTable === dstTable), the returned value IS the same numeric handle in the shared table — which is the exportable JS-side handle for `own<T>` resources. The lift arm can `_translateHandle(handleScopeIdx, handleScopeIdx, handle, handleBorrow)` to normalize.
- `src/emit/mod.rs:4459-4482` — `fn p3_c8_runtime_fixup_8_elem_desc_emits_deserialize()` — insertion anchor for the fixup-9 Layer-1 test block (contiguous with fixup-8's test group; the fixup-9 block lands immediately after `p3_c8_runtime_fixup_8_predecessor_arcs_hold` — line to be resolved at implement-time via `rg -n "fn p3_c8_runtime_fixup_8_predecessor_arcs_hold" src/emit/mod.rs`).
- `tests/roundtrip.rs:~90-193` — the `composed_async_scalar_u32_round_trip` block. Template for the new `composed_async_string_round_trip` block (fixup-9 Layer-2 acceptance target).
- `tests/roundtrip/run-composed-async-scalar.mjs` — template for the new `run-composed-async-string.mjs` driver.
- `tests/snapshots.rs:137-143` — snapshot invocation lines. UNCHANGED by fixup-9 (fixtures already have snapshot tests; fixup-9 only reblesses the .mjs output).

## §4. Branch matrix

### BRANCH-A (INTENDED — String + LOHST deserialize both land; fixture 48-runtime round-trip goes green)

Both throw-stub arms in `element_descriptor_pair_for_prim` gain real deserialize closures. `_liftString` and `_liftListOfHandleStringTuple` helpers land in `JS_RUNTIME`. Fixture 48-runtime's round-trip driver + `#[test]` entry are authored and un-ignored on landing. Fixture 49-runtime's LOHST deserialize is snapshot-locked but not exercised by a round-trip driver in-arc (out-of-scope per §2 last deferred bullet). Round-trip suite grows from 3 passing (post fixup-8) to 4 passing (adds `composed_async_string_round_trip`); ignored count stays at 0 (fixture 49-runtime round-trip is not authored, not-yet-existing rather than #[ignore]'d).

**Acceptance:**

- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0.
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 4 passed'`.
- `ROUNDTRIP_OK hello` sentinel observed for the new `composed_async_string_round_trip`.
- All fixup-{1..8} witnesses continue to pass (`p3_c8_runtime_fixup_9_predecessor_arcs_hold`).
- Grep discipline: `rg -c "elemDesc.deserialize fallback: unhandled String at fixup-8" tests/expected/` returns 0; `rg -c "elemDesc.deserialize fallback: unhandled ListOfHandleStringTuple at fixup-8" tests/expected/` returns 0 (both stubs replaced).

### BRANCH-B (partial — String round-trip green, LOHST snapshot-only)

`WitPrimType::String` arm lands correctly (round-trip green); `WitPrimType::ListOfHandleStringTuple` arm's real deserializer runs into a wac-plug shared-table edge (`_translateHandle` fallback scan resolves to the wrong scope's table when both scopes coexist in `HANDLE_TABLES`) OR the emit-time `handle_resource_scope_idx` literal is stale (per Option E Phase 2ℓ.5 comment at `src/marshal.rs:459-472`). The LOHST deserializer's snapshot shape is still valid — the throw stub is replaced — but the fallback-path activation probe (§5.batch-9 rule) surfaces an in-arc corner case.

**Sub-branch BRANCH-B.LOHST-inline-scope-scan**: Widen `_liftListOfHandleStringTuple`'s handle-scope resolution to scan `HANDLE_TABLES` for the entry (parallel to `_translateHandle`'s :484-498 fallback) before falling back to the emit-baked `handleScopeIdx`. Bounded to +8 lines in `JS_RUNTIME`. Preferred if the LOHST deserializer's snapshot shape doesn't itself need to change.

**Sub-branch BRANCH-B'.defer-LOHST-runtime-activation-to-fixup-10**: LOHST snapshot lock lands (throw stub replaced with real deserializer body) but no round-trip driver for fixture 49-runtime is authored. This is essentially the same disposition as §2's last deferred bullet — snapshot-only lands even under BRANCH-A. Sub-branch BRANCH-B' explicitly acknowledges that a future fixup-10 slot activates the LOHST deserializer end-to-end once host-resource wiring exists.

### BRANCH-C (fallback-path activation surfaces a new defect)

Following batch-9 arc-2's pattern — Touch-point A/B design intent required end-to-end execution against real fixtures, and neither the deserialize's read-in-place-from-memory contract nor the string body encoding round-trip is exercised until the round-trip driver runs. If the un-ignore attempt surfaces an unanticipated in-arc defect (analogous to defect #11 realloc-provenance or defect #12 bridged-handle ambiguity in fixup-8):

**Sub-branch BRANCH-C.would-be-defect-13-scope-fixture-48**: fixture 48-runtime's scope indices for the future's producer/consumer memory pair are wired distinctly; the deserialize lifts from the consumer scope's memory (that's where `s.futureRead` deposits the payload bytes after the pump's cross-memory `_copyString`) — but the string body pointer stored in the header is a consumer-memory offset. Any residual assumption that the deserializer reads from a producer-scope pointer will misfire. Scout arc verified: `_liftFuture` at `src/marshal.rs:193` invokes `s.futureRead(handle, scratch, 1)`, then `rec.deserialize(s.memory, scratch)` — `s.memory` is the scheduler's own memory, which is the destination-side memory after cross-scope pump. `_readString(s.memory, p, l)` with `p` and `l` read from `s.memory[scratch..scratch+8]` should work if the cross-memory `_copyString` correctly rewrote the pointer inside the header (which it does — verified at `src/marshal.rs:340-343`).

**Sub-branch BRANCH-C.would-be-defect-14-utf8-encoding-mismatch**: producer's `_writeString`-style path (indirectly via the WAT's `[future.write]` intrinsic) writes UTF-8 bytes into producer memory at a fresh allocation, then the pump's `_copyString` memcpys those bytes into a consumer-memory allocation. `_liftString`'s `_readString` calls `_td.decode(new Uint8Array(m.buffer, p, len))` where `_td` is a `TextDecoder("utf-8")` (verified at `src/marshal.rs:12-13`). Round-trip fidelity is guaranteed if the producer wrote valid UTF-8 — which fixture 48-runtime's WAT explicitly does ("hello" ASCII bytes at `data (i32.const 0) "hello"`). Low risk.

**Sub-branch BRANCH-C'.defer-to-fixup-10**: If a would-be defect surfaces that IS pre-existing latent shape (like fixup-8 defects #11 / #12), fix in-arc under scope-legitimate cascade shakeout discipline. If it's a design-shape shift (needs new WitPrimType variant, new emit-side plumbing), defer to fixup-10 with the round-trip un-ignore reverted.

### BRANCH-D (piggyback — Layer-1 witness family completeness)

Two piggyback cleanups worth landing atomically with fixup-9:

- **D1**: fixup-8's `p3_c8_runtime_fixup_8_elem_desc_emits_deserialize` at `src/emit/mod.rs:4459-4482` asserts `src.contains("elemDesc.deserialize fallback: unhandled")` (line 4479) — this assertion will TRIP under BRANCH-A after both String and LOHST arms replace their stubs, because if fixup-9 succeeds in replacing the remaining unhandled-arm stubs too (e.g., in a future fixup-N), the sentinel-fallback string vanishes. Fixup-9 must retain enough remaining throw-stub arms (ListPod, ListOfString, ListOfStringStringTuple, ResultListErr, Enum, Variant, Flags, RecordAggregate, ErrorContext, ListOfErrorContext) so the substring is still present. Assertion passes as-written; no change needed. Non-issue in fixup-9; flagged so implement doesn't panic.

- **D2**: Add `p3_c8_runtime_fixup_9_snapshot_no_string_stub_present` — a snapshot-shape lint that greps `tests/expected/48-composed-async-string*/root.mjs` for the specific stub substring `"unhandled String at fixup-8"` and asserts count == 0 after landing. Symmetric `p3_c8_runtime_fixup_9_snapshot_no_lohst_stub_present` for `49-composed-async-list-handle-string*/root.mjs`. These are "the stub is gone" witnesses that refute future regressions where a walker-classification change re-classifies String/LOHST payloads onto the throw-stub fallback arm.

Both BRANCH-D witnesses are OPTIONAL; recommended landing.

### BRANCH-E (new defect surfaces on un-ignore attempt — cascade continues)

Pattern shared with fixup-{6,7,8}'s BRANCH-E discipline. If defect #11/#12 fix landed cleanly but a NEW round-trip-visible defect surfaces on the fixture 48-runtime un-ignore:

- Update `#[ignore]` message on `composed_async_string_round_trip` to cite `C8-runtime-fixup-10 (defect #13, surfaced during C8-runtime-fixup-9's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-9.md §8)`.
- Capture defect #13 stack trace in a POST-VERIFY OUTCOME section. Prime fixup-10's §0 TL;DR.
- Preserve `#[ignore]` on the new test; do NOT delete the driver.

### BRANCH-F (helper factory consolidation — deferred piggyback slot)

Fixup-8 §4 flagged a "deferred alternative shape" — factor `deserialize_expr_for_prim(&WitPrimType) -> String` returning just the `(m, ptr) => …` closure body. Fixup-9 adds 2 more per-arm deserialize expressions (String + LOHST), bringing the total inline expression count to 8 out of ~18 arms (per §4.5 enumeration). This is the batch-7 arc-2 pattern — consolidate when 3+ implementations rhyme; the fixup-8 + fixup-9 combined pair now has enough repetition to justify factoring.

**Recommendation**: DEFER to a follow-up "C8-consolidate-deserialize-arm" arc (parallel to `docs/design-async-phase-c8-consolidate-async-task-factories.md`). Fixup-9 keeps inline arm bodies to minimize scope; the consolidation refactor is bounded but touches every arm and expands snapshot churn indirectly through diff patterns the implement-team should batch cleanly. Open question `Q6` (§10) captures the consolidation trigger; the implement arc MAY inline this if the arm-body pattern proves symmetrical enough. No blocker.

## §4.5. elemDesc field enumeration (GUARD RAIL, per batch-7 lesson #1 — updated for post-fixup-8 baseline)

Every callable/field the emitter actually produces via `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6743` (function start; body ~230 lines), updated to show the current baseline + fixup-9's two new deserialize arms.

### Post-fixup-8 state — deserialize field per prim (VERBATIM verified in tree at baseline `d290134`)

| WitPrimType arm | Current `deserialize` closure | Fixup-9 disposition |
|-----------------|------------------------------|---------------------|
| `Scalar { 1, false }` | `(m, ptr) => _readU8(m, ptr)` | UNCHANGED |
| `Scalar { 2, _ }` | `(m, ptr) => _readU16(m, ptr)` | UNCHANGED |
| `Scalar { 4, false }` | `(m, ptr) => _readU32(m, ptr)` | UNCHANGED |
| `Scalar { 4, true }` | `(m, ptr) => _readF32(m, ptr)` | UNCHANGED |
| `Scalar { 8, false }` | `(m, ptr) => _readU64(m, ptr)` | UNCHANGED |
| `Scalar { 8, true }` | `(m, ptr) => _readF64(m, ptr)` | UNCHANGED |
| `Scalar { other, _ }` | fail-loud throw stub | UNCHANGED |
| `RecordPod` uniform-u32 | `(m, ptr) => ({ 0: _readU32(m, ptr + 0), 1: …, })` inline per-field | UNCHANGED |
| `RecordPod` uniform-u64 | `(m, ptr) => ({ 0: _readU64(m, ptr + 0), 1: …, })` inline per-field | UNCHANGED |
| `RecordPod` mixed-width | fail-loud throw stub | UNCHANGED (deferred per fixup-8 §8.5) |
| `RecordAggregate { size, align }` | fail-loud throw stub | UNCHANGED (no current fixture) |
| `Variant { size, align, .. }` | fail-loud throw stub | UNCHANGED (no current fixture) |
| `Flags { size, align }` | fail-loud throw stub | UNCHANGED (no current fixture) |
| `Enum { size, align, .. }` | fail-loud throw stub | UNCHANGED (no current fixture) |
| **`String`** | **`throw new Error("... unhandled String at fixup-8 (no _liftString helper in scope)")`** | **REPLACED (§4 Touch-point A1)** |
| `ListPod { elem_size, elem_align }` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ListOfString` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| **`ListOfHandleStringTuple { handle_first, handle_borrow, handle_resource_scope_idx }`** | **`throw new Error("... unhandled ListOfHandleStringTuple at fixup-8")`** | **REPLACED (§4 Touch-point A2)** |
| `ListOfStringStringTuple` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ResultListErr { … }` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ErrorContext` | fail-loud throw stub | UNCHANGED (deferred — snapshot-only fixture, no `-runtime` sibling) |
| `ListOfErrorContext` | fail-loud throw stub | UNCHANGED (deferred — snapshot-only fixture, no `-runtime` sibling) |
| Fallback (`Handle` / `Aggregate` / `Endpoint`) | fail-loud throw stub | UNCHANGED (C6b fail-loud discipline) |

**Field count invariant (WL-B-related)**: Fixup-9 adds ZERO new fields to the elemDesc object literal. The `deserialize` field itself was added at fixup-8; fixup-9 only replaces two arm expressions with new bodies. WL-B-INNER / WL-B-OUTER / WL-B-TOTAL lints at `src/emit/mod.rs:3838-3920` remain unperturbed. Widening-lint witness on landing: `cargo test --lib p3_c8_widening_lint_trampoline_snapshot_reading_return_` — expected PASS.

### Fallback-path activation guard-rail (batch-9 memory, applied at design time)

Per `batch-9-scope-drift-latent-defect-cascade.md` rule: any scout arc greenlighting a new runtime fallback path must probe for (a) missing helpers the fallback would call, (b) ambiguity in fallback resolution, (c) aliasing gaps.

**Applied to fixup-9 (§5.B-series risk table below covers the details)**:

1. **Missing helpers the fallback would call**: `_liftString` needs `_readString` + `_readU32` (both present in JS_RUNTIME). `_liftListOfHandleStringTuple` needs `_readList` (present) + `_translateHandle` (present) + `_readString` (present) + `_readU32` (present). No new prelude primitives required — all helpers compose over existing.
2. **Ambiguity in fallback resolution**: `_liftString` is unambiguous — it reads from the exact `(m, ptr)` supplied by `_liftFuture`. `_liftListOfHandleStringTuple` invokes `_translateHandle(handleScopeIdx, handleScopeIdx, handle, borrow)` which under the wac-plug shared-table pattern short-circuits (:511-513) returning the source handle unchanged. Under a genuine cross-scope re-mint (multi-instance async composition), `_translateHandle`'s scan (:484-498) resolves via any-table match. LOW risk — but see BRANCH-B.LOHST-inline-scope-scan.
3. **Aliasing gaps between fallback state and fixture wiring**: fixture 48-runtime's producer/consumer scopes each register their scheduler in `_liveSchedulerMaps` per fixup-8's `_registerSchedulers` emit. The bridged handle from `_bridgeEndpoint`'s `taskReturn(_bridged)` at fixup-7's OUTER trampoline dispatches through the consumer scope's `_waitables`. `_liftFuture`'s fallback scan finds the entry, invokes `s.futureRead` (deposits payload bytes into `s.memory` via `_copyString`'s cross-memory pointer rewriting from fixup-8's defense-in-depth), then `rec.deserialize(s.memory, scratch)` — where `s.memory` is consumer memory and scratch is the header offset in consumer memory. The header's `ptr` field is a CONSUMER-memory pointer (rewritten by `_copyString`), so `_readString(m, p, len)` reads consumer memory correctly. VERIFIED at design time via cross-reference to `src/marshal.rs:335-344` `_copyString` and `:159-197` `_liftFuture`.

Any residual latent defect surfaces on the un-ignore attempt (BRANCH-C / BRANCH-E discipline).

## §5. Touch points

### Touch-point A1 — `WitPrimType::String` arm at `src/emit/transpile.rs:6882-6887`

**Kind**: Emitter-source per-arm expression replacement.

**Approximate line-count delta**: 0 lines net (1-line arm body replaces 1-line arm body).

**Recommendation**: Replace the throw stub with a call to a NEW `JS_RUNTIME` helper `_liftString(m, ptr)`. Inline body alternative — `(m, ptr) => _readString(m, _readU32(m, ptr), _readU32(m, ptr + 4))` — works but the emitted `.mjs` line grows by ~50 chars. The `JS_RUNTIME` helper name is symmetric with `_copyString` (already exists, same input header shape) and locks the (ptr, len) header format at one authoritative site.

**Code sketch**:

```rust
// Phase C C8-runtime-fixup-9 — String deserialize now lifts to a JS
// string via `_liftString` (marshal.rs prelude). The (ptr, len) header
// at `ptr` was rewritten to point into `m` (the scheduler's own memory)
// by the cross-scope pump's `_copyString` closure at fixup-8; the body
// bytes are UTF-8 encoded per the canonical ABI. See design
// docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point A1.
WitPrimType::String => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                            _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftString(m, ptr), \
                        size: 8, align: 4 }".to_string(),
```

### Touch-point A2 — `WitPrimType::ListOfHandleStringTuple` arm at `src/emit/transpile.rs:6902-6913`

**Kind**: Emitter-source per-arm expression replacement.

**Approximate line-count delta**: ~0 lines net (arm body length unchanged; expression complexity migrates to the helper).

**Recommendation**: Replace the throw stub with a call to a NEW `JS_RUNTIME` helper `_liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx)`. Inline body would be ~10 lines (per-element handle + string walk); the helper factor keeps the emit-arm compact and the per-fixture snapshot delta bounded to the one-line arm replacement.

**Code sketch**:

```rust
// Phase C C8-runtime-fixup-9 — ListOfHandleStringTuple deserialize lifts
// to an Array<[handle-value, string]> via `_liftListOfHandleStringTuple`
// (marshal.rs prelude). The tuple layout is (handle:u32 @ 0/8, string
// header:(ptr,len) @ 4 or 0) per `handle_first`; the string body bytes
// live at the string ptr inside `m` after cross-scope memcpy. Handles
// resolve via `_translateHandle`'s wac-plug shared-table short-circuit
// under the common single-instance-per-scope pattern. See design
// docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point A2.
WitPrimType::ListOfHandleStringTuple {
    handle_first,
    handle_borrow,
    handle_resource_scope_idx,
} => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => \
            _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, srcScopeIdx, dstScopeIdx), \
        serialize: () => {{}}, \
        deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}), \
        size: 8, align: 4 }}"
),
```

### Touch-point B1 — `_liftString` helper in `JS_RUNTIME` at `src/marshal.rs:~345` (immediately after `_copyString`)

**Kind**: Runtime helper additive.

**Approximate line-count delta**: +6 lines net additive in `src/marshal.rs`.

**Code sketch**:

```javascript
// Phase C C8-runtime-fixup-9 — lift a canonical-ABI string header at
// `ptr` (i.e., `(ptr:u32, len:u32)` inside `m`) into a JS string via
// UTF-8 decode. Symmetric with `_copyString` (marshal.rs L335): both
// read the 8-byte header at the same offset shape, but `_copyString`
// memcpys the body into dst memory + rewrites the header, whereas
// `_liftString` decodes into a JS value. Invoked from `_liftFuture`'s
// bridged-endpoint fallback (marshal.rs L197) via the elemDesc
// `deserialize` closure emitted for `WitPrimType::String`. See design
// docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point B1.
function _liftString(m, ptr) {
    const p = _readU32(m, ptr);
    const l = _readU32(m, ptr + 4);
    if (l === 0) return "";
    return _readString(m, p, l);
}
```

### Touch-point B2 — `_liftListOfHandleStringTuple` helper in `JS_RUNTIME` at `src/marshal.rs:~421` (immediately after `_copyListOfHandleStringTuple`)

**Kind**: Runtime helper additive.

**Approximate line-count delta**: +18 lines net additive in `src/marshal.rs`.

**Code sketch**:

```javascript
// Phase C C8-runtime-fixup-9 — lift a `list<tuple<handle, string>>`
// canonical-ABI value at `ptr` (`(list_ptr:u32, list_len:u32)`
// inside `m`) into a JS `Array<[handleValue, string]>`. Per-element
// 12-byte layout: (handle:u32, str_ptr:u32, str_len:u32) with
// `handleFirst` discriminating handle-at-0/string-at-4 vs
// string-at-0/handle-at-8. Handle values are lifted via
// `_translateHandle` with a same-scope (srcScopeIdx === dstScopeIdx)
// hint so the wac-plug shared-table short-circuit at L511-513
// returns the source handle unchanged — preserving JS-side
// handle identity across the bridged-endpoint boundary. Under a
// genuine cross-scope re-mint (multi-instance async composition),
// `_translateHandle`'s fallback scan at L484-498 resolves via any-
// table match. See design docs/design-async-phase-c8-runtime-fixup-9.md
// §4 Touch-point B2.
function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {
    const listPtr = _readU32(m, ptr);
    const listLen = _readU32(m, ptr + 4);
    const out = new Array(listLen);
    for (let i = 0; i < listLen; i++) {
        const eOff = listPtr + i * 12;
        let handleVal, strPtr, strLen;
        if (handleFirst) {
            handleVal = _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(m, eOff), handleBorrow);
            strPtr = _readU32(m, eOff + 4);
            strLen = _readU32(m, eOff + 8);
        } else {
            strPtr = _readU32(m, eOff);
            strLen = _readU32(m, eOff + 4);
            handleVal = _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(m, eOff + 8), handleBorrow);
        }
        out[i] = [handleVal, strLen === 0 ? "" : _readString(m, strPtr, strLen)];
    }
    return out;
}
```

**Note on JS value shape**: the returned Array uses tuple form `[handleVal, string]` matching the WIT `tuple<own<T>, string>` positional shape. Alternative shape `{ 0: handleVal, 1: string }` mirrors the `RecordPod` uniform-u32 arm's indexable-object literal. Open question `Q3` (§10) resolves the driver-acceptance shape.

### Touch-point C — round-trip driver `tests/roundtrip/run-composed-async-string.mjs` (NEW)

**Kind**: New test-harness file.

**Approximate line-count delta**: +95 lines (near-verbatim clone of `run-composed-async-scalar.mjs` with the payload assertion changed).

**Code sketch (delta from scalar driver)**:

```javascript
// … header + timeout + instantiate blocks identical …

// do-work() → Promise<Promise<string>> in the P3 emit shape (async
// export returns a future<string>, lifted to Promise<string> on the JS
// side via _liftFuture → rec.deserialize → _liftString).
const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
const value = await withTimeout(Promise.resolve(outer), 5000, "future<string> resolve");

if (typeof value !== "string" || value !== "hello") {
    console.error(`ROUNDTRIP_FAIL expected "hello", got ${JSON.stringify(value)}`);
    process.exit(8);
}
console.log(`ROUNDTRIP_OK ${value}`);
process.exit(0);
```

### Touch-point D — `#[test] fn composed_async_string_round_trip()` in `tests/roundtrip.rs`

**Kind**: New Layer-2 acceptance test.

**Approximate line-count delta**: ~+95 lines (parallels the scalar test block at `tests/roundtrip.rs:88-193`).

**Contract**: instantiate the fixture 48-runtime .wasm, transpile via `run_transpile_wasm_to_dir`, invoke the Node driver via `Command::new("node")`, assert `ROUNDTRIP_OK hello` on stdout. Sentinel-based; no `#[ignore]`.

## §6. Risk table

### G-series (WL-B interaction)

- **G1**: Does replacing two `deserialize:` arm bodies trip WL-B lints? **Answer: NO** — the field remains, only its expression body changes. The WL-B lints at `src/emit/mod.rs:3838-3920` anchor on `const _bridged = _bridgeEndpoint(_schedulers,` prefix and `taskReturn(_bridged);` / `, _bridged);` follow-ups, none of which reference `deserialize`.

- **G2**: Does the fixup-8 sentinel `src.contains("elemDesc.deserialize fallback: unhandled")` at `src/emit/mod.rs:4479` still hold after fixup-9's replacements? **Answer: YES** — retained throw stubs on ListPod, ListOfString, ListOfStringStringTuple, ResultListErr, ErrorContext, ListOfErrorContext, RecordAggregate, Variant, Flags, Enum, mixed-width RecordPod, Scalar-fallback, and the ultimate `_ =>` fallback all still emit the substring. Verified: only 2 of ~13 throw-stub arms are replaced.

### F-series (fixture parity + snapshot delta)

- **F1 (per-arm snapshot delta — String)**: 5 emission sites replaced across 2 fixture snapshots (`tests/expected/48-composed-async-string/root.mjs` — 2 sites; `tests/expected/48-composed-async-string-runtime/root.mjs` — 3 sites). Per-line delta: 1 line/site (the arm body is a single line). Snapshot reblesses: 2 files.

- **F2 (per-arm snapshot delta — LOHST)**: 5 emission sites replaced across 2 fixture snapshots (`49-composed-async-list-handle-string/root.mjs` — 2 sites; `49-composed-async-list-handle-string-runtime/root.mjs` — 3 sites). Snapshot reblesses: 2 files.

- **F3 (JS_RUNTIME widening reach — batch-9 sub-lesson #1 corollary)**: **THIS IS THE PROJECTION BLIND-SPOT FIXUP-8 SCOUT MISSED.** Adding `_liftString` and `_liftListOfHandleStringTuple` to `JS_RUNTIME` embeds them verbatim in EVERY emitted `.mjs`. Total emitted `.mjs` file count in `tests/expected/`: **71** (verified `find tests/expected -name '*.mjs' | wc -l == 71` at baseline `d290134`). Every one of these 71 files reblesses on the JS_RUNTIME widening (the `+18-24` lines of the two new helper bodies land in each file's prelude). Snapshot reblesses under BRANCH-A: **71** files (all `.mjs`), plus per-arm delta covers 4 of those 71 in-place (fixtures 48 + 48-runtime + 49 + 49-runtime — the arm-body change lands INSIDE the same file that also picks up the prelude widening, so the file counts as ONE rebless for two combined deltas). Net rebless projection: **71 files** total, matching fixup-8's actual (48/49 per commit-body / git-stat) — sizing methodology now correct per batch-9 sub-lesson.

- **F4 (per-fixture rebless verification)**: 4 fixtures pick up BOTH the JS_RUNTIME widening AND the arm-body change; 67 fixtures pick up ONLY the JS_RUNTIME widening. Verify at implement-time via `git diff main..HEAD -- tests/expected/48-composed-async-string-runtime/root.mjs | rg -c '^[-+][^-+]'` — expected `~30 lines` (helper additions in prelude + arm-body change at line ~2145). Same for the other 3 arm-changed fixtures; ~20 lines for the 67 helper-only fixtures.

- **F5 (sync fixtures byte-identical)**: FALSE per fixup-8 §8.5 Fence F3 partial pass — sync fixtures pick up JS_RUNTIME prelude widening (unavoidable — monolithic const), the `deserialize` field remains gated on `async_surface_seen`. Sync-invariant tests may need loosening if the new helper names trip substring-match witness assertions. Verify at implement-time via `cargo test --lib` post-widening; the two sync-invariant tests fixup-8 loosened (`p3_c4_endpoint_methods_absent_for_fixture_03_shape` and `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming`) may or may not need further loosening depending on whether `_liftString` / `_liftListOfHandleStringTuple` collide with any allowlist.

- **F6 (line-length lint)**: No line-length lint exists. The `deserialize: (m, ptr) => _liftString(m, ptr)` arm is SHORTER than the throw stub it replaces. LOHST arm same length (`_liftListOfHandleStringTuple(m, ptr, {…}, {…}, {…})` vs the equivalent throw stub). Cosmetic-only.

### B-series (batch-9 fallback-path activation probe applied at design time)

- **B1 (missing helpers)**: `_liftString` needs `_readString` (`src/marshal.rs:37`, present in JS_RUNTIME) and `_readU32` (`:17`, present). `_liftListOfHandleStringTuple` needs `_readU32`, `_readString`, and `_translateHandle` (`:473`, present). **VERIFIED all helpers are in scope at the JS_RUNTIME const's evaluation point.** No missing dependencies.

- **B2 (ambiguity in fallback resolution)**: `_liftString` — no ambiguity, direct `(m, ptr)` interpretation. `_liftListOfHandleStringTuple` — the handle-scope resolution flows through `_translateHandle` which under wac-plug's shared-table pattern short-circuits (`src/marshal.rs:511-513`) returning the source handle unchanged. Under genuine cross-scope re-mint (a multi-instance async composition — the SAME topology that surfaced would-be defect #12 in fixup-8), `_translateHandle`'s scan at `:484-498` matches by any-table lookup. **MEDIUM RISK**: if the source scope's HANDLE_TABLES entry has been dropped (garbage-collected by a prior `drop-handle` call), the scan returns `null` and `_translateHandle` throws `"resource handle N not present in scope … (freed or out-of-range)"`. Bounded by liveness contract of the future's payload — if the fixture's producer keeps the resource alive until `[future.write]` completes, the lift succeeds. Fixture 49-runtime's WAT header explicitly notes this liveness requirement.

- **B3 (aliasing gaps)**: fixup-8's would-be defect #12 fix (sibling-instance alias emission in `_schedulers` Map) MUST still hold. `_liftFuture`'s fallback scan iterates `_liveSchedulerMaps` via `schedulers.values()` — the alias entries produce DUPLICATE scheduler visits (same Scheduler object appears under multiple keys), which is idempotent for `_waitables.get(handle)` (same object queried multiple times returns same entry). Aliasing does NOT introduce a new defect at the `_liftFuture` layer. **LOW RISK confirmed.**

### C-series (arm-body soundness)

- **C1**: What if the string body pointer inside the header is stale after cross-memory memcpy? **Answer**: `_copyString` at `src/marshal.rs:335-344` rewrites the header's `ptr` field to the fresh `dstRealloc` allocation — verified `_writeU32(dstMem, dstOff, newP)` at `:342`. The lift path then reads that rewritten `ptr` from `m` (which is `s.memory` = destination-side memory). Round-trip fidelity holds.

- **C2**: What if the string body straddles a non-Uint8Array-safe memory offset (non-page-aligned or split across memory grow events)? **Answer**: `_readString`'s `_td.decode(new Uint8Array(m.buffer, p, len))` at `:38` will throw a RangeError if `p + len > m.buffer.byteLength`. Bounded by the producer's realloc contract; a well-formed producer writes valid string bodies. No mitigation in-arc.

- **C3**: What if `handle_resource_scope_idx` at emit time doesn't match the scope index the destination scheduler's memory registers under `HANDLE_TABLES`? **Answer**: Per fixup-8 §8.5 defect #11 pattern, the imported-memory `-runtime` fixtures have a memory-host + guest split where the "primary" scope index doesn't match either the memory-host's or guest's exact scope in `HANDLE_TABLES`. `_translateHandle`'s fallback scan at `:484-498` matches by any-table lookup, so the emit-baked scope index is a HINT, not authoritative. LOW RISK for fixture 48-runtime (String has no handle resolution); MEDIUM RISK for fixture 49-runtime (LOHST). See BRANCH-B.LOHST-inline-scope-scan for the mitigation.

- **C4**: What if the round-trip driver's expected sentinel shape mismatches the deserialize output? **Answer for String**: unambiguous — the driver expects a JS string `"hello"`. **Answer for LOHST**: driver acceptance depends on the return shape. Since NO driver for 49-runtime is authored in-arc (deferred per §2), this is a non-issue for fixup-9's Layer-2 acceptance. When fixup-10 authors the 49-runtime driver, the shape decision falls to that arc (Open Question Q3 primes it).

### D-series (JS_RUNTIME monolithic-const propagation — batch-9 corollary)

- **D1**: Every fixture's `.mjs` prelude picks up both new helpers regardless of whether the fixture ever invokes them. **Correct-by-design** — the JS_RUNTIME const is verbatim-embedded per fixup-8 §8.5 sub-lesson #1. Zero mitigation needed; document in POST-VERIFY.

- **D2**: Any sync-invariant test that greps prelude for "no async helpers present" will trip on `_liftString` / `_liftListOfHandleStringTuple` if either name matches the invariant's substring watchlist. Verify at implement-time via `cargo test --lib`; loosen witness assertions where necessary (fixup-8 precedent at `p3_c4_endpoint_methods_absent_for_fixture_03_shape`).

## §7. Test plan

### Layer 1 (`cargo test --lib`) — new fixup-9 tests in `src/emit/mod.rs`

Insert after `p3_c8_runtime_fixup_8_predecessor_arcs_hold` (line to be resolved at implement-time).

1. **`p3_c8_runtime_fixup_9_elem_desc_string_deserialize_replaces_stub`** — Layer-1 emitter-source test. Locks: `element_descriptor_pair_for_prim` in `src/emit/transpile.rs` (via `include_str!("transpile.rs")`) contains `deserialize: (m, ptr) => _liftString(m, ptr)` AND does NOT contain `"unhandled String at fixup-8 (no _liftString helper in scope)"`. Refutes: String arm regression to throw stub.

2. **`p3_c8_runtime_fixup_9_elem_desc_lohst_deserialize_replaces_stub`** — Layer-1 emitter-source test. Locks: `element_descriptor_pair_for_prim` source contains `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,` AND does NOT contain `"unhandled ListOfHandleStringTuple at fixup-8"`. Refutes: LOHST arm regression.

3. **`p3_c8_runtime_fixup_9_marshal_has_lift_string_helper`** — Layer-1 runtime-helper test. Locks: `crate::marshal::JS_RUNTIME` contains `function _liftString(m, ptr) {` AND `return _readString(m, p, l);`. Refutes: helper dropped or renamed.

4. **`p3_c8_runtime_fixup_9_marshal_has_lift_lohst_helper`** — Layer-1 runtime-helper test. Locks: `crate::marshal::JS_RUNTIME` contains `function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {` AND `_translateHandle(handleScopeIdx, handleScopeIdx,`. Refutes: LOHST helper dropped or its scope-hint discipline changed.

5. **`p3_c8_runtime_fixup_9_snapshot_no_string_stub`** — BRANCH-D2. Snapshot-shape lint on `tests/expected/48-composed-async-string/root.mjs` and `48-composed-async-string-runtime/root.mjs`: assert `!body.contains("unhandled String at fixup-8")`. Refutes: emit-arm regression that re-introduces throw stub.

6. **`p3_c8_runtime_fixup_9_snapshot_no_lohst_stub`** — BRANCH-D2. Snapshot-shape lint on `tests/expected/49-composed-async-list-handle-string/root.mjs` and `49-composed-async-list-handle-string-runtime/root.mjs`: assert `!body.contains("unhandled ListOfHandleStringTuple at fixup-8")`.

7. **`p3_c8_runtime_fixup_9_predecessor_arcs_hold`** — Extends the widening pattern from fixup-8. Re-asserts every fixup-{1..8} witness lives + adds fixup-9 sentinels (`_liftString` in `JS_RUNTIME`, `_liftListOfHandleStringTuple` in `JS_RUNTIME`, both stubs gone in emit-arm sentinels). Same idiom as `p3_c8_runtime_fixup_8_predecessor_arcs_hold`.

### Layer 2 (`cargo test --test roundtrip`) — new String round-trip

- **`composed_async_string_round_trip`** — new test entry. Instantiate fixture 48-runtime, transpile, run driver, assert `ROUNDTRIP_OK hello`. Un-ignored on BRANCH-A landing. Suite grows from 3 passing to 4 passing.

### Layer 3 (widening-lint witness — OPTIONAL)

- Fixup-8's `p3_c8_runtime_fixup_8_snapshot_deserialize_count` (if it landed under BRANCH-D of fixup-8; verify at implement-time — the fixup-8 doc marked it as OPTIONAL) — no change needed; the `deserialize:` count per fixture stays equal to the `_bridgeEndpoint` count. Rebless-neutral.

### `--features asyncify` cold-build cost mitigation (batch-7 lesson #5)

Same pre-warm strategy as fixup-8: Step 0 of implement runs `cargo build --features asyncify --test roundtrip --release` in the background before any code edits. Fixup-9's asyncify parity fence: `cargo test --features asyncify --test roundtrip composed_async_string_round_trip` passes.

## §8. Fixture activation plan (per task brief §Fixture activation plan)

### Which fixtures first execute the un-thrown deserialize path?

**Fixture 48-composed-async-string-runtime** (String arm): fully activated by the NEW `composed_async_string_round_trip` test. Driver invokes `exports["do-work"]()` → returns `Promise<Promise<string>>` → outer resolves to a future handle → JS-side `_liftFuture(handle)` is invoked at the emit-side `_liftFuture(values[0])` in the async-export wrapper → `_futureTable` miss → fallback scan finds the entry in the consumer scheduler's `_waitables` → `s.futureRead(handle, scratch, 1)` await → `rec.deserialize(s.memory, scratch)` fires — which IS the new `_liftString(s.memory, scratch)` call — reads (ptr, len) → decodes UTF-8 → returns `"hello"`. **This is the first fixture whose deserialize activation goes end-to-end under `cargo test`.**

**Fixture 49-composed-async-list-handle-string-runtime** (LOHST arm): NOT activated end-to-end in-arc. The WAT header at `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` explicitly documents: "the "runtime" suffix denotes intrinsic-dispatch wiring for snapshot fidelity, NOT that this WAT round-trips end-to-end under Node. Actual round-trip execution requires (a) a live host-side T resource insertion via `_hostResources.insertT` and (b) the bridge pump's list-of-handle-tuple cross-mint path to survive; neither is exercised by `cargo test --lib`." Fixup-9 lands the LOHST deserializer's snapshot shape (fail-loud stub replaced) but the runtime activation deferred to fixup-10 or later once host-resource wiring lands.

### How do you verify fixture 48-runtime actually invokes `deserialize` rather than the fast `_futureTable` path?

Two independent verifications, both required:

1. **Emit-side witness**: the emitted `.mjs` at `tests/expected/48-composed-async-string-runtime/root.mjs` line ~2187 (the OUTER `_bridgeEndpoint` call site's `taskReturn(_bridged)`) hands a bridged handle to the JS-side driver. Bridged handles come from `_bridgeEndpoint`'s `dstScheduler.futureNew(elemDesc)` at `src/marshal.rs:1004` — they are registered in `dstScheduler._waitables`, NOT in the module-scope `_futureTable`. Therefore `_liftFuture`'s `_futureTable.get(handle)` at `:146` throws immediately, control flows to the fallback scan at `:159`.

2. **Runtime-execution witness**: at implement-time, add a temporary `console.log` (or a permanent debug hook wrapped behind a `DEBUG_LIFT_FUTURE` env-var flag) inside `_liftFuture`'s fallback path at `src/marshal.rs:159` OR in the `_liftString` helper body. Run the driver once, confirm the log fires. Remove the debug hook before commit. Alternative: assert via a `_liftFuture` call-count sentinel injected into a test-only wrapper — but that expands scope. Recommend the temporary log verification during implement, no permanent code addition.

Alternative programmatic verification: instrument the JS_RUNTIME `_liftFuture` fallback with a call counter (`globalThis.__liftFutureFallbackCount = (globalThis.__liftFutureFallbackCount || 0) + 1;` inserted before the `s.futureRead` await), invoked from the round-trip driver post-await via `if (globalThis.__liftFutureFallbackCount === 0) console.error("ROUNDTRIP_FAIL fallback path never fired — fast _futureTable path masked the test")`. Removes the "did the fallback ACTUALLY fire" ambiguity. Bounded to +2 lines in JS_RUNTIME + +3 lines in driver. **RECOMMENDED** — this is the fallback-path activation probe made permanent, and it locks the arc's proof of end-to-end activation into the test surface.

## §9. Cascade projection (batch-9 rule — speculative defects primed for implement to probe)

**Speculative defect #13 candidate — "string body straddles the fixup-8 sibling-scheduler realloc fallback"**: `_liftFuture` at `src/marshal.rs:159-198` selects the destination scheduler `s` from `schedulers.values()`. Under the imported-memory pattern (fixture 48-runtime shares this shape with 46-runtime / 47-runtime), the memory-host scheduler and guest scheduler each appear in `schedulers.values()`. If the fallback scan hits the memory-host scheduler first (typical order in the emit-registered map), `s.memory` is correct (memory-host owns the memory) but `s.realloc` is undefined (memory-host lacks `cabi_realloc`) — the fixup-8 sibling-scheduler realloc fallback at `:176-191` scans for a functional realloc from a sibling with matching memory. The scratch allocation succeeds, the `s.futureRead` await succeeds (the peer's payload memcpy runs into scratch — but wait, `s` is the memory-host scheduler, whose `futureRead` may not exist either).

Investigate at implement-time: does the memory-host scheduler carry a functional `futureRead`? The `Scheduler` class body at `src/marshal.rs:~1500+` defines `futureRead` unconditionally on every instance — but its `_waitables` lookup at `:1667` only resolves if the handle was registered on THIS scheduler. Under the alias emission at fixup-8 §8.5 defect #12 fix, the memory-host scheduler and guest scheduler share the SAME Scheduler instance in `_schedulers` (via aliasing). So `s._waitables.get(handle)` on the memory-host key resolves to the same waitables entry as on the guest key. **Alias emission neutralizes this speculative defect.** But verify at implement-time via console.log or a diagnostic assertion.

**Speculative defect #14 candidate — "LOHST handle-scope index mismatch under wac-plug shared-table pattern"**: `_liftListOfHandleStringTuple` invokes `_translateHandle(handleScopeIdx, handleScopeIdx, handle, borrow)` where `handleScopeIdx` is emit-baked from `WitPrimType::ListOfHandleStringTuple.handle_resource_scope_idx`. Under wac-plug shared-table (`_translateHandle:511-513` short-circuit when srcTable === dstTable), the returned handle is the source handle unchanged — meaning the JS caller receives a handle whose value points into the SHARED HANDLE_TABLES. But under a multi-instance composition where scopes' tables diverge, the emit-baked `handleScopeIdx` may be from the PRODUCER'S scope, but the payload arrives in the CONSUMER'S scope (per the `_bridgeEndpoint` cross-mint). Would the lift path pick up the wrong scope's table?

Fixup-8 §8.5 defect #12 fix (sibling-instance aliasing on `_schedulers`) does NOT alias `HANDLE_TABLES` — that's a separate registry. The fallback scan at `_translateHandle:484-498` matches by ANY-table lookup, so wac-plug's shared-table pattern short-circuits correctly. But under a genuine cross-scope re-mint the emit-baked scope index may miss the re-minted destination table. **This is speculative** — fixture 49-runtime's end-to-end activation is deferred, so this defect would surface at fixup-10 or later. Documented so the implement team primes the probe.

**Speculative defect #15 candidate — "sync-invariant test collision on new helper names"**: at least one sync-invariant test in `src/emit/mod.rs` may grep the JS_RUNTIME prelude for "no async helper leaks" (batch-9 arc-2 loosened two such tests: `p3_c4_endpoint_methods_absent_for_fixture_03_shape` and `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming`). Adding `_liftString` might collide with a substring watchlist that already allows `_readString`/`_writeString` (since those are used in sync helpers too). Adding `_liftListOfHandleStringTuple` is less likely to collide (the identifier is more specific). Verify at implement-time by running `cargo test --lib` post-widening; loosen witness assertions where necessary.

## §10. Open questions (5-7 that unlock implement)

1. **Q1 — Inline arm body vs `JS_RUNTIME` helper for `_liftString`**: Should the String arm emit `deserialize: (m, ptr) => _liftString(m, ptr)` (calling a JS_RUNTIME helper) or `deserialize: (m, ptr) => _readString(m, _readU32(m, ptr), _readU32(m, ptr + 4))` (inline)? Design recommends helper for symmetry with `_copyString`, but inline is one fewer indirection. Implementer chooses at Step 1; commit body message should say why. Answer: **DEFAULT helper**; escape hatch is inline if the JS_RUNTIME widening's sync-invariant collision proves prohibitive.

2. **Q2 — Handle to `_translateHandle` for LOHST lift**: Should `_liftListOfHandleStringTuple` pass `handleScopeIdx` as BOTH src and dst (design's choice, wac-plug shared-table friendly), or `null`/`undefined` and rely on the fallback scan at `:484-498`? The design chooses same-scope hint (`handleScopeIdx, handleScopeIdx`) — it's a stable no-op for shared-table AND falls back to any-table scan if the entry isn't in that specific scope. Answer: **same-scope hint** (`handleScopeIdx, handleScopeIdx, handle, borrow`).

3. **Q3 — Deferred: LOHST return shape** `Array<[handleVal, string]>` (tuple/positional, canonical WIT `tuple<own<T>, string>` shape) vs `Array<{ 0: handleVal, 1: string }>` (indexable-object literal, symmetric with `RecordPod` uniform-u32 arm). Design defaults to the tuple/positional Array-of-Array shape for two reasons: (a) it's the canonical WIT tuple representation matching how JS destructures `for (const [h, s] of result)`; (b) no round-trip driver in-arc, so the shape choice can be deferred to fixup-10 when the fixture 49-runtime driver is authored. Implementer MAY revise to indexable-object if a preliminary driver sketch surfaces a preference. Answer: **tuple/positional Array-of-Array** unless a driver sketch demands otherwise.

4. **Q4 — Should fixup-9 also thread the `_liftFuture` fallback-path activation counter into JS_RUNTIME**? The batch-9 sub-lesson #2 rule (fallback-path activation probing) argues for a permanent instrumentation so a future fixture that hits the fallback path never silently no-ops. Bounded to +2 lines in JS_RUNTIME + +3 lines in the round-trip driver. Answer: **YES — recommended**. See Touch-point C's "programmatic verification" note.

5. **Q5 — Snapshot delta projection: is 71 correct?** Fixup-8's actual delta was 48 (per commit-body) / 49 (per git-stat). At baseline `d290134` (fixup-8 + batch-14 A/B landed), the emitted `.mjs` count is **71** (verified `find tests/expected -name '*.mjs' | wc -l == 71`). Fixup-9's widening adds ~24 lines to JS_RUNTIME (both helpers combined); every one of the 71 files reblesses that ~24-line prelude delta. Plus 4 fixtures pick up the per-arm change (extra ~2 lines each). Total projected delta: 71 files reblessed, ~1700 net snapshot lines. Answer: **71 files, ~1700 net snapshot lines**. Verify at implement-time via `git diff main..HEAD -- tests/expected/ --stat | tail -1`.

6. **Q6 — Piggyback consolidation (`_makeLiftedDeserializer` factory)**: after fixup-9 lands, `element_descriptor_pair_for_prim` has 8 non-throw-stub `deserialize` arm expressions and ~13 throw-stub arms. Consolidation via a `deserialize_expr_for_prim(&WitPrimType) -> String` helper (fixup-8 §4 "deferred alternative shape") is now feasible with meaningful reuse. Should fixup-9 land the consolidation in-arc as a piggyback (like BRANCH-D of fixup-8's rename + dead-else)? Answer: **DEFER to a separate `C8-consolidate-deserialize-arm` follow-up arc**. Reason: fixup-9 scope is already 2-arm-body + 2-helper + 1-driver + 1-test + 7-witness. Adding an arm-body factor pattern touches every arm and expands the fence surface. Consolidation is a Layer-1-only refactor with zero snapshot delta — perfect for a small standalone arc.

7. **Q7 — Should the `_liftString` helper handle `len === 0` specially?** Current `_readString` invokes `_td.decode(new Uint8Array(m.buffer, p, 0))` which returns `""` cleanly, so a `len === 0` guard is not strictly required. But the design sketch above at Touch-point B1 shows `if (l === 0) return "";` — this is a defensive early-return that also avoids constructing a zero-length Uint8Array. Matches `_copyString` at `:339` (`if (l === 0) { ...; return; }`) for symmetry. Answer: **YES include the `len === 0` early return** for symmetry with `_copyString`. Bounded to +2 lines.

## §11. Snapshot delta projection (summary — batch-9 corollary applied)

- **JS_RUNTIME widening reach**: ~+24 lines added to the JS_RUNTIME const string (both new helpers combined + their comment banners). This delta lands in EVERY emitted `.mjs`. Total `.mjs` file count in `tests/expected/`: **71**. Every one of the 71 files reblesses on this widening alone.

- **Emit-arm delta reach**: 4 fixtures (48-composed-async-string, 48-composed-async-string-runtime, 49-composed-async-list-handle-string, 49-composed-async-list-handle-string-runtime) pick up per-arm body replacements at their existing emit sites. Combined with the JS_RUNTIME delta, these 4 fixtures are the "large delta" fixtures (~30 lines net each). The other 67 fixtures are "small delta" (~24 lines net — prelude widening only).

- **Total projected snapshot rebless**: **71 files**, roughly **1700 net snapshot lines** added.

- **Distinct from fixup-8 projection method**: fixup-8's original §5.F1 projected 11 fixtures based on the emit-side scan alone (per §5.F1 baseline `rg -l "_bridgeEndpoint\(_schedulers" tests/expected/*/root.mjs | wc -l == 11`). Actual was 48 due to JS_RUNTIME reach. Fixup-9's projection accounts for both delta components at design time per batch-9 sub-lesson #1. Confidence in the 71-file count is HIGH; confidence in the exact per-file line delta is MEDIUM (the JS_RUNTIME widening's exact line count depends on comment banner formatting).

## §12. Acceptance

Every fixup-9 fence is landing-gate:

1. **BRANCH-A landing acceptance**:
   - `tests/expected/48-composed-async-string-runtime/root.mjs:~2145` emits `deserialize: (m, ptr) => _liftString(m, ptr)` (replaces stub).
   - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:~2186` emits `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, true, false, 0)` (replaces stub).
   - Both stubs gone from ALL 4 affected fixture snapshots: `rg -c "unhandled String at fixup-8" tests/expected/ == 0` AND `rg -c "unhandled ListOfHandleStringTuple at fixup-8" tests/expected/ == 0`.
   - `crate::marshal::JS_RUNTIME` contains `function _liftString(m, ptr)` AND `function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx)`.
   - `composed_async_string_round_trip` passes with `ROUNDTRIP_OK hello`.
   - Every fixup-{1..8} witness continues to pass (`p3_c8_runtime_fixup_9_predecessor_arcs_hold`).

2. **Cascade-hold acceptance**:
   - `cargo test --lib p3_c8_runtime_fixup_1_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_5_ p3_c8_runtime_fixup_6_ p3_c8_runtime_fixup_7_ p3_c8_runtime_fixup_8_ p3_c8_runtime_fixup_9_ 2>&1 | rg 'test result: ok\.'` count matches or exceeds pre-arc baseline.

3. **Snapshot rebless acceptance**:
   - `git diff main..HEAD -- tests/expected/ --stat | tail -1` shows ~71 files changed, ~1700 lines net insertion.
   - Sync-only fixture prelude widening under `find tests/expected -name '*.mjs' | xargs rg -l '_liftString'` returns all 71 files.

4. **Fallback-path activation acceptance** (if Q4 answered YES):
   - `_liftFuture` fallback path counter fires ≥1 time when `composed_async_string_round_trip` runs.
   - Driver sentinel `ROUNDTRIP_FAIL fallback path never fired` NOT emitted.

## §13. Piggyback / atomicity discipline

Land BRANCH-A + BRANCH-D2 (snapshot no-stub lints) atomically per commit. BRANCH-F (consolidation) defer to a separate arc. If BRANCH-C (would-be defect) surfaces, fix in-arc under cascade-shakeout discipline per fixup-8 sub-lesson #3.

## §14. Reference cross-links

- `docs/design-async-phase-c8-runtime-fixup-8.md` — immediate precedent. Fixup-9 inherits fixup-8's Touch-point B (`_liftFuture` fallback body) and Touch-point A's `deserialize` field addition; fixup-9 populates two more of Touch-point A's per-arm expressions.
- `docs/design-async-phase-c6j-cross-memory-payloads.md` — design cousin. `_copyString` (fixup-9 §4 Touch-point B1's symmetric predecessor) and `_copyListOfHandleStringTuple` (Touch-point B2's symmetric predecessor) landed here.
- `docs/design-async-phase-c8-consolidate-async-task-factories.md` — precedent for the consolidation pattern flagged in Q6.
- `docs/design-async-phase-c6h-follow-1-stream-error-context.md` — precedent for the snapshot-only landing pattern (fixture 50 shape-lock without runtime driver). Relevant to the fixture 49-runtime deferral rationale in §2.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` — batch-9 fallback-path activation probe rule applied throughout §5 and §9. Also §11 snapshot-delta projection corollary.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-7-design-oversights.md` — batch-7 elemDesc field enumeration + WL-B prefix-overlap lessons applied at §4.5 (verified in-tree enumeration) and §6.G-series (WL-B interaction verification).
