# Phase C C6l — Pump plumbing for multi-instance cross-scope handle translation (option B trailing scope-idx args)

Scope-focused distilled design for the C6k follow-up landing (`docs/design-async-phase-c6k-handle-translation.md` §10 "C6l / option (B) pump plumbing"). C6k (a) widened `_copyListOfHandleStringTuple` to accept `handleBorrow` and `handleScopeIdx` trailing args and invoke `_translateHandle` per element, (b) widened the emit-side factory arm to bake `handle_borrow` / `handle_resource_scope_idx` from `WitPrimType::ListOfHandleStringTuple` into the closure body, (c) authored fixture 49 (`future<list<tuple<own<T>, string>>>`), and (d) landed 4 Layer-1 tests plus the ctx-typed walker widening `wit_prim_list_handle_string_tuple_from_type` per §11 Reconciliation #1. Under C6k, `_translateHandle(handleScopeIdx, handleScopeIdx, ...)` ALWAYS short-circuits because both scope indices are the same emit-baked value — the wac-plug shared-table lane. C6l UNLOCKS the non-wac-plug lane: it (i) adds a `.scopeIndex` field to the `Scheduler` class (default 0), (ii) plumbs `srcScheduler.scopeIndex` / `dstScheduler.scopeIndex` through the pump call sites in `_bridgeEndpoint` as trailing args on `elemDesc.copyCross(...)`, (iii) widens the emit factory arm for `WitPrimType::ListOfHandleStringTuple` to grow its closure outer signature by two params AND forward them as trailing args on the `_copyListOfHandleStringTuple` helper call, (iv) widens the prelude helper to accept the trailing overrides with `?? handleScopeIdx` fallback and route `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)` per element. NO fixture is authored — the plumbing is DORMANT because no current P3 composition topology produces `srcScheduler.scopeIndex !== dstScheduler.scopeIndex` for the SAME shared resource-type payload (wac-plug type-alias linking at `emit_resource_tables_module_scope` transpile.rs:5167 dedupes imported resources). Fixture 45/46/47/48 emission arms BYTE-IDENTICAL. Fixture 49 emission arm DRIFTS on ONE line (the copyCross closure outer sig grows 6→8 args + the helper call grows 8→10 args) — this drift is what Fence #21 locks. Baseline: `main` at `93d5a7f` (C6k merge). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6l/`.

## §0. Load-bearing audit (seven questions with cited answers)

### Q1. Do the pump call sites have srcScheduler / dstScheduler in scope for the trailing-args plumbing?

**Answer: YES — both sites bind them explicitly.**

The pump body inside `_bridgeEndpoint` at src/marshal.rs:999-1057 runs a `(async () => { while (true) { ... } })()` closure that captures `srcScheduler` (marshal.rs:972) and `dstScheduler` (marshal.rs:987) from the outer function scope. Both call sites (marshal.rs:1022-1025 and marshal.rs:1044-1047) already reach the schedulers' `.memory` and `.realloc`; adding `.scopeIndex` is a pure additive extension:

```
elemDesc.copyCross(srcScheduler.memory, srcPtr,
                   dstScheduler.memory, dstPtr,
                   srcScheduler.realloc, dstScheduler.realloc,
                   srcScheduler.scopeIndex, dstScheduler.scopeIndex);
```

Symmetric on the dst→src path (marshal.rs:1045):

```
elemDesc.copyCross(dstScheduler.memory, dstPtr,
                   srcScheduler.memory, srcPtr,
                   dstScheduler.realloc, srcScheduler.realloc,
                   dstScheduler.scopeIndex, srcScheduler.scopeIndex);
```

`.scopeIndex` is fresh on the Scheduler — added by Step 1 with a default of 0.

### Q2. `_translateHandle` reuse contract under distinct src/dst scopes — still safe?

**Answer: YES — unchanged. Short-circuit at marshal.rs:438 holds; fallback scan at marshal.rs:411-425 compensates for scope-idx misses.**

The C6k audit already established `_translateHandle`'s semantics (marshal.rs:400-442):

- `dstTable = HANDLE_TABLES[dstScopeIndex]` — throws fail-loud when missing.
- Attempts `srcTable.slots[handle]`; if missing, fallback-scans every HANDLE_TABLES entry (L411-L425).
- Short-circuit: if the resolved srcTable (whether from the direct lookup or the fallback) === dstTable, returns the original handle (L438-L440). No re-mint.
- Otherwise `_rscTableCreate(dstTable, entry.rep, owned)`.

Under wac-plug shared-table (all current fixtures), even if the pump passes `srcScopeIdx = 0`, `dstScopeIdx = 0` (both defaults), the fallback scan resolves BOTH sides to the same actual table (the one that owns the handle), so the short-circuit fires and identity is preserved. **Zero behavior change for all current fixtures.**

Under a hypothetical future multi-instance genuinely-cross-scope composition where `srcScopeIdx = 3` (producer-owned scope) and `dstScopeIdx = 7` (consumer-owned scope) and the two tables are truly distinct (both live in HANDLE_TABLES with different reps), the short-circuit does NOT fire, and `_rscTableCreate` mints a fresh dst-scope slot. **This is the C6l unlock semantics.**

Fence #12 (`_translateHandle` semantics UNCHANGED) held byte-identical.

### Q3. Signature-widening options (recap C6k Q3, choose (B) for C6l)

C6k Q3 enumerated six options (A/B/C/D/E-emit-bake/E-scope-only) and chose (E-emit-bake). §Q3 there deferred option (B) to §Follow-up. C6l lands option (B) ON TOP OF option (E-emit-bake).

**Option (B):** additive optional trailing args on the `copyCross` closure signature:
```
(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc,
 srcScopeIdx?, dstScopeIdx?)
```

**Rationale.**

- **Fence-preserving for arms that don't need overrides.** The String/ListPod/ListOfString/ListOfStringStringTuple/ResultListErr/ErrorContext closure signatures at transpile.rs:6540-6595 remain 6-arg — JS silently drops the two trailing pump args at the closure call. Fence #19 (fixture 48 copyCross closure sig byte-identical) held.
- **Additive contract widening.** The prelude helper `_copyListOfHandleStringTuple` at marshal.rs:330 grows from 8 params to 10 params. Existing 8-arg callers (which never existed in production — the C6k emit already always calls the 8-arg form) work via `?? handleScopeIdx` fallback. The 10-arg form is only emitted by the C6l-widened ListOfHandleStringTuple factory arm.
- **Minimal Scheduler widening.** ONE new field `.scopeIndex` with default 0 (via `opts.scopeIndex ?? 0` in the constructor). No semantics for the field beyond "passed to the pump's copyCross call"; no consumer inside Scheduler methods; no _makeScheduler call-site widening at emit time (defaults to 0).
- **Dormant under all current fixtures.** All fixtures leave `scopeIndex` at 0 (never emitted at `_makeScheduler` call sites); runtime pass-through: `_translateHandle(0, 0, handle, borrow)` → fallback scan resolves srcTable = dstTable → short-circuits. Zero behavior change.
- **Activatable by a future arc.** When emit-side per-scope scopeIndex computation lands (a §Follow-up), simply widening the emit at transpile.rs:5475 to pass `scopeIndex: N` populates the runtime field; the C6l plumbing then routes it through the pump to `_translateHandle` without any further prelude changes.

**Rejected alternatives** (already-audited in C6k Q3):

- **(A)** Widen `copyCross` to accept scheduler objects directly: breaking; every existing closure emission rewrites. Rejected.
- **(C)** Fresh `translate` field on elemDesc parallel to `copyCross`: doubles the surface for one arm. Rejected.
- **(D)** Threading bound scheduler-pair closure at emit time: impossible (emit doesn't know schedulers). Rejected.
- **(E-emit-bake)** ALREADY LANDED at C6k. C6l extends it, doesn't replace it.

### Q4. What shape locks the C6l emission — is a fixture 4A required?

**Answer: NO — C6l lands as pure plumbing without a new fixture. Fixture 4A deferred to a §Follow-up arc.**

Investigation:
- `emit_resource_tables_module_scope` at transpile.rs:5167 iterates `imported_resources` (dedupe'd by type-id across the entire composition). Every subcomponent's view of a given imported resource `T` maps to the SAME `_rt_{slug}` binding at the same `HANDLE_TABLES` scope index.
- Under wac-plug composition (the ONLY multi-instance topology today's transpiler emits — fixtures 45-49, A0-A2), producer's `T` and consumer's `T` type-alias-link, so `ctx.resources` sees ONE entry, and both sub-schedulers effectively share ONE `HANDLE_TABLES` slot for `T`.
- For a genuine srcScopeIdx ≠ dstScopeIdx to arise, the transpiler would need to emit two DISTINCT `HANDLE_TABLES` slots for the SAME shared type-aliased `T` — that would require a non-wac-plug composition topology (each subcomponent's resource view as an INDEPENDENT scope). No such emission path exists today.
- Fabricating a synthetic WAT that hand-declares two inline resources with the SAME rep-int structure but DIFFERENT type-id (e.g., `(type $t1 (resource (rep i32)))` in producer + `(type $t2 (resource (rep i32)))` in consumer, no shared T) would NOT type-check at the composition level — the WIT function signatures on both sides refer to different type-ids and wac couldn't link them.

Conclusion: **the C6l plumbing is genuinely forward-looking.** Fixture 4A is deferred until the composition topology that drives it becomes emitable (§Follow-up).

**Locking strategy for C6l without a new fixture:**
1. Prelude-drift on `_copyListOfHandleStringTuple` (widened signature + widened body) propagates to EVERY prelude-embedding fixture. Rebless captures uniformly.
2. Prelude-drift on `_bridgeEndpoint` pump (2 new call-site args on both branches) propagates similarly.
3. Prelude-drift on Scheduler class (`.scopeIndex` field initialization) propagates.
4. Prelude-drift on `_makeScheduler` (opts.scopeIndex passthrough) propagates.
5. Fixture 49 emission-arm DRIFT on the ListOfHandleStringTuple copyCross closure (outer sig 6→8 args + helper call 8→10 args) is the SOLE per-fixture emission-arm change.
6. Layer-1 tests (Step 4 §7) LOCK the four widening surfaces directly, independent of fixture bless.

### Q5. Where does `.scopeIndex` come from at Scheduler construction — and can C6l defer the emit-side computation?

**Answer: `.scopeIndex` defaults to 0 in the Scheduler constructor. Emit-side computation of a meaningful per-scope scopeIndex is DEFERRED to a §Follow-up arc.**

The `_makeScheduler` factory at marshal.rs:2265 currently accepts `opts.memory`, `opts.realloc`, `opts.callback`, `opts.postReturn`, `opts.backpressureQueueMax`, `opts.streamBufferSize`. C6l adds one:
```
scopeIndex: opts.scopeIndex ?? 0
```

Emit-side wiring at transpile.rs:5475 currently emits:
```
_schedulers.set(_instances[{g}], _makeScheduler(_instances[{g}], { memory: _scopeMem[{k}], realloc: _scopeRealloc[{k}] }));
```

C6l does NOT widen this emit site. The `scopeIndex` defaults to 0 at every scheduler. Reasons:

- **No fixture drives non-zero values.** Under wac-plug composition, every scheduler's "primary handle-table scope" collapses via `_translateHandle`'s fallback scan; a synthetic non-zero value would be indistinguishable from 0 at runtime for all current fixtures.
- **A meaningful mapping is per-resource-type, not per-scope.** A single subcomponent may own resources at MULTIPLE HANDLE_TABLES scope indices (one per imported + one per inline). Reducing that to a single `scheduler.scopeIndex` is a lossy simplification. The correct model is a per-Scheduler `Map<resourceTypeIdent, scopeIdx>` — but that's over-engineered for C6l's dormant-plumbing purpose.
- **Emit-site byte-identity.** Leaving the emit at transpile.rs:5475 untouched preserves fixture 45-49 scheduler-set call-site bytes byte-identical. Only the shared prelude (`_makeScheduler` factory + Scheduler class) picks up the field via propagation.

**§Follow-up arc:** when a fixture DEMANDS non-zero per-scheduler scopeIndex, widen transpile.rs:5475 to emit `scopeIndex: N` where N is computed from wiring (e.g., `wiring.scope_primary_resource_scope_idx(scope_path)` returning the first inline+imported resource's HANDLE_TABLES index for that scope path — or a per-resource-type Map). That arc also introduces the fixture that exercises it.

### Q6. Does the ListOfHandleStringTuple closure outer sig widening affect ANY other fixture?

**Answer: NO — only fixture 49 emits this arm today.**

Grep audit under `tests/expected/`:
```
grep -rl 'copyCross:.*_copyListOfHandleStringTuple' tests/expected/
```
returns exactly ONE hit: `tests/expected/49-composed-async-list-handle-string/root.mjs` line 2022 (post-C6k). No sync fixture, no other async fixture carries this arm.

**Rationale.** The `WitPrimType::ListOfHandleStringTuple` variant is only produced by `resolve_future_stream_payload_prim` (transpile.rs:6445) via `detect_handle_string_tuple` (transpile.rs:2519-2525) OR the ctx-typed walker `wit_prim_list_handle_string_tuple_from_type` (transpile.rs:9584 — C6k §11 Reconciliation #1). Both paths only fire when a future/stream payload has the shape `list<tuple<Handle, String>>` or `list<tuple<String, Handle>>`. Fixture 49 is the sole fixture exercising this today.

Consequence: Fence #19 (fixture 48 outer sig) held byte-identical; only fixture 49 emission drifts on ONE line.

### Q7. Any pre-existing latent bugs the audit surfaces?

**Answer: ONE latent bug in the sig-typed trampoline path (already tracked as C6m in C6k §Follow-up) — unchanged by C6l.**

The sig-typed trampoline at transpile.rs:9077-9130 (ListOfHandleStringTuple return-arm) still emits inline `_readU32 → _writeU32` handle memcpy without `_translateHandle` — the same latent bug C6k noted but didn't fix. C6l does NOT touch this path (same rationale as C6k Q7). Tracked in §Follow-up as C6m.

C6l does not introduce any new latent bugs. The Scheduler's `.scopeIndex` defaults to 0 and is only consumed by ONE elemDesc arm; the other arms drop the pump's trailing args silently. The dormant-plumbing shape is bit-for-bit equivalent to C6k under all current fixtures.

### Gating conclusion

Q1 (pump has both schedulers in scope, 2-line additive per branch) + Q2 (`_translateHandle` semantics + short-circuit already handle default-0 case identically to C6k) + Q3 (option B additive-trailing is the minimal Fence-preserving extension) + Q4 (no fixture 4A possible today; plumbing is dormant, locked via Layer-1 tests + prelude drift + one fixture 49 emission-arm drift) + Q5 (`.scopeIndex` defaults to 0; emit-side wiring deferred) + Q6 (only fixture 49 carries the ListOfHandleStringTuple arm; single-line emission drift) + Q7 (no new bugs; sig-typed trampoline latent bug unchanged, tracked as C6m).

**C6l proceeds under option (B) additive-trailing with a four-surface widening (Scheduler `.scopeIndex` field, `_makeScheduler` opts passthrough, `_bridgeEndpoint` pump call sites, prelude helper) + one factory-arm widening (`ListOfHandleStringTuple` closure sig + helper call) + 4 Layer-1 tests + NO new fixture.** Fixture 45-48 emission arms byte-identical (Fences #6/#7/#19 held); fixture 49 emission arm drifts on ONE line (Fence #21 new). Prelude drift uniform (Fence #4 restated).

## §1. Fences (numbered — referenced by later steps)

C6l carries C6k fences forward. Fence #3 stays RELAXED with a tighter bound this arc (four-surface widening ≤35 marshal.rs LoC). Fence #6/#7/#19 RESTATED (byte-identical). New Fences #21, #22, #23.

**#1. `_makeScheduler` factory** at `src/marshal.rs:2265` — signature UNCHANGED (still `(instance, opts)`); one new opts passthrough `scopeIndex: opts.scopeIndex ?? 0`. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^\+.*scopeIndex: opts.scopeIndex'` == 1 line AND `rg '^-.*function _makeScheduler'` empty.

**#2. `_lookupScheduler`** UNCHANGED. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg 'function _lookupScheduler'` empty.

**#3. EXPLICITLY RELAXED — bounded to the four widening surfaces (Scheduler `.scopeIndex` field init, `_makeScheduler` opts passthrough, `_bridgeEndpoint` pump call-site x2, `_copyListOfHandleStringTuple` prelude helper signature + fallback logic).** Total marshal.rs diff ≤35 lines (tighter than C6k's ≤50). Tripwire: `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` ≤ 35.

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2) unchanged EXCEPT for shared-prelude propagation of four surfaces: (a) `_copyListOfHandleStringTuple` signature and fallback body change, (b) `_bridgeEndpoint` pump call-site arg count change (async fixtures embedding the pump — 45-49), (c) Scheduler `.scopeIndex` field init (Scheduler-embedding fixtures — all async 40-49 + JSPI variants 9X-jspi-*), (d) `_makeScheduler` opts passthrough (same set). Sync fixtures without the async prelude are UNAFFECTED by (b), (c), (d) but AFFECTED by (a) if they embed `_copyListOfHandleStringTuple` (they do — the helper lives in the shared JS_RUNTIME block).

Tripwire: `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` == 0 AND `git diff tests/expected/ | rg -c '^-.*function _copyListOfHandleStringTuple'` ≥ 32 AND `git diff tests/expected/ | rg -c '^-.*this.scopeIndex'` == 0 (new field, no pre-existing occurrences).

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.**

**#6. RESTATED (from C6k §11 Reconciliation #4) — fixture 46's aggregate EMISSION-ARM line byte-identical.** Prelude shift acknowledged. Tripwire (corrected `align: 4` per C6k §11 Reconciliation #4): `grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 4' tests/expected/46-composed-async-record/root.mjs` ≥ 1.

**#7. RESTATED — fixture 45's SCALAR-ARM EMISSION line byte-identical.** Tripwire: `grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs` ≥ 1 AND no `copyCross` in fixture 45's emission-arm elemDesc call sites.

**#8. Fixture .wasm regeneration boundary.** NO .wasm regenerated; NO new .wasm authored. Tripwire: `git status tests/fixtures/wasm/` empty.

**#9. `emit_cross_scope_trampoline_body` invariants — arm bodies for non-`ListOfHandleStringTuple` arms UNCHANGED.** C6l touches only the ONE emission arm at transpile.rs:6556-6565. The sig-typed trampoline path at transpile.rs:9077-9130 (parallel latent bug tracked as C6m) is NOT touched.

**#10. `.d.ts` fixture files unchanged for every fixture.** Tripwire: `git status tests/expected/ | rg '\.d\.ts'` empty.

**#11. No `todo!()` / `unimplemented!()` / `panic!()` / fail-loud runtime throw closure in production paths.** The ListOfHandleStringTuple arm still emits `_translateHandle` via the widened helper (C6k invariant retained). Tripwire: `rg -n 'throw new Error.*payload' tests/expected/49-composed-async-list-handle-string/root.mjs` returns ZERO.

**#12. Prior-art `_translateHandle` at src/marshal.rs:400 UNCHANGED.** The helper's body / signature / error-throw behavior is byte-identical. Tripwire: `git diff main..HEAD -- src/marshal.rs | rg 'function _translateHandle'` empty.

**#13. Snapshot invocation set at tests/snapshots.rs UNCHANGED.** No new `run_transpile_wasm` calls (no new fixture). Tripwire: `rg -n 'run_transpile_wasm' tests/snapshots.rs | wc -l` UNCHANGED from C6k baseline.

**#14. REMOVED (unchanged from C6i/C6j/C6k).**

**#15. Fixture 47's WAT and snapshot emission byte-identical (only prelude drift).**

**#16. Dynamic scratch parity (unchanged from C6i/C6j/C6k).** No hardcoded `realloc(0, 0, 8, 8)` reintroduced. Tripwire: `rg -c 'realloc\(0, 0, 8, 8\)' src/marshal.rs` == 0.

**#17. Fixture 47 continues to emit `size: 12, align: 4` on its elemDesc literal.**

**#18. RESTATED (from C6j) — Dual-scratch pump discipline.** The pump loop in `_bridgeEndpoint` remains dual-scratch. Tripwire: `rg -c '_copyBytes\(srcScheduler\.memory, srcPtr, dstScheduler\.memory, dstPtr' src/marshal.rs` ≥ 1 AND `rg -c 'copyCross' src/marshal.rs` ≥ 1. C6l EXTENDS the copyCross call args (2 new trailing) but doesn't modify the fallback discipline.

**#19. RESTATED (from C6j / C6k) — Fixture 48 emits `copyCross:` on its String elemDesc literal, OUTER SIGNATURE byte-identical.** C6l does NOT touch the String arm; fixture 48's `_copyString` closure remains 6-arg. Tripwire: `grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString' tests/expected/48-composed-async-string/root.mjs` ≥ 1.

**#20. RESTATED (from C6k) — Fixture 49 emits ListOfHandleStringTuple closure with baked `handle_borrow` and `handle_resource_scope_idx` literals.** Tripwire: `grep -c '_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+' tests/expected/49-composed-async-list-handle-string/root.mjs` ≥ 1. (C6k substring still present; C6l appends 2 more args after the C6k baked ones.)

**#21. NEW — Fixture 49 emits ListOfHandleStringTuple closure with 8-arg outer signature AND 10-arg helper call (C6l pump-plumbed srcScopeIdx/dstScopeIdx trailing overrides).** Tripwire: `grep -cP 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx\) => _copyListOfHandleStringTuple\(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+, srcScopeIdx, dstScopeIdx\)' tests/expected/49-composed-async-list-handle-string/root.mjs` ≥ 1. Also grep for the widened prelude helper signature: `grep -c 'function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx)' tests/expected/49-composed-async-list-handle-string/root.mjs` == 1. And grep for the `_translateHandle` invocation using the fallback form: `grep -c '_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx' tests/expected/49-composed-async-list-handle-string/root.mjs` ≥ 2 (both per-branch invocations).

**#22. NEW — Scheduler class carries `.scopeIndex` field with default 0.** Tripwire: `grep -c 'this.scopeIndex' tests/expected/49-composed-async-list-handle-string/root.mjs` == 1 (single constructor init line). Emit-side `_makeScheduler` call sites do NOT pass `scopeIndex`: `grep -c 'scopeIndex:' tests/expected/49-composed-async-list-handle-string/root.mjs` counts only the `_makeScheduler` opts passthrough default value occurrence, NOT any emit-time literal.

**#23. NEW — pump call sites pass 8 args to `elemDesc.copyCross`.** Tripwire: `grep -c 'elemDesc.copyCross(srcScheduler.memory, srcPtr,' tests/expected/45-composed-async/root.mjs` matches AND the following 3 lines end with `srcScheduler.scopeIndex, dstScheduler.scopeIndex);`.

## §2. Contract choice — option (B) additive-trailing recommended

**Choice: option (B) — additive optional trailing args on `copyCross`.** The pump unconditionally appends `srcScheduler.scopeIndex, dstScheduler.scopeIndex` to every `elemDesc.copyCross(...)` call. Closures whose bodies don't need overrides (String, ListPod, ListOfString, ListOfStringStringTuple, ResultListErr, ErrorContext) keep their 6-arg outer signatures — JS silently drops the two trailing args. The `ListOfHandleStringTuple` arm's closure sig widens to 8 args and forwards them as trailing overrides on the `_copyListOfHandleStringTuple` helper call. The helper widens from 8 to 10 params; the trailing pair is optional with `?? handleScopeIdx` fallback.

Scheduler class gains ONE new field `.scopeIndex` (default 0 via `opts.scopeIndex ?? 0` in the constructor). `_makeScheduler` factory adds ONE passthrough line. Emit-side `_makeScheduler` call sites UNCHANGED (defaults apply).

**Rationale.** Options A/C/D all mandate breaking changes or architectural amplifications that serve no C6l fixture. Option B is strictly additive on FOUR runtime surfaces + ONE emit arm; the plumbing is dormant under all current fixtures (scope defaults to 0 → `_translateHandle` short-circuits via fallback scan → identical behavior to C6k); the plumbing activates naturally when a future arc lands (a) per-scope emit-side scopeIndex computation and (b) a non-wac-plug multi-instance topology.

## §3. Public / internal API surface after C6l

**Public library API — UNCHANGED.** `transpile_component_with_options` at `src/lib.rs` and `EmitOptions` unchanged. CLI unchanged.

**Internal API — additive-only:**

- `element_descriptor_pair_for_prim` at transpile.rs:6480 — `WitPrimType::ListOfHandleStringTuple` arm at transpile.rs:6556-6565 widens: closure outer sig grows from 6 to 8 params (`srcScopeIdx, dstScopeIdx` trailing); helper call grows from 8 to 10 args (`, srcScopeIdx, dstScopeIdx` appended). NO new arms added. Six other pointer-carrying arms UNCHANGED.
- `WitPrimType` enum UNCHANGED — the two fields (`handle_borrow`, `handle_resource_scope_idx`) already exist on `ListOfHandleStringTuple` (transpile.rs:743-747); no new variants, no new fields.
- Walker paths UNCHANGED — both `detect_handle_string_tuple` (transpile.rs:2519) and `wit_prim_list_handle_string_tuple_from_type` (transpile.rs:9584, C6k §11 add) untouched.
- `_makeScheduler` emit-site at transpile.rs:5475 UNCHANGED — no new `scopeIndex: N` literal emitted; the runtime default of 0 applies.

**Runtime API surface (marshal.rs) — additive:**

- `Scheduler` class at marshal.rs:1449-1467 gains ONE field init: `this.scopeIndex = opts.scopeIndex ?? 0;` (~1 line).
- `_makeScheduler` factory at marshal.rs:2265-2285 gains ONE passthrough line: `scopeIndex: opts.scopeIndex,` inside the `new Scheduler` opts object (~1 line).
- `_bridgeEndpoint` pump at marshal.rs:1022-1025 and 1044-1047 gains 2 trailing args on each of 2 call sites: `, srcScheduler.scopeIndex, dstScheduler.scopeIndex` (~4 lines across formatted continuations, or ~2 lines if kept single-line).
- `_copyListOfHandleStringTuple` at marshal.rs:308-347 widens signature from 8 to 10 params (`, srcScopeIdx, dstScopeIdx` trailing), doc comment updates, and the 2 per-branch `_translateHandle(handleScopeIdx, handleScopeIdx, ...)` calls swap to `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)` (~8 lines net including docstring updates).
- `_translateHandle` UNCHANGED. `_copyString` / `_copyListPod` / `_copyListOfString` / `_copyListOfStringStringTuple` / `_copyResultListErr` / `_copyBytes` / `_bridgeErrorContext` UNCHANGED.

**Total marshal.rs diff:** ~15 additions, ~4 removals net (Fence #3 bound ≤35).

## §4. Step 1 — Widen Scheduler + `_makeScheduler` (marshal.rs)

**File:** `src/marshal.rs`

**Anchor 1a:** Scheduler constructor at src/marshal.rs:1449-1467.

Add a new field init: `this.scopeIndex = opts.scopeIndex ?? 0;` alongside the existing memory/realloc/callback fields. Doc comment explains the C6l dormant-plumbing purpose and cross-refs this design's §Q5.

**Anchor 1b:** `_makeScheduler` factory at src/marshal.rs:2265-2285.

Add one passthrough line inside the `new Scheduler(instance, { ... })` opts object: `scopeIndex: opts.scopeIndex,`.

**Rationale for `.scopeIndex` (not `.resourceScopeIndex` or `.primaryHandleScope`):** the shorter name mirrors `_translateHandle`'s `srcScopeIndex` / `dstScopeIndex` parameter names (marshal.rs:400) — consistent nomenclature. The `.scopeIndex` naming leaves room for a future field like `.scopeMap: Map<resourceTypeId, scopeIdx>` when a per-resource-type mapping becomes necessary.

**Rationale for default 0 (not undefined):** under wac-plug shared-table lane, `_translateHandle(0, 0, handle, borrow)` triggers the fallback scan (marshal.rs:411-425), which resolves to the actual owning table on either side; the short-circuit at L438 then fires because srcTable = dstTable = the resolved table. Handle identity preserved. Passing `undefined` would cause `HANDLE_TABLES[undefined]` == undefined at both srcTable and dstTable lookups, and the dstTable guard at L403 would throw. Default 0 is CORRECT.

**LoC estimate:** +8 / -0 in `src/marshal.rs` (5-line docstring + 1-line field init + 1-line passthrough + minor formatting).

**cargo check:** N/A (JS string prelude — Rust compiles trivially).

**cargo test rubric:** every scheduler-embedding fixture drifts on the Scheduler class body (new field init) AND the `_makeScheduler` passthrough. Emission-arm bytes are byte-identical. Step 5 bless captures the prelude drift uniformly.

**Commit subject:** `feat(async-c6l): Step 1 — Scheduler.scopeIndex field with opts.scopeIndex ?? 0 default + _makeScheduler passthrough`

## §5. Step 2 — Widen `_bridgeEndpoint` pump + `_copyListOfHandleStringTuple` prelude helper (marshal.rs)

**File:** `src/marshal.rs`

**Anchor 2a:** `_bridgeEndpoint` pump call sites at src/marshal.rs:1022-1025 (srcIsReadable branch) and 1044-1047 (dst→src branch).

Both `elemDesc.copyCross(...)` call sites append two trailing args: `, srcScheduler.scopeIndex, dstScheduler.scopeIndex` on the srcIsReadable branch and `, dstScheduler.scopeIndex, srcScheduler.scopeIndex` on the dst→src branch. The argument ORDER on the dst→src branch mirrors the copy direction: dstScheduler is the "source of data" and srcScheduler is the "destination"; the `.scopeIndex` args follow the same order so that `(dstScheduler.scopeIndex, srcScheduler.scopeIndex)` maps to `(srcScopeIdx, dstScopeIdx)` on the closure's contract.

**Anchor 2b:** `_copyListOfHandleStringTuple` prelude at src/marshal.rs:308-347.

Widen the signature from 8 params `(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx)` to 10 params `(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx)`. Update the docstring to explain the C6l dormant-plumbing semantics and cross-ref this design's §Q2. Update both per-branch `_translateHandle` calls to use the fallback form `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, _readU32(...), handleBorrow)`.

**Rationale for `?? handleScopeIdx` fallback:** JS nullish coalescing preserves the emit-baked value when the runtime override is undefined (i.e., when the pump doesn't pass the extras OR the override is explicitly null/undefined). Numeric 0 is a VALID scope idx (root scope), so `??` (not `||`) is correct: `0 ?? handleScopeIdx` evaluates to 0, not to `handleScopeIdx`. This preserves the C6l default-0 semantics.

**Rationale for asymmetric override (src vs dst independently):** under a future non-wac-plug multi-instance composition, the two schedulers may have DIFFERENT `.scopeIndex` values (e.g., producer.scopeIndex = 3, consumer.scopeIndex = 7). The pump passes each side's value independently; `_translateHandle` sees distinct src and dst tables; short-circuit does NOT fire; `_rscTableCreate` mints a fresh dst-scope slot. This is the C6l unlock semantics.

**LoC estimate marshal.rs (Step 2):** +12 / -4 (pump call sites +2 lines each × 2 branches = +4; helper signature +2 chars; helper docstring rewrite +8 lines; per-branch translate calls +4 chars × 2 = negligible net). Total: ~+12 net.

**Combined marshal.rs delta (Step 1 + Step 2):** ~+20 / -4 net; well under Fence #3's ≤35 bound.

**cargo check:** green.

**cargo test rubric:** every prelude-embedding fixture drifts on: (a) `_copyListOfHandleStringTuple` sig + body, (b) `_bridgeEndpoint` pump call sites (async fixtures only), (c) Scheduler + `_makeScheduler` (Scheduler-embedding fixtures only). Emission arms byte-identical. Uniform bless.

**Commit subject:** `feat(async-c6l): Step 2 — _bridgeEndpoint pump plumbs srcScheduler.scopeIndex/dstScheduler.scopeIndex + _copyListOfHandleStringTuple accepts trailing overrides with ?? handleScopeIdx fallback`

## §6. Step 3 — Extend `element_descriptor_pair_for_prim` arm (transpile.rs)

**File:** `src/emit/transpile.rs`

**Anchor:** `WitPrimType::ListOfHandleStringTuple` arm at transpile.rs:6556-6565.

Widen the closure outer sig from 6 args to 8 args by appending `, srcScopeIdx, dstScopeIdx` to the destructure list. Append `, srcScopeIdx, dstScopeIdx` to the `_copyListOfHandleStringTuple(...)` helper call. All other arms (`String`, `ListPod`, `ListOfString`, `ListOfStringStringTuple`, `ResultListErr`, `ErrorContext`) UNCHANGED — their closure bodies don't consume the trailing args and JS silently drops them at call time.

**Rationale for widening the outer sig on THIS arm only (not uniformly on all pointer-carrying arms):** the other arms don't carry handles; their closure bodies don't need the scope-idx overrides. Keeping their outer sigs at 6 args preserves Fence #19 byte-identical for fixture 48 and minimizes emission-arm drift across the codebase — only fixture 49 drifts.

**Rationale for forwarding the closure args unchanged as trailing args on the helper call (rather than baking or preprocessing):** the closure has no other information at its disposal — the pump's scheduler references live in the pump's lexical scope, not the closure's. Straight forwarding is the minimal contract; the helper does the `?? handleScopeIdx` fallback.

**LoC estimate transpile.rs:** +2 / -2 (closure sig one substring grows; helper call one substring grows).

**cargo check:** green.

**cargo test rubric:** existing `p3_c6i_*` / `p3_c6j_*` / `p3_c6h_*` tests pass (String/ListPod/ResultListErr/ErrorContext arms unchanged). C6k Test 1 (bakes handle_borrow=false + scope_idx=3) must be UPDATED to expect the new closure sig — see §7 Test 1 below.

**Commit subject:** `feat(async-c6l): Step 3 — element_descriptor_pair_for_prim ListOfHandleStringTuple arm widens closure sig to 8 args + forwards srcScopeIdx/dstScopeIdx as trailing helper args`

## §7. Step 4 — Layer-1 tests `p3_c6l_*` and update C6k Test 1/2/3/4 (src/emit/mod.rs)

**File:** `src/emit/mod.rs`

**Update C6k Tests 1-4** at src/emit/mod.rs:3221+ to expect the widened emission: the closure sig grows to 8 args, the helper call grows to 10 args with `, srcScopeIdx, dstScopeIdx` trailing, the prelude helper signature grows to 10 params, and the `_translateHandle` invocation form changes to `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)`.

**Add four NEW C6l tests** (after `p3_c6k_prelude_helper_translate_handle_in_both_arms`):

1. **`p3_c6l_element_descriptor_pair_for_prim_list_handle_string_widens_closure_sig_and_forwards_scope_args`** — factory unit: closure OUTER SIGNATURE widens to 8 args AND forwards them as trailing args on the helper call.
2. **`p3_c6l_bridge_endpoint_pump_passes_scope_index_on_both_branches`** — pump prelude embeds 8-arg copyCross call on BOTH branches with correct `.scopeIndex` positional ordering.
3. **`p3_c6l_scheduler_class_carries_scope_index_field_with_zero_default`** — Scheduler class embeds `.scopeIndex` field with `opts.scopeIndex ?? 0` default; `_makeScheduler` passthrough present.
4. **`p3_c6l_prelude_helper_uses_scope_idx_overrides_with_fallback`** — prelude helper signature widened to 10 params AND per-branch `_translateHandle` calls use the `?? handleScopeIdx` fallback form; pre-C6l literal form is GONE.

**Layer-1 assertion strategy:** every positive assertion targets a SPECIFIC widened surface (closure sig, helper call, pump call, Scheduler field, `?? handleScopeIdx` fallback). Test 4's negative `!contains("_translateHandle(handleScopeIdx, handleScopeIdx,")` refutes any partial-landing where Step 2's helper body change didn't land. Test 2's dual-branch check catches asymmetric updates.

**LoC estimate:** +~110 in `src/emit/mod.rs` (4 new tests + doc comments + updates to 4 C6k tests).

**cargo check:** green.

**cargo test rubric:** all four `p3_c6l_*` tests pass post-Step 5 bless; updated C6k tests pass; every prior test stays green.

**Commit subject:** `test(async-c6l): Step 4 — p3_c6l_* Layer-1 tests locking pump scopeIndex plumbing + widened prelude helper + updated C6k tests`

## §8. Step 5 — Bless snapshots

**Bless procedure:**
```
BLESS=1 cargo test --test snapshots composed_async_list_handle_string    # fixture 49 emission drift (Fence #21)
BLESS=1 cargo test --test snapshots                                       # rebless prelude drift on every prelude-embedding fixture (~32 sync + 4 async + 3 asyncify variants)
cargo test --test snapshots                                               # zero further drift
```

**Expected drift matrix:**

| Fixture bucket | Expected drift | Assertion |
|---|---|---|
| Sync 03-35, 50-53, 60-63, 70-72, 80-81, A0-A2 | `_copyListOfHandleStringTuple` prelude helper only (async-prelude gates skip) | Fence #4 |
| Async 40-44 | Prelude drift on helper + pump + Scheduler + `_makeScheduler`; zero emission-arm drift | Fence #4-sub |
| Async 45/46/47/48 | Same as 40-44; zero emission-arm drift (Fences #6/#7/#19 held) | Fences #6/#7/#19 |
| Async 49-composed-async-error-context | Prelude drift; zero emission-arm drift (does NOT carry ListOfHandleStringTuple arm) | Fence #4-sub |
| Async 49-composed-async-list-handle-string | Prelude drift AND ONE emission-arm drift line (copyCross closure 6→8 args + helper call 8→10 args) | Fence #21 |
| 9X-* asyncify | Prelude drift (Scheduler + helper if async prelude included); zero emission-arm drift | Fence #4-sub |
| `.d.ts` files | 0 bytes | Fence #10 |

**Post-bless verification:**
```
cargo test --test snapshots                                                        # zero drift
grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs   # >= 1 (Fence #7)
grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 4' tests/expected/46-composed-async-record/root.mjs   # >= 1 (Fence #6)
grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString' tests/expected/48-composed-async-string/root.mjs   # >= 1 (Fence #19)
grep -cP 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx\) => _copyListOfHandleStringTuple\(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+, srcScopeIdx, dstScopeIdx\)' tests/expected/49-composed-async-list-handle-string/root.mjs   # >= 1 (Fence #21)
grep -c 'function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx)' tests/expected/49-composed-async-list-handle-string/root.mjs   # == 1
grep -c 'this.scopeIndex' tests/expected/45-composed-async/root.mjs   # == 1 (Fence #22)
grep -c 'srcScheduler.scopeIndex, dstScheduler.scopeIndex' tests/expected/45-composed-async/root.mjs   # >= 1 (Fence #23)
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l   # <= 35 (Fence #3 tightened)
```

**Commit subject:** `test(async-c6l): Step 5 — rebless prelude drift + fixture 49 emission-arm widening for pump-plumbed scopeIndex overrides`

## §9. Test plan

Full test invocation post-C6l:
```
cargo check                                                          # green
cargo test                                                           # every test green
cargo test --test snapshots                                          # zero drift outside prelude propagation + fixture 49 arm widening
cargo test --test emit p3_c6l_                                       # 4 new tests pass
cargo test --test emit p3_c6k_                                       # 4 updated tests pass
cargo test --test emit p3_c6j_                                       # 7 C6j tests pass (unchanged)
cargo test --test emit p3_c6i_                                       # 5 C6i tests pass (unchanged)
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l      # <= 35 (Fence #3 bound)
git diff main..HEAD -- src/lib.rs                                    # empty (public API unchanged)
git diff main..HEAD -- src/cli.rs src/main.rs                        # empty (CLI unchanged)
git diff main..HEAD -- src/marshal.rs | grep -E '^[-+].*function _translateHandle' | wc -l   # 0 (Fence #12)
git diff main..HEAD -- src/marshal.rs | grep -E '^[-+].*function _bridgeEndpoint' | wc -l    # 0 (Fence #18 unchanged; only call-site interior grows)
```

**Anti-fence verification checklist (for the Verify agent):**
1. Fixture 45 emission arm byte-identical (Fence #7).
2. Fixture 46 emission arm byte-identical (Fence #6).
3. Fixture 47 emission arm byte-identical (Fence #6).
4. Fixture 48 copyCross closure sig 6-arg byte-identical (Fence #19).
5. Fixture 49 copyCross closure sig 8-arg + helper call 10-arg (Fence #21).
6. Prelude `_copyListOfHandleStringTuple` has 10-param signature.
7. Prelude helper body uses `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)` on BOTH branches.
8. Prelude helper does NOT retain the pre-C6l literal form.
9. Pump call sites pass 8 args on BOTH branches (Fence #23).
10. Scheduler class carries `.scopeIndex` field (Fence #22).
11. `_makeScheduler` passthrough present.
12. `_translateHandle` function UNCHANGED (Fence #12).
13. Emit-side `_makeScheduler` call at transpile.rs:5475 UNCHANGED (no `scopeIndex: N` literal emitted).
14. CLI + public API unchanged.
15. No `.d.ts` fixture files drift (Fence #10).
16. No new fixture in tests/fixtures/wat/ or tests/fixtures/wasm/ (Fence #8).
17. No new `run_transpile_wasm` call in tests/snapshots.rs (Fence #13).
18. marshal.rs diff ≤35 lines (Fence #3).
19. Sig-typed trampoline path (Fence #9) untouched.

## §Q. Open questions

### Q1. Should the emit-side `_makeScheduler` call site at transpile.rs:5475 pass an explicit `scopeIndex: N`?

**Answer: NO — deferred to §Follow-up.** Rationale in §Q5 of §0 audit. The runtime default of 0 is CORRECT for all current fixtures (wac-plug shared-table lane collapses via `_translateHandle`'s fallback scan). Emitting a synthetic non-zero value would be indistinguishable at runtime for current fixtures but would drift every async fixture's `_schedulers.set(...)` line — needless snapshot churn without semantic benefit.

**Recommendation:** defer to the follow-up arc that lands per-scope scopeIndex computation AND the fixture 4A non-wac-plug topology together.

### Q2. Should the closure outer sig for OTHER pointer-carrying arms (String, ListPod, ...) also widen to 8 args uniformly?

**Answer: NO.** The other arms don't consume srcScopeIdx / dstScopeIdx — widening their sigs would be dead weight and would drift fixtures 45/46/47/48 (Fence #19 broken). Keep them 6-arg; the pump's trailing extras are silently dropped at call time.

### Q3. Should `.scopeIndex` on Scheduler be a Map for per-resource-type scope indices instead of a single integer?

**Answer: NO — a single integer suffices for C6l dormant plumbing.** A Map is over-engineered for the current scope. A future arc that lands per-resource-type Map (when a fixture drives it) can widen Scheduler.scopeIndex from `number` to `number | Map<string, number>` with pump-side dispatch on the type. C6l reserves the field name `.scopeIndex` (not `.scopeMap`) to allow this future migration cleanly.

**Recommendation:** single integer for C6l. Follow-up arc may generalize.

### Q4. Under fixture 49 post-C6l, does the runtime `_translateHandle` call still short-circuit for every element?

**Answer: YES — verified via audit.** Fixture 49 emits both schedulers via `_makeScheduler(_instances[...], { memory: ..., realloc: ... })` with NO explicit `scopeIndex`; both schedulers default to `.scopeIndex = 0`. Pump passes (0, 0) as (srcScopeIdx, dstScopeIdx). Helper resolves `srcScopeIdx ?? handleScopeIdx = 0 ?? 0 = 0` and `dstScopeIdx ?? handleScopeIdx = 0 ?? 0 = 0`. `_translateHandle(0, 0, handle, borrow)` triggers the fallback scan; if the fixture's execution ever produces a real handle (the WAT returns `i32.const 0` — the reserved zero handle, so the throw fires fail-loud as documented in C6k §Risks R2), scan resolves srcTable = dstTable = the found table, short-circuit fires. Behavior identical to C6k for all current fixtures.

**Recommendation:** confirmed. Fence #21 tripwire (grep for the widened emission line) locks the emit shape; runtime behavior verified as dormant.

### Q5. What's the smallest realistic future fixture that would ACTIVATE the C6l plumbing?

**Answer: a non-wac-plug multi-instance composition with per-instance HANDLE_TABLES for a shared resource type — currently not emitable by the transpiler.** Multiple avenues might unlock:
- **P3 canonical ABI extension** — a future canonical-ABI change that mandates per-instance resource tables even for type-aliased resources.
- **Transpiler emit change** — flag on transpile that turns off the wac-plug type-alias dedupe at `emit_resource_tables_module_scope` (transpile.rs:5167), giving each subcomponent its own HANDLE_TABLES slot. This would BREAK wac-plug compat, so it'd need to be feature-gated.
- **Synthetic hand-crafted WAT + emit tweak** — a WAT with two distinct resource types (`$t1` in producer, `$t2` in consumer) and a compositor-level type-conversion function (adaptor). The transpiler would need to emit two separate `HANDLE_TABLES` slots. This is genuine multi-scope semantics but requires WIT ABI adaptor support that's not present today.

None of these are near-term. C6l plumbing is deliberately dormant and forward-looking.

### Q6. Should C6l update `_bridgeErrorContext` similarly?

**Answer: NO.** `_bridgeErrorContext` (marshal.rs, added C6h) is a different codepath — it operates on error-context handles, not resource handles. Its own translation logic (analogous to `_translateHandle`) is separate. C6l does not touch it.

### Q7. Sequencing — combine Steps 1+2 into one commit like C6k combined its 1+2 per Risk R6?

**Answer: NO — Steps 1 and 2 are independently green in C6l.** Step 1 (Scheduler field + `_makeScheduler` passthrough) is fully consistent on its own — the field is present but unread if Step 2 doesn't land. Step 2 (pump call widening + helper widening) is fully consistent — under wac-plug the default `.scopeIndex = 0` propagates into `_translateHandle(0, 0, ...)` which behaves identically to the pre-C6l `_translateHandle(handleScopeIdx, handleScopeIdx, ...)` via fallback scan. No cross-step runtime regression at any intermediate commit.

C6k's R6 concern (helper widening with 8 args breaks runtime for 6-arg emit sites) does NOT apply here — the helper widening in C6l uses `??` fallback, so 8-arg callers (any pre-C6l emit) still resolve to the emit-baked value cleanly. Steps land independently.

**Recommendation:** land as five separate commits (Step 1 → Step 2 → Step 3 → Step 4 → Step 5), each independently green.

## §Risks

**R1. Prelude propagation blast.** The prelude drift affects EVERY fixture that embeds the shared JS_RUNTIME + async prelude. Per the C6j / C6k §11 pattern, this is EXPECTED — emission-arm bytes are unchanged except for fixture 49's single line. Uniform bless.

**R2. Scheduler `.scopeIndex` field not consumed by any current elemDesc arm besides ListOfHandleStringTuple.** The plumbing is observable only via the widened helper's `?? handleScopeIdx` override. All other current elemDesc arms (String, ListPod, etc.) neither pass nor use the field. This is BY DESIGN — the plumbing is narrowly-scoped to the ONE arm that carries handles. Future arcs extending handle carriage to other arms (e.g., a `list<handle>` sans string tuple) would widen those arms' closure sigs similarly.

**R3. `_translateHandle(0, 0, handle, borrow)` fallback-scan cost.** Under C6k, the emit-baked `handleScopeIdx` was often 0 already; the fallback scan is O(#HANDLE_TABLES × avg-slots). C6l does not change this — the same scan path fires for the same inputs. No performance regression.

**R4. Layer-1 test `p3_c6k_element_descriptor_pair_for_prim_list_handle_string_own_bakes_borrow_and_scope_idx` breaks unless updated.** Step 4 explicitly updates the assertion strings to expect the widened closure sig + 10-arg helper call. If Step 4 lands before Step 3, the test breaks under an intermediate commit. **Mitigation:** land Step 3 and Step 4 as adjacent commits, or land them combined. The design recommends separate commits with a strict Step 3 → Step 4 sequence.

**R5. Emit-side `_makeScheduler` call at transpile.rs:5475 stays byte-identical; but a curious verify agent may expect it to widen.** Ambient design pressure to "obviously" widen the emit site alongside the runtime widening. §Q1 documents WHY the deferral is correct. The verify agent MUST NOT rebless the emit site to add `scopeIndex: 0` literally — that would be dead emit churn.

**R6. Sig-typed trampoline path (transpile.rs:9077-9130) remains UNPLUMBED.** Same latent bug as C6k. Not a C6l correctness gate; the plumbing there is a separate arc (tracked as C6m).

**R7. JS null-coalescing semantics for numeric 0.** `srcScopeIdx ?? handleScopeIdx` correctly treats `srcScopeIdx = 0` as a valid override (returning 0). This is DIFFERENT from `||` (which would short-circuit on falsy 0 and return `handleScopeIdx`). Verify the helper uses `??` not `||`. Step 2 tests via Test 4's exact substring match (`_translateHandle(srcScopeIdx ?? handleScopeIdx, ...)`).

**R8. Runtime `.scopeIndex` on legacy schedulers.** If any code path (user JS or emit) constructs a Scheduler WITHOUT going through `_makeScheduler` — e.g., manual `new Scheduler(instance, {})` — the `.scopeIndex` defaults to 0 via `opts.scopeIndex ?? 0`. Safe under all current call paths.

## §10. Follow-up (post-C6l — separate tickets)

- **C6l-fixture / fixture 4A + emit-side per-scope scopeIndex.** When a P3 canonical-ABI extension OR a wac-plug-optional composition topology becomes emitable, author fixture 4A with two subcomponents whose HANDLE_TABLES for a shared T actually differ. Widen transpile.rs:5475 to emit `_makeScheduler(_instances[{g}], { memory, realloc, scopeIndex: N })` where N is computed from a new `wiring.scope_primary_resource_scope_idx(scope_path)` helper. Extend Layer-1 tests to assert real re-mint via `_rscTableCreate` inside `_copyListOfHandleStringTuple`.
- **C6m / sig-typed trampoline `ListOfHandleStringTuple` return-arm fix (transpile.rs:9077-9130).** Same latent bug carried from C6k §Follow-up. Independent of C6l plumbing.
- **Serialize widening for pointer types (deferred from C6j §10 again).** Still awaiting a JS-caller fixture.
- **Per-resource-type `.scopeMap` on Scheduler.** Q3 above deferred this. Land when a fixture with a subcomponent owning multiple distinct resource types at multiple HANDLE_TABLES scope indices drives the requirement.
- **`handle === 0` policy audit** — same as C6k §Follow-up.
- **C8-stacking arcs / C8b wasmtime reference-host** — same as C6k §Follow-up.
- **Design template refresh** — Fence #6 `align: 4` typo correction carried forward from C6h/C6k §11.

## §11. POST-VERIFY OUTCOME

C6l landed clean across five commits (`4137710`..`61dd5b4`) atop the design commit (`97fb337`). Verify verdict: `clean`. All four new p3_c6l_* Layer-1 tests pass; all four updated C6k tests pass. Full cargo test green across all binaries under default and `--features asyncify` builds. Every fence held: #3 (marshal.rs diff = 32 lines ≤ 35 bound), #6/#7/#19 (fixture 45/46/48 emission arms byte-identical), #8 (no .wasm drift), #10 (no .d.ts drift), #12 (`_translateHandle` unchanged), #21/#22/#23 (C6l new fences all met).

Verify agent surfaced TWO deltas the impl agent correctly handled in-arc; this §11 documents them for future audit-gate refinement.

### Reconciliation #1: Step 2 doc-comment leaked `_bridgeEndpoint` literal into shared JS_RUNTIME

**Symptom:** three pre-existing sync-invariant tests (`p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape`, `p3_c7_async_abi_off_default_matches_pre_c6d_behavior`, `p3_waitables_prelude_absent_for_fixture_03_shape`) grep for the literal string `_bridgeEndpoint` in sync-only snapshots and assert its ABSENCE. Step 2's initial doc-comment on `_copyListOfHandleStringTuple` included the identifier `_bridgeEndpoint` textually. Because the helper lives in the shared JS_RUNTIME block emitted into ALL fixtures (including sync-only), the literal propagated into sync snapshots and broke the grep-based assertions.

**Fix:** impl agent reworded the doc-comment to `"plumbed from the bridge pump via the schedulers .scopeIndex field"` (avoiding the exact literal), then folded the fix into Step 2 via `git commit --fixup` + `GIT_SEQUENCE_EDITOR=true git rebase --autosquash` (non-interactive). Snapshots re-blessed. All three sync-invariant tests green post-fix.

**Sub-lesson:** doc-comments inside the shared JS_RUNTIME block are effectively PART of the emitted output for every fixture. Any string literal a Layer-1 test greps for MUST NOT appear in a JS_RUNTIME docstring unless the test is filtered or the literal is deliberately part of that fixture's expected output. Future arcs authoring prelude helpers should:
1. Run `rg -n 'assert!.*!snap.contains' src/emit/mod.rs` before finalizing docstrings to enumerate the negative-substring assertions across the codebase.
2. Grep the proposed docstring text against that set — any collision requires rewording.
3. Consider moving cross-references from prelude docstrings to the design doc's §Q&A instead of embedding them inline.

### Reconciliation #2: Step 5 rebless required THREE additional feature-gated snapshot files beyond §8's drift matrix

**Symptom:** design §8's drift matrix enumerated primary snapshot buckets (sync 03-35, async 40-49, 9X-* asyncify) but the concrete test-invocation lines only listed `cargo test --test snapshots`. Three additional variants live under separate `cargo test --test asyncify` and `cargo test --features asyncify --test snapshots dual_two_blob_layout` invocations:
1. `tests/expected/9X-consumer-jspi-asyncify/simple.mjs`
2. `tests/expected/9X-implementer-jspi-asyncify/simple.impl.mjs`
3. `tests/expected/9X-jspi-dual/bindings.mjs`

**Fix:** impl agent identified the drift during Step 5 verification, ran the additional feature-gated bless commands, and folded the reblesses into Step 5 via `git commit --amend`. All 43 fixture files (40 primary + 2 asyncify + 1 dual-jspi) now reflect the C6l prelude drift.

**Sub-lesson (extends C6k §11 Reconciliation-Sublesson pattern):** §8 drift matrices should enumerate BOTH:
1. The `cargo test --test snapshots` invocation set (primary snapshot tests).
2. The full list of secondary snapshot invocations (`cargo test --test asyncify`, `cargo test --features asyncify --test snapshots`, `cargo test --test jspi`, etc.).

The rebless procedure should explicitly enumerate ALL such invocations. Future arcs authoring drift matrices should audit `rg -l 'BLESS=' tests/` to enumerate every test binary that participates in the bless flow.

### Post-verify tallies (verified)

- **107 lib** (+4 p3_c6l_*, updated 4 p3_c6k_*) all green.
- **64 default snapshots** all green (drift confined to prelude + fixture 49 emission arm).
- **65 asyncify snapshots** all green under `--features asyncify`.
- **43 fixture files re-blessed** (40 primary + 2 asyncify + 1 dual-jspi).
- `marshal.rs` diff = 32 lines (within Fence #3's ≤35 bound).
- Emit-side `_makeScheduler` call at transpile.rs:5475 UNCHANGED (Q5 discipline held).
- `_translateHandle` UNCHANGED (Fence #12 held).
- `_bridgeEndpoint` function signature UNCHANGED — only interior call-site args grew (Fence #18 preserved).
- Public API + CLI unchanged; sig-typed trampoline path (Fence #9) untouched.
- Every commit `4137710`..`61dd5b4` stays as landed.

### Follow-up arcs (post-C6l — pending explicit user authorization)

Unchanged from design §Follow-up plus:
- **Design template refinement for JS_RUNTIME docstring hygiene** — add a pre-commit checklist: "docstring literals inside the shared JS_RUNTIME block MUST NOT contain any string referenced by a `!snap.contains(...)` assertion elsewhere in the codebase." Applies to every future prelude-widening arc.
- **Drift matrix expansion for full feature-gated bless enumeration** — every future arc's §8 drift matrix should enumerate ALL secondary snapshot invocations explicitly, not just the primary `cargo test --test snapshots` call.
- **Fixture 4A + emit-side per-scope scopeIndex** — remains the primary blocker for activating the C6l plumbing; deferred until a non-wac-plug multi-instance composition topology becomes emitable.
