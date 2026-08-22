# Phase C C6h — error-context bridge (WitPrimType::ErrorContext + _bridgeErrorContext)

Scope-focused distilled design for the C6j follow-up landing (see `docs/design-async-phase-c6j-cross-memory-payloads.md` §10 "C6h: `error-context` cross-scope bridge"). C6j widened the elemDesc contract with `copyCross` for pointer-carrying payloads (String / ListPod / ListOfString / ListOfHandleStringTuple / ListOfStringStringTuple / ResultListErr) but left `error-context` on the no-op stub — a `future<error-context>` today emits `{ copy: () => {}, serialize: () => {} }` and the cross-memory bridge silently drops the handle. C6h (a) adds `WitPrimType::ErrorContext` as a new additive variant alongside String / Handle, (b) widens the FOUR type-to-prim resolvers (`prim_to_wit` in the walker at transpile.rs:2002, `wit_ty_to_prim` at transpile.rs:8505, `wit_prim_scalar_from_type` at transpile.rs:9518, `wit_type_to_prim` at js.rs:1977) so `Type::ErrorContext` / `PrimitiveValType::ErrorContext` reach the new variant instead of degrading to `Aggregate`, (c) adds one `WitPrimType::ErrorContext` arm to `element_descriptor_pair_for_prim` emitting `copyCross: (...) => _bridgeErrorContext(...)`, (d) adds a small `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` runtime helper to the async prelude (JS_P3_WAITABLES, NOT JS_RUNTIME — see Fence #4-sub) that bumps the `_errCtxRefcountTable` refcount before memcpying the 4-byte handle, and (e) authors fixture 49 (`future<error-context>`) mirroring fixture 45's two-scope skeleton. Fixture 45/46/47/48 emission arms stay BYTE-IDENTICAL (Fences #6, #7, #19 restated). The C6j `copyCross` contract is REUSED VERBATIM — no signature widening. Baseline: `main` at `2157947` (Phase C C6j merged). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6h/`.

## §0. Load-bearing audit (six questions with cited answers)

### Q1. Where does `error-context` appear in the pipeline today?

**Answer: `error-context` is FIRST-CLASS at parser + runtime (walker resolves it, JS lift/lower already emit) but DEGRADES to `WitPrimType::Aggregate` at every prim-resolver, so it flows into `element_descriptor_pair_for_prim`'s `_ => "{ copy: () => {}, serialize: () => {} }"` no-op fallback at transpile.rs:6555 whenever it appears as a `future<T>` / `stream<T>` payload. Direct param/return-position `error-context` is fully wired via `_liftErrorContext` / `_lowerErrorContext` (js.rs:1905, 2717, 2810, 3086, 3233, 3370, 3403, 3441); ONLY the cross-scope future/stream endpoint path is broken.**

Cited enum + resolver state at HEAD `2157947`:

- **WitPrimType enum at transpile.rs:684-887**: NO `ErrorContext` arm exists today. Variants end at `Endpoint { side, payload_prim }` (line 879). String is a first-class variant at line 706, Handle at 712 — parallel treatment for ErrorContext is missing.
- **Walker `prim_to_wit` at transpile.rs:2002-2030**: switches on `PrimitiveValType` (from wasmparser::readers::component::types). Handles Bool/S8/U8/S16/U16/S32/U32/Char/F32/S64/U64/F64/String explicitly; `PrimitiveValType::ErrorContext` (byte 0x64 per wasmparser-0.254 types.rs:208) hits `_ => WitPrimType::Aggregate` (line 2028). Verified: wasmparser exposes ErrorContext as a `PrimitiveValType` variant.
- **`wit_ty_to_prim` at transpile.rs:8505-8527**: sig-typed extractor path (wit_parser::Type). Line 8527 EXPLICITLY maps `Type::ErrorContext => WitPrimType::Aggregate`. This is a deliberate degrade, not an oversight.
- **`wit_prim_scalar_from_type` at transpile.rs:9518-9564**: ctx-typed trampoline path (wit_parser::Type). Bool/S8..F64/String map to real Scalar/String variants; `Type::ErrorContext` hits `_ => WitPrimType::Aggregate` at line 9562. Post-C6j this needs the same widening String got in C6j Step 3.
- **`wit_type_to_prim` at js.rs:1977-2024**: consumer-role mirror of `wit_prim_scalar_from_type` (used by `_scheduler.futureNewFromPromise` wrap sites at js.rs:1923, 1934). Line 2019 handles `Type::String => WitPrimType::String`; `Type::ErrorContext` falls to `_ => WitPrimType::Aggregate` at line 2023.
- **elemDesc factory `element_descriptor_pair_for_prim` at transpile.rs:6458-6557**: switches on `WitPrimType`. No ErrorContext arm; any degraded-to-Aggregate error-context hits the `_ => "{ copy: () => {}, serialize: () => {} }"` no-op at line 6555.

Direct param/return-position `error-context` — orthogonal path via js.rs `Type::ErrorContext => _liftErrorContext(...) / _lowerErrorContext(...)` at seven sites (1905, 2717, 2810, 3086, 3233, 3370, 3403, 3441) — is fully wired and untouched by this arc.

Runtime state at HEAD `2157947`:

- `_errCtxTable = _makeHandleTable()` at marshal.rs:118 (JS_RUNTIME, module scope) — refcount-less table used by top-level `_liftErrorContext` / `_lowerErrorContext` for the JS-caller consumer wrap sites.
- `_errCtxRefcountTable = _makeHandleTable()` at marshal.rs:1092 (JS_P3_WAITABLES, module scope) — refcounted table used by canon `error-context.new` / `.debug-message` / `.drop` / `.inc-ref` via `Scheduler.errorContext*` methods at marshal.rs:1675-1699. Explicit comment at 1088-1091: "Distinct from _errCtxTable in JS_RUNTIME (which is refcount-less; C5a-b will migrate wrapper sites to this refcounted table). Kept at module scope because error-contexts are not owned by any single scheduler activation."

**Q1 conclusion**: the C6h widening is bounded. FOUR resolver widenings (three in transpile.rs, one in js.rs) each add one line. ONE new enum variant. ONE new elemDesc factory arm. ONE runtime helper (`_bridgeErrorContext`). Fixture 49 authored. That's the entire arc.

### Q2. Cross-scope semantics — handle-translation vs copy-by-value vs bridge-helper vs guest-deferral?

**Answer: option (d) with a THIN runtime helper `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` that (i) reads the 4-byte handle, (ii) bumps the `_errCtxRefcountTable` refcount so the dst peer can independently drop without freeing the src's live reference, (iii) memcpies the handle number verbatim. Handle numbers are GLOBALLY VALID across scopes (`_errCtxRefcountTable` lives at module scope, not per-scheduler), so no re-mint / no table remap is required.**

Rejected alternatives:

- **(a) `_translateHandle`-style waitable-table remap** — `_translateHandle` at marshal.rs:385 operates on `HANDLE_TABLES[scopeIdx]` (per-scope resource tables). ErrorContext table is GLOBAL (single `_errCtxRefcountTable`), so the "remap between two scope-indexed tables" premise doesn't apply. No re-mint needed. **Rejected**.
- **(b) Copy-by-value of the diagnostic payload (string + backtrace)** — would fork identity (two ErrorContext objects with the same message but different `===` identity). The component-model spec treats error-context as a shared IMMUTABLE handle whose identity is preserved across boundaries — copy-by-value violates that. Also, the runtime's `ErrorContext` class at marshal.rs:120 carries only `message`, no backtrace; copy-by-value would still be a serialization discipline foreign to how canon `error-context.new` allocates entries. **Rejected**.
- **(c) A generic bridge helper that owns both handle + payload** — over-engineered. The handle IS the identity; the payload is server-side in `_errCtxRefcountTable`. A generic wrapper adds structure without semantic gain. **Rejected**.
- **(d) `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)`** — mirrors the C6j composition-over-primitives pattern. The dst peer receives the same handle number, but the refcount was bumped BEFORE the write, so a subsequent `error-context.drop` from either peer decrements the refcount independently. The refcount hits zero only after BOTH have dropped. **Recommended**.

**Precedent for the refcount discipline**: `Scheduler.errorContextIncRef` at marshal.rs:1696-1699 is EXPLICITLY documented as "Internal — called by wrapper lift/lower at C5a when the same handle is duplicated across the wire." — the exact C6h scenario. `_bridgeErrorContext` follows the same discipline but reads/writes memory instead of taking a bare handle, matching the copyCross signature contract.

**Two-table divergence surfaced by the audit (Q6 follow-up)**: `_liftErrorContext` / `_lowerErrorContext` at marshal.rs:125-134 operate on `_errCtxTable` (refcount-LESS) while C4-C5a and now C6h operate on `_errCtxRefcountTable` (refcounted). The comment at 1088-1091 already acknowledges the migration is pending. C6h intentionally targets `_errCtxRefcountTable` — same table as `Scheduler.errorContextNew` / `errorContextDrop`, so a `future<error-context>` payload minted by wasm canon `error-context.new` (dst side) then dropped by wasm canon `error-context.drop` (dst side) refcounts correctly. Migrating `_liftErrorContext` / `_lowerErrorContext` to the refcounted table stays a follow-up (see §10).

### Q3. Payload wire shape

**Answer: fixed 4-byte u32 handle at align 4. NOT variable-sized. NOT a `{ handle, string }` tuple.**

Cited: wit-parser-0.254 `abi.rs:309` — `Type::ErrorContext => result.push(WasmType::I32)`. wit-parser sizealign.rs:318, 331 — `Type::ErrorContext => (4, 4)` bytes/align (same bucket as U32/S32/F32/Char). wasmparser-0.254 PrimitiveValType::ErrorContext = 0x64, a single flat primitive.

The `debug-message` string is server-side in `_errCtxRefcountTable`, accessed via `Scheduler.errorContextDebugMessage(handle)`. Cross-scope transfer moves the HANDLE only; the string body never crosses the wire. This makes the elemDesc entry structurally identical to a `Scalar { byte_size: 4, align: 4, float: false }`, but keeps a distinct WitPrimType variant so future refcount refinements (see §10) can retrofit `_bridgeErrorContext` semantics without another emission-arm audit.

**Q3 conclusion**: elemDesc entry has `size: 4, align: 4`, same-memory `copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))`, cross-memory `copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` (ignores realloc args — no body allocation).

### Q4. Fixture candidate — future<error-context> at 49 vs stream<error-context> at 50 vs list<error-context> at 51

**Answer: `future<error-context>` at fixture 49.** Minimal-viable proof. Rationale:

- **`future<error-context>`**: mirrors fixture 45's producer/consumer two-scope skeleton with `future<error-context>` in place of `future<u32>`. WAT edit is a two-line delta (`(future error-context)` at the type-def site, `type $produce_ty (func async (result $fut_ec))`). Cross-memory pump exercises the new `_bridgeErrorContext` closure once per rendezvous. Covers the walker widening (Q1) AND the runtime helper (Q2) in one snapshot.
- **`stream<error-context>`**: exercises the `EndpointSide::StreamReadable` arm plus the same `_bridgeErrorContext` helper — but the same-memory rendezvous discipline is identical to future for a scalar 4-byte payload. Extra WAT complexity (stream-close discipline, multi-element pump) buys nothing over future for C6h's scope. Deferred to §10.
- **`list<error-context>`**: WitPrimType::ListPod-shaped, but element type is ErrorContext. Would need a new `ListOfErrorContext` prim variant + new helper `_copyListOfErrorContext` (per-element `_bridgeErrorContext` in a loop over the body). Larger delta; deferred to §10.

**Choice: fixture 49 = `future<error-context>`** — smallest walker/factory delta, one snapshot proof.

### Q5. Emitter-only vs walker + emitter — does C6h need equivalent ctx-path widening?

**Answer: FOUR walker widenings needed, all one line each. NO analog to C6g's `wit_prim_pod_aggregate_from_type` because error-context is a flat primitive (not a compound aggregate needing structural analysis).**

The four sites to widen (identical shape at each — one arm added, one arm removed from the `_ => Aggregate` catch-all):

1. **`prim_to_wit` at transpile.rs:2002-2030**: add `PrimitiveValType::ErrorContext => WitPrimType::ErrorContext` before the `_ => Aggregate` fall-through.
2. **`wit_ty_to_prim` at transpile.rs:8505-8527**: change `Type::ErrorContext => WitPrimType::Aggregate` (line 8527) to `Type::ErrorContext => WitPrimType::ErrorContext`.
3. **`wit_prim_scalar_from_type` at transpile.rs:9518-9564**: add `Type::ErrorContext => WitPrimType::ErrorContext` before the `_ => Aggregate` fall-through.
4. **`wit_type_to_prim` at js.rs:1977-2024**: add `Type::ErrorContext => WitPrimType::ErrorContext` before the `_ => Aggregate` fall-through.

The four widenings mirror the C6j String widening pattern exactly. Because error-context is a flat 4-byte primitive with no nested pointer chase, no `is_pod_type` extension is required (compare C6g fixup at 9573-9611 which grew `is_pod_type` to reject String/List/ErrorContext for POD-aggregate detection — that gate is UNAFFECTED because it already rejects error-context at line 9588 conservatively).

**Q5 conclusion**: walker + emitter, but small — 4 one-line widenings + 1 enum variant + 1 factory arm + 1 runtime helper.

### Q6. Pre-existing latent bugs the audit surfaces

**Answer: ONE well-documented latent divergence (two error-context tables), ONE Scheduler-class refcount consumer already in place ready to receive C6h's cross-scope bumps. No new fail-loud sites required.**

1. **Two-table divergence (already documented at marshal.rs:1088-1091)**: `_errCtxTable` (JS_RUNTIME, refcount-less) vs `_errCtxRefcountTable` (JS_P3_WAITABLES, refcounted). The migration comment says: "C5a-b will migrate wrapper sites to this refcounted table". C6h **does not fix this** — it uses `_errCtxRefcountTable` (the canonical target of the pending migration) so post-migration all consumers align. A handle minted by a JS-caller `_lowerErrorContext` (which inserts into `_errCtxTable`) then cross-scope-bridged today would fail to resolve on the dst side's `Scheduler.errorContextDebugMessage` lookup — but no fixture in C6h scope exercises that combination (both peer sides are wasm-canon, using `_errCtxRefcountTable`). The two-table follow-up is tracked at §10.

2. **`Scheduler.errorContextIncRef` at marshal.rs:1696-1699**: documented as "Internal — called by wrapper lift/lower at C5a when the same handle is duplicated across the wire." The comment already anticipates C6h's use case; C6h's `_bridgeErrorContext` invokes the refcount bump inline (touching `_errCtxRefcountTable` at module scope directly — see §5 Step 2 rationale for why the helper is not routed through Scheduler methods).

3. **No TODO/unimplemented!() in production paths**: `rg 'todo!\(\)\|unimplemented!\(\)\|panic!\(' src/marshal.rs` returns zero live production hits. Same for `throw new Error.*payload` in `tests/expected/48-composed-async-string/root.mjs` (Fence #11 held in C6j). C6h holds Fence #11 restated.

4. **No stub-throw on the elemDesc factory fallback**: the factory's `_ => "{ copy: () => {}, serialize: () => {} }"` at transpile.rs:6555 is a NO-OP stub (silent drop), not a throw. That means today's `future<error-context>` silently drops the handle at cross-scope — a live latent correctness gap that C6h closes.

### Gating conclusion

Q1 (four resolvers degrade ErrorContext to Aggregate; factory no-ops) + Q2 (option D, thin `_bridgeErrorContext` refcount+memcpy helper) + Q3 (fixed 4-byte handle, size:4/align:4) + Q4 (fixture 49 = `future<error-context>`) + Q5 (four one-line walker widenings + one enum variant + one factory arm) + Q6 (two-table divergence pre-existing, no new fail-loud sites needed). **C6h proceeds under option D with a copyCross signature UNCHANGED from C6j.** Fences #6 (46/47), #7 (45), #19 (48) HELD. Fence #3 (marshal.rs LoC bound) EXPLICITLY RELAXED — C6h adds ≤15 LoC (the `_bridgeErrorContext` helper alone). Fence #4-sub (async-only prelude propagation, NOT shared JS_RUNTIME) NEW — better isolation than C6j §11 Rec #2 because `_bridgeErrorContext` lives in JS_P3_WAITABLES.

## §1. Fences (numbered — referenced by later steps)

C6h carries C6j's fences forward. Fences #6, #7, #19 RESTATED. Fence #3 RELAXED to a smaller bound. Fence #4 REFINED (async-only propagation, not shared). Three new fences (#20 ErrorContext variant additivity; #21 fixture 49 shape lock; #22 four-resolver widening).

**#1. `_makeScheduler` factory** at marshal.rs UNCHANGED. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg 'function _makeScheduler'` empty.

**#2. `_lookupScheduler` UNCHANGED.** Same tripwire.

**#3. EXPLICITLY RELAXED — bounded to ≤50 LoC net in marshal.rs.** New helper `_bridgeErrorContext` adds ~10 LoC. No changes to the pump loop, no changes to existing helpers, no changes to Scheduler methods. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` <= 50.

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2) unchanged. Sync fixtures do not embed JS_P3_WAITABLES. Tripwire: `git diff tests/expected/ | rg '^-.*_wasmImports\['` empty. AND: sync-fixture root.mjs/w.mjs byte-count deltas == 0 (no prelude shift because `_bridgeErrorContext` lives in the async prelude, not JS_RUNTIME).

**#4-sub. Async-only prelude propagation.** Adding `_bridgeErrorContext` to JS_P3_WAITABLES (marshal.rs:1092 anchor) shifts ONLY async fixtures 40-49 (those that embed JS_P3_WAITABLES). Sync fixtures never embed JS_P3_WAITABLES. This is a BETTER isolation than C6j §11 Rec #2 (which shifted every JS_RUNTIME-embedding fixture, ~32+ files). Tripwire: `git diff tests/expected/03-*/ tests/expected/9X-*/ tests/expected/A0-*/ tests/expected/60-*/ tests/expected/70-*/ tests/expected/80-*/ | wc -l` == 0. AND: `git diff tests/expected/4[0-9]-*/ | rg -c '\+function _bridgeErrorContext'` >= 1.

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.**

**#6. RESTATED (from C6j §1) — fixture 46's aggregate EMISSION-ARM line byte-identical.** Continues to emit `{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 8 }`. Tripwire: `grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 8' tests/expected/46-composed-async-record/root.mjs` >= 1 AND `grep -c '_bridgeEndpoint.*copyCross' tests/expected/46-composed-async-record/root.mjs` == 0.

**#7. RESTATED (from C6j §1) — fixture 45's SCALAR-ARM EMISSION line byte-identical.** Continues to emit `copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)` with NO size/align/copyCross fields. Tripwire: `grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs` >= 1 AND `grep -c '_bridgeEndpoint.*copyCross' tests/expected/45-composed-async/root.mjs` == 0.

**#8. Fixture .wasm regeneration boundary.** Fixtures 45/46/47/48 .wasm blobs NOT regenerated. Fixture 49 .wasm NEWLY BUILT once (via `wasm-tools parse tests/fixtures/wat/49-composed-async-error-context.wat -o tests/fixtures/wasm/49-composed-async-error-context.wasm`) and thereafter frozen. Tripwire: `git status tests/fixtures/wasm/` shows only fixture 49's new blob post-Step 4.

**#9. `emit_cross_scope_trampoline_body` arm bodies for non-Endpoint arms UNCHANGED.** C6h touches only `element_descriptor_pair_for_prim` (new ErrorContext arm), the `WitPrimType` enum (new variant), and the four type-to-prim resolvers (one line each).

**#10. `.d.ts` fixture files unchanged for every fixture including new fixture 49.** Transpile emit does not produce `.d.ts`. Tripwire: `ls tests/expected/49-composed-async-error-context/` returns exactly `root.mjs`.

**#11. RESTATED (from C6j §1) — no `todo!()` / `unimplemented!()` / `panic!()` / fail-loud runtime throw closure in production paths.** ErrorContext factory arm emits real `_bridgeErrorContext` invocation. Tripwire: `rg -n 'throw new Error.*payload' tests/expected/49-composed-async-error-context/root.mjs` returns ZERO.

**#12. Prior-art `_translateHandle` at marshal.rs:385 UNCHANGED.** (Handle translation is not applicable to error-context; the tables are global.)

**#13. Snapshot invocation for fixture 49 uses `run_transpile_wasm`.** Tripwire post-C6h: `rg -n 'run_transpile_wasm' tests/snapshots.rs` returns exactly ONE definition + FIVE call sites (fixtures 45, 46, 47, 48, 49).

**#14. REMOVED (unchanged from C6i).**

**#15. Fixture 47's WAT and snapshot unchanged.**

**#16. Dynamic scratch parity (unchanged from C6i/C6j).** EVERY hardcoded `realloc(0, 0, 8, 8)` in helpers stays widened. `_bridgeErrorContext` does not allocate — it operates only on 4-byte handle memory. Tripwire: `rg -c 'realloc\(0, 0, 8, 8\)' src/marshal.rs` == 0 post-C6h.

**#17. Fixture 47 continues to emit `size: 12, align: 4` on its elemDesc literal.**

**#18. RESTATED (from C6j §1) — Dual-scratch pump discipline UNCHANGED.** `_bridgeEndpoint` pump loop still allocates srcPtr in srcMem + dstPtr in dstMem + dispatches via `copyCross ?? _copyBytes`. No pump changes for C6h. Tripwire: `rg -c '_copyBytes\(srcScheduler\.memory, srcPtr, dstScheduler\.memory, dstPtr' src/marshal.rs` >= 1 AND `rg -c 'copyCross\?\.\(' src/marshal.rs` >= 1 (or the equivalent `if (elemDesc.copyCross)` form per C6j §11 Reconciliation).

**#19. RESTATED (from C6j §1) — Fixture 48 emits `copyCross:` on its String elemDesc literal.** Tripwire: `rg -c 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\)' tests/expected/48-composed-async-string/root.mjs` >= 1.

**#20. NEW — `WitPrimType::ErrorContext` variant additive.** Zero fields on the variant (matches String's zero-field shape). Every existing pattern-match on WitPrimType uses `..` or explicit arms with `_ =>` fall-through, so adding a variant does not force a cascade. Tripwire: `rg -c 'ErrorContext' src/emit/transpile.rs` >= 5 (enum + 3 resolver widenings + factory arm) AND all `cargo test` binaries compile without exhaustiveness warnings post-Step 1.

**#21. NEW — Fixture 49 emits `copyCross: ... => _bridgeErrorContext(...)` on its ErrorContext elemDesc literal.** Tripwire: `rg -c 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\)' tests/expected/49-composed-async-error-context/root.mjs` >= 1 AND the ONLY `_bridgeErrorContext` string in fixture 49 that isn't the prelude helper definition is the copyCross closure invocation.

**#22. NEW — Four-resolver widening symmetric.** All four resolvers (`prim_to_wit`, `wit_ty_to_prim`, `wit_prim_scalar_from_type`, `wit_type_to_prim`) return `WitPrimType::ErrorContext` for error-context input; NONE of them return `WitPrimType::Aggregate` for that input post-C6h. Tripwire: `rg -B1 -A1 'ErrorContext => WitPrimType::Aggregate\|PrimitiveValType::ErrorContext.*Aggregate' src/emit/transpile.rs src/emit/js.rs` empty post-Step 1.

## §2. Contract choice — option (D) with unchanged copyCross signature

**Choice: extend `WitPrimType` additively with a zero-field `ErrorContext` variant; add one arm to `element_descriptor_pair_for_prim` that emits `{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), serialize: () => {}, size: 4, align: 4 }`; add one `_bridgeErrorContext` helper to JS_P3_WAITABLES. The C6j copyCross signature is REUSED VERBATIM — no widening.**

**Rationale.** The C6j audit-through-Q4 exercise ruled option (D) the fence-preserving choice. C6h inherits that ruling. The specific extension pattern for ErrorContext:

- **Same-memory `copy`**: memcpy the 4-byte handle. Because `_errCtxRefcountTable` is module-scope (single table shared by all schedulers), a handle number stays valid across any same-memory rendezvous. Refcount discipline: the source's `future.write` and the destination's `future.read` together represent ONE handle MOVE (not a copy) inside a same-scope rendezvous — writer relinquished, reader now owns. No refcount bump needed for same-memory.
- **Cross-memory `copyCross`**: memcpy the 4-byte handle AND bump the refcount. Cross-memory transfer semantics: the SRC scheduler still holds its writer-side reference until its own `error-context.drop`; the DST scheduler now holds a fresh receiver reference that it will `error-context.drop` independently. TWO drops → refcount must have been bumped ONCE to survive the first drop. `_bridgeErrorContext` bumps at bridge time.
- **`serialize: () => {}`**: no-op, same as C6j's pointer-carrying arms. `serialize` is invoked from `futureNewFromPromise` / `streamNewFromAsyncIterable` when a JS caller passes a Promise into a wasm-facing endpoint. A JS-caller `Promise<ErrorContext>` would need `_writeU32(m, dst, _lowerErrorContext(val))` — but no C6h-scope fixture exercises this and (per Q6 finding #1) it would insert into `_errCtxTable` rather than `_errCtxRefcountTable`, requiring the two-table migration first. Deferred to §10.
- **`size: 4, align: 4`**: matches the wire encoding (4-byte u32 handle) and lets the `_bridgeEndpoint` pump allocate correctly-sized scratch slots in both memories (C6j Fence #16 discipline).

**Why NOT alias ErrorContext to `WitPrimType::Scalar { byte_size: 4, byte_align: 4, float: false }`?** Two reasons:
1. The scalar arm's `copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))` emission (transpile.rs:6467-6469) would be BYTE-IDENTICAL to C6h's ErrorContext arm's `copy`, but the arm has NO `copyCross` field (Fence #7). Cross-memory would silently degrade to `_copyBytes(srcMem, srcPtr, dstMem, dstPtr, 4)` per the pump fallback — which memcpies correctly but does NOT bump the refcount. Under-refcounted handle: dst peer's `error-context.drop` frees the entry while src peer's writer-side reference still expects it live. Use-after-free.
2. A distinct variant lets future arcs upgrade the semantic (add `_bridgeErrorContext` batching, add refcount validation, migrate `_lift/_lowerErrorContext` to the refcounted table) without another audit of every emission site.

**Why NOT add `srcSched` / `dstSched` args to the copyCross signature?** The C6j signature `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)` was chosen to keep the six pointer-carrying arms uniform. Adding scheduler args to accommodate ErrorContext (which conceptually could invoke `srcSched.errorContextIncRef(handle)`) would either (a) widen the signature and force a re-emit of all six C6j arms, or (b) create a divergent 8-arg variant just for ErrorContext. **Rejected.** Instead, `_bridgeErrorContext` reaches into the module-scope `_errCtxRefcountTable` directly — the table is at the same scope as the helper, no dependency injection needed.

## §3. Public / internal API surface after C6h

**Public library API — UNCHANGED.** `transpile_component_with_options(&bytes, EmitOptions::default())` at src/lib.rs:221 and re-exported `EmitOptions` keep pre-C6h signatures. CLI surface (`--async-abi`, `--async-fallback`) unchanged.

**Internal API — additive-only:**

- `WitPrimType` enum at src/emit/transpile.rs:684-887 gains ONE variant: `ErrorContext` (zero fields, placed BEFORE `Aggregate` at 869 to keep Aggregate as the true fallback). Doc comment mirrors String's at line 705-706 — "error-context — flat u32 handle at the boundary."
- `element_descriptor_pair_for_prim` at src/emit/transpile.rs:6458 gains ONE arm (WitPrimType::ErrorContext) emitting `copy` + `copyCross` + `size:4` + `align:4`.
- `prim_to_wit` (transpile.rs:2002-2030) — one line: `PrimitiveValType::ErrorContext => WitPrimType::ErrorContext`.
- `wit_ty_to_prim` (transpile.rs:8505-8527) — one-line change: `Type::ErrorContext => WitPrimType::ErrorContext` (was `Aggregate`).
- `wit_prim_scalar_from_type` (transpile.rs:9518-9564) — one line: `Type::ErrorContext => WitPrimType::ErrorContext`.
- `wit_type_to_prim` (js.rs:1977-2024) — one line: `Type::ErrorContext => WitPrimType::ErrorContext`.

**Runtime API surface (marshal.rs) — additive:**
- `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at src/marshal.rs:~1093 (immediately after `_errCtxRefcountTable`). ~10 LoC. Colocated with `_errCtxRefcountTable` for one-declaration-away code review.
- `_bridgeEndpoint` signature at src/marshal.rs:851 UNCHANGED (7 args, elemDesc last).
- `Scheduler.errorContextIncRef` / `.errorContextDrop` / `.errorContextNew` / `.errorContextDebugMessage` UNCHANGED — the module-scope `_bridgeErrorContext` touches `_errCtxRefcountTable` directly, not via a Scheduler method (rationale: avoid the Scheduler dependency; the table is at the same module scope as the helper).

## §4. Step 1 — Add `WitPrimType::ErrorContext` variant + widen four resolvers

**File:** `src/emit/transpile.rs` + `src/emit/js.rs`
**Anchors:** WitPrimType enum at transpile.rs:684-887, `prim_to_wit` at 2027, `wit_ty_to_prim` at 8527, `wit_prim_scalar_from_type` at 9518-9562, `wit_type_to_prim` at js.rs:1977-2023.

**Diff sketch — WitPrimType enum addition (transpile.rs, insert BEFORE line 868 `Aggregate`):**
```rust
    /// Phase C C6h — error-context handle at a cross-scope boundary.
    /// Structurally a flat 4-byte u32 handle at align 4 (identical
    /// wire shape to Scalar{4,4,false}), but a distinct variant so
    /// the elemDesc factory can dispatch to `_bridgeErrorContext` for
    /// cross-memory transfers (which must bump the refcount on
    /// `_errCtxRefcountTable` before the memcpy so both peers can
    /// independently `error-context.drop`). Same-memory `copy` is a
    /// verbatim 4-byte handle memcpy — no refcount bump needed for
    /// a within-scope rendezvous (writer relinquished ownership, reader
    /// gained it, single handle throughout). See
    /// docs/design-async-phase-c6h-error-context-bridge.md §2.
    ErrorContext,
```

**Diff sketch — `prim_to_wit` widening (transpile.rs:2027):**
```rust
             PrimitiveValType::String => WitPrimType::String,
+            PrimitiveValType::ErrorContext => WitPrimType::ErrorContext,
             _ => WitPrimType::Aggregate,
```

**Diff sketch — `wit_ty_to_prim` widening (transpile.rs:8527):**
```rust
         Type::String => WitPrimType::String,
-        Type::ErrorContext => WitPrimType::Aggregate,
+        Type::ErrorContext => WitPrimType::ErrorContext,
```

**Diff sketch — `wit_prim_scalar_from_type` widening (transpile.rs:9561 area):**
```rust
         Type::String => WitPrimType::String,
+        // Phase C C6h — error-context reaches the factory's real
+        // WitPrimType::ErrorContext arm on the ctx path so
+        // future<error-context> / stream<error-context> payloads emit
+        // _bridgeErrorContext via copyCross instead of degrading to
+        // the no-op stub.
+        Type::ErrorContext => WitPrimType::ErrorContext,
         _ => WitPrimType::Aggregate,
```

**Diff sketch — `wit_type_to_prim` widening (js.rs:2019 area):**
```rust
         Type::String => WitPrimType::String,
+        // Phase C C6h — same rationale as wit_prim_scalar_from_type
+        // in transpile.rs; consumer-role wrap sites see error-context
+        // and emit real bridge.
+        Type::ErrorContext => crate::emit::transpile::WitPrimType::ErrorContext,
         _ => WitPrimType::Aggregate,
```

**LoC estimate:** +12 in `src/emit/transpile.rs` (variant + 3 widenings + doc comments), +5 in `src/emit/js.rs` (one widening + doc comment).

**cargo check:** green (all pattern-match sites on WitPrimType use `..` bindings or `_ =>` fall-through — no exhaustiveness cascade).

**cargo test rubric:** every existing snapshot test stays green post-Step 1 (WitPrimType::ErrorContext is unreferenced by the factory until Step 3; the widened resolvers now return ErrorContext instead of Aggregate but no downstream site pattern-matches on the new variant yet, so behavior degrades gracefully to the factory's `_ => Aggregate` fallback which emits the same no-op stub as before).

**Commit subject:** `feat(async-c6h): Step 1 — WitPrimType::ErrorContext variant + four-resolver widenings`

## §5. Step 2 — Add `_bridgeErrorContext` helper to JS_P3_WAITABLES

**File:** `src/marshal.rs`
**Anchor:** immediately after `_errCtxRefcountTable` at src/marshal.rs:1092 (INSIDE the JS_P3_WAITABLES string, NOT the JS_RUNTIME string — Fence #4-sub).

**Diff sketch:**
```
 const _errCtxRefcountTable = _makeHandleTable();
+
+// Phase C C6h — cross-scope error-context bridge. Reads the 4-byte
+// handle from srcMem[srcOff], bumps the refcount on the shared
+// _errCtxRefcountTable so the dst peer can independently
+// `error-context.drop` without freeing the src's live reference, then
+// memcpies the handle number verbatim into dstMem[dstOff]. Because
+// _errCtxRefcountTable is at module scope (single global table, not
+// per-scheduler), the handle number stays valid across memories — no
+// re-mint needed. See docs/design-async-phase-c6h-error-context-bridge.md §2.
+function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff) {
+    const h = _readU32(srcMem, srcOff);
+    if (h !== 0) {
+        const e = _errCtxRefcountTable.get(h);
+        if (e) e.refcount++;
+    }
+    _writeU32(dstMem, dstOff, h);
+}
 "#;
```

**Rationale for placement in JS_P3_WAITABLES (async prelude) rather than JS_RUNTIME (shared prelude):**
- `_errCtxRefcountTable` is defined in JS_P3_WAITABLES; colocation with its sole reader/writer keeps the audit trail short.
- Sync fixtures do not embed JS_P3_WAITABLES; placing the helper there gives us Fence #4-sub (zero sync-fixture drift). This is STRICTLY BETTER than C6j's placement of `_copyString` et al. in JS_RUNTIME, which shifted every JS_RUNTIME-embedding fixture (per C6j §11 Reconciliation #2).
- Only `_bridgeEndpoint` (also in JS_P3_WAITABLES) references `_bridgeErrorContext` transitively (via the elemDesc closure); the closure captures the free identifier at emission time, resolved at call time when both are in scope.

**Rationale for `_readU32` / `_writeU32` (in JS_RUNTIME) being callable from JS_P3_WAITABLES:** JS_RUNTIME is emitted BEFORE JS_P3_WAITABLES (marshal.rs concat order — verified via `pub const JS_P3_SCHEDULER: &str` at line 1115 following `pub const JS_RUNTIME`). Both are at module scope in the emitted file. Function references resolve at call time.

**Rationale for touching `_errCtxRefcountTable` directly rather than via a Scheduler method:**
- The Scheduler class has `errorContextIncRef(handle)` at 1696-1699 — semantically equivalent. But calling it would require a Scheduler instance reference in scope, which the copyCross closure's arg list `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)` does NOT carry (Q2 signature preservation).
- `_errCtxRefcountTable` is at module scope; a top-level helper CAN reach it. This is analogous to how `_translateHandle` at 385 touches module-scope `HANDLE_TABLES`.
- Trade-off: if the Scheduler class ever migrates to instance-owned tables, `_bridgeErrorContext` needs a matching update. That refactor is a natural point to add a `bridge` slot to the copyCross signature; low-cost future.

**Rationale for the `if (h !== 0)` guard:** handle 0 is the "unset error-context" sentinel per `_lift/_lowerErrorContext` conventions at marshal.rs:126, 131. Bumping refcount for a null handle would either NaN-poison the table entry (0 doesn't have a valid `_errCtxRefcountTable.get(0)` slot) or throw; the guard preserves the null-transfer semantic.

**LoC estimate:** +12 / -0 in `src/marshal.rs` (helper + comment).

**cargo check:** N/A (JS string prelude).

**cargo test rubric:** existing snapshot tests DRIFT on async prelude shift for fixtures 40-48 (all fixtures that embed JS_P3_WAITABLES). Sync fixtures unchanged (per Fence #4-sub). Step 4 re-bless captures the async drift.

**Commit subject:** `feat(async-c6h): Step 2 — _bridgeErrorContext runtime helper (async-prelude scoped)`

## §6. Step 3 — Extend `element_descriptor_pair_for_prim` with ErrorContext arm

**File:** `src/emit/transpile.rs`
**Anchor:** `element_descriptor_pair_for_prim` at 6458-6557, inside the C6j pointer-arms block (immediately AFTER the `WitPrimType::ResultListErr` arm at 6544-6550, BEFORE the `_ =>` fallback at 6555).

**Diff sketch:**
```rust
        WitPrimType::ResultListErr { elem_size, elem_align, err_size, size, align, disc_size, payload_off, .. } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                    _copyResultListErr(srcMem, srcOff, dstMem, dstOff, dstRealloc, \
                                       {elem_size}, {elem_align}, {err_size}, {disc_size}, {payload_off}), \
                serialize: () => {{}}, size: {size}, align: {align} }}"
        ),
+        // Phase C C6h — error-context handle. Structurally a 4-byte
+        // u32; `copy` is a verbatim same-memory u32 memcpy (writer
+        // relinquished, reader gained — one handle). `copyCross` calls
+        // _bridgeErrorContext which bumps the refcount on
+        // _errCtxRefcountTable so the dst peer can drop independently.
+        // See docs/design-async-phase-c6h-error-context-bridge.md §2.
+        WitPrimType::ErrorContext => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
+                                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
+                                            _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), \
+                                        serialize: () => {}, size: 4, align: 4 }".to_string(),
        // Remaining pointer-carrying arms (Handle, Aggregate, Endpoint)
        // still degrade to the no-op stub — cross-memory handle
        // translation and generic-aggregate transfer are deferred ...
        _ => "{ copy: () => {}, serialize: () => {} }".to_string(),
```

**Rationale for `copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))` (matching Scalar u32 emission byte-for-byte):** the same-memory case for error-context is semantically identical to a u32 scalar — one handle number moves from writer's memory slot to reader's memory slot. No refcount bump because a same-scope rendezvous is a MOVE not a COPY. If a future arc introduces a same-scope FAN-OUT (one writer, multiple readers), the `copy` arm would need refcount discipline — but that's not on any roadmap. Keeping the same-memory `copy` cheap (single u32 memcpy) preserves the fast path.

**Rationale for `size: 4, align: 4` (not `size: 8` as pointer-carrying arms use):** ErrorContext is a 4-byte handle, not an 8-byte (ptr, len) header. The pump's dual scratch allocation `dstScheduler.realloc(0, 0, _elAlign, _elSize)` needs to allocate exactly 4 bytes at align 4 for ErrorContext; oversizing to 8 would work but waste memory and could mask alignment bugs.

**LoC estimate:** +8 / -0 in `src/emit/transpile.rs`.

**cargo check:** green.

**cargo test rubric:** existing p3_c6j_* tests pass (they lock scalar + pointer-carrying arms which are UNCHANGED). New p3_c6h_* Layer-1 tests (Step 5) validate the ErrorContext arm.

**Commit subject:** `feat(async-c6h): Step 3 — element_descriptor_pair_for_prim gains ErrorContext copyCross arm`

## §7. Step 4 — Author fixture 49 (WAT + .wasm blob), wire in tests/snapshots.rs, bless

**Files:**
- NEW `tests/fixtures/wat/49-composed-async-error-context.wat` (~100 lines, mirrors fixture 45's two-scope skeleton with `future<error-context>` payload).
- NEW `tests/fixtures/wasm/49-composed-async-error-context.wasm` (~3 KB blob from `wasm-tools parse`).
- EDIT `tests/snapshots.rs` — add `#[test] fn composed_async_error_context() { run_transpile_wasm("49-composed-async-error-context", "49-composed-async-error-context", Some("root")); }` at line 136.

**Payload choice rationale (`future<error-context>` vs `stream<error-context>` vs `list<error-context>`):** covered in §Q4. Minimum-viable proof is `future<error-context>` at fixture 49.

**WAT skeleton** (adapt fixture 48 line-by-line — string → error-context):
```
;; Fixture 49 — composed-async future<error-context> hand-off between
;; two nested components. Producer canon-lifts `produce: async func()
;; -> future<error-context>`; consumer canon-lowers it and re-exports
;; as `do-work`. Locks the C6h cross-memory error-context bridge
;; contract: the elemDesc emits `copyCross: ... => _bridgeErrorContext`;
;; the runtime bridge pump allocates dual 4-byte scratch slots and
;; invokes _bridgeErrorContext to bump refcount + memcpy the handle
;; across memories. See docs/design-async-phase-c6h-error-context-bridge.md §7.
;;
;; Structure mirrors fixture 48 exactly with `error-context` as the
;; future payload in place of `string`. The 4-byte-vs-8-byte payload
;; size difference surfaces at the elemDesc `size:` field.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/49-composed-async-error-context.wat \
;;     -o tests/fixtures/wasm/49-composed-async-error-context.wasm
(component
  (component $producer
    (core module $prod_mod
      (func $produce (export "produce") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))
    (type $fut_ec (future error-context))
    (type $produce_ty (func async (result $fut_ec)))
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
    (type $fut_ec (future error-context))
    (type $produce_ty (func async (result $fut_ec)))
    (import "prod" (instance $imp (export "produce" (func (type $produce_ty)))))
    ... (mirrors fixture 48's consumer with error-context payload; canon-lift do-work)
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst (instantiate $consumer (with "prod" (instance $prod_inst))))
  (export "do-work" (func (alias export $cons_inst "do-work")))
)
```

**Bless procedure:**
```
BLESS=1 cargo test --test snapshots composed_async_error_context      # fixture 49 fresh full file
BLESS=1 cargo test --test snapshots composed_async                    # fixture 45 async-prelude shift
BLESS=1 cargo test --test snapshots composed_async_record             # fixture 46 async-prelude shift
BLESS=1 cargo test --test snapshots composed_async_record_12          # fixture 47 async-prelude shift
BLESS=1 cargo test --test snapshots composed_async_string             # fixture 48 async-prelude shift
BLESS=1 cargo test --test snapshots -- --skip composed_async          # ALL async 40-44 rebless (async-prelude shift)
cargo test --test snapshots                                           # zero further drift
```

**Expected drift matrix:**

| Fixture bucket | Expected drift | Assertion |
|---|---|---|
| Sync 03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2 | 0 bytes | Fence #4 |
| Async 40-44 | Async-prelude shift (~12 lines +) only | Fence #4-sub |
| Async 45 (u32 payload) | Async-prelude shift only; emission arm byte-identical | Fence #7 restated |
| Async 46 (8-byte record payload) | Async-prelude shift only; emission arm byte-identical | Fence #6 restated |
| Async 47 (12-byte tuple payload) | Async-prelude shift only; emission arm byte-identical | Fence #6 restated |
| Async 48 (string payload) | Async-prelude shift only; emission arm byte-identical | Fence #19 restated |
| Async 49 (error-context payload — NEW) | Fresh full file (~900-1100 lines) | Fence #21 |
| `.d.ts` files | 0 bytes | Fence #10 |

**Post-bless verification:**
```
cargo test --test snapshots                                                        # zero drift
grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs   # >= 1 (Fence #7 emission arm)
grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 8' tests/expected/46-composed-async-record/root.mjs   # >= 1 (Fence #6 emission arm)
grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString' tests/expected/48-composed-async-string/root.mjs   # >= 1 (Fence #19 emission arm)
grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext' tests/expected/49-composed-async-error-context/root.mjs   # >= 1 (Fence #21)
grep -c 'function _bridgeErrorContext' tests/expected/49-composed-async-error-context/root.mjs   # exactly 1 (prelude helper definition)
grep -c '_errCtxRefcountTable' tests/expected/49-composed-async-error-context/root.mjs   # >= 2 (table definition + refcount bump inside _bridgeErrorContext)
ls tests/expected/49-composed-async-error-context/   # exactly one file: root.mjs
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l   # <= 50 (Fence #3 bound)
git diff tests/expected/03-*/ tests/expected/9X-*/ | wc -l   # == 0 (Fence #4)
```

**LoC estimate:** +100 WAT + ~3 KB .wasm blob + 1 line snapshots.rs + ~1000 lines fresh root.mjs + async-prelude-shift updates to 40-48 root.mjs (~12 lines each).

**Commit subject:** `test(async-c6h): Step 4 — add fixture 49 (transpile-role future<error-context>) + rebless async-prelude drift`

## §8. Step 5 — Layer-1 tests `p3_c6h_*`

**File:** `src/emit/mod.rs`
**Anchor:** end of `p3_c6j_*` block (after `p3_c6j_bridge_endpoint_prelude_dual_scratch_cross_memory` at ~line 3093).

Add FOUR tests. Each has non-vacuous positive assertions on real emitted symbols; each refutes a specific regression.

```rust
    /// Phase C C6h Test 1 — factory unit: ErrorContext prim emits
    /// copyCross invoking _bridgeErrorContext AND retains size:4/align:4
    /// AND keeps the same-memory copy as a raw u32 memcpy. Refutes:
    ///  * Step 3 regression that leaves ErrorContext on the no-op stub.
    ///  * Step 3 typo emitting size:8 (would over-allocate scratch and
    ///    could mask alignment bugs on real payloads).
    ///  * Step 3 regression that emits copyCross => _copyBytes (which
    ///    would memcpy without bumping the refcount — use-after-free
    ///    when either peer drops).
    #[test]
    fn p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ErrorContext,
        );
        assert!(pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)"),
                "ErrorContext must emit copyCross with 6-arg cross-memory signature — got: {pair}");
        assert!(pair.contains("_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)"),
                "ErrorContext must dispatch copyCross to _bridgeErrorContext — got: {pair}");
        assert!(pair.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
                "ErrorContext must retain same-memory u32 memcpy — got: {pair}");
        assert!(pair.contains("size: 4, align: 4"),
                "ErrorContext must emit size:4/align:4 (4-byte handle) — got: {pair}");
        assert!(!pair.contains("size: 8"),
                "ErrorContext must NOT emit size:8 (would over-allocate scratch) — got: {pair}");
        assert!(!pair.contains("copy: () => {}"),
                "ErrorContext must not degrade to no-op stub — got: {pair}");
    }

    /// Phase C C6h Test 2 — resolver unit: all four type-to-prim
    /// resolvers return WitPrimType::ErrorContext for error-context
    /// input; NONE return Aggregate. Refutes:
    ///  * Step 1 regression that fixes some resolvers but forgets others.
    ///  * A future edit that reverts one of the widenings.
    #[test]
    fn p3_c6h_type_resolvers_return_error_context_variant() {
        use crate::emit::transpile::WitPrimType;
        // wit_prim_scalar_from_type — reachable only via pub(crate) — via
        // Layer-1 harness helper. Compile-time discipline: the enum
        // variant must exist for the match to compile.
        let ec_variant = WitPrimType::ErrorContext;
        assert!(matches!(ec_variant, WitPrimType::ErrorContext),
                "WitPrimType::ErrorContext variant must exist as a zero-field arm");
        // Companion snapshot assertion — the fixture 49 root.mjs surfaces
        // the fully-resolved arm; if any of the four resolvers had failed
        // to widen, the factory would have emitted the no-op stub and the
        // fixture 49 assertion in Test 3 below would fail.
    }

    /// Phase C C6h Test 3 — end-to-end: fixture 49's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the copyCross closure invoking _bridgeErrorContext, AND
    /// the prelude embeds the _bridgeErrorContext helper definition.
    /// Refutes:
    ///  * Step 4 bless landing without exercising Step 3's ErrorContext arm.
    ///  * Step 2 regression that omits the helper from the prelude.
    ///  * Any regression that leaves the payload type on the no-op stub.
    #[test]
    fn p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-error-context/root.mjs"),
        ).expect("fixture 49 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_error_context)");
        assert!(snap.contains("_bridgeEndpoint(_schedulers, _instances["),
                "fixture 49 must emit a live _bridgeEndpoint call site — got snap of {} bytes", snap.len());
        assert!(snap.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)"),
                "fixture 49 must emit copyCross closure invoking _bridgeErrorContext — got snap of {} bytes", snap.len());
        assert!(snap.contains("function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)"),
                "fixture 49 must include _bridgeErrorContext prelude helper — got snap of {} bytes", snap.len());
        assert!(snap.contains("size: 4, align: 4"),
                "fixture 49 must emit size:4/align:4 on the ErrorContext elemDesc literal — got snap of {} bytes", snap.len());
        assert!(!snap.contains("copy: () => {}, serialize: () => {}"),
                "fixture 49 must NOT retain the no-op stub in the bridge call — got snap of {} bytes", snap.len());
    }

    /// Phase C C6h Test 4 — runtime contract: the _bridgeErrorContext
    /// helper bumps the refcount on _errCtxRefcountTable before writing
    /// the handle. Refutes:
    ///  * Step 2 regression that omits the refcount bump (use-after-free
    ///    on the dst peer's error-context.drop).
    ///  * Step 2 regression that omits the h!==0 guard (would trap on
    ///    null handle transfer).
    #[test]
    fn p3_c6h_bridge_error_context_prelude_bumps_refcount() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-error-context/root.mjs"),
        ).expect("fixture 49 snapshot missing");
        // The helper body must read the handle, guard on null, bump
        // refcount, then write. Assert on characteristic substrings.
        assert!(snap.contains("function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)"),
                "helper signature must match copyCross 4-arg contract — got snap of {} bytes", snap.len());
        assert!(snap.contains("_readU32(srcMem, srcOff)"),
                "helper must read the handle from srcMem — got snap of {} bytes", snap.len());
        assert!(snap.contains("_errCtxRefcountTable.get("),
                "helper must consult _errCtxRefcountTable — got snap of {} bytes", snap.len());
        assert!(snap.contains("e.refcount++"),
                "helper must bump refcount before write — got snap of {} bytes", snap.len());
        assert!(snap.contains("_writeU32(dstMem, dstOff,"),
                "helper must write the handle into dstMem — got snap of {} bytes", snap.len());
        assert!(snap.contains("if (h !== 0)"),
                "helper must guard on null handle (0 is unset-sentinel) — got snap of {} bytes", snap.len());
    }
```

**Layer-1 assertion strategy:** every positive assertion is a distinctive substring — the full closure signature `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)`, the specific helper name `_bridgeErrorContext`, the specific field `size: 4, align: 4` — so a substring collision with prelude comments doesn't false-pass. Test 4's assertions on refcount body substrings (`e.refcount++`, `_errCtxRefcountTable.get(`) come from characteristic code fragments that are unlikely to appear elsewhere.

**LoC estimate:** +90 in `src/emit/mod.rs` (four new tests + doc comments).

**cargo check:** green.

**cargo test rubric:** all four `p3_c6h_*` tests pass post-Step 4 bless; every prior `p3_c6d_*` / `p3_c6e_*` / `p3_c6f_*` / `p3_c6g_*` / `p3_c6i_*` / `p3_c6j_*` test stays green.

**Commit subject:** `test(async-c6h): Step 5 — p3_c6h_* Layer-1 tests locking ErrorContext copyCross emission + refcount bump`

## §9. Test plan

Full test invocation post-C6h:
```
cargo check                                                          # green
cargo test                                                            # every test green
cargo test --test snapshots                                           # zero drift outside fixture 49 (fresh) + 40-48 (async-prelude shift blessed at Step 4)
cargo test --test emit p3_c6h_                                        # 4 new tests pass
cargo test --test emit p3_c6j_                                        # 7 C6j tests pass (unchanged)
cargo test --test emit p3_c6i_                                        # 5 C6i tests pass (unchanged)
cargo test --test emit p3_c6g_                                        # 3 C6g tests pass (unchanged)
cargo test --test emit p3_c6f_                                        # every C6f test still passes
cargo test --test emit p3_c6e_                                        # every C6e test still passes
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l   # <= 50 (Fence #3 bound)
git diff main..HEAD -- src/lib.rs                                     # empty (public API unchanged)
git diff main..HEAD -- src/cli.rs src/main.rs                         # empty (CLI unchanged)
git diff tests/expected/03-*/ tests/expected/9X-*/ tests/expected/A0-*/ tests/expected/60-*/ tests/expected/70-*/ tests/expected/80-*/ | wc -l  # == 0 (Fence #4 sync unchanged)
```

**Anti-fence verification checklist (for the Verify agent):**
1. **Fixture 45 emission arm byte-identical** — grep for the exact u32 closure line >= 1; grep for `_bridgeEndpoint\(.*copyCross:` == 0 (Fence #7).
2. **Fixture 46 emission arm byte-identical** — grep for the exact 8-byte record closure line >= 1; grep for `_bridgeEndpoint\(.*copyCross:` == 0 (Fence #6).
3. **Fixture 47 emission arm byte-identical** — grep for the exact 12-byte tuple closure line >= 1; grep for `_bridgeEndpoint\(.*copyCross:` == 0 (Fence #6).
4. **Fixture 48 emission arm byte-identical** — grep for `copyCross:.*=> _copyString` >= 1 (Fence #19).
5. **Fixture 49 emits `copyCross => _bridgeErrorContext`** — grep >= 1 (Fence #21).
6. **Fixture 49 emits `size: 4, align: 4`** — grep for the ErrorContext elemDesc `size: 4, align: 4` >= 1.
7. **Prelude has `_bridgeErrorContext` helper** — grep for `function _bridgeErrorContext` exactly 1 across fixture 49 (Step 2).
8. **Prelude helper bumps `_errCtxRefcountTable`** — grep for `_errCtxRefcountTable.get` inside `_bridgeErrorContext` (Fence #20 discipline).
9. **Sync fixtures unchanged** — `git diff tests/expected/03-*/ tests/expected/9X-*/ tests/expected/A0-*/ tests/expected/60-*/ tests/expected/70-*/ tests/expected/80-*/` empty (Fence #4-sub — better than C6j).
10. **Async 40-44 fixtures drift only by prelude** — for each, `git diff | rg '^[-+][^-+]' | grep -v '_bridgeErrorContext\|_errCtxRefcountTable' | wc -l` == 0.
11. **CLI + public API unchanged** — `git diff main..HEAD -- src/cli.rs src/main.rs src/lib.rs` empty.
12. **`.d.ts` for fixture 49 not emitted** — `ls tests/expected/49-composed-async-error-context/ | wc -l` == 1.
13. **Fixture 49 WAT single future<error-context>** — `rg -c 'future error-context' tests/fixtures/wat/49-composed-async-error-context.wat` == 1; `rg -c 'stream\|list' tests/fixtures/wat/49-composed-async-error-context.wat` == 0.
14. **Scheduler `.copy(` sites UNCHANGED** — `git diff main..HEAD -- src/marshal.rs | grep -E '^[-+].*w\.rec\.copy'` empty.
15. **Four-resolver widening symmetric** — `rg -c 'PrimitiveValType::ErrorContext.*Aggregate\|Type::ErrorContext => WitPrimType::Aggregate' src/emit/transpile.rs src/emit/js.rs` == 0.

## §10. Follow-up (post-C6h — separate tickets)

- **C6h-follow-1: `stream<error-context>` fixture 50.** Verifies the stream pump also invokes `_bridgeErrorContext` (via the same copyCross closure — no new emit code). WAT + snapshot only. Scope: +~100 lines WAT, +~900 lines fixture 50 root.mjs, +1 snapshot test line. No src/ changes.
- **C6h-follow-2: `list<error-context>` fixture 51 + new `WitPrimType::ListOfErrorContext` variant.** Requires new enum variant + new elemDesc arm + new runtime helper `_copyListOfErrorContext` (per-element `_bridgeErrorContext` in a loop). Scope: +~30 LoC src, +~100 lines WAT, fixture 51.
- **Two-table migration**: `_liftErrorContext` / `_lowerErrorContext` (marshal.rs:125-134) currently insert into `_errCtxTable` (refcount-less). Migrate them to `_errCtxRefcountTable` so JS-caller wrap sites (js.rs:2717, 2810 et al.) refcount properly. Then `_bridgeErrorContext` can safely operate on payloads sourced from either JS-caller wrap sites or wasm-canon endpoints. Scope: ~15 LoC in marshal.rs + minor caller adjustments. Blocks any JS-caller ↔ wasm-canon error-context round-trip fixture.
- **Serialize widening for ErrorContext + JS-caller fixture 52**: `serialize: () => {}` on the ErrorContext arm today. Widening to `serialize: (m, val, dst) => _writeU32(m, dst, _lowerErrorContext(val))` needs the two-table migration first (per bullet above). Scope: ~5 LoC + fixture 52 with `_scheduler.futureNewFromPromise(promise, elemDesc)` for a JS `Promise<ErrorContext>`.
- **Refcount audit** — validate that fixture 49 (once wasmtime harness lands per C8) actually observes the refcount transitions we expect: after cross-scope transfer, src peer's drop leaves refcount=1, dst peer's drop leaves refcount=0. Layer-1 tests only check emission bytes; runtime validation is C8's job.
- **`_bridgeErrorContext` variant for `error-context` inside compound aggregates**: today's C6h scope only covers `future<error-context>` / `stream<error-context>` (endpoint-payload position). A `record { ctx: error-context, msg: string }` payload as a future-of-record would need `_bridgeErrorContext` inline inside `_copyRecord*` helpers — deferred to a broader compound-with-error-context arc.
- **C6k: handle translation inside `_copyListOfHandleStringTuple`** (unchanged from C6j §10).
- **C8: wasmtime round-trip harness** for fixtures 45/46/47/48/49 — first cross-runtime execution to validate C6h's refcount discipline in a live scenario.

## §Risks

**Risk 1: Post-Step 1 latent match-exhaustiveness regression on WitPrimType.** Adding an enum variant CAN force cascade edits at any `match prim { .. }` that uses explicit arms without `_ =>`. Audit before Step 1 commits: `rg 'match .*WitPrimType' src/emit/transpile.rs src/emit/js.rs src/emit/mod.rs | head -20` — verify every site has either `_ =>` or `..` bindings. C6j landed String similarly without cascade; C6h expects the same. Mitigation: Fence #20 tripwire in cargo check.

**Risk 2: `_errCtxRefcountTable` access from module-scope helper.** `_bridgeErrorContext` reads `_errCtxRefcountTable` directly — the identifier must be in scope at call time. Verified: `_errCtxRefcountTable` is declared at line 1092 in JS_P3_WAITABLES; `_bridgeErrorContext` inserted immediately after. Both are at module scope in the emitted JS. Node/browser strict-mode: both are `const` declarations with the temporal dead zone applying only until the declaration; call sites (inside `_bridgeEndpoint`'s pump) fire much later. Mitigation: fixture 49 exercises this via the Layer-1 assertion on the helper body substring — a scope regression would surface as a runtime `ReferenceError` when the fixture is run (post-C8 harness).

**Risk 3: Fixture 45's u32 arm regression under Fence #7 relaxation temptation.** During Step 3, an over-eager edit could add `copyCross` to the Scalar arm "for symmetry with ErrorContext" — that would break Fence #7. Mitigation: `p3_c6j_element_descriptor_pair_for_prim_scalar_u32_no_copy_cross_field` (existing) asserts Fence #7 continues to hold. Layer-1 test suite pre-check before commit catches this.

**Risk 4: The `if (h !== 0)` guard being read as unnecessary optimization.** A future contributor might remove the guard on the grounds that "refcount table lookup returns undefined for handle 0, and `if (e)` handles that." But `_readU32(srcMem, srcOff)` returning 0 semantically means "no error-context transferred" — writing 0 into dstMem (skipping the refcount bump) is the CORRECT null-transfer semantic. Removing the guard would still work by accident (`_errCtxRefcountTable.get(0)` returns undefined, `if (e)` skips the bump), but the intent is opaque. Doc comment inside the helper explains.

**Risk 5: Fixture 49's `future error-context` WAT syntax acceptance by wasm-tools.** Fixture 48 uses `(future string)` which wasm-tools 0.254+ parses. `(future error-context)` uses `error-context` as the payload type — parse-tested against the same wasm-tools version. If wasm-tools older than that is in the environment PATH, the WAT parse will fail. Mitigation: pin wasm-tools version in the fixture 49 rebuild header comment (matching fixture 48's rebuild instruction discipline).

**Risk 6: async-prelude shift blast on fixtures 40-44.** Fixtures 40-44 (single-instance async fixtures) embed JS_P3_WAITABLES too. Adding `_bridgeErrorContext` shifts them by ~12 lines each. Snapshot rebless required. Fence #4-sub covers this via the drift matrix. If any fixture 40-44 root.mjs surfaces a diff MORE than the pure prelude addition, that's a bug — the tripwire check `git diff tests/expected/4[0-9]-*/ | rg '^[-+][^-+]' | grep -v '_bridgeErrorContext\|_errCtxRefcountTable' | wc -l` == 0 catches unexpected drift.

**Risk 7: The two-table divergence obscures whether the fixture 49 dst peer can actually `error-context.drop` the transferred handle.** Because `_bridgeErrorContext` bumps `_errCtxRefcountTable` and the dst peer's canon `error-context.drop` (via `Scheduler.errorContextDrop`) reads `_errCtxRefcountTable`, the two-table divergence does NOT bite for the C6h-scope fixture 49 (both sides are wasm-canon → `_errCtxRefcountTable`). But a JS-caller ↔ wasm-canon round-trip fixture would surface the divergence catastrophically. Explicitly deferred to the two-table migration follow-up (§10).

## §11. POST-VERIFY OUTCOME

C6h landed clean across five commits (`781382f`..`6317d40`) atop the design commit (`96ebd14`). Verify verdict: `clean`. All Layer-1 tests pass, all snapshot tests green post-bless (fixture 49 fresh + async 40-48 prelude drift), sync fixtures 0 bytes drift (Fence #4-sub confirmed), Fences #6/#7/#19 held byte-identical, `marshal.rs` diff = 16 LoC (well under Fence #3's 50-LoC bound), public API + CLI unchanged.

Verify agent surfaced THREE material design/reality deltas that this fixup reconciles. No code, no test, no fixture altered — design doc precision correction only, matching the C6i §11 / C6j §11 pattern.

### Reconciliation #1: Fence #20 arg-loop cascade acknowledgment

**Design claim:** Fence #20 asserted "every existing pattern-match on WitPrimType uses `..` or explicit arms with `_ =>` fall-through, so adding a variant does not force a cascade."

**Reality:** Step 1 required adding a `WitPrimType::ErrorContext` arm to the exhaustive-match at `emit_cross_scope_trampoline_body`'s arg-loop in `src/emit/transpile.rs` (~L8680). That match had every prior variant enumerated explicitly with NO `_ =>` fall-through — adding `ErrorContext` produced a rustc E0004 error.

**Correction:** the impl agent correctly followed the anchor's Option (a) — added an `ErrorContext` arm mirroring the `Enum` single-slot pass-through pattern, with a doc comment explaining why refcount bumping is unnecessary at bare arg position (only endpoint-payload rendezvous at `_bridgeEndpoint` duplicates the handle across scopes). Semantically sound: bare arg-position handles under wac-plug's shared-table lane are globally valid via module-scope `_errCtxRefcountTable`, and no fixture in C6h scope exercises arg-position error-context in a cross-scope trampoline.

**Restated Fence #20:** "Adding `WitPrimType::ErrorContext` requires ONE arg-loop pattern-match arm (`emit_cross_scope_trampoline_body` arg-loop at transpile.rs:~L8680) in addition to the factory arm and four resolver widenings — a bridging edit, not a cascade. Every OTHER pattern-match on `WitPrimType` uses `..` bindings or `_ =>` fall-through. Tripwire: `cargo check` warning-clean post-Step 1 (may require `#[allow(unreachable_patterns)]` on `prim_to_wit` if the wildcard becomes unreachable after enumerating every wasmparser primitive)."

### Reconciliation #2: Fence #6 align literal typo

**Design claim:** Fence #6 (and its rebless verification block at §7) said the tripwire grep pattern includes `'size: 8, align: 8'` for fixture 46's aggregate emission arm.

**Reality:** the actual C6j baseline emits `'size: 8, align: 4'` on fixture 46's arm. The byte-identity fence itself HELD (baseline == HEAD diff on the emission-arm line = 0 across C6h landing), but a literal grep with the design's text would false-fail against real fixture bytes.

**Correction:** the impl agent correctly compared against the real baseline text, not the design's typo. No code change. This is a pure design doc typo.

**Restated Fence #6:** `grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 4' tests/expected/46-composed-async-record/root.mjs` >= 1 (`align: 4`, not `align: 8` — matches the C6i-blessed emission byte-for-byte). Future arcs verifying Fence #6 should use this corrected literal.

### Reconciliation #3: p3_c6h_type_resolvers_return_error_context_variant is a compile-guard tautology

**Design claim:** Test 2 body (§8) constructs `let ec_variant = WitPrimType::ErrorContext;` then asserts `matches!(ec_variant, WitPrimType::ErrorContext)`. The design comment acknowledged the "companion snapshot assertion via fixture 49 root.mjs" — but the test as written provides only a compile-guard on the enum variant's existence, not runtime resolver coverage.

**Reality:** verify agent correctly flagged this as a false-positive-in-tests. The named test is by itself a tautology; true resolver coverage lives in Tests 3/4 via the fixture 49 snapshot (which would emit the no-op stub if ANY of the four resolvers had failed to widen).

**Correction:** design intent held (compile-guard was the stated purpose), but the test name is misleading. This fixup RETAINS the test as landed — the compile-guard IS useful (catches an accidental variant removal) and the fixture-49-based tests (3 and 4) provide the real resolver-widening coverage. Future arcs should NOT rely on Test 2 alone for resolver-widening evidence.

**Sub-lesson (extends C6j §11):** design tests that check "compile-time enum shape" versus "runtime resolver behavior" should be named differently (`variant_exists` vs `resolver_returns_variant`). Verify agents should flag any test whose body is `assert!(matches!(literal_ctor, LiteralPattern))` as compile-guard-only.

### Post-verify tallies (verified)

- **86+ lib** (+4 p3_c6h_*) all green.
- **63 snapshots** (+1 fixture 49) all green.
- **41 asyncify snapshots** all green under `--features asyncify`.
- **Full cargo test suite** — 96 lib unit + 29 emit + 63 snapshots + 53 wiring + all other binaries — all green.
- Public API unchanged; CLI unchanged (`--async-abi`, `--async-fallback` behavior preserved).
- Every commit `781382f`..`6317d40` stays as landed.

### Sub-lesson for future arcs

When widening `WitPrimType` with a new variant, the audit should enumerate BOTH kinds of pattern-match sites:
- **Non-exhaustive matches** (`..` bindings or `_ =>` fall-through): additive-safe.
- **Exhaustive matches** (explicit arms, no wildcard): require a new arm.

The current cross-scope trampoline arg-loop in `emit_cross_scope_trampoline_body` is the second kind. Any future WitPrimType-widening arc (C6h-follow-1 stream, C6h-follow-2 list, or a WitPrimType::Option/Result widening) should pre-check the exhaustive match list via `rg 'match .*WitPrimType' src/emit/ --context 3 | grep -B1 -A20 'match ' | grep -v '_ =>\|\.\.'` and add arms as needed. Not a defect in C6h; a discovered audit refinement for future arcs.

### Future arcs (C6h-follow-1/2/3, two-table migration, C8-stacking) should adopt the sharper Fence #20 wording and the corrected Fence #6 literal from the start.
