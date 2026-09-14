# Phase C C6i — Dynamic elemDesc Scratch + >8-byte Aggregate Payload Emission

Scope-focused distilled design for the C6g follow-up landing (`docs/design-async-phase-c6g-aggregate-payloads.md` §Follow-up "C6i"). C6g gated its aggregate elemDesc arms (`RecordPod` / `RecordAggregate` / `Variant` / `Flags` / `Enum`) behind `size <= 8` because the runtime `_bridgeEndpoint`'s scratch is hardcoded `dstScheduler.realloc(0, 0, 8, 8)` at `src/marshal.rs:880` — a memcpy of a 12-byte record would overrun. C6i lifts this cap by (a) widening the elemDesc closure contract with optional `size` + `align` fields, (b) teaching `_bridgeEndpoint` (and its sibling scratch sites `futureNewFromPromise:1751` / `streamNewFromAsyncIterable:1798`) to read those fields with default-8 fallbacks and drive `realloc(0, 0, align, size)` dynamically, (c) dropping the `size <= 8` guard on C6g's five aggregate arms, and (d) authoring a fresh fixture 47 whose future payload is `tuple<u32,u32,u32>` (12 bytes, align 4) — chosen because BOTH size and align differ from the old hardcoded 8/8 defaults, so the emitted snapshot can refute stale hardcoding on either axis. Fixture 45 (scalar u32 payload) stays BYTE-IDENTICAL — its emission never carries size/align fields and the runtime's `?? 8` fallback preserves the 8/8 semantics. Fixture 46 (aggregate 8-byte payload) DRIFTS by one line: the elemDesc object literal gains `size: 8, align: 4` fields (Fence #6 relaxation, small blast — see §2). Baseline: `main` at `ecf3cff`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6i/`.

## §0. Load-bearing audit (four questions with cited answers)

### Q1. Current elemDesc call-site contract inside `_bridgeEndpoint`

**Answer: the runtime accesses NO structural field of `elemDesc` directly inside `_bridgeEndpoint` — the object is forwarded WHOLESALE to `dstScheduler.futureNew(elemDesc)` / `dstScheduler.streamNew(elemDesc)` at `src/marshal.rs:870-871`.** The signature is:

```
function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)   // src/marshal.rs:846
```

Inside the body: (a) the object is passed to `dstScheduler.streamNew(elemDesc)` or `dstScheduler.futureNew(elemDesc)` (`src/marshal.rs:870-871`); (b) those two scheduler methods (`futureNew` at `src/marshal.rs:1348-1371`, `streamNew` at `src/marshal.rs:1434-1458`) read exactly ONE field — `elemDesc.copy` — and stash it on the readable/writable rec at `1354, 1362, 1440, 1448`. The rendezvous copies fire via `w.rec.copy(this.memory, src.ptr, ptr)` at `1382, 1403, 1493, 1516`; those all pass ONE memory (same-scope memcpy). No other elemDesc field is currently dereferenced by the bridge path.

Enumerating all 7 EMISSION sites of `_bridgeEndpoint(...)` (rg -n '_bridgeEndpoint\('):
1. `src/emit/transpile.rs:8882-8884` — cross-scope trampoline arg-position Endpoint arm.
2. `src/emit/transpile.rs:9311-9313` — cross-scope trampoline return-position Endpoint arm.
3. `src/emit/transpile.rs:9689-9691` — ctx-typed trampoline arg-position Endpoint arm (wac-plug path — unreachable from fixtures 45/46/47).
4. `src/emit/transpile.rs:9808-9810` — ctx-typed trampoline return-position Endpoint arm (same).
5. `tests/expected/45-composed-async/root.mjs:1808` — blessed scalar-u32 elemDesc.
6. `tests/expected/46-composed-async-record/root.mjs:1821` — blessed 8-byte record elemDesc.
7. `src/marshal.rs:846` — the prelude definition itself.

All 4 EMISSION sites (#1-#4) share ONE elemDesc position — the trailing arg. All 7 call sites splat whatever string `element_descriptor_pair_for_prim` returned; none of them consume elemDesc positionally as separate args. **Additive extension to the object literal has zero fan-out cost.**

### Q2. Scratch allocation site + realloc contract

**Answer: ONE hardcoded scratch site inside `_bridgeEndpoint` at `src/marshal.rs:880`, plus TWO structurally identical sites OUTSIDE `_bridgeEndpoint` at `src/marshal.rs:1751` and `src/marshal.rs:1798`.**

`_bridgeEndpoint`'s inner pump allocates:
```
const ptr = dstScheduler.realloc(0, 0, 8, 8);   // src/marshal.rs:880
```
The two zeros mean `old_ptr=0, old_size=0` — the realloc-as-alloc convention (a fresh allocation because there is no prior region to grow). The `Scheduler.realloc` field is populated at `src/marshal.rs:1285` (`this.realloc = opts.realloc`) from `_makeScheduler`'s `opts.realloc` at `2105`, which in turn accepts the wasm module's `cabi_realloc` export. Canonical ABI declares `cabi_realloc: (old_ptr:i32, old_size:i32, align:i32, new_size:i32) -> i32`. So `realloc(0, 0, 8, 8)` = fresh 8-byte aligned-8 allocation. To widen: replace `8, 8` with `align, size` sourced from elemDesc (see §2).

The two OTHER hardcoded sites are in JS-caller-facing helpers, not `_bridgeEndpoint`:
- `src/marshal.rs:1751` inside `futureNewFromPromise(promise, elemDesc)` at 1737.
- `src/marshal.rs:1798` inside `streamNewFromAsyncIterable(iter, elemDesc)` at 1781.

Both call `elemDesc.serialize(this.memory, value, ptr)` immediately after — same silent-overrun bug for >8-byte aggregate payloads if a JS caller ever hands one in. The C6i design treats these as IN SCOPE for the same widening (the fix is 3 lines each, uses the same `?? 8` fallback discipline, and avoids leaving a data-corruption footgun in the runtime after a supposedly comprehensive fix). If left alone, these would be a natural C6j re-open — but folding them in here is 6 LoC and preserves the invariant "every `realloc(0, 0, 8, 8)` scratch in marshal.rs consults elemDesc size/align."

### Q3. Emission-site fan-out for `element_descriptor_pair_for_prim`

**Answer: SEVEN emission sites, all consuming the return string identically (splat into an object-literal position). Zero call-site churn under an additive-field widening.**

Call sites (rg -n 'element_descriptor_pair_for_prim(' src/):
1. `src/emit/transpile.rs:6529` — `emit_future_or_stream_new_dispatch` (canon `future.new` / `stream.new` intrinsics).
2. `src/emit/transpile.rs:8878` — cross-scope trampoline arg-position Endpoint arm.
3. `src/emit/transpile.rs:9302` — cross-scope trampoline return-position Endpoint arm.
4. `src/emit/transpile.rs:9685` — ctx-typed trampoline arg-position Endpoint arm.
5. `src/emit/transpile.rs:9799` — ctx-typed trampoline return-position Endpoint arm.
6. `src/emit/js.rs:1923` — consumer-role Future wrap-site (`_scheduler.futureNewFromPromise(expr, desc)`).
7. `src/emit/js.rs:1934` — consumer-role Stream wrap-site (`_scheduler.streamNewFromAsyncIterable(expr, desc)`).

All seven use the return string as the SECOND arg of a call/return in the same syntactic slot — `... , {returned-elemDesc-literal})`. There is no positional destructuring, no field-name manipulation, no wrapping/unwrapping. Widening the object literal is transparent to every caller.

### Q4. Scalar arm impact under a size/align widening

**Answer: if the widening is additive on the OBJECT LITERAL and each scalar arm gains a `size: N, align: M` field, fixture 45's blessed snapshot at line 1808 WILL drift (Fence #7 relaxation required).** The current scalar arms at `src/emit/transpile.rs:6461-6479` emit:
- u8: `{ copy: ..._writeU8..., serialize: ..._writeU8... }` — would need `size: 1, align: 1`.
- u16: same shape with `_writeU16` — `size: 2, align: 2`.
- u32: `{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) }` — would need `size: 4, align: 4`.
- f32: `_writeF32` — `size: 4, align: 4`.
- u64: `_writeU64` — `size: 8, align: 8`.
- f64: `_writeF64` — `size: 8, align: 8`.

Fixture 45's transpile-role snapshot at `tests/expected/45-composed-async/root.mjs:1808` emits the u32 scalar closure verbatim. Under a **naive** option-A widening (every arm always emits size/align), the line becomes `..., size: 4, align: 4 })` and Fence #7 breaks.

**However, the runtime-side-default option (C) — read `elemDesc.size ?? 8` / `elemDesc.align ?? 8` — leaves the scalar emission arms UNCHANGED. Fixture 45 is byte-identical.** The u32 case runs correctly under the fallback: 8 >= 4 for both align and size — over-allocating one word wastes 4 bytes per rendezvous but is semantically sound (a 4-byte write into an 8-byte-aligned 8-byte slot is legal). For the u8/u16 cases the same over-allocation holds. For u64/f64 the fallback is exact. **Fence #7 CAN be held.**

### Gating conclusion

Q1 (no fields read, whole-object forward) + Q3 (7 call sites, uniform splat, zero fan-out) ⇒ the widening is CLEANLY additive on the object literal. Q2 (one primary scratch site + two sibling sites in helpers) ⇒ the runtime change is 3 identical 3-line diffs. Q4 (scalar arms need NOT gain size/align under option C's `?? 8` default) ⇒ **Fence #7 (fixture 45 byte-identical) can be HELD.** Fixture 46's aggregate emission WILL gain size/align — Fence #6 relaxation for a single fixture, single line — see §2. The design proceeds under **option (C-uniform-aggregates)**: aggregate arms always emit size/align, scalar arms don't, runtime defaults absent fields to 8.

## §1. Fences (numbered, referenced by later steps)

C6i carries C6g fences forward. Fence #3 (marshal.rs untouched) is EXPLICITLY RELAXED — C6i is the first arc since C4 to re-open marshal.rs, and the scope is surgically minimal: three `realloc(0, 0, 8, 8)` sites become `realloc(0, 0, elemDesc.align ?? 8, elemDesc.size ?? 8)` (or the equivalent unpacked pattern). Fence #14 (aggregate size ≤ 8) is REMOVED — the five aggregate arms drop their guards. Fence #6 (fixture 46 byte-identical) is RELAXED to a single-line drift per §2. Fence #7 (fixture 45 byte-identical) is HELD. Two new fences: #16 (dynamic scratch parity — every hardcoded 8/8 in marshal.rs is either widened or an explicit escape) and #17 (fixture 47 shape lock).

**#1. `_makeScheduler` factory** at `src/marshal.rs:2091` UNCHANGED. Tripwire: `git diff main..HEAD -- src/marshal.rs` restricts to `_bridgeEndpoint` + `futureNewFromPromise` + `streamNewFromAsyncIterable`.

**#2. `_lookupScheduler` at `src/marshal.rs` UNCHANGED.** Same tripwire.

**#3. EXPLICITLY RELAXED — `_bridgeEndpoint` body may change AT THE SCRATCH ALLOCATION LINE ONLY.** The signature at `src/marshal.rs:846` is UNCHANGED (still `elemDesc` as the seventh arg). The pump loop is UNCHANGED except line 880 (and lines 1751, 1798 in the sibling helpers) which become dynamic reads of `elemDesc.size` / `elemDesc.align`. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^[-+]' | wc -l` ≤ 30 (three sites × ~3 lines × 2 for +/− ≈ 18-24 lines of diff, comfortably under 30 including comment updates).

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2) unchanged. Tripwire: `git diff tests/expected/ | rg '^-.*_wasmImports\['` returns zero.

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.**

**#6. RELAXED — fixture 46's snapshot drifts by ONE LINE (line 1821 elemDesc literal gains `size: 8, align: 4`).** Blast: the two-line-count refutation `snap.matches("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)").count() >= 1` from `p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site` continues to pass (the substring is still present); only the object literal's trailing content changes. Tripwire post-Step 4: `git diff tests/expected/46-composed-async-record/root.mjs | rg '^[-+]' | wc -l` == 4 (two changed lines = 2 removals + 2 additions).

**#7. HELD — fixture 45's snapshot BYTE-IDENTICAL.** Scalar-arm emission is not touched. Tripwire post-Step 4: `git diff tests/expected/45-composed-async/root.mjs` empty.

**#8. Fixture .wasm regeneration boundary.** Fixtures 40-46's .wasm are NOT regenerated. Fixture 47's .wasm is NEWLY BUILT once (via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12.wat -o tests/fixtures/wasm/47-composed-async-record-12.wasm`) and thereafter frozen. Tripwire: `git status tests/fixtures/wasm/` shows only fixture 47's new blob post-Step 3.

**#9. `emit_cross_scope_trampoline_body` invariants — arm bodies for non-Endpoint arms UNCHANGED.** C6i touches only `element_descriptor_pair_for_prim` (and via that, the ONE call site the Endpoint arms use). Trampoline body arms for scalar/string/list/handle/recordpod/etc. are not modified.

**#10. `.d.ts` fixture files unchanged for every fixture including new fixture 47.** Transpile emit does not produce `.d.ts`. Tripwire: `ls tests/expected/47-composed-async-record-12/` returns exactly `root.mjs`.

**#11. No `todo!()` / `unimplemented!()` / `panic!()` / fail-loud runtime throw closure in production paths.** Aggregate arms emit real `_copyBytes` calls. Tripwire: `rg -n 'throw new Error.*payload' tests/expected/47-composed-async-record-12/root.mjs` returns ZERO.

**#12. Prior-art `_translateHandle` at `src/marshal.rs:288-330` UNCHANGED.**

**#13. Snapshot invocation for fixture 47 uses `run_transpile_wasm`.** Tripwire post-C6i: `rg -n 'run_transpile_wasm' tests/snapshots.rs` returns exactly ONE definition + THREE call sites (fixtures 45, 46, 47).

**#14. REMOVED — the C6g `size <= 8` guards on the five aggregate arms are DROPPED.** The aggregate factory arms fire for any `RecordPod` / `RecordAggregate` / `Variant` / `Flags` / `Enum` regardless of size. Tripwire (Layer-1): `p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes` asserts a synthetic `RecordPod { size: 12, align: 4, .. }` now emits `_copyBytes(m, src, m, dst, 12)` and `size: 12, align: 4`.

**#15. Fixture 47's WAT declares EXACTLY `future<tuple<u32,u32,u32>>` (12-byte / align-4 POD payload).** No streams, no >12-byte payload, no pointer-carrying payload. Rationale: 12/4 is the smallest shape that differs from the old hardcoded 8/8 on BOTH axes — refutes stale size hardcoding (would emit 8 instead of 12) AND stale align hardcoding (would emit 8 instead of 4). A future C6j fixture would extend to string/list payloads. Tripwire: `rg -c 'future .tuple' tests/fixtures/wat/47-composed-async-record-12.wat` == 1; `rg -c 'stream' tests/fixtures/wat/47-composed-async-record-12.wat` == 0.

**#16. NEW — Dynamic scratch parity.** EVERY hardcoded `realloc(0, 0, 8, 8)` in `_bridgeEndpoint` + `futureNewFromPromise` + `streamNewFromAsyncIterable` is either replaced with `realloc(0, 0, elemDesc.align ?? 8, elemDesc.size ?? 8)` OR — if intentionally left as an explicit 8-byte allocation for a documented reason — carries an inline comment `// C6i escape: <reason>`. Tripwire: `rg -c 'realloc\(0, 0, 8, 8\)' src/marshal.rs` returns 3 pre-C6i and 0 post-C6i (the two escapes at lines 43 and 58 for other prelude helpers stay; they're not on the endpoint path).

**#17. NEW — Fixture 47 emits `size: 12, align: 4` on its elemDesc literal.** Tripwire: `rg -c 'size: 12, align: 4' tests/expected/47-composed-async-record-12/root.mjs` >= 1.

## §2. Contract choice — option (C-uniform-aggregates) recommended

**Choice: option (C-uniform-aggregates).** Widen the elemDesc closure to carry OPTIONAL `size` + `align` fields; the runtime reads `elemDesc.size ?? 8` / `elemDesc.align ?? 8`; the emitter attaches size/align on AGGREGATE arms only (scalar arms untouched).

**Rationale.** Options (A) — additive fields on every arm — and (B) — positional args on `_bridgeEndpoint` — both force fixture 45 to re-bless (Fence #7 relaxation) for zero runtime-correctness gain: the scalar u32 payload works correctly under a `?? 8` fallback because 8/8 over-aligns and over-sizes safely (both dimensions satisfy the u32's 4/4 requirements). Fixture 45's Fence #7 byte-stability guarantee was hard-won across C6d, C6e, C6f, and C6g — four consecutive arcs held it — and no correctness concern motivates breaking it in C6i. Meanwhile, option (C-uniform-aggregates) sheds ONLY Fence #6 (fixture 46), and the C6g-blessed emission there gains a strictly informative extension (`size: 8, align: 4` — no closure body change), so the fixture 46 rebless is a single-line diff whose text describes the payload's REAL layout more accurately than the pre-C6i emission did. The Fence #6 relaxation is justified as "we are evolving the aggregate contract; scalars were already on a separate arm before this arc."

Option (A) rejected: gives up Fence #7 for a redundant precision improvement on scalars.
Option (B) rejected: (i) gives up Fence #7; (ii) grows the runtime API surface (`_bridgeEndpoint` signature widens from 7 to 9 args); (iii) fan-out cost is higher — 4 emission sites in transpile.rs each grow two args, versus 0 call-site changes under (A) / (C).
Option (C-strict-emit-when-needed) rejected: would preserve Fence #6 by only emitting size/align when `size > 8 || align > 8`, but the emission-vs-runtime coupling becomes subtle — a future contributor widening an aggregate arm without noticing the threshold would silently corrupt data. (C-uniform-aggregates) trades one fixture-46 line for uniformity of the aggregate emission surface.

**Contract summary post-C6i:**

Object literal shape:
- Scalar arms: `{ copy: (m, src, dst) => _writeUN(...), serialize: (m, val, dst) => _writeUN(...) }` (unchanged from C6g).
- Aggregate arms: `{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, N), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, N), size: N, align: M }` (new: trailing size/align fields).
- Fallback (`_ =>` arm): `{ copy: () => {}, serialize: () => {} }` (unchanged from C6g — pointer-carrying payloads still degrade to the no-op stub pending C6j).

Runtime reader:
```
const size  = elemDesc.size  ?? 8;
const align = elemDesc.align ?? 8;
const ptr   = dstScheduler.realloc(0, 0, align, size);   // src/marshal.rs:880 (was: realloc(0, 0, 8, 8))
```
Identical inline expansion at the two sibling sites (`src/marshal.rs:1751`, `src/marshal.rs:1798`) but using `this.realloc` instead of `dstScheduler.realloc`.

## §3. Public / internal API surface after C6i

**Public library API — UNCHANGED.** `transpile_component_with_options(&bytes, EmitOptions::default())` at `src/lib.rs:221` and re-exported `EmitOptions` keep their pre-C6i signatures. CLI surface (`--async-abi`, `--async-fallback`) unchanged.

**Internal API — additive-only:**
- `element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` at `src/emit/transpile.rs:6458` gains `size`/`align` fields on the five aggregate arm outputs and drops the `if *size <= 8` guards. Signature and return type unchanged.
- `WitPrimType` enum at `src/emit/transpile.rs:684` UNCHANGED — no new variants, no new fields. The `size` / `align` values threaded into aggregate emissions come from EXISTING enum fields (`RecordPod { size, align, .. }`, `Variant { size, align, .. }`, etc.).

**Runtime API surface (marshal.rs) — additive:**
- `_bridgeEndpoint` signature at `src/marshal.rs:846` UNCHANGED (still 7 args, `elemDesc` as the last). The bridge now reads `elemDesc.size` / `elemDesc.align` with `?? 8` defaults at the scratch allocation.
- `Scheduler.futureNewFromPromise` at `src/marshal.rs:1737` — same widening at line 1751.
- `Scheduler.streamNewFromAsyncIterable` at `src/marshal.rs:1781` — same widening at line 1798.
- `Scheduler.futureNew` / `streamNew` UNCHANGED — they still only read `elemDesc.copy`.

**No new runtime helpers.** No new elemDesc contract methods. Reusing `_copyBytes` and the existing `Scheduler.realloc` field.

## §4. Step 1 — Widen `_bridgeEndpoint` + sibling scratch sites (marshal.rs)

**File:** `src/marshal.rs`
**Anchors:** `src/marshal.rs:876-880` (bridge pump scratch alloc), `src/marshal.rs:1748-1751` (futureNewFromPromise scratch alloc), `src/marshal.rs:1793-1798` (streamNewFromAsyncIterable scratch alloc).

**Diff sketch at `src/marshal.rs:876-880`:**
```
     while (true) {
-        // Allocate an 8-byte scratch slot in the DESTINATION memory
-        // (that is where the copy closure ultimately reads/writes).
-        const ptr = dstScheduler.realloc(0, 0, 8, 8);
+        // Phase C C6i — dynamic scratch driven by elemDesc size/align.
+        // Falls back to 8/8 for scalar payloads whose elemDesc omits
+        // the fields (over-aligns/-allocates safely for u8/u16/u32/f32).
+        // Aggregate payloads emit real values; see
+        // docs/design-async-phase-c6i-dynamic-scratch.md §2.
+        const _elSize  = elemDesc.size  ?? 8;
+        const _elAlign = elemDesc.align ?? 8;
+        const ptr = dstScheduler.realloc(0, 0, _elAlign, _elSize);
```

**Diff sketch at `src/marshal.rs:1748-1751`** (inside `futureNewFromPromise`):
```
-                const ptr = this.realloc(0, 0, 8, 8);
+                const _elSize  = elemDesc.size  ?? 8;
+                const _elAlign = elemDesc.align ?? 8;
+                const ptr = this.realloc(0, 0, _elAlign, _elSize);
                 elemDesc.serialize(this.memory, value, ptr);
```

**Diff sketch at `src/marshal.rs:1793-1798`** (inside `streamNewFromAsyncIterable`):
```
-                    const ptr = this.realloc(0, 0, 8, 8);
+                    const _elSize  = elemDesc.size  ?? 8;
+                    const _elAlign = elemDesc.align ?? 8;
+                    const ptr = this.realloc(0, 0, _elAlign, _elSize);
                     elemDesc.serialize(this.memory, step.value, ptr);
```

**Comment refresh at the `elemDesc` param doc at `src/marshal.rs:843-844`:**
```
-//   elemDesc:      { copy, serialize } — the payload's memory copier +
-//                  value-to-memory serializer, per C6b/C6c convention.
+//   elemDesc:      { copy, serialize, size?, align? } — the payload's
+//                  memory copier + value-to-memory serializer. `size`
+//                  and `align` are OPTIONAL (default to 8/8 for
+//                  legacy scalar callers); when present, the bridge
+//                  pump's scratch allocation uses them verbatim so
+//                  aggregate payloads >8 bytes don't overrun. See
+//                  docs/design-async-phase-c6i-dynamic-scratch.md §2.
```

**Rationale for `?? 8` default (not `?? 16` or per-side):** 8 is the pre-C6i behavior for scalar callers; the fallback must preserve their byte-for-byte semantics. Scalars max at 8 bytes (u64/f64) so 8 as a floor is safe. Setting the default higher would waste memory on scalar bridges without benefit.

**Rationale for the local `const _elSize` / `_elAlign` variables (vs inlining):** the variables give the runtime pump a stable name to reason about in the debugger AND make the fields explicit in stack traces if realloc throws on a bad align. Both cost 2 lines each site; total +6 lines of readability for zero runtime cost.

**LoC estimate:** +18 / -3 in `src/marshal.rs` (three sites × ~6 net lines each + 7 lines of doc-comment refresh).

**cargo check:** green — marshal.rs is a JS-string prelude, so the "check" is `cargo test --test snapshots` for JS-syntax validity via the fixture snapshots. Fence #7 tripwire (Step 4) catches any accidental byte drift on fixture 45.

**cargo test rubric:** every existing snapshot test stays green post-Step 2 factory update; the marshal.rs widening in isolation is a strict superset (defaults preserve old behavior on every existing call site).

**Commit subject:** `feat(async-c6i): Step 1 — dynamic elemDesc scratch (_bridgeEndpoint + futureNewFromPromise + streamNewFromAsyncIterable)`

## §5. Step 2 — Drop `size <= 8` guards + emit size/align on aggregate arms (transpile.rs)

**File:** `src/emit/transpile.rs`
**Anchor:** `element_descriptor_pair_for_prim` at 6458-6516.

**Diff sketch at the five aggregate arms (6488-6507):**
```
-        WitPrimType::RecordPod { size, .. } if *size <= 8 => format!(
-            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
-                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
-        ),
+        WitPrimType::RecordPod { size, align, .. } => format!(
+            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
+                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
+                size: {size}, align: {align} }}"
+        ),
-        WitPrimType::RecordAggregate { size, .. } if *size <= 8 => format!(
-            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
-                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
-        ),
+        WitPrimType::RecordAggregate { size, align } => format!(
+            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
+                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
+                size: {size}, align: {align} }}"
+        ),
-        WitPrimType::Variant { size, .. } if *size <= 8 => format!(...),
+        WitPrimType::Variant { size, align, .. } => format!(
+            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
+                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
+                size: {size}, align: {align} }}"
+        ),
-        WitPrimType::Flags { size, .. } if *size <= 8 => format!(...),
+        WitPrimType::Flags { size, align } => format!(
+            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
+                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
+                size: {size}, align: {align} }}"
+        ),
-        WitPrimType::Enum { size, .. } if *size <= 8 => format!(...),
+        WitPrimType::Enum { size, align, .. } => format!(
+            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
+                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
+                size: {size}, align: {align} }}"
+        ),
```

**Doc-comment refresh on the fallback arm at 6508-6515:**
```
-        // Every non-scalar payload whose size exceeds 8 bytes OR carries
-        // pointers (String, ListPod, ListOf*, Handle, ResultListErr,
-        // Aggregate, Endpoint) — degrades to the no-op stub. Fence #14
-        // caps the aggregate arms above at size ≤ 8 (runtime scratch
-        // limit at src/marshal.rs:880). Larger aggregates: C6i.
-        // Pointer-carrying payloads: C6j (elemDesc contract redesign
-        // required — copy() cannot allocate through the caller's realloc).
+        // Pointer-carrying payloads (String, ListPod, ListOf*, Handle,
+        // ResultListErr, Aggregate, Endpoint) degrade to the no-op stub —
+        // memcpy alone cannot rewrite embedded pointers to the destination
+        // realloc's allocations. Widening this arm requires the C6j
+        // elemDesc contract redesign (copy() gains srcRealloc/dstRealloc
+        // args). See docs/design-async-phase-c6i-dynamic-scratch.md
+        // §Follow-up.
+        //
+        // C6i lifted the C6g `size <= 8` cap on the five POD aggregate arms
+        // above; the runtime scratch at src/marshal.rs:880 now reads
+        // elemDesc.size / elemDesc.align (with 8/8 fallbacks for scalar
+        // callers whose emission does not carry those fields — Fence #7).
```

**Update to the existing p3_c6g test that locked the ≤8 cap.** The Layer-1 test `p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record` at `src/emit/mod.rs:2707` asserts a 12-byte RecordPod STAYS on the no-op stub. Under C6i's guard removal, that assertion becomes FALSE and the test must be REPLACED (not just deleted — the C6i test that replaces it lives in Step 5 and asserts the POSITIVE new behavior: size:12/align:4 emitted, `_copyBytes(m, src, m, dst, 12)` closure body).

Diff at `src/emit/mod.rs:2707-2723`: DELETE the p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record test. Its inverse — the size-12-DISPATCHES-copyBytes assertion — lives in Step 5's `p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes` (see §8).

**Rationale for keeping the size/align fields TRAILING in the object literal (not leading):** the closure body reads left-to-right by human contract reviewers; putting the metadata AFTER the two closures preserves the "closure pair first" mental model established by C6b through C6g. Also, trailing insertion means Fence #6's rebless is a single insertion at end-of-object rather than a middle-of-line reshuffle — smaller diff in fixture 46.

**LoC estimate:** +45 / -25 in `src/emit/transpile.rs` (five arms updated + doc comment refresh) plus -18 in `src/emit/mod.rs` (delete the size-12-no-op test).

**cargo check:** green. The `RecordAggregate { size, align }` destructure now uses all fields explicitly; the other four use `{ size, align, .. }` because they carry additional fields (`flat_slots` on RecordPod, `disc_size`/`num_cases` on Variant/Enum).

**cargo test rubric:** `cargo test --test emit p3_c6g_element_descriptor_pair_for_prim_record_pod_8_dispatches_copy_bytes` still passes (its assertion `pair.contains("_copyBytes(m, src, m, dst, 8)")` matches the new emission substring even with the trailing size/align). `cargo test --test emit p3_c6g_element_descriptor_pair_for_prim_variant_flags_enum_dispatch_copy_bytes` still passes (same reason). `cargo test --test emit p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record` REMOVED. `cargo test --test snapshots composed_async` still passes (Fence #7 — scalar arm untouched, fixture 45 byte-identical). `cargo test --test snapshots composed_async_record` FAILS with a one-line drift — resolved by Step 4's rebless.

**Commit subject:** `feat(async-c6i): Step 2 — element_descriptor_pair_for_prim aggregate arms drop size≤8 guard, emit size/align`

## §6. Step 3 — Author fixture 47 (WAT + .wasm blob)

**Files:**
- NEW `tests/fixtures/wat/47-composed-async-record-12.wat` (~120 lines, mirrors fixture 46's two-scope skeleton with `tuple<u32,u32,u32>` payload).
- NEW `tests/fixtures/wasm/47-composed-async-record-12.wasm` (~3 KB blob from `wasm-tools parse`).

**Payload choice rationale (12-byte tuple<u32,u32,u32> vs 16-byte tuple<u64,u64>):**
- `tuple<u32,u32,u32>` → `RecordPod { size: 12, align: 4, flat_slots: 3 }`. Under C6i emission: `size: 12, align: 4`. Refutes hardcoded size (12 vs old 8) AND hardcoded align (4 vs old 8) on BOTH axes. Runtime realloc call becomes `realloc(0, 0, 4, 12)` — differs from the old `realloc(0, 0, 8, 8)` at both align and size.
- `tuple<u64,u64>` → `RecordPod { size: 16, align: 8, flat_slots: 2 }`. Emission: `size: 16, align: 8`. Refutes hardcoded size (16 vs old 8), but align (8) MATCHES the old default — a regression that stops threading align would slip past this fixture.

**Choice: `tuple<u32,u32,u32>` (12/4).** Maximizes what a single fixture can refute in one snapshot line. A future C6j-era fixture (say fixture 48 with a `future<record<u64, u32, string>>`-ish shape once the pointer-carrying payload contract lands) will naturally exercise the >8 align.

**WAT skeleton** (mirrors fixture 46 modulo the payload declaration):
```
;; Fixture 47 — composed-async future<tuple<u32,u32,u32>> hand-off between
;; two nested components. Producer canon-lifts `produce: async func() ->
;; future<tuple<u32, u32, u32>>`; consumer canon-lowers it and re-exports
;; as `do-work`. Locks the C6i dynamic-scratch emission via
;; _copyBytes(m, src, m, dst, 12) + `size: 12, align: 4` on the elemDesc
;; literal; the 12-byte payload requires the runtime scratch at
;; src/marshal.rs:880 to allocate `realloc(0, 0, 4, 12)` dynamically
;; (Fence #14 removed).
;;
;; DESIGN INHERITANCE NOTE. Fixture 46 used tuple<u32,u32> because
;; wasm-tools 1.254 rejects `record` at the async lift boundary; the
;; same rule applies here, so we use tuple<u32,u32,u32>. Layout at
;; the walker: WitPrimType::RecordPod { size: 12, align: 4, flat_slots: 3 }
;; (aligned-sum: 4+4+4 = 12; max member align = 4).
;;
;; Structure mirrors fixture 46's two-scope skeleton; only the payload
;; declaration differs (tuple<u32,u32,u32> instead of tuple<u32,u32>).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/47-composed-async-record-12.wat \
;;     -o tests/fixtures/wasm/47-composed-async-record-12.wasm
(component
  (component $producer
    (core module $prod_mod
      (func $produce (export "produce") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))
    ;; C6i payload: 12-byte POD tuple. Type ordering: tuple type is
    ;; declared BEFORE the future type so valtype_to_prim's DefinedMap
    ;; lookup resolves at the future's arm (same discipline as fixture 46).
    (type $rec_triple (tuple u32 u32 u32))
    (type $fut_rec (future $rec_triple))
    (type $produce_ty (func async (result $fut_rec)))
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer))
  (component $consumer
    (type $rec_triple (tuple u32 u32 u32))
    (type $fut_rec (future $rec_triple))
    (type $produce_ty (func async (result $fut_rec)))
    (import "prod" (instance $imp (export "produce" (func (type $produce_ty)))))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (func (import "cons_wire" "produce") (param i32) (result i32))
      (func $do_work (export "do-work") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core module $cons_libc (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_libc_i "memory")))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance (export "produce" (func $lowered_produce))))))
    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))
    (alias core export $cons_ci "memory"        (core memory $cons_mem))
    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst (instantiate $consumer (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
```

**Build the .wasm blob:**
```
wasm-tools parse tests/fixtures/wat/47-composed-async-record-12.wat \
  -o tests/fixtures/wasm/47-composed-async-record-12.wasm
```

**LoC estimate:** +120 lines WAT, +~3 KB .wasm blob (binary).

**cargo check:** N/A (fixture files, no Rust).

**cargo test rubric:** no test runs against fixture 47 yet — Step 4 wires it in.

**Commit subject:** `test(async-c6i): Step 3 — add fixture 47-composed-async-record-12 WAT + .wasm blob`

## §7. Step 4 — Wire fixture 47 into `tests/snapshots.rs` + bless snapshots

**File:** `tests/snapshots.rs`
**Anchor:** the `composed_async_record` line C6g added (immediately after `composed_async` at ~132).

**Diff:**
```rust
#[test] fn composed_async()             { run_transpile_wasm("45-composed-async", "45-composed-async", Some("root")); }
#[test] fn composed_async_record()      { run_transpile_wasm("46-composed-async-record", "46-composed-async-record", Some("root")); }
#[test] fn composed_async_record_12()   { run_transpile_wasm("47-composed-async-record-12", "47-composed-async-record-12", Some("root")); }
```

**Bless procedure:**
```
BLESS=1 cargo test --test snapshots composed_async_record       # fixture 46 one-line drift (Fence #6 relaxation)
BLESS=1 cargo test --test snapshots composed_async_record_12    # fixture 47 fresh full file
cargo test --test snapshots                                     # zero drift on all other fixtures
```

**Expected drift matrix:**

| Fixture bucket | File count | Expected drift | Assertion |
|---|---|---|---|
| Sync 03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2 | ~70 | 0 bytes | Fence #4 |
| Async 40-44 (Consumer, w.mjs) | 5 | 0 bytes (audit gate: none of 40-44 exercise aggregate wrap-site — 40 = future<u32> scalar, 41 = stream<u8> scalar, 42 = stream<record<u8,u8>> aggregate ...) | Audit per fixture — if any exercise the js.rs:1923/1934 aggregate wrap-site, they will drift by the trailing `size, align` insertion. Blast per fixture ≤ 2 lines. |
| Async 45 (Transpile, u32 payload) | 1 | 0 bytes | Fence #7 |
| Async 46 (Transpile, 8-byte tuple payload) | 1 | 1 line (elemDesc gains `, size: 8, align: 4`) | Fence #6 relaxation |
| Async 47 (Transpile, 12-byte tuple payload — NEW) | 1 × root.mjs | FULL FRESH FILE (~800-1000 lines) | Fence #17 |
| `.d.ts` files (all) | ~70 | 0 bytes | Fence #10 |

**Audit gate for fixtures 40-44:** before running `BLESS=1`, do a dry run of `cargo test --test snapshots` and capture WHICH fixtures drift. If any of 40-44 exercises the js.rs:1923/1934 aggregate wrap-site path (i.e. `async_surface_seen && Future/Stream payload is aggregate`), the elemDesc emission there gains size/align too. That's a fence relaxation to acknowledge (call it "Fence #6-sub extended to fixtures 40-44 for aggregate payloads"). Under the C6g arc these were all reported byte-identical (Fence #6 sub-clause), suggesting they either don't exercise the aggregate wrap-site or their payloads are scalar; the C6i design assumes the same shape holds, but the dry-run confirms it.

**Post-bless verification:**
```
cargo test --test snapshots                              # zero drift without BLESS=1
git diff tests/expected/45-composed-async/               # empty (Fence #7)
git diff tests/expected/46-composed-async-record/        # 1-line drift (Fence #6 relaxation)
git diff tests/expected/47-*/                            # fresh file
ls tests/expected/47-composed-async-record-12/           # exactly one file: root.mjs
git diff main..HEAD -- src/marshal.rs | rg '^[-+]' | wc -l   # ≤ 30 (Fence #3 relaxation bound)
```

**LoC estimate:** +1 line in `tests/snapshots.rs`; +~30 KB in `tests/expected/47-composed-async-record-12/root.mjs` (fresh); +2 bytes / -2 bytes in `tests/expected/46-composed-async-record/root.mjs` (line 1821 rebless).

**cargo check:** green.

**cargo test rubric:** all pre-existing tests green post-bless; new `composed_async_record_12` snapshot test green.

**Commit subject:** `test(async-c6i): Step 4 — bless fixture 47 (transpile-role 12-byte tuple future payload) + rebless fixture 46 (elemDesc size/align fields)`

## §8. Step 5 — Layer-1 tests `p3_c6i_*`

**File:** `src/emit/mod.rs`
**Anchor:** end of `p3_c6g_*` block (after the size-12-no-op test's deletion location).

Add four tests. Each has non-vacuous positive assertions on real emitted symbols; each refutes a specific regression.

```rust
    /// Phase C C6i Test 1 — factory unit: RecordPod (12 bytes — was
    /// blocked by C6g Fence #14) now dispatches to _copyBytes AND
    /// emits size:12/align:4 on the object literal. Replaces the deleted
    /// p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record
    /// (whose assertion inverts under C6i's guard removal). Refutes:
    ///  * Step 2 regression that keeps the `if *size <= 8` guard (would
    ///    fall through to no-op stub — pair.contains("_copyBytes")
    ///    fails).
    ///  * Step 2 regression that emits _copyBytes but forgets to add
    ///    the size/align fields (would make Step 1's runtime widening
    ///    a no-op because elemDesc.size ?? 8 = 8 still).
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 12, align: 4, flat_slots: 3,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 12)"),
            "RecordPod {{size:12}} must emit _copyBytes(..., 12) — got: {pair}"
        );
        assert!(
            pair.contains("_copyBytes(m, val, m, dst, 12)"),
            "RecordPod {{size:12}} serialize must emit _copyBytes(m, val, m, dst, 12) — got: {pair}"
        );
        assert!(
            pair.contains("size: 12"),
            "RecordPod {{size:12}} must emit `size: 12` field — got: {pair}"
        );
        assert!(
            pair.contains("align: 4"),
            "RecordPod {{size:12}} must emit `align: 4` field — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "RecordPod {{size:12}} must not degrade to the no-op stub — got: {pair}"
        );
    }

    /// Phase C C6i Test 2 — factory unit: RecordPod (16 bytes, align 8 —
    /// the >8-align case) emits size:16/align:8. Refutes a regression
    /// that hardcodes align=4 in the emission format string.
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_record_pod_16_align_8() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 16, align: 8, flat_slots: 2,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 16)"),
            "RecordPod {{size:16}} must emit _copyBytes(..., 16) — got: {pair}"
        );
        assert!(
            pair.contains("size: 16"),
            "RecordPod {{size:16}} must emit `size: 16` — got: {pair}"
        );
        assert!(
            pair.contains("align: 8"),
            "RecordPod {{size:16, align:8}} must emit `align: 8` — got: {pair}"
        );
    }

    /// Phase C C6i Test 3 — factory unit: Scalar arms UNCHANGED (Fence
    /// #7 held). u32 emission does NOT gain size/align. Refutes a
    /// regression that widens the scalar arms symmetrically and breaks
    /// fixture 45 byte-identity.
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_scalar_u32_no_size_align_field() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::Scalar {
                slots: 1, byte_size: 4, byte_align: 4, float: false,
            },
        );
        // Positive: existing C6g byte-identical shape preserved.
        assert!(
            pair.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "Scalar u32 must retain _writeU32 emission — got: {pair}"
        );
        // Negative: no size/align fields snuck in.
        assert!(
            !pair.contains("size:") && !pair.contains("align:"),
            "Scalar arms must NOT emit size/align fields (Fence #7 fixture 45 byte-identity) — got: {pair}"
        );
    }

    /// Phase C C6i Test 4 — end-to-end: fixture 47's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the 12-byte _copyBytes closure AND `size: 12, align: 4`
    /// fields. Refutes:
    ///  * Step 4 bless landing without exercising Step 2's guard-lift
    ///    (elemDesc falls back to no-op stub).
    ///  * Step 2 regression that emits _copyBytes(..., 12) but forgets
    ///    the size/align fields — the runtime scratch would still
    ///    default to 8 bytes and the copy would overrun.
    ///  * A regression that hardcodes align=8 in the emission format
    ///    (would emit `align: 8` on a 4-aligned record).
    #[test]
    fn p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/47-composed-async-record-12/root.mjs"),
        )
        .expect("fixture 47 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_record_12)");
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains("_bridgeEndpoint(_schedulers, _instances["),
            "fixture 47 must emit a live _bridgeEndpoint call site — got snap of {} bytes",
            snap.len()
        );
        // (2) The elemDesc arg carries the real 12-byte copy closure.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 12)"),
            "fixture 47 must emit real _copyBytes(m, src, m, dst, 12) copy closure — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 12)"),
            "fixture 47 must emit real _copyBytes(m, val, m, dst, 12) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (3) The elemDesc carries size:12/align:4 for dynamic scratch.
        assert!(
            snap.contains("size: 12, align: 4"),
            "fixture 47 elemDesc must carry `size: 12, align: 4` fields — got snap of {} bytes",
            snap.len()
        );
        // (4) Refute no-op stub survival.
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 47 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
        // (5) Refute stale-size emission (would signal Step 2 typo).
        assert!(
            !snap.contains("_copyBytes(m, src, m, dst, 8)"),
            "fixture 47 must NOT emit the 8-byte closure on a 12-byte payload — got snap of {} bytes",
            snap.len()
        );
        // (6) Refute stale-align emission (align: 8 would signal Step 2
        // format-string hardcoding).
        assert!(
            !snap.contains("size: 12, align: 8"),
            "fixture 47 must NOT emit align:8 on a 4-aligned record — got snap of {} bytes",
            snap.len()
        );
    }
```

Also add ONE Layer-1 test on the marshal.rs prelude to lock the runtime widening:

```rust
    /// Phase C C6i Test 5 — runtime contract: the _bridgeEndpoint prelude
    /// body defers to elemDesc.size / elemDesc.align (with 8/8 defaults).
    /// Refutes a Step 1 regression that leaves the hardcoded
    /// `realloc(0, 0, 8, 8)` in place at src/marshal.rs:880.
    #[test]
    fn p3_c6i_bridge_endpoint_prelude_reads_elemdesc_size_align() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // Bridge pump reads elemDesc.size / elemDesc.align dynamically.
        assert!(
            snap.contains("elemDesc.size") && snap.contains("elemDesc.align"),
            "prelude _bridgeEndpoint must read elemDesc.size / elemDesc.align (Step 1 marshal.rs widening) — got snap of {} bytes",
            snap.len()
        );
        // Old hardcoded scratch is gone from the bridge body.
        // (The two other prelude helpers at lines 43/58 use `realloc(0, 0, ..., ...)` too,
        // but with variable N — the exact `realloc(0, 0, 8, 8)` bytes must be absent.)
        assert!(
            !snap.contains("realloc(0, 0, 8, 8)"),
            "prelude must not contain the pre-C6i hardcoded realloc(0, 0, 8, 8) — got snap of {} bytes",
            snap.len()
        );
    }
```

**Layer-1 assertion strategy (matches C6f/C6g false-positive discipline):** each positive assertion is a FULL closure/field fragment (`_copyBytes(m, src, m, dst, 12)`, `size: 12, align: 4`), NOT a bare substring like `_copyBytes` alone (which would collide with the prelude body comment/definition). Test 5's `!snap.contains("realloc(0, 0, 8, 8)")` is safe because that literal appears only at the three C6i-widened sites (per Q2 audit — other prelude helpers use `realloc(0, 0, 4, bytes.length)` or `realloc(0, 0, 4, DESC_HDR_BYTES + STACK_SIZE)` with different constants).

**LoC estimate:** +140 in `src/emit/mod.rs` (five new tests + doc comments).

**cargo check:** green.

**cargo test rubric:** all five `p3_c6i_*` tests pass post-Step 4 bless; every prior `p3_c6d_*` / `p3_c6e_*` / `p3_c6f_*` / `p3_c6g_*` test stays green (Fence #7 keeps fixture 45's snapshot byte-identical; the surviving p3_c6g tests all match substrings that C6i's emission still contains).

**Commit subject:** `test(async-c6i): Step 5 — p3_c6i_* Layer-1 tests locking dynamic scratch + >8-byte aggregate emission`

## §Test plan

Full test invocation post-C6i:
```
cargo check
cargo test                                        # every test green
cargo test --test snapshots                       # zero drift on all fixtures except fixture 47 (fresh) + fixture 46 (1-line drift blessed at Step 4)
cargo test --test emit p3_c6i_                    # 5 new tests pass
cargo test --test emit p3_c6g_                    # 3 remaining C6g tests pass (size-12-no-op deleted; size-8 + variant/flags/enum + fixture 46 snapshot still pass)
cargo test --test emit p3_c6f_                    # every C6f test still passes
cargo test --test emit p3_c6e_                    # every C6e test still passes
git diff tests/expected/45-composed-async/        # empty (Fence #7)
git diff tests/expected/46-composed-async-record/ | rg '^[-+]' | wc -l    # == 4 (one line drift, +/- pair)
git diff main..HEAD -- src/marshal.rs | rg '^[-+]' | wc -l    # ≤ 30 (Fence #3 relaxation bound)
git diff main..HEAD -- src/lib.rs                 # empty (public API unchanged)
git diff main..HEAD -- src/cli.rs src/main.rs     # empty (CLI unchanged)
```

**Fixture-choice rationale summary:** fixture 47 uses `future<tuple<u32,u32,u32>>` (12 bytes, align 4). Rejected alternative `future<tuple<u64,u64>>` (16/8) because the 8-align coincides with the old hardcoded default — a regression that stops threading align would slip past. Rejected alternative "extend fixture 46's WAT to 12 bytes" because it would double-tap Fence #6 relaxation (fixture 46's shape rebless AND a shape-change rebless) instead of the cleaner separation "fixture 46 = 8-byte aggregate boundary; fixture 47 = >8-byte aggregate boundary; fixture 48 (future C6j) = pointer-carrying payload".

**Anti-fence verification checklist (for the Verify agent):**
1. **Fixture 45 byte-identical** — `git diff tests/expected/45-composed-async/root.mjs` empty. Refutes: Step 2 scalar arm accidentally widened; Step 1 runtime widening rejected by JS parser.
2. **Fixture 46 one-line drift** — `git diff tests/expected/46-composed-async-record/root.mjs | rg '^[-+]' | wc -l` == 4 (removed line 1821 + new line 1821 with size/align appended). Refutes: fixture 46 got a bigger rebless (would indicate more than the elemDesc line changed).
3. **Fixture 47 emits 12/4 elemDesc** — `rg -c 'size: 12, align: 4' tests/expected/47-composed-async-record-12/root.mjs` >= 1. Refutes: Step 2 forgot to add size/align to the record arm.
4. **Fixture 47 12-byte copy** — `rg -c '_copyBytes\(m, src, m, dst, 12\)' tests/expected/47-composed-async-record-12/root.mjs` >= 1. Refutes: guard removal didn't fire (fell through no-op stub).
5. **Runtime reads elemDesc.size** — `rg -c 'elemDesc\.size' src/marshal.rs` == 3 (bridge + 2 helpers). Refutes: Step 1 only touched one site.
6. **No more hardcoded 8/8 scratch on endpoint paths** — `rg -c 'realloc\(0, 0, 8, 8\)' src/marshal.rs` == 0. Refutes: Step 1 missed a site.
7. **CLI + public API unchanged** — `git diff main..HEAD -- src/cli.rs src/main.rs src/lib.rs` empty.
8. **`.d.ts` for fixture 47 not emitted** — `ls tests/expected/47-composed-async-record-12/ | wc -l` == 1.
9. **Fixture 47 WAT single future, no streams** — `rg -c 'future .tuple' tests/fixtures/wat/47-composed-async-record-12.wat` == 1; `rg -c 'stream' ...` == 0.
10. **Scalar arms still emit _writeU32 for u32** — `rg 'copy: \(m, src, dst\) => _writeU32' tests/expected/45-composed-async/root.mjs` still returns line 1808. Refutes: Step 2 arm ordering bug.
11. **Old sync fixtures unchanged** — `git diff tests/expected/03-*/ tests/expected/05-*/ tests/expected/10-*/ ... tests/expected/9X-*/ tests/expected/A0-*/` all empty. Refutes: `async_surface_seen` gate leaked; a sync path started calling `element_descriptor_pair_for_prim`.
12. **Fixtures 40-44 unchanged (unless dry-run showed pre-existing aggregate wrap-site drift — audit at Step 4).**

## §Follow-up (post-C6i — separate tickets, all unchanged from C6g)

- **C6h: `error-context` cross-scope bridge.** Extend `WitPrimType` with `ErrorContext` variant (or reuse `Aggregate` with a discriminant flag), grow `_bridgeErrorContext` runtime helper next to `_bridgeEndpoint`, wire through the same trampoline arm. Scope: ~100 LoC + fixture 48.
- **C6j: Pointer-carrying payloads (String / List / ListOf* / ResultListErr / Aggregate / Endpoint).** Requires re-architecting the elemDesc contract. Currently `copy(m, src, dst)` operates on ONE memory `m`; for pointer-carrying payloads the bytes at `src` need to be memcpy'd to `dst` AND embedded pointer fields rewritten to a fresh `srcRealloc` / `dstRealloc` allocation in the destination memory. `copy` would need `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)` signature — a proper contract redesign. C6i's `size`/`align` additive-fields pattern is a natural prelude to the C6j signature widening (the elemDesc contract now has an established pattern of "optional fields with `?? default` runtime fallback"). Scope: ~200 LoC + fixture 49 with `future<string>` / `future<list<u32>>` payloads.
- **C6k: `emit_cross_scope_trampoline_body_ctx` mirror for aggregate payloads on the wac-plug path.** The ctx-typed trampoline body uses `wit_prim_scalar_from_type` at `src/emit/transpile.rs:9431` which returns `Aggregate` for compound WIT types. Extending it to also produce `RecordPod` / `Variant` / `Flags` / `Enum` from `wit_parser::Type` would unblock wac-plug composed shapes with future/stream aggregate payloads. Not needed for fixtures 45/46/47 (all flow through `_body`).
- **C8: wasmtime round-trip harness — cross-runtime execution of fixtures 45/46/47.** With C6i's dynamic scratch landed, the first cross-runtime execution has correct memory sizing for aggregate payloads. Still blocked on C6j for pointer-carrying payload cross-memory correctness.
- **Layer-1 coverage of the aggregate arm on the arg-position trampoline path.** C6i's fixture 47 exercises only the return-position Endpoint arm (mirror of fixture 46). A future fixture (48 or 47b) with a second async func taking a `future<tuple<u32,u32,u32>>` arg would fill the arg-position coverage gap on the >8-byte path.
- **Optional: fold the two Scheduler-side helpers (`futureNewFromPromise` / `streamNewFromAsyncIterable`) scratch widening into a shared internal method** on Scheduler, e.g. `_allocScratchFor(elemDesc)`. Would eliminate 6 lines of duplication introduced in Step 1. Left as post-C6i refactor since it's a code-quality win, not a correctness gate.

## §11. POST-VERIFY OUTCOME

The `implement-async-stream` workflow landed all 5 steps clean (impl status `landed_clean`, all test binaries green under both default and `--features asyncify`) but the adversarial Verify agent returned `needs_fix` on THREE physically-inconsistent tripwires the pre-verify design text carried. This section records the reconciliation without altering any of the landed commits — the code is correct; the design's fence wording just under-specified what "byte-identical" was meant to guard.

### Root cause: prelude embedding

`src/marshal.rs` is a JS-string prelude that `emit_runtime_prelude` inlines VERBATIM into every fixture snapshot that references the async runtime. Step 1's dynamic-scratch widening — the correct, intended change — unavoidably propagates to every such fixture. The pre-verify design's Fence #6 tripwire ("`git diff tests/expected/46-composed-async-record/root.mjs | rg '^[-+]' | wc -l == 4`") and Fence #7 tripwire ("`git diff tests/expected/45-composed-async/root.mjs` empty") were BOTH written under the false assumption that a prelude edit could leave fixture snapshots unshifted. No implementation could satisfy those tripwires AND Step 1.

The design's semantic INTENT was preserved intact:
- **Fixture 45's scalar-u32 emission arm at line 1824 is byte-identical.** `grep -c ', size:' tests/expected/45-composed-async/root.mjs` returns 0 (option C's contract choice held — scalar arm carries no size/align fields, u32 falls back to the runtime's `?? 8` defaults which over-align/-allocate harmlessly).
- **Fixture 46's aggregate emission gains exactly the 2-line elemDesc rebless** (`, size: 8, align: 4` appended). No other emission drift.
- **Fixture 47's aggregate emission** carries `size: 12, align: 4` on the elemDesc literal + `_copyBytes(m, src, m, dst, 12)` on the closures.
- Fixtures 40-44 (all Consumer-role async) drift by the same uniform prelude shift, with no emission-arm changes.

### Fence reconciliation

**Fence #6 (restated).** ORIGINAL: "fixture 46's snapshot drifts by ONE LINE (elemDesc literal gains `size: 8, align: 4`)." RESTATED: "**fixture 46's aggregate emission-arm drifts by ONE LINE** (the `_bridgeEndpoint(...)` elemDesc object literal on the `do-work` re-export trampoline gains `, size: 8, align: 4`). The rest of the file drifts by the shared prelude-widening delta (~30 uniform insertions from Step 1's marshal.rs edit). NO OTHER emission-site drift is permitted." Refined tripwire: `grep -c 'size: 8, align: 4' tests/expected/46-composed-async-record/root.mjs` >= 1 AND the ONLY non-prelude change is that one elemDesc literal.

**Fence #7 (restated).** ORIGINAL: "fixture 45's snapshot BYTE-IDENTICAL." RESTATED: "**fixture 45's SCALAR-ARM EMISSION line is byte-identical** — the `_bridgeEndpoint(...)` call's elemDesc literal continues to emit `copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)` with NO size/align fields. Non-emission drift is the shared prelude shift." Refined tripwire: `grep -c ', size: [0-9]*, align:' tests/expected/45-composed-async/root.mjs` == 0 AND `grep -c 'copy: (m, src, dst) => _writeU32' tests/expected/45-composed-async/root.mjs` >= 1.

**Fence #4 (unchanged, verified).** Sync fixtures unchanged: sync-only paths do NOT embed the async marshal.rs prelude (only async_surface_seen fixtures do). Post-verify `git diff` on 03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2 confirms all empty — this fence is preserved as originally written.

**Fence #3 (verified at bound).** `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` returns **30** — at the design's bound. The verify agent's 32 counted the two `---`/`+++` diff header lines under a naive `^[-+]` regex. Restated tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` <= 30 (excludes header lines).

### Layer-1 test that already encoded the intent

Step 5 Test 5 (`p3_c6i_bridge_endpoint_prelude_reads_elemdesc_size_align`) reads `elemDesc.size` / `elemDesc.align` BACK OUT of fixture 45's snapshot — which is only possible if the prelude widening DID propagate. The design itself already assumed the prelude-shift semantics at the test level; the Fence #7 wording just hadn't caught up.

### Non-goals of this reconciliation

No test relaxation, no code change, no fixture rebless. This §11 is a design-doc amendment only — every commit `e690180`..`59ce844` remains as landed. Future arcs (C6h, C6j, C8) that touch marshal.rs should adopt the "emission-arm byte-identical" fence formulation from the start.

### Post-verify tallies (from impl agent, confirmed)

- **85 lib** (+4 p3_c6i_* net after deleting the stale C6g size-12-no-op test that inverted under C6i's guard removal) ✓
- **61 snapshots** (+1 fixture 47) ✓
- **53 asyncify** + all other suites (27 wiring, 10 typed_client, 6 include, 3 include_wac, 4 walkers, 41 asyncify_dual, 29 asyncify_prep, 3 asyncify_debug) — all green under default and `--features asyncify` ✓
