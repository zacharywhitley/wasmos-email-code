# Phase C C8-runtime-fixup-8 — `_liftFuture` bridged-handle fallback + elemDesc `deserialize` widening (defect #10)

Cascade link 11 of the C-series runtime-fixup arc. Closes defect #10, handed off from C8-runtime-fixup-7 §11 POST-VERIFY OUTCOME (BRANCH-B'.defer-to-fixup-8). Fixup-7 §11 sub-lesson #2 flagged that the design's Touch-point C.1 pseudocode was under-specified: it assumed `elemDesc` carries a `deserialize` closure that in fact the emitter never emits. This arc lands the deferred C.1 correctly by (a) widening `element_descriptor_pair_for_prim` in `src/emit/transpile.rs` so every emitted elemDesc literal ALSO carries a `deserialize(mem, ptr) -> value` closure keyed to the payload prim's canonical lift, (b) landing the module-scope `_liveSchedulerMaps` registry + `_liftFuture` fallback in `src/marshal.rs`, and (c) emitting the one-line `_registerSchedulers(_schedulers);` post-scheduler-map wiring in `src/emit/transpile.rs`'s `emit_schedulers_map_block` region. Baseline: `main` at `04471da` (post batch-7 landing). No worktree yet — this arc's implement step spawns `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-8/`.

## §1. Goal

**One-sentence statement.** In the composed-async no-callback lift shape, wire the bridged endpoint handle produced by the OUTER trampoline's `taskReturn(_bridged)` (landed at fixup-7 Touch-point B) into a `_liftFuture` fallback path that lifts the payload out of `Scheduler._waitables` via `futureRead` + a per-prim `deserialize` closure, so the three `#[ignore]`d composed-async round-trips (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) go green.

**Defect #10 signature (verbatim, from fixup-7 §11 reproducer trace)**:

```
thread 'composed_async_scalar_u32_round_trip' panicked at tests/roundtrip.rs:176:5:
C8 round-trip failed (exit Some(1)):
stdout:
stderr: ROUNDTRIP_FAIL exception: Error: future#3 not registered
    at _liftFuture (…/45-runtime.mjs:137:35)
    at …/45-runtime.mjs:2164:89
    at Scheduler.callAsyncExport (…/45-runtime.mjs:1469:29)
```

Trace stack line `137:35` corresponds verbatim to the `try { return _futureTable.get(handle); }` catch fall-through at `src/marshal.rs:138-139` — bridged handles live on `Scheduler._waitables` (per `_bridgeEndpoint`'s `dstScheduler.futureNew(elemDesc)` at `src/marshal.rs:1004`), not module-scope `_futureTable` (populated only by `_lowerFuture` at `src/marshal.rs:141-144`). Trace shape uniform across all 3 fixtures.

## §2. Anchor lines (function-START, per batch-7 lesson #4)

Baseline `04471da`:

- `src/emit/transpile.rs:6730` — `pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` — the SINGLE widening site for the `deserialize` field.
- `src/emit/transpile.rs:5697` — `writeln!(out, "    const _schedulers = new Map();")?;` inside the emit-side scheduler-map block. Insertion anchor for the emitted `_registerSchedulers(_schedulers);` one-liner.
- `src/emit/transpile.rs:8961` — `fn emit_cross_scope_trampoline_body(` (sig-form). Touch-free for this arc IF the `deserialize` widening lands at the emitter helper (§4.5); enumerated for anchor-hold discipline.
- `src/emit/transpile.rs:10288` — `fn emit_cross_scope_trampoline_body_ctx(` (ctx-form). Touch-free for this arc IF the widening lands in the helper.
- `src/emit/js.rs:2182` — `fn emit_async_export_body(` — the JS-facing async-export wrapper. Emits `_scheduler.callAsyncExport(coreFn, args_list, (values) => _liftFuture(values[0]))` at internal line `+62` (currently `js.rs:2244`). Touch-free for this arc — the emitted `_liftFuture(values[0])` call is unchanged; the fallback logic lives inside `_liftFuture` itself.
- `src/marshal.rs:116` — `const _futureTable = _makeHandleTable();` — anchor for the new `_liveSchedulerMaps` module-scope registry (inserted after the handle-table triple).
- `src/marshal.rs:136` — `function _liftFuture(handle) {` — the primary widening site for the `_waitables` fallback + `deserialize`-driven lift.
- `src/marshal.rs:979` — `function _bridgeEndpoint(...)` — reference-only. The bridged handle it returns (`dstReadHandle` or `dstWriteHandle` from `dstScheduler.futureNew(elemDesc)` at `:1004`) is the value fixup-7's OUTER trampoline dispatches through `taskReturn(_bridged)`.
- `src/marshal.rs:1486` — `class Scheduler {` — reference-only. `_waitables = _makeHandleTable()` at `:1512`; `futureRead(readHandle, ptr, cap)` at `:1589`; `futureNew(elemDesc)` at `:1562`.
- `src/marshal.rs:1870` — `async callAsyncExport(coreFn, flatArgs, liftReturn)` — reference-only. `await t.returnPromise` at `:1906`; `liftReturn(values)` at `:1907`.
- `src/emit/mod.rs:4243` — `fn p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch()` — insertion anchor for the fixup-8 Layer-1 test block (contiguous with fixup-7's test group; the fixup-8 block lands immediately after `p3_c8_runtime_fixup_7_predecessor_arcs_hold` at line 4394).
- `src/emit/mod.rs:4169` — `fn p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged()` — rename target for the piggyback cleanup (see §3 BRANCH-D). Fixup-7 §11 sub-lesson #3 flagged this: it was inverted from a defect #9 witness to a defect #9 fixed attestation, and needs renaming to `p3_c8_defect_9_witness_fixed_at_fixup_7` or similar. Kept out of core scope; §7 piggyback.
- `tests/roundtrip.rs:88-109`, `:260-274`, `:401-414` — the three `#[ignore]` blocks citing `C8-runtime-fixup-8 (defect #10, ...)`. Un-ignore targets on clean landing.

## §3. Branch matrix

### BRANCH-A (INTENDED — clean landing, all three round-trips green)

Both marshal.rs `_liftFuture` fallback and elemDesc `deserialize` widening land coherently. The scratch pointer from `s.futureRead(handle, scratch, 1)` deposits the payload bytes; `elemDesc.deserialize(s.memory, scratch)` lifts them into the JS value the driver expects. Delete `#[ignore]` on all three round-trip tests atomically. Round-trip suite grows from 3 passing (transpile-ok trio) to 6 passing.

**Acceptance:**
- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'`
- `ROUNDTRIP_OK 42` / `ROUNDTRIP_OK 42,100` / `ROUNDTRIP_OK 42,100,7` sentinels all observed.
- Layer-3 lint (WL-B-INNER, WL-B-OUTER, WL-B-TOTAL under CONTINGENT-A) stays green — `deserialize` field addition is inside the object-literal payload and does not perturb the surrounding `const _bridged = _bridgeEndpoint(...)` / `taskReturn(_bridged);` shape.

### BRANCH-B (partial — scalar green, compound red)

`_liftFuture` fallback lands correctly for the scalar-u32 fixture but the compound-payload arms (`RecordPod` 8-byte, `RecordAggregate` 12-byte) fail to lift because the emitted `_lift_<slug>` helpers require a specific ptr layout the scratch slot doesn't provide (or because `_lift_<slug>` isn't emitted for return-only shapes lifted through the scheduler waitable path).

**Sub-branch BRANCH-B.compound-in-arc**: Extend the `deserialize` widening's compound arms to emit inline record-lift closures rather than reusing the `_lift_<slug>` helpers (the helpers may not be in scope at marshal.rs's evaluation point — module-scope `_liftFuture` runs against caller memory, but `_lift_<slug>` helpers are per-emit-scope). Bounded scope; adds ~40 lines to the widening block.

**Sub-branch BRANCH-B'.defer-to-fixup-9-compound**: If the compound-lift shape reveals per-fixture indirection (e.g., dispatch on the field's own layout descriptor rather than a static lift closure), NOT landed in-arc. Update `#[ignore]` on the two compound-payload tests to cite `C8-runtime-fixup-9 (defect #11 compound-payload lift, surfaced during fixup-8)`. Un-ignore ONLY the scalar-u32 test. Round-trip suite grows from 3 to 4 passing.

### BRANCH-C (fallback registry lifetime aliasing — scheduler-lifetime edge case)

The `_liveSchedulerMaps.add(schedulers)` retains scheduler maps for the module's program lifetime, which under repeated instantiations of the same component (test harness that loops the driver) can accumulate stale scheduler maps whose `_waitables` handles collide with fresh instantiations. Trace shape: `_liftFuture` fallback returns a stale scheduler's waitable, `futureRead` deadlocks (the stale scheduler's peer is closed) or returns wrong-fixture data.

**Sub-branch BRANCH-C.weak-registry**: Replace `Set` with `WeakSet` (or `WeakRef`-wrapped entries) so registered maps are GC-eligible. Requires ensuring the `_schedulers` map is a strong-ref candidate at some other JS root, which it is (top-level `const _schedulers = new Map();` in the emitted `instantiate()` body has a lifetime tied to the module's export closure). Landing this sub-branch changes the fallback's iteration idiom (WeakSet is not iterable).

**Sub-branch BRANCH-C.per-call-hint**: Instead of a module-scope registry, thread the `_schedulers` map into `_liftFuture` via a bind — `liftReturn: (values) => _liftFuture(values[0], _schedulers)`. This is the Touch-point C.3 shape from fixup-7 §4 (deferred there for emit-plumbing complexity). If BRANCH-C activates, evaluate C.3 as the cleanest lifetime-safe fix — cost is a `js.rs::emit_async_export_body` edit to thread `_schedulers` into the `liftReturn` closure.

**Sub-branch BRANCH-C'.defer-to-fixup-9-lifetime**: If neither weak-registry nor per-call-hint lands cleanly in-arc, revert to `Set` under the acceptance that no current fixture exercises the aliasing edge (`cargo test --test roundtrip` re-runs each round-trip in a fresh process), and defer BRANCH-C to fixup-9. Document the residual risk in §8 POST-VERIFY OUTCOME.

### BRANCH-D (piggyback cleanup — rename + dead-else elision)

Two piggyback cleanups noted in fixup-7 §11 sub-lesson #3 and §8:

- **D1**: Rename `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` at `src/emit/mod.rs:4169` to `p3_c8_defect_9_witness_fixed_at_fixup_7` (the assertion body was inverted at fixup-7 landing but the name still reads as a defect #9 witness). Fixup-7 §11 explicitly deferred to a follow-up cleanup arc — this arc is that follow-up. Pure rename, zero body change. Landing sub-branch: **BRANCH-D.rename-in-arc**.
- **D2**: The `else { return _bridgeEndpoint(...) }` dead branch at BOTH sig-form (`src/emit/transpile.rs:9779-9789` approx post-fixup-7) and ctx-form (`src/emit/transpile.rs:10520-10530` approx post-fixup-7) are now unreachable — sig-form's Endpoint arm is INNER-or-defense-in-depth-OUTER; ctx-form's is INNER-or-OUTER. Optionally elide with `unreachable!("...")` or drop entirely. Landing sub-branch: **BRANCH-D.dead-else-in-arc**.

Both BRANCH-D sub-branches are OPTIONAL and independent. Prefer landing D1 + D2 together with defect #10 as a single arc for atomicity; if either destabilizes CI, drop it and spawn a separate `-cleanup` arc. Baseline expectation: land both. Failure mode: if the WL-B-TOTAL lint counts break under `unreachable!("...")` (unlikely — the lint counts snapshot shapes, not emitter source), fall back on retaining the dead-else branches.

### BRANCH-E (defect #11 surfaces on un-ignore attempt)

If defect #10 fix lands cleanly but a NEW defect surfaces (analogous to the fixup-6 → fixup-7 → fixup-8 cascade pattern captured in fixup-7 §11 sub-lesson #1), following the batch-6/7 BRANCH-B'.defer-to-fixup-N discipline:

- Update `#[ignore]` message on all three tests to cite `C8-runtime-fixup-9 (defect #11, surfaced during C8-runtime-fixup-8's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-8.md §8)`.
- Capture defect #11 stack trace in §8 POST-VERIFY OUTCOME. Provide a defect #11 hypothesis primed for fixup-9's §0 TL;DR.
- Preserve `#[ignore]` on affected tests; retain any partial un-ignore per BRANCH-B'.

### BRANCH-F (would-be defect #12 anticipation — retroactive)

Batch-9 arc-2 surfaced a second latent defect during the first execution of the newly-landed Touch-point B fallback path: `_bridgeEndpoint`'s existing waitable-lookup fallback scans schedulers by handle number alone, but handles are per-scheduler and collide across sibling core-instances. Fixture `47-composed-async-record-12-runtime` holds two sibling instantiations (`_instances[0]` and `_instances[4]`) each with local handles 1 and 2; the fallback scan resolved by "first hit wins" and produced a cross-fixture pair mismatch. (Note: an earlier draft of this paragraph mis-attributed this topology to "fixture 45-runtime" — that name refers to the wasmtime round-trip blob `tests/fixtures/wat/45-runtime.wat`, which has only 2 `(instantiate ...)` clauses (single producer + single consumer) and cannot exhibit this collision; the two-pair sibling shape lives in the composed-async `-runtime`-suffix variants. Corrected batch 12.)

This branch is authored RETROACTIVELY (batch-10 doc arc) — the design in batch-8 did not anticipate the bridged-handle ambiguity dependency, and neither did the batch-9 scout arc. It surfaced only when the new fallback state first met the actual fixture topology. Captured here so future scout arcs pattern-match against it. The in-arc fix is documented at §8 "Would-be defects surfaced & fixed in-arc" (defect #12): aliasing every sibling core-instance in each scope onto the same scheduler in the emitted `_schedulers` Map, so `_schedulers.get(srcInstance)` succeeds by identity before the ambiguous fallback ever runs.

Fixture-set implication: any future composed-async fixture with two-or-more sibling core-instances that hold overlapping local handle numbers would trip the same failure mode without the alias emission. Layer-1 witness that locks the alias emission is desirable — currently covered indirectly by the round-trip fixtures, but a direct emit-shape witness would refute future regressions of `emit_scope_primary_registry` that dropped the alias step.

## §4. Touch points

### Touch-point A — `element_descriptor_pair_for_prim` widening (`src/emit/transpile.rs:6730`)

**Kind**: Emitter-source widening. Add a third field `deserialize(mem, ptr) -> value` to EVERY emitted elemDesc object literal so the marshal-side `_liftFuture` fallback can lift the payload from the scratch pointer where `futureRead` deposits it.

**Approximate line-count delta**: ~50 lines net additive (per-arm delta ranges from +1 line trivial addition on scalar arms to +5 lines on compound arms; the current function body is ~130 lines).

**Code sketch (SELECTED arms — every arm gets a `deserialize` addition; see §4.5 for the full enumeration)**:

```rust
// Scalar (4B non-float):
(4, false) => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                serialize: (m, val, dst) => _writeU32(m, dst, val), \
                deserialize: (m, ptr) => _readU32(m, ptr) }"
    .to_string(),

// Scalar (8B non-float — returns BigInt to preserve u64 precision):
(8, false) => "{ copy: (m, src, dst) => _writeU64(m, dst, _readU64(m, src)), \
                serialize: (m, val, dst) => _writeU64(m, dst, val), \
                deserialize: (m, ptr) => _readU64(m, ptr) }"
    .to_string(),

// RecordPod (n-byte memcpy — deserialize hands back a fresh copy of the bytes
// as a Uint8Array; the driver's higher-level lifter destructures per-field):
WitPrimType::RecordPod { size, align, .. } => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
        serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
        deserialize: (m, ptr) => {{ const _b = new Uint8Array({size}); \
                                    _b.set(new Uint8Array(m.buffer, ptr, {size})); \
                                    return _b; }}, \
        size: {size}, align: {align} }}"
),

// String (deserialize decodes UTF-8 from the ptr/len header):
WitPrimType::String => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                            _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftString(m, _readU32(m, ptr), _readU32(m, ptr + 4)), \
                        size: 8, align: 4 }".to_string(),
```

Fallback arm (`_ => "{ copy: () => {}, serialize: () => {} }"`) MUST gain `deserialize: (m, ptr) => undefined` (or explicit fail-loud `throw new Error(...)` to catch a fallback-arm lift that shouldn't happen — a compound-payload future whose walker returned `Aggregate` reaching the fallback lift means the emit-time walker gap has surfaced at runtime, which is the exact "fail at first use" discipline C6b instituted).

**Alternative shape (deferred)**: Factor a helper `deserialize_expr_for_prim(&WitPrimType) -> String` that returns just the `(m, ptr) => …` closure body; call it inline in each arm. Reduces the arm-by-arm churn to one line per arm. Bounded to +25 lines net if factored this way. RECOMMENDED for landing to keep §4.5's contract "one-and-only-one field-list authority" clear.

### Touch-point B — `_liveSchedulerMaps` registry + `_liftFuture` fallback (`src/marshal.rs:116` + `:136`)

**Kind**: Runtime helper additive change.

**Approximate line-count delta**: ~30 lines net additive.

**Code sketch**:

```javascript
const _futureTable = _makeHandleTable();
const _streamTable = _makeHandleTable();
const _errCtxTable = _makeHandleTable();

// Phase C C8-runtime-fixup-8 — module-scope registry of live scheduler
// maps so `_liftFuture` / `_liftStream` can fall back to per-scheduler
// `_waitables` when a bridged endpoint handle (from `_bridgeEndpoint`)
// is passed through `Task.taskReturn` and eventually reaches the JS
// caller via `callAsyncExport`'s `liftReturn` closure. See design
// docs/design-async-phase-c8-runtime-fixup-8.md §4 Touch-point B.
const _liveSchedulerMaps = new Set();
function _registerSchedulers(schedulers) { _liveSchedulerMaps.add(schedulers); }

// … (unchanged intermediate code) …

function _liftFuture(handle) {
    if (handle === 0) return Promise.resolve(undefined);
    try { return _futureTable.get(handle); } catch { /* fallthrough to waitable scan */ }
    // Phase C C8-runtime-fixup-8 — bridged-endpoint fallback. Scan every
    // registered scheduler map's schedulers' `_waitables` for the handle,
    // and if found, wrap the read side as a Promise that resolves with
    // the payload value via `elemDesc.deserialize`. See design §4
    // Touch-point B + §4.5 elemDesc field enumeration.
    for (const schedulers of _liveSchedulerMaps) {
        for (const s of schedulers.values()) {
            let entry = null;
            try { entry = s._waitables.get(handle); } catch { continue; }
            if (!entry) continue;
            // Read one element from the bridged future into a fresh
            // scratch slot in the scheduler's OWN memory, then lift the
            // payload via the elemDesc.deserialize closure attached at
            // futureNew time. `elemDesc.size` / `elemDesc.align` fall
            // back to 8/8 for legacy scalar callers (matches
            // _bridgeEndpoint's pump defaults at src/marshal.rs:1019-1020).
            const elemDesc = entry.waitable.rec.copy; // NOTE: futureNew currently
                                                     // stashes only `copy` on rec;
                                                     // fixup-8 must also stash
                                                     // `deserialize` / `size` /
                                                     // `align` — see §4.5 note on
                                                     // Scheduler.futureNew widening.
            const _elSize  = elemDesc.size  ?? 8;
            const _elAlign = elemDesc.align ?? 8;
            const scratch = s.realloc(0, 0, _elAlign, _elSize);
            return s.futureRead(handle, scratch, 1).then((r) => {
                if (r.closed || r.aborted) {
                    throw new Error("bridged future#" + handle + " closed/aborted");
                }
                return elemDesc.deserialize(s.memory, scratch);
            });
        }
    }
    return Promise.reject(new Error("future#" + handle + " not registered"));
}
```

**IMPORTANT sub-touch B'** — `Scheduler.futureNew(elemDesc)` at `src/marshal.rs:1562` currently stashes ONLY `copy` on the waitable record (`rec: { state, pending, copy: elemDesc.copy }`). The fallback needs `deserialize` + `size` + `align` too. Two options:

- **B'.1 (preferred)**: Stash the WHOLE `elemDesc` object on the waitable record instead of the extracted `copy` field. Change `copy: elemDesc.copy` to `elemDesc: elemDesc,` and update the two internal-reader call sites (`futureRead`/`futureWrite` invoke `w.rec.copy(...)` at `:1596`/`:1617`) to read `w.rec.elemDesc.copy(...)`. Bounded to ~6 lines. `streamNew` at `:1645` similarly.
- **B'.2**: Add `deserialize: elemDesc.deserialize, size: elemDesc.size, align: elemDesc.align` alongside `copy: elemDesc.copy` on the rec. Widens the rec-init but preserves the extraction pattern. Bounded to ~4 lines per rec (2 recs per `futureNew`/`streamNew`).

**Recommendation**: B'.1 — one authoritative pointer to the full descriptor is cleaner than three redundant field mirrors. Implement step confirms via `rg -n 'rec\.copy' src/marshal.rs` that all reader sites are updated.

### Touch-point C — emit-side `_registerSchedulers(_schedulers);` one-liner (`src/emit/transpile.rs:5697`)

**Kind**: Emit-site additive; inserted immediately after the `const _scheduler = _schedulers.get(_instances[<primary>]);` line at `:5716-5719`.

**Approximate line-count delta**: +3 lines (one-line emit + 2-line comment banner).

**Code sketch**:

```rust
writeln!(
    out,
    "    const _scheduler = _schedulers.get(_instances[{primary_global_idx}]);"
)?;
// Phase C C8-runtime-fixup-8 — register this instantiation's scheduler
// map with the module-scope `_liveSchedulerMaps` set so `_liftFuture`'s
// bridged-endpoint fallback can locate `_waitables` entries whose
// handles are passed through `taskReturn` at fixup-7's OUTER trampoline
// dispatch. See design docs/design-async-phase-c8-runtime-fixup-8.md §4.
writeln!(
    out,
    "    _registerSchedulers(_schedulers);"
)?;
```

Guard: emit ONLY when `ctx.async_surface_seen` is true (already the gate for the surrounding `_schedulers` block at `:5688`). Sync-only fixtures pick up zero emit delta.

### Touch-point D (piggyback — BRANCH-D.rename-in-arc) — rename fixup-6 witness test

**Kind**: Pure test rename, zero body change.

**Approximate line-count delta**: 1 line changed (function name), potentially +1 line of doc-comment addendum noting the rename rationale.

**Code sketch**:

```rust
// src/emit/mod.rs:4169
// Before:
fn p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged() {
// After:
fn p3_c8_defect_9_witness_fixed_at_fixup_7() {
```

### Touch-point E (piggyback — BRANCH-D.dead-else-in-arc) — elide unreachable `else` branches

**Kind**: Dead-code elision in both sig-form and ctx-form Endpoint arms.

**Approximate line-count delta**: -20 lines (removing two ~10-line `else` blocks) OR +2 lines (adding `unreachable!(...)` in place).

**Code sketch (option: elide with `unreachable!`)**:

```rust
// ctx-form (was: else { writeln!(&mut return_stmts, "        return _bridgeEndpoint(...)"); })
} else if src_scope_path.is_empty() {
    // … fixup-7 OUTER branch (unchanged) …
} else {
    unreachable!(
        "ctx-form Endpoint arm: canon_lower_async_endpoint || src_scope_path.is_empty() \
         are exhaustive — canon_lower_async_endpoint = !src_scope_path.is_empty() && Endpoint"
    );
}
```

Both sig-form (`src/emit/transpile.rs:~9779-9789`) and ctx-form (`~10520-10530`) get symmetric treatment.

## §4.5. elemDesc field enumeration (GUARD RAIL, per batch-7 lesson #1)

Every callable/field the emitter actually produces via `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6730`, PLUS the `deserialize` widening this arc introduces. Verified by direct read; no hypothetical fields.

**Note on `element_descriptor_pair_for_aggregate`**: NO such function exists in the codebase (confirmed via `grep -n "fn element_descriptor_pair" src/emit/transpile.rs` — the ONLY match is `element_descriptor_pair_for_prim` at line 6730). The task brief named the pair `_for_prim` / `_for_aggregate`; in practice all elemDesc emission goes through `_for_prim` because `WitPrimType` itself carries both scalar and aggregate arms (`RecordPod`, `RecordAggregate`, `Variant`, `Flags`, `Enum`, `String`, list variants, `ErrorContext`, `Endpoint`, `Aggregate` fallback). Design flagged in §Open Questions of the return summary; fixup-8 lands the widening at the single `_for_prim` site.

### Current fields per prim (post-batch-7, pre-fixup-8)

| WitPrimType arm | `copy` | `serialize` | `copyCross` | `size` | `align` | Notes |
|-----------------|--------|-------------|-------------|--------|---------|-------|
| `Scalar { 1, _ }` | `(m, src, dst) => _writeU8(m, dst, _readU8(m, src))` | `(m, val, dst) => _writeU8(m, dst, val)` | — | — | — | 1-byte primitives (bool, s/u8, char subset) |
| `Scalar { 2, _ }` | `(m, src, dst) => _writeU16(m, dst, _readU16(m, src))` | `(m, val, dst) => _writeU16(m, dst, val)` | — | — | — | s/u16 |
| `Scalar { 4, false }` | `(m, src, dst) => _writeU32(m, dst, _readU32(m, src))` | `(m, val, dst) => _writeU32(m, dst, val)` | — | — | — | s/u32, char, enum-flat |
| `Scalar { 4, true }` | `(m, src, dst) => _writeF32(m, dst, _readF32(m, src))` | `(m, val, dst) => _writeF32(m, dst, val)` | — | — | — | f32 |
| `Scalar { 8, false }` | `(m, src, dst) => _writeU64(m, dst, _readU64(m, src))` | `(m, val, dst) => _writeU64(m, dst, val)` | — | — | — | s/u64 (returns BigInt on lift) |
| `Scalar { 8, true }` | `(m, src, dst) => _writeF64(m, dst, _readF64(m, src))` | `(m, val, dst) => _writeF64(m, dst, val)` | — | — | — | f64 |
| `Scalar { other, _ }` | `() => {}` | `() => {}` | — | — | — | Fallback stub (unreachable in current fixture set) |
| `RecordPod { size, align, .. }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `(m, val, dst) => _copyBytes(m, val, m, dst, {size})` | — | `{size}` | `{align}` | Multi-byte POD-record memcpy |
| `RecordAggregate { size, align }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `(m, val, dst) => _copyBytes(m, val, m, dst, {size})` | — | `{size}` | `{align}` | Aggregate record memcpy |
| `Variant { size, align, .. }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `(m, val, dst) => _copyBytes(m, val, m, dst, {size})` | — | `{size}` | `{align}` | Variant/option/result memcpy |
| `Flags { size, align }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `(m, val, dst) => _copyBytes(m, val, m, dst, {size})` | — | `{size}` | `{align}` | Flags memcpy |
| `Enum { size, align, .. }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `(m, val, dst) => _copyBytes(m, val, m, dst, {size})` | — | `{size}` | `{align}` | Standalone enum memcpy |
| `String` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyString(...)` | `8` | `4` | Header memcpy + cross-mem string realloc |
| `ListPod { elem_size, elem_align }` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyListPod(..., {elem_size}, {elem_align})` | `8` | `4` | Header memcpy + cross-mem list realloc |
| `ListOfString` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyListOfString(...)` | `8` | `4` | Header memcpy + per-elem string realloc |
| `ListOfHandleStringTuple { ... }` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyListOfHandleStringTuple(..., handle_*, ...)` | `8` | `4` | Header memcpy + per-elem handle translation + string realloc |
| `ListOfStringStringTuple` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyListOfStringStringTuple(...)` | `8` | `4` | Header memcpy + per-elem string realloc |
| `ResultListErr { ... }` | `(m, src, dst) => _copyBytes(m, src, m, dst, {size})` | `() => {}` | `_copyResultListErr(..., {elem_*}, {err_size}, {disc_size}, {payload_off})` | `{size}` | `{align}` | Variant memcpy + Ok-arm list realloc |
| `ErrorContext` | `(m, src, dst) => _writeU32(m, dst, _readU32(m, src))` | `() => {}` | `_bridgeErrorContext(...)` | `4` | `4` | Refcount bump on cross-mem |
| `ListOfErrorContext` | `(m, src, dst) => _copyBytes(m, src, m, dst, 8)` | `() => {}` | `_copyListOfErrorContext(...)` | `8` | `4` | Header memcpy + per-elem refcount bump |
| Fallback (`Handle`, `Aggregate`, `Endpoint`, other) | `() => {}` | `() => {}` | — | — | — | Degrade — cross-memory handle translation / generic aggregate transfer deferred |

**Emitted fields (total, current-baseline)**: `copy`, `serialize`, `copyCross` (optional), `size` (optional), `align` (optional).

### NEW field (fixup-8 widening)

`deserialize(mem, ptr) -> value` — lifts the canonical-ABI-encoded value at `mem[ptr..ptr+size]` into a JS value.

| WitPrimType arm | `deserialize` closure | Coverage risk |
|-----------------|----------------------|---------------|
| `Scalar { 1, false }` | `(m, ptr) => _readU8(m, ptr)` | LOW (u8 unsigned; sign-extension for s8 handled by caller) |
| `Scalar { 2, false }` | `(m, ptr) => _readU16(m, ptr)` | LOW (same as above for s16) |
| `Scalar { 4, false }` | `(m, ptr) => _readU32(m, ptr)` | LOW (covers `composed_async_scalar_u32_round_trip` fixture 45) |
| `Scalar { 4, true }` | `(m, ptr) => _readF32(m, ptr)` | LOW (unreached by current round-trips; correct-by-symmetry) |
| `Scalar { 8, false }` | `(m, ptr) => _readU64(m, ptr)` | MEDIUM — returns BigInt; driver's sentinel scan must match BigInt shape. No current fixture. |
| `Scalar { 8, true }` | `(m, ptr) => _readF64(m, ptr)` | LOW (unreached; correct-by-symmetry) |
| `Scalar { other, _ }` | `(m, ptr) => { throw new Error("elemDesc.deserialize fallback: unhandled byte_size"); }` | LOW (fail-loud stub; unreachable in current fixture set) |
| `RecordPod { size }` | `(m, ptr) => { const b = new Uint8Array(size); b.set(new Uint8Array(m.buffer, ptr, size)); return b; }` OR emit per-fixture inline lift via `_lift_<slug>(m, ptr)` if resolvable at emit time | HIGH — covers `composed_async_record_pod_round_trip` (fixture 46, 8-byte POD tuple) AND `composed_async_record_12_round_trip` (fixture 47, 12-byte POD). Sentinel is `42,100` and `42,100,7`. The Uint8Array shape needs a driver-side lift; the inline `_lift_<slug>` shape doesn't. See BRANCH-B for the fork. |
| `RecordAggregate { size }` | Same as `RecordPod` | HIGH — no current round-trip fixture; correct-by-symmetry with `RecordPod` |
| `Variant { size, ... }` | Same as `RecordPod` OR inline variant lift | MEDIUM — no current round-trip fixture; correct-by-symmetry |
| `Flags { size }` | Same as `RecordPod` OR inline flags lift | MEDIUM — no current round-trip fixture |
| `Enum { size }` | `(m, ptr) => (size === 1 ? _readU8(m, ptr) : size === 2 ? _readU16(m, ptr) : _readU32(m, ptr))` | LOW — no current round-trip; simple int lift |
| `String` | `(m, ptr) => _liftString(m, _readU32(m, ptr), _readU32(m, ptr + 4))` | MEDIUM — no current round-trip; `_liftString` in scope at marshal.rs |
| `ListPod { elem_size, elem_align }` | `(m, ptr) => _liftListPod(m, _readU32(m, ptr), _readU32(m, ptr + 4), elem_size, elem_align)` (helper does NOT currently exist in marshal.rs — needs adding) | HIGH — no current round-trip; new helper adds ~15 lines to marshal.rs OR emit-side compound lift |
| `ListOfString`, `ListOfHandleStringTuple`, `ListOfStringStringTuple`, `ListOfErrorContext`, `ResultListErr` | Analogous — each needs a corresponding `_lift<Kind>` helper in marshal.rs OR an inline lift closure | HIGH — no current round-trip; each new helper adds ~10-20 lines |
| `ErrorContext` | `(m, ptr) => _liftErrorContext(_readU32(m, ptr))` | LOW — `_liftErrorContext` already in scope at marshal.rs:125 |
| `Endpoint { side, payload_prim }` | RECURSE via `element_descriptor_pair_for_prim(payload_prim.as_ref())` — but this is unreached in practice (a future of a future is not exercised) | LOW — fail-loud stub or nested `_liftFuture` call |
| Fallback (`Handle`, `Aggregate`) | `(m, ptr) => { throw new Error("elemDesc.deserialize fallback: unhandled prim type"); }` | LOW — fail-loud (matches C6b discipline) |

**Prim-type coverage for current round-trip fixtures**:

- Fixture 45 (scalar u32) → `Scalar { 4, false }` → `_readU32` — SOLVED.
- Fixture 46 (8-byte POD record) → `RecordPod { 8 }` — SOLVED via Uint8Array (BRANCH-A) or inline lift (BRANCH-B.compound-in-arc). Driver must accept the byte-shape OR the lift-shape.
- Fixture 47 (12-byte POD record) → `RecordPod { 12 }` — SOLVED same as fixture 46.

**Driver-side coupling note**: The three round-trip driver scripts at `tests/roundtrip/run-composed-async-*.mjs` currently expect the `_exports["do-work"]()` async result to be a scalar-or-record-shaped value. Under BRANCH-A the driver receives a `Uint8Array` for record fixtures and must destructure it into `[u32, u32]` / `[u32, u32, u32]` via a `DataView`; if the driver was written assuming a JS `{ x: 42, y: 100 }` object shape, BRANCH-B.compound-in-arc is forced. Verify by grepping `tests/roundtrip/run-composed-async-record-pod.mjs` and `run-composed-async-record-12.mjs` for the sentinel construction shape at implement-time before finalizing the widening.

### Fallback-path activation guard-rail (added retroactively — batch-10)

Scout arcs resolving open questions on any NEW runtime fallback path must include a fallback-path activation probe — trace what happens the FIRST time the fallback fires against actual fixtures. Look for:

1. **Missing helpers the fallback would call**: a fallback that invokes `s.realloc(...)`, `s._waitables.get(...)`, `_liftString(...)`, or any table-lookup function must have those callable in the scheduler / instance / module scope it activates in. Under the imported-memory pattern the scope's memory-hosting core module may not export `cabi_realloc`, so a "scheduler.realloc" naïvely sourced from the mem-host is undefined at fallback time. Batch-9 arc-2 would-be defect #11 (realloc-provenance) is exactly this class.
2. **Ambiguity in fallback resolution**: per-instance identifiers (waitable handle numbers, table slots) collide across sibling instances. Any fallback that scans across sibling schedulers/instances/tables and returns "first match" against a per-instance identifier can pick the wrong owner when siblings hold overlapping numbers. Batch-9 arc-2 would-be defect #12 (bridged-handle ambiguity) is exactly this class.
3. **Aliasing gaps between fallback state and fixture wiring**: when the fallback resolves via a map/registry keyed by identity, every alias the fixture may key with must exist in the map before the fallback runs. Sibling core-instances in the same scope need alias entries pointing at the same scheduler so identity lookup succeeds without recourse to the ambiguous fallback.

Batch-9 arc-2 surfaced two would-be defects (#11 realloc-provenance, #12 bridged-handle ambiguity) that this probe would have caught pre-fan-out; see §8's "Would-be defects surfaced & fixed in-arc" subsection for the fix landing. Future scout arcs on any C-series runtime fixup that ADDS a new fallback path (as opposed to widening an existing one) MUST run this three-item probe against at least one representative fixture before greenlighting the implement fan-out.

## §5. Risk table

### G-series (WL-B interaction)

- **G1**: Does new elemDesc `deserialize` field addition trip the WL-B-INNER / WL-B-OUTER / WL-B-TOTAL lints at `src/emit/mod.rs:3838-3920` (post-batch-7)? **Answer: NO** — the lints anchor on `const _bridged = _bridgeEndpoint(_schedulers,` prefix, `, _bridged);` follow-up, and `taskReturn(_bridged);` follow-up. The `deserialize` closure lives INSIDE the object literal that is the 7th argument to `_bridgeEndpoint(...)` and does not alter any of those anchor substrings. Widening lint witness: run `cargo test --lib p3_c8_widening_lint_trampoline_snapshot_reading_return_` post-widening; expected PASS with no regex tweak needed.

- **G2**: Does the Scheduler `_waitables` lookup emit-shape (Touch-point B) collide with prior fixup-N witnesses at `src/emit/mod.rs:p3_c8_runtime_fixup_{1..7}_*`? **Answer: NO** — all fixup-N witnesses lock trampoline emit shape or scheduler-scaffolding (`JS_P3_SCHEDULER.contains("...")` grepping); the fixup-8 marshal.rs edits touch `_liftFuture` and add `_liveSchedulerMaps` / `_registerSchedulers`, neither of which any prior witness asserts on. Fixup-8's `p3_c8_runtime_fixup_8_predecessor_arcs_hold` will re-assert every prior witness lives (per batch-6/7 pattern), which locks the negative.

- **G3**: Does the added `deserialize` field in the elemDesc object literal make the emitted `.mjs` line-length exceed any line-length lint threshold? **Answer: LIKELY YES** for `RecordPod` arms — the current one-line literal is already ~180 chars; adding a `deserialize: (m, ptr) => { const _b = new Uint8Array(N); _b.set(new Uint8Array(m.buffer, ptr, N)); return _b; }` pushes past 260 chars. No existing lint enforces line length (audit `src/emit/mod.rs` for `.len() > N` patterns; none found on inspection). Risk: cosmetic only, no functional impact.

### F-series (fixture parity)

- **F1**: Approximately 11 fixture reblesses expected — the same 11 composed-async fixtures listed in fixup-7 RF7-11 (all 11 emit `_bridgeEndpoint(_schedulers, ...)` per the `rg -l "_bridgeEndpoint\(_schedulers" tests/expected/*/root.mjs | wc -l == 11` count verified at design-time). Per-fixture delta: each elemDesc literal in the OUTER + INNER bridge sites gains the `deserialize: ...` field. Estimated +2 lines per fixture (one for INNER's elemDesc, one for OUTER's). Total snapshot delta ~22 lines OR ~121 lines if the `deserialize` closure body is multiline per arm (batch-7's estimate was ~121 which matches the multiline arm shape).

- **F2**: Fixture-46 and fixture-47 (POD-runtime and record-12-runtime) drive additional emit sites through the fixture-specific `_lift_<slug>` helpers if BRANCH-B.compound-in-arc lands. Extra snapshot lines ~5-10 per runtime fixture. Total under BRANCH-B.compound-in-arc: ~140 snapshot lines.

- **F3**: Sync-only fixture (`4A-composed-list-handle-string-sync`) MUST remain byte-identical — no cross-scope Endpoint trampolines, so no elemDesc emit, so zero delta. Non-composed async fixtures (40-44) also stay byte-identical. Enforce via a Layer-1 test analogous to fixup-6 RF6-6 / fixup-7 RF7-6.

- **F4**: `_registerSchedulers(_schedulers);` emit adds +1 line per composed-async fixture at the tail of the scheduler-map block (11 fixtures × 1 line = +11 lines). Non-composed async fixtures also gain +1 line (they emit `_schedulers` maps under `async_surface_seen` even without cross-scope trampolines) — audit at implement-time by counting `_registerSchedulers` occurrences vs `const _schedulers = new Map()` occurrences (must be 1:1).

### C-series (C.1 widening scope, batch-7 lesson #1)

- **C1**: What happens if elemDesc `deserialize` widening reveals a prim-type not covered? **Answer**: Fail-loud stub arm (`throw new Error("elemDesc.deserialize fallback: unhandled prim type <name>")`) is emitted for `Handle`, `Aggregate`, `Endpoint`, and any `Scalar { byte_size, _ }` not in `{1,2,4,8}`. C6b's "fail at first use" discipline is preserved — if a future/stream of an unhandled prim ever reaches `_liftFuture`'s fallback path, the error is loud and specific. Zero silent corruption.

- **C2**: What happens if the compound-payload lift (`RecordPod`, `RecordAggregate`, `Variant`, `Flags`) needs a per-fixture `_lift_<slug>` helper that isn't in module scope at `_liftFuture`'s evaluation point? **Answer**: BRANCH-B branch matrix activates. `_liftFuture` runs in marshal.rs module scope; `_lift_<slug>` helpers are emitted per instantiate() body (per-emit-scope). Two options: (a) BRANCH-A shape — deserialize returns a raw Uint8Array and the driver script destructures via `DataView`; (b) BRANCH-B.compound-in-arc — emit the compound lift as an inline closure in the elemDesc literal itself (bounded to +5 lines per arm; scope-visible via the emit context that produced the descriptor).

- **C3**: What happens if the walker classifies a future's payload as `Aggregate` (the C6e "walker miss → fallback stub" arm)? **Answer**: Under fixup-8, `deserialize` fallback throws at first use (§4.5 fail-loud). This is the SAME "walker miss = defect discovered at first invocation" contract that C6e instituted at emit time. Widening `_liftFuture` doesn't weaken that.

- **C4**: What happens if the driver script's sentinel expectation shape doesn't match the deserialize output shape? **Answer**: Round-trip fails with a mismatch message (BRANCH-A → driver expected `{x:42, y:100}` object but got Uint8Array `[42, 0, 0, 0, 100, 0, 0, 0]`). Recovery: either (a) update the driver (out-of-arc), (b) land BRANCH-B.compound-in-arc for inline record lift. Verify at implement-time by grepping driver scripts before committing to a `deserialize` shape.

- **C5**: What happens if `Scheduler.futureNew(elemDesc)` at `src/marshal.rs:1562` is NOT widened to stash the full elemDesc (Touch-point B'.1) but ONLY the widened elemDesc field surface at emit time? **Answer**: `_liftFuture`'s fallback can't access `deserialize` because `w.rec.copy` is the only elemDesc-derived closure on the waitable. Fix locus: force Touch-point B'.1 to land coupled with Touch-point B. Add a fixup-8-specific witness `p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc` that greps `JS_P3_SCHEDULER` for `rec.elemDesc =` (or `elemDesc: elemDesc,` under B'.1) or `rec.deserialize =` (under B'.2).

## §6. Test plan

### Layer 1 (`cargo test --lib`) — new fixup-8 tests in `src/emit/mod.rs`

Insert after `p3_c8_runtime_fixup_7_predecessor_arcs_hold` at `src/emit/mod.rs:4394`.

1. **`p3_c8_runtime_fixup_8_elem_desc_emits_deserialize`** — Layer-1 emitter-source test. Locks Fence: `element_descriptor_pair_for_prim` in `src/emit/transpile.rs` (via `include_str!("transpile.rs")`) contains `deserialize: (m, ptr) =>` in ≥ 6 arms (the primary scalar arms + `RecordPod` + `String` + `ErrorContext`). Refutes: widening dropped from any core prim arm.

2. **`p3_c8_runtime_fixup_8_marshal_liftfuture_has_waitable_fallback`** — Layer-1 runtime-helper test. Locks: `crate::marshal::JS_P3_HANDLE_TABLES` (or wherever `_liftFuture` lives at emit time) contains BOTH `_liveSchedulerMaps` and `elemDesc.deserialize(s.memory, scratch)`. Refutes: fallback body dropped or `deserialize` field name drift.

3. **`p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc`** — Layer-1 runtime-helper test (per §5.C5). Locks: `JS_P3_SCHEDULER` prelude contains `elemDesc: elemDesc,` (or equivalent) inside the `futureNew` / `streamNew` rec-init. Refutes: `Scheduler.futureNew` widening reverted.

4. **`p3_c8_runtime_fixup_8_emits_register_schedulers`** — Layer-1 emitter test. Locks: `src/emit/transpile.rs` contains `_registerSchedulers(_schedulers)` emit at the scheduler-map block anchor. Refutes: Touch-point C emit dropped.

5. **`p3_c8_runtime_fixup_8_snapshot_has_deserialize_field`** — Snapshot spot-check on `tests/expected/45-composed-async/root.mjs` (scalar u32 fixture). Locks: at least one `deserialize: (m, ptr) => _readU32(m, ptr)` occurrence in a `_bridgeEndpoint(...)` call site's elemDesc literal.

6. **`p3_c8_runtime_fixup_8_snapshot_register_schedulers_present`** — Snapshot spot-check on 45-composed-async. Locks: `_registerSchedulers(_schedulers);` present at the tail of the scheduler-map block. Refutes: emit-side hook missing for the module-scope registry.

7. **`p3_c8_runtime_fixup_8_predecessor_arcs_hold`** — Extends the widening pattern from fixup-7. Re-asserts every fixup-{1..7} witness lives + adds fixup-8-specific probes (`_liveSchedulerMaps` exists; `deserialize` field in elemDesc emit). Same idiom as `p3_c8_runtime_fixup_7_predecessor_arcs_hold` at `src/emit/mod.rs:4394`.

### Layer 2 (`cargo test --test roundtrip`) — un-ignore under BRANCH-A / partial under BRANCH-B'

Un-ignore atomically on BRANCH-A landing. Under BRANCH-B'.defer-to-fixup-9-compound, un-ignore only the scalar fixture. Verify sentinels:

- `ROUNDTRIP_OK 42` for `composed_async_scalar_u32_round_trip`.
- `ROUNDTRIP_OK 42,100` for `composed_async_record_pod_round_trip`.
- `ROUNDTRIP_OK 42,100,7` for `composed_async_record_12_round_trip`.

### Layer 3 (widening-lint witness additions)

- Add `p3_c8_runtime_fixup_8_snapshot_deserialize_count` — a shape-agnostic snapshot lint that walks `tests/expected/*/root.mjs` and asserts `body.matches("deserialize: (m, ptr) =>").count() >= 2 * body.matches("_bridgeEndpoint(_schedulers,").count()` per fixture (each `_bridgeEndpoint` site emits an elemDesc with a `deserialize` field, and both INNER + OUTER sites reference the same field). Rationale: post fixup-8, EVERY elemDesc emit site MUST carry a `deserialize` — a mismatch indicates a widening regression at one but not all `element_descriptor_pair_for_prim` call sites.

- Extend `p3_c8_widening_lint_trampoline_snapshot_reading_return_total_count` at `src/emit/mod.rs:3904` (WL-B-TOTAL) — no change needed; the existing `raw == irr` / `irr == brg_total` / `inner + outer == brg_total` invariants hold across the widening.

### `--features asyncify` cold-build cost mitigation (batch-7 lesson #5)

Batch-7 noted `cargo test --features asyncify` requires a ~5min cold rebuild before the roundtrip subprogram runs. For fixup-8's test plan:

- **Pre-warm option A**: Step 0 of the implement batch runs `cargo build --features asyncify --test roundtrip --release` in the background BEFORE any code edits — the build artifact is idempotent and reused when the actual test invocation fires.
- **Lighter parity option B**: Skip full `cargo test --features asyncify --test roundtrip` in this arc's fence set; substitute a lighter parity check that runs ONLY the fixup-8-relevant tests via `cargo test --features asyncify --lib p3_c8_runtime_fixup_8_` (Layer-1 tests only; ~30s cold build for the lib target).
- **Recommendation**: Option A for the primary landing; Option B as fallback if Option A's pre-warm slot destabilizes CI. Fence: `RF8-asyncify-parity` — asyncify roundtrip pass count matches default roundtrip pass count post-un-ignore.

## §7. Acceptance

Every currently-`#[ignore]`d fixture keyed to defect #10 or fixup-8 becomes a green-light gate. Enumerated verbatim from `rg 'C8-runtime-fixup-8\|defect #10' tests/`:

1. **`tests/roundtrip.rs:88-193` — `composed_async_scalar_u32_round_trip`**. Un-ignore on BRANCH-A or BRANCH-B/B'/C landing (scalar path always cleanest). Expected sentinel: `ROUNDTRIP_OK 42`. Fixture: `tests/fixtures/wasm/45-runtime.wasm`. Driver: `tests/roundtrip/run-composed-async-scalar.mjs`.

2. **`tests/roundtrip.rs:260-346` — `composed_async_record_pod_round_trip`**. Un-ignore on BRANCH-A landing. Under BRANCH-B'.defer-to-fixup-9-compound, retain `#[ignore]` and reword to cite fixup-9. Expected sentinel: `ROUNDTRIP_OK 42,100`. Fixture: `tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm`. Driver: `tests/roundtrip/run-composed-async-record-pod.mjs`.

3. **`tests/roundtrip.rs:401-486` — `composed_async_record_12_round_trip`**. Un-ignore on BRANCH-A landing. Under BRANCH-B'.defer-to-fixup-9-compound, retain `#[ignore]` and reword. Expected sentinel: `ROUNDTRIP_OK 42,100,7`. Fixture: `tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm`. Driver: `tests/roundtrip/run-composed-async-record-12.mjs`.

Piggyback acceptance (BRANCH-D):

4. **`src/emit/mod.rs:4169` — `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` rename**. Rename to `p3_c8_defect_9_witness_fixed_at_fixup_7`. Verify via `rg 'p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged' | wc -l == 0` AND `rg 'p3_c8_defect_9_witness_fixed_at_fixup_7' src/emit/mod.rs | wc -l >= 1`.

5. **`src/emit/transpile.rs:~9779-9789` (sig-form) + `~10520-10530` (ctx-form) — dead-else elision**. Verify via `rg 'else \{[^}]*return _bridgeEndpoint\(_schedulers,' src/emit/transpile.rs | wc -l == 0` after landing.

Cascade-hold acceptance:

6. **Every prior fixup-N witness continues to pass**. `cargo test --lib p3_c8_runtime_fixup_1_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_5_ p3_c8_runtime_fixup_6_ p3_c8_runtime_fixup_7_ p3_c8_runtime_fixup_8_ 2>&1 | rg 'test result: ok\.'` count matches or exceeds the pre-arc baseline.

## §8. POST-VERIFY OUTCOME (scout arc, batch 9 arc-1)

Scout pass ran BEFORE implement fan-out to resolve the 5 open questions carried in the design's §Open Questions block. All five have concrete answers keyed to the current tree (`main` @ `04471da`); one carries a partial fence that scopes the implement branch selection.

**Q1 — `element_descriptor_pair_for_aggregate` naming**: `does-not-exist` — confirmed. `grep -n "fn element_descriptor_pair" src/emit/transpile.rs` returns exactly one match: `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6730`. `git log -S "element_descriptor_pair_for_aggregate" --oneline` returns only `d46d0e7` (this design doc itself), so the name has NEVER existed as source. §4.5's existing note already flags this correctly. Implementer should not attempt to import / reference `_for_aggregate` anywhere — the widening lands at the single `_for_prim` site whose `WitPrimType` enum already carries both scalar and aggregate arms (`RecordPod`, `RecordAggregate`, `Variant`, `Flags`, `Enum`, `String`, list variants, `ErrorContext`, `Endpoint`, `Aggregate` fallback).

**Q2 — Driver-side lift shape for `RecordPod` deserialize closure**: `lifted-tuple-or-object (NOT Uint8Array)` — verified by direct read of all three driver scripts.

- `tests/roundtrip/run-composed-async-scalar.mjs:83` — `if (value !== 42) { … }` → scalar u32 driver expects a plain JS number.
- `tests/roundtrip/run-composed-async-record-pod.mjs:77-79` — `const x = Array.isArray(value) ? value[0] : value?.[0] ?? value?.x; const y = Array.isArray(value) ? value[1] : value?.[1] ?? value?.y; if (x !== 42 || y !== 100) { … }` → driver accepts `[42, 100]` (array), `{ 0: 42, 1: 100 }` (indexable), OR `{ x: 42, y: 100 }` (property object). It does NOT accept a raw `Uint8Array` — `Array.isArray(Uint8Array)` is `false`, `Uint8Array[0]` would yield the LOW byte `42` on little-endian but `Uint8Array[1]` would yield the SECOND byte (`0`), failing the `y !== 100` check.
- `tests/roundtrip/run-composed-async-record-12.mjs:78-81` — identical three-field pattern (`x/y/z`), same shape constraints.

**Implication for BRANCH selection**: BRANCH-A's §4 code sketch on line 116-118 (`deserialize: (m, ptr) => { const _b = new Uint8Array(size); _b.set(new Uint8Array(m.buffer, ptr, size)); return _b; }`) DOES NOT satisfy the record-fixture drivers as written. The implement batch MUST land BRANCH-B.compound-in-arc for the two record fixtures (emit an inline `{ 0: _readU32(m, ptr + 0), 1: _readU32(m, ptr + 4) }` shape or equivalent per-field lift) OR fall back to BRANCH-B'.defer-to-fixup-9-compound and land only the scalar u32 round-trip in this arc. The scalar u32 fixture is unambiguously green under BRANCH-A because the driver assertion is a plain `!==` scalar compare.

**Q3 — `_liftListPod` (and per-list `_lift*` helpers) status**: `does-not-exist` — HIGH forward risk for the `ListPod` / `ListOfString` / `ListOfHandleStringTuple` / `ListOfStringStringTuple` / `ListOfErrorContext` / `ResultListErr` arms. `grep -n "_liftListPod\|_liftList\|_lift" src/marshal.rs` returns only three lift helpers: `_liftErrorContext` (`src/marshal.rs:125`), `_liftFuture` (`:136`), `_liftStream` (`:146`). No `_liftListPod`, no `_liftList`, no `_liftString` accessible at marshal.rs's evaluation point (the emit-side wrapper text uses `_readString(m, p, len)` at `src/marshal.rs:37`, but no ptr/len-header-taking wrapper exists).

**Fence impact for THIS arc**: `LOW` — none of the three round-trip fixtures (45 scalar u32, 46 record-pod-8, 47 record-12) exercise a list/string payload. The design's §4.5 table correctly marks all list arms as `HIGH` coverage-risk with `no current round-trip`, and the fallback-throw arm (`throw new Error("elemDesc.deserialize fallback: unhandled prim type <name>")`) preserves the C6b fail-loud discipline for any list payload reaching the fallback path at runtime. Implementer MAY safely emit the throw-stub for all list arms in this arc and defer the helper synthesis to fixup-9 or later. Do NOT attempt to synthesize `_liftListPod` in-arc — that expands scope and touches marshal.rs prelude authoring, which is out-of-arc.

**Q4 — `JS_P3_HANDLE_TABLES` constant name**: `does-not-exist` — the correct constant is `JS_RUNTIME`. `grep -n "pub const JS_P3_" src/marshal.rs` returns exactly two matches: `JS_P3_WAITABLES` at `:915` and `JS_P3_SCHEDULER` at `:1175`. Neither houses the handle-tables prelude. The handle-tables triple (`_futureTable`, `_streamTable`, `_errCtxTable` at `src/marshal.rs:116-118`), plus the `_liftFuture` / `_liftStream` / `_liftErrorContext` bodies at `:125-156`, all live inside `JS_RUNTIME` (declared at `src/marshal.rs:7`).

**Doc correction for Layer-1 test #2** (design §6 test list, item 2): the test spec reads `crate::marshal::JS_P3_HANDLE_TABLES` — this MUST be updated to `crate::marshal::JS_RUNTIME` at implement-time. Same correction applies to any Layer-3 lint referencing that identifier. Emit-anchor selection is unaffected — Touch-point B lands inside the string body of `JS_RUNTIME`, not inside `JS_P3_WAITABLES` or `JS_P3_SCHEDULER`. Suggested implement-batch action: on the fixup-8 test insertion, use `assert!(crate::marshal::JS_RUNTIME.contains("_liveSchedulerMaps") && crate::marshal::JS_RUNTIME.contains("elemDesc.deserialize(s.memory, scratch)"))` for the test-2 body.

**Q5 — `_registerSchedulers` emit-gate recommendation**: `async_surface_seen` — the ONLY available gate; `has_cross_scope_endpoint` does not exist on the Ctx struct.

- `grep -n "async_surface_seen: bool" src/emit/mod.rs` returns `:334` (`pub async_surface_seen: bool`), populated by `Ctx::build_with` at `:439-457`.
- `grep -rn "has_cross_scope_endpoint" src/` returns ZERO matches. No boolean predicate under that name (nor near-synonyms `has_cross_scope`, `cross_scope_seen`, `endpoint_seen`) exists on any emit-context struct.

**Rebless-surface impact**: BOUNDED — the `_registerSchedulers(_schedulers);` one-liner emits INSIDE the same `if ctx.async_surface_seen { … }` block at `src/emit/transpile.rs:5688` that already emits `const _schedulers = new Map();`. `grep -l "_schedulers = new Map" tests/expected/*/root.mjs` returns exactly 11 root.mjs files (fixtures 45, 46, 46-composed-async-record-pod-runtime, 47, 47-composed-async-record-12-runtime, 48, 49, 49-composed-async-error-context, 50, 51, 52). Every fixture that gains the `_registerSchedulers` line ALREADY has the `_schedulers` map, so the +1 line delta lands exactly in the same set §5.F1 already earmarked for rebless. No non-composed async fixture is collaterally reblessed. Under a hypothetical `has_cross_scope_endpoint` gate the impact would be identical (all 11 fixtures cross scopes; the gate would be a strict subset of `async_surface_seen && !scope_primaries.is_empty()`), so there is no reblesses-avoided win from synthesizing a tighter gate in-arc. Recommendation stands: use `async_surface_seen`, matching the existing block-level gate.

**Additional finding (bonus)**: The design's §4 Touch-point B comment includes `// NOTE: futureNew currently stashes only \`copy\` on rec` — verified directly at `src/marshal.rs` (Scheduler class body, `futureNew`/`streamNew` rec-init). The B'.1 (`elemDesc: elemDesc,`) or B'.2 (extract fields alongside `copy`) coupling is REAL and CANNOT be skipped — §5.C5's `p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc` witness is load-bearing. Implementer must land Touch-point B' coupled with Touch-point B; landing B without B' leaves `w.rec.deserialize` undefined at fallback-lift time.

### Design-fence status

**Design-fence status: partial-fenced at Q2 — implement batch MAY fan out, but under a CONSTRAINED branch matrix**:

1. BRANCH-A (all three round-trips green with Uint8Array `deserialize` for RecordPod) is **REFUTED** by Q2. Drivers do not accept Uint8Array; scalar comparisons on `value !== 42` for the record fixtures would fail with mismatched shape.
2. BRANCH-B.compound-in-arc (inline per-field lift closures for RecordPod / RecordAggregate arms) is the **PREFERRED** landing. Emit `deserialize: (m, ptr) => ({ 0: _readU32(m, ptr + 0), 1: _readU32(m, ptr + 4) })` for the 8-byte tuple and analogous three-field for the 12-byte. Driver acceptance at `run-composed-async-record-pod.mjs:77-79` covers indexable-object shape (`value?.[0]`).
3. BRANCH-B'.defer-to-fixup-9-compound is the **FALLBACK** if compound-in-arc destabilizes fixture snapshots — land only the scalar u32 fixture, cite fixup-9 on the two record-fixture `#[ignore]` messages.

Q1 / Q3 / Q4 / Q5 impose zero additional fences on the implement batch beyond the doc corrections noted above (Q4's `JS_P3_HANDLE_TABLES` → `JS_RUNTIME` rename in the Layer-1 test list; Q3's list-arm fallback-throw discipline).

## §8.5. POST-VERIFY OUTCOME (implement arc, batch 9 arc-2)

Arc-2 (implement) landed as topic branch merged into `main` at `6231b8d` on 2026-08-23, with per-commit granularity preserved (nine sibling commits `9a0b83b` → `4f36710`). All three composed-async round-trip fixtures (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) go green. Two would-be defects (pre-existing latent bugs in cross-scope emit wiring) surfaced when the new Touch-point B fallback first executed against fixtures 45/46/47 and were fixed in-arc; both fixes are scope-legitimate cascade shakeout since Touch-point B/C's design intent required end-to-end execution.

### Branch taken

- **BRANCH-A**: NOT taken — refuted by Q2 (driver scripts do not accept Uint8Array).
- **BRANCH-B.compound-in-arc**: TAKEN (uniform-width u32-slot / u64-slot RecordPod arms only). Emit an inline `{ 0: _readU32(m, ptr + 0), 1: _readU32(m, ptr + 4) }`-shape indexable-object literal for uniform aggregates; mixed-width RecordPod deferred with fail-loud throw (see §8.5 Deviations for the mixed-width scope note).
- **BRANCH-B'** (Scheduler rec widening): TAKEN — shape **B'.2** (additive field mirrors `deserialize`/`size`/`align` alongside the existing `copy` field), NOT B'.1 (whole-elemDesc stash). B'.2 preserves the extraction pattern at every internal reader site (`w.rec.copy(...)` remains verbatim at `futureRead`/`futureWrite`/`streamRead`/`streamWrite`).
- **BRANCH-C**: NOT taken — no aliasing edge surfaced against the current fixture set; module-scope registry retained as `Set`.
- **BRANCH-C'.defer-to-fixup-9-lifetime**: NOT taken — no fixup-9 candidate yet (see follow-up spawn recommendations).
- **BRANCH-D**: TAKEN in full — both **D1** (test rename) and **D2** (dead-else elision under `unreachable!()`) landed.
- **BRANCH-E**: NOT taken in the "defer to fixup-9" sense — no new round-trip-visible defect got deferred. Two would-be defects (#11, #12) surfaced during the un-ignore attempt and were fixed IN-arc rather than deferred; retroactive §3 BRANCH-F documents #12's shape for future scout arcs, and the section immediately below (§8.5 "Would-be defects surfaced & fixed in-arc") captures both fixes.

### Landing summary

- **Touch-point A** (`9a0b83b`) — `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6730` widened to emit a `deserialize(m, ptr) -> value` closure on every arm. Scalar arms use straight per-width readers (`_readU8`/`U16`/`U32`/`F32`/`U64`/`F64`); uniform-width RecordPod (u32-slot or u64-slot tuples covering fixtures 46 and 47) emits an inline per-field indexable-object lift; all other arms (RecordAggregate, Variant, Flags, Enum, String, list variants, ErrorContext, list-of-ErrorContext, non-uniform RecordPod, fallback) emit a fail-loud throw stub preserving C6b discipline. `+92 / -21` lines in `src/emit/transpile.rs`.
- **Touch-point B** (`a89356c`) — `_liveSchedulerMaps` module-scope Set + `_registerSchedulers` hook added to `JS_RUNTIME` after the handle-tables triple; `_liftFuture` at `src/marshal.rs:136` widened with the bridged-endpoint fallback (scan registered `_schedulers` maps' scheduler `_waitables` for the handle, then `s.futureRead` into a fresh scratch slot and lift via `elemDesc.deserialize`). Fail-loud reject on double-miss naming both surfaces (`_futureTable` and `scheduler._waitables`). `+54 / -1` lines in `src/marshal.rs`.
- **Touch-point B'** (`e6ba504`) — shape **B'.2**. `Scheduler.futureNew` and `Scheduler.streamNew` in `JS_P3_SCHEDULER` now stash `deserialize`, `size`, `align` alongside the existing `copy` field on each waitable's rec. Load-bearing for Touch-point B: without B', `w.rec.deserialize` is undefined at fallback-lift time. `+24 / -0` lines in `src/marshal.rs`.
- **Touch-point C** (`6b8bdc9`) — `_registerSchedulers(_schedulers);` one-liner emitted at the tail of the scheduler-map block in `src/emit/transpile.rs`, immediately after `const _scheduler = _schedulers.get(_instances[<primary>]);`. Gated on `ctx.async_surface_seen`. `+10 / -0` lines in `src/emit/transpile.rs`.
- **Touch-point B follow-up** (`9c0aa42`) — see "Would-be defects surfaced & fixed in-arc" below. Sibling-scheduler realloc fallback (defense-in-depth against topology permutations the emit-side heuristic may miss) + doc-comment scrub of `bridgeEndpoint`/`futureNew` identifiers from `_liveSchedulerMaps` / `_liftFuture` bodies so sync-invariant tests do not false-positive on substring-match leak checks. `+31 / -20` lines in `src/marshal.rs`.
- **Touch-point B/C follow-ups + Touch-point E** (`1f9bfe2`) — three fixes bundled: (a) scope-primary realloc separation (`resolve_realloc_alias`, `ScopePrimary.realloc_global_ci`, updated `detect_scope_primaries` + `emit_scope_primary_registry` so `_scopeRealloc[k]` sources realloc from the correct instance rather than the memory-host); (b) sibling core-instance alias emission (every core-instance in a scope registered as an alias key on the `_schedulers` Map all pointing at the same Scheduler instance, so the `_bridgeEndpoint` fallback scan is bypassed by an identity hit); (c) Touch-point E dead-else elision (sig-form and ctx-form Endpoint arms' `else { return _bridgeEndpoint(...) }` branches replaced with `unreachable!(...)` since `canon_lower_async_endpoint || src_scope_path.is_empty()` are exhaustive under Endpoint context post-fixup-7). `+120 / -36` lines in `src/emit/transpile.rs`.
- **Layer-1 witness family + piggyback D rename + sync-invariant loosening** (`8f95736`) — the seven fixup-8 Layer-1 tests exactly as enumerated in §6 all landed with their design-time names: `p3_c8_runtime_fixup_8_elem_desc_emits_deserialize`, `p3_c8_runtime_fixup_8_marshal_liftfuture_has_waitable_fallback`, `p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc`, `p3_c8_runtime_fixup_8_emits_register_schedulers`, `p3_c8_runtime_fixup_8_snapshot_has_deserialize_field`, `p3_c8_runtime_fixup_8_snapshot_register_schedulers_present`, `p3_c8_runtime_fixup_8_predecessor_arcs_hold`. Also: piggyback D rename `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` → `p3_c8_defect_9_witness_fixed_at_fixup_7` landed as pure rename with a doc-comment addendum (verified `-1 / +1` on the fn line). Sync-invariant loosening on `p3_c4_endpoint_methods_absent_for_fixture_03_shape` and `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming` to accommodate the JS_RUNTIME widening's dead-code reference to `Scheduler.futureRead` inside the fallback and the elemDesc `deserialize` field append respectively. `+199 / -10` lines in `src/emit/mod.rs`.
- **Round-trip un-ignore** (`70dc14b`) — all three `#[ignore]` attributes on `composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, and `composed_async_record_12_round_trip` fully DELETED (not merely reworded). `-48 / +0` lines in `tests/roundtrip.rs`. Sentinels observed: `ROUNDTRIP_OK 42`, `ROUNDTRIP_OK 42,100`, `ROUNDTRIP_OK 42,100,7`.
- **Snapshot rebless** (`4f36710`) — projected 11 per §5.F1; ACTUAL 48 (per commit title / commit-body assertion "Every fixture (48 files)"; `git show --stat` counts 49 file entries — a one-file discrepancy the commit author did not reconcile in the title, immaterial to the delta shape). Every emitted fixture picks up the JS_RUNTIME widening (`_liveSchedulerMaps` registry + `_registerSchedulers` hook + `_liftFuture` fallback body) AND the `Scheduler.futureNew`/`streamNew` waitable-rec widening because JS_RUNTIME + JS_P3_SCHEDULER are monolithic const strings embedded verbatim in every emitted `.mjs` file; the 11-fixture projection covered only the emit-side Touch-point A/C deltas (`elemDesc.deserialize` + `_registerSchedulers(_schedulers);` + realloc-source-instance + sibling-instance aliases), which are correctly gated on `async_surface_seen` and land in exactly the 11 composed-async fixtures (45, 46, 46-runtime, 47, 47-runtime, 48, 49, 49-error-context, 50, 51, 52). The delta from 11 → 48 is entirely the runtime-prelude widening's global reach — a projection blind-spot flagged as sub-lesson #1 below. Basename distribution across the 48+ reblessed files: 13 `root.mjs`, 26 `w.mjs`, 3 `w.impl.mjs`, 2 `child.mjs`, and one each of `app.mjs`, `bindings.mjs`, `grandchild.mjs`, `simple.impl.mjs`, `simple.mjs`.

### Per-fence pass/fail table

| Fence id | 1-liner | Observed | Notes |
|----------|---------|----------|-------|
| G1 | WL-B INNER/OUTER/TOTAL widening-lint unperturbed by `deserialize` field addition | PASS | `deserialize` closure lives INSIDE the object-literal 7th arg to `_bridgeEndpoint(...)`; anchor substrings (`const _bridged = _bridgeEndpoint(_schedulers,` / `, _bridged);` / `taskReturn(_bridged);`) unchanged. |
| G2 | Fixup-{1..7} witnesses continue to pass under Touch-point B additions | PASS | `p3_c8_runtime_fixup_8_predecessor_arcs_hold` re-asserts every prior witness lives; sync-invariant loosening at `8f95736` handled the two false-positive-risk witnesses without weakening intent. |
| G3 | Line-length lint risk for widened `RecordPod` arms | PASS | No line-length lint exists; risk is cosmetic-only. Actual arm literals stay under 300 chars post-widening. |
| F1 | Snapshot rebless bounded to composed-async fixtures (projected 11) | PARTIAL — projected 11, actual 48 | Delta driver = JS_RUNTIME being monolithic const embedded in every emitted `.mjs`. Emit-side Touch-point A/C changes did land in exactly the 11 composed-async fixtures as projected. See sub-lesson #1. |
| F2 | Compound-lift emit adds ~5–10 lines per runtime fixture (fixture-46/47) under BRANCH-B.compound-in-arc | PASS | Inline per-field lift closures land in fixtures 46-composed-async-record-pod-runtime and 47-composed-async-record-12-runtime; snapshot shape aligns with §5.F2 expectation. |
| F3 | Sync-only fixtures byte-identical | PARTIAL | Sync fixtures pick up the JS_RUNTIME + JS_P3_SCHEDULER widening (unavoidable — runtime prelude is emitted verbatim); the fixup-8 emit-side Touch-points A/C do NOT emit in sync fixtures per `async_surface_seen` gating. The sync-invariant tests (fixture-03 shape) needed loosening to acknowledge the runtime-prelude widening; underlying invariants preserved. |
| C1 | Unhandled prim-type arm fails loud on `_liftFuture` fallback path | PASS | Non-uniform RecordPod, RecordAggregate, Variant, Flags, Enum, String, all list variants, ErrorContext, list-of-ErrorContext, and fallback all emit `throw new Error(...)` at deserialize per Touch-point A. |
| C2 | Compound-payload lift resolvable at `_liftFuture` evaluation point | PASS via BRANCH-B.compound-in-arc | Inline lift closures avoid needing `_lift_<slug>` in module scope. Uniform-width u32/u64 tuples covered; mixed-width deferred (see C6b + Deviations). |
| C3 | Walker `Aggregate` classification fails loud at first use | PASS | Fallback arm throws; C6e discipline preserved. |
| C4 | Driver-script sentinel shape matches deserialize output | PASS | Scalar-u32 driver expects a plain JS number (`value !== 42`); record drivers accept indexable-object shape (`value?.[0]`/`value?.[1]`). Inline `{ 0: _readU32(...), 1: _readU32(...) }` literal satisfies both. |
| C5 | `Scheduler.futureNew` stashes full elemDesc surface (B'.1 or B'.2) | PASS via B'.2 | `deserialize`/`size`/`align` mirrored alongside `copy`; internal readers (`w.rec.copy(...)`) unchanged. Layer-1 witness `p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc` locks the shape. |
| C6 (implied C6b) | Mixed-width RecordPod fallback-throws rather than silently-lifting | PASS | Non-uniform-width RecordPod arms hit the fail-loud stub — no current fixture demands mixed-width. |
| RF7-#1 (acceptance) | `composed_async_scalar_u32_round_trip` green | PASS | `ROUNDTRIP_OK 42`. `#[ignore]` deleted at `70dc14b`. |
| RF7-#2 (acceptance) | `composed_async_record_pod_round_trip` green | PASS | `ROUNDTRIP_OK 42,100`. `#[ignore]` deleted at `70dc14b`. |
| RF7-#3 (acceptance) | `composed_async_record_12_round_trip` green | PASS | `ROUNDTRIP_OK 42,100,7`. `#[ignore]` deleted at `70dc14b`. |
| #4 (piggyback D1) | `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` renamed | PASS | Renamed to `p3_c8_defect_9_witness_fixed_at_fixup_7` at `8f95736`; body unchanged apart from a doc-comment addendum. |
| #5 (piggyback E) | Dead-else elision in sig-form + ctx-form Endpoint arms | PASS | Both replaced with `unreachable!(...)` at `1f9bfe2`; invariant now enforced at codegen. |
| #6 (cascade hold) | Every prior fixup-N witness green | PASS | Verified by `p3_c8_runtime_fixup_8_predecessor_arcs_hold` at `8f95736`. |

### Reproducer trace (BRANCH-E-shape surfacing — fixed in-arc, not deferred)

Yes — two defects surfaced in the design's BRANCH-E sense during the un-ignore attempt. Both were fixed IN-arc rather than deferred to fixup-9. Traces (paraphrased from the un-ignore attempt runs against the composed-async `-runtime`-suffix fixtures — `46-composed-async-record-pod-runtime` and `47-composed-async-record-12-runtime` — that motivated commits `9c0aa42` and `1f9bfe2`; note that `45-runtime.wat` is the wasmtime round-trip blob and is a separate lineage, unrelated to the traces below):

- **Would-be defect #11 trace (realloc-provenance)**: composed-async runtime-fixture un-ignore blew up under `_liftFuture` fallback when the code path `const scratch = s.realloc(0, 0, _elAlign, _elSize);` at the widened `_liftFuture` body attempted to invoke `s.realloc(...)`. Under the imported-memory pattern (the `-runtime`-suffix composed-async WATs), the scope primary is the memory-host core module — which exports memory but not `cabi_realloc` — so the scheduler's realloc was undefined by default. Symptom: `TypeError: s.realloc is not a function` originating from the `_liftFuture` fallback body.
- **Would-be defect #12 trace (bridged-handle ambiguity)**: composed-async runtime-fixture un-ignore blew up separately when `_bridgeEndpoint`'s existing fallback scan resolved a waitable handle to the wrong scheduler. Fixture `47-composed-async-record-12-runtime` holds two sibling instantiations (pair-A on `_instances[0]`, pair-B on `_instances[4]`), each with local handles 1 and 2; the fallback picked the first hit by handle-number-alone and produced a cross-fixture pair mismatch. Symptom: bridged reads returning data from the sibling pair (or deadlocking against a peer that was already closed by the other pair's driver).

### Would-be defects surfaced & fixed in-arc

Neither defect is #11 in the canonical Phase-C-P3 cascade numbering sense (that numbering is reserved for the next round-trip-visible defect surfacing in a future fixup-9). These are **would-be defects** — pre-existing latent bugs in the emitter's cross-scope wiring that the new fallback path activated for the first time. Both fixes are scope-legitimate cascade shakeout, not scope-violation: Touch-point B/C's design intent required end-to-end execution against real fixtures, and neither the design nor the scout arc probed what would happen when the fallback first ran.

Cross-reference: batch-9 scope-drift memory at `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` for the parent session's tracking.

#### Would-be defect #11 — realloc-provenance

- **Pre-existing latent nature**: The emit-side `_scopeRealloc[k]` registry was sourcing realloc from the scope's memory-hosting core-instance. Under the imported-memory pattern (fixtures 45-47 runtime WATs), the `mem_host` module exports memory but does not export `cabi_realloc`; the guest module holds `cabi_realloc`. Before batch-9 arc-2, nothing ever CALLED `_scopeRealloc[k]` in a shape that required it to be a real function under this pattern, so the latent mis-provenance never manifested.
- **Activation trigger**: First execution of Touch-point B's `_liftFuture` fallback, which allocates a scratch slot via `s.realloc(0, 0, _elAlign, _elSize)` to receive the bridged future's payload from `s.futureRead(...)`.
- **In-arc fix**: Extended `ScopePrimary` with a distinct `realloc_global_ci` field; added `resolve_realloc_alias(...)` returning `(instance_index, export_name)` for the correct realloc-hosting core-instance; updated `detect_scope_primaries` + `emit_scope_primary_registry` so `_scopeRealloc[k]` sources realloc from the correct instance (guest, in the imported-memory pattern) instead of the memory-host. Runtime defense-in-depth: `_liftFuture`'s fallback also gained a sibling-scheduler realloc scan (`9c0aa42`) so a topology the emit-side heuristic misses still finds a live realloc. Landed across `9c0aa42` (runtime defense-in-depth) + `1f9bfe2` (emit-side provenance fix).

#### Would-be defect #12 — bridged-handle ambiguity

- **Pre-existing latent nature**: `_bridgeEndpoint`'s fallback scan picks the first scheduler whose `_waitables` contains a matching handle number. Handles are per-scheduler (each scheduler has its own `_waitables` handle table) and collide across sibling core-instances. Before batch-9 arc-2, `_bridgeEndpoint` was never exercised against a fixture with two sibling instances holding colliding handle numbers — the two-pair topology of the composed-async `-runtime`-suffix fixtures (`46-composed-async-record-pod-runtime`, `47-composed-async-record-12-runtime`) was the first. (The wasmtime round-trip blob `45-runtime.wat` has only 2 `(instantiate ...)` clauses — single producer + single consumer — and cannot exhibit this collision; a batch-12 sweep corrected an earlier draft that mis-attributed the two-pair shape to `45-runtime`.)
- **Activation trigger**: First bridged-endpoint invocation against a fixture with two sibling instantiations both holding local handles 1 and 2 (fixture `47-composed-async-record-12-runtime`: pair-A on `_instances[0]`, pair-B on `_instances[4]`).
- **In-arc fix**: Aliased every sibling core-instance in each scope to the same Scheduler in the emitted `_schedulers` Map, so the initial `_schedulers.get(srcInstance)` succeeds by identity (bypassing the ambiguous fallback scan entirely). Landed at `1f9bfe2` inside the `emit_scope_primary_registry` extension. Retroactive design capture in §3 BRANCH-F.

### Sub-lessons captured

1. **Snapshot-delta projection blind-spot** — `JS_RUNTIME` (and `JS_P3_SCHEDULER`, `JS_P3_WAITABLES`) are monolithic const strings embedded verbatim in every emitted `.mjs`. ANY widening of these runtime-prelude consts reblesses every fixture, not just the async-surface subset. §5.F1's projection of "11 fixtures" was based on the async-surface emit-site scan (`rg -l "_bridgeEndpoint" tests/expected/*/root.mjs`), which correctly counted the emit-side Touch-point A/C delta reach but missed the JS_RUNTIME diff's global reach entirely. Future §5.F1-style estimates on any C-series runtime fixup that touches marshal.rs must scan `tests/expected/**/*.mjs` — root.mjs, w.mjs, w.impl.mjs, all sub-world basenames — not just root.mjs, and not filtered by async-surface-seen. Convention: estimate two components separately — (a) emit-side delta scope (async-surface-gated fixture count) and (b) runtime-prelude delta scope (every emitted fixture, count via `find tests/expected -name '*.mjs' | wc -l`), and sum them.
2. **Fallback-path activation probing** — When a scout arc's mandate includes greenlighting a NEW runtime fallback path (as opposed to widening an existing one), the scout MUST include a probe that traces what happens the FIRST time the new fallback fires against actual fixtures. Look for: (a) missing helpers the fallback would call (realloc, table lookups, lift helpers) in the scope it activates in, (b) ambiguous resolution when the fallback iterates a set/map keyed by per-instance identifiers (handles, table slots), (c) aliasing gaps between the fallback state (map/registry keys) and fixture wiring (multiple sibling instances that ought to alias to the same target). Batch-9 arc-1 (scout) would have caught both would-be defects (#11 and #12) had it done this probe. See §4.5 "Fallback-path activation guard-rail (added retroactively — batch-10)".
3. **In-arc escalation vs deferral** — Cascade-shakeout fixes are scope-LEGITIMATE (not scope-violation) when they are consistent with the design's touch-point intent. Touch-point B's design intent explicitly required the fallback to reach end-to-end execution and lift a real payload from a real scheduler-waitable; Touch-point C's design intent explicitly required the emitted `_registerSchedulers(_schedulers);` to register a map whose lookups by any sibling identity succeed. Would-be defects #11 and #12 were pre-existing latent bugs that stood in the way of that intent, so their in-arc fix is inside-scope. Contrast: if a fix required widening `WitPrimType` to add a new variant, or adding a new export-time helper family (e.g., `_liftListPod`), those would be scope-violations and belong in a follow-up arc. The heuristic: if the fix keeps the design's touch-point sketch coherent, land in-arc; if the fix changes the touch-point's shape or reach, defer.
4. **Sync-invariant loosening etiquette** — When a runtime-prelude widening introduces substring matches that would false-positive existing sync-invariant assertions (e.g., a `Scheduler.futureRead` reference inside a dead-code fallback branch tripping "no async surface in sync fixtures"), prefer scrubbing the identifier from the prelude comment (as `9c0aa42` did for `bridgeEndpoint`/`futureNew` in doc-comments) OR narrowing the sync-invariant's regex to exclude comment lines / to require a call-site match, rather than deleting the invariant. Batch-9 arc-2 used both techniques in tandem — doc-comment scrub in `JS_RUNTIME` plus a narrowed regex in the two Layer-1 sync witnesses — preserving underlying intent while unblocking the widening.

### Deviations from §4 / §4.5 / §5

- **§5.F1 fixture-count projection undercount**: projected 11 fixtures; actual 48 (per commit-body) / 49 (per git-stat). Delta driver captured in sub-lesson #1; the 11-fixture projection was correct only for the emit-side Touch-point A/C reach, missing the JS_RUNTIME + JS_P3_SCHEDULER widening's global reach.
- **§4 Touch-point B code sketch missing realloc-provenance + bridged-handle-ambiguity dependencies**: the sketch at design lines 143-197 shows `const scratch = s.realloc(0, 0, _elAlign, _elSize);` and `for (const s of schedulers.values()) { let entry = null; try { entry = s._waitables.get(handle); } catch { continue; } if (!entry) continue; ...` — both lines assume `s.realloc` is a live function AND that a per-scheduler waitable handle uniquely identifies a target. Both assumptions failed against the actual fixture topology under the imported-memory pattern with sibling-instance pairs. Touch-point B expanded in-arc via `9c0aa42` (sibling-scheduler realloc fallback + sync-invariant scrub) + `1f9bfe2` (scope-primary realloc separation + sibling-instance alias emission). See §8.5 "Would-be defects surfaced & fixed in-arc" #11 and #12.
- **BRANCH-B'.1 vs B'.2 selection**: design §4 Touch-point B' recommendation was B'.1 ("whole `elemDesc` stash on rec, one authoritative pointer"). Actual landing was B'.2 (additive field mirrors `deserialize`/`size`/`align` alongside `copy`). B'.2 preserved the `w.rec.copy(...)` reader pattern verbatim at every internal call site (`futureRead`, `futureWrite`, `streamRead`, `streamWrite`), avoiding a ~4-site edit and its incidental test churn. Trade-off accepted: three redundant field mirrors on the rec init vs one authoritative pointer.
- **BRANCH-B.compound-in-arc landed with uniform-width scope only**: the design's BRANCH-B.compound-in-arc description was open-ended ("inline record-lift closures rather than reusing the `_lift_<slug>` helpers"). Actual landing narrowed the compound-in-arc scope to uniform-width u32-slot / u64-slot RecordPod aggregates (covers fixtures 46 and 47 by inspection). Non-uniform-width RecordPod, RecordAggregate, Variant, Flags all fall back to the fail-loud throw stub per C6b discipline — deferred to a future batch when a mixed-width composed-async fixture demands the widening.
- **§6 Layer-1 test #2 reference to `JS_P3_HANDLE_TABLES`**: design named the constant `JS_P3_HANDLE_TABLES`; scout arc §8 Q4 corrected to `JS_RUNTIME`. Actual test at `8f95736` uses `JS_RUNTIME` per the correction. No design edit here; treat as scout-arc-resolved.

### Recommended merge posture

Arc-2 landed as a topic branch merged into `main` at `6231b8d` (merge commit) with per-commit granularity preserved — nine sibling commits `9a0b83b` (Touch-point A) → `4f36710` (snapshot rebless) each addressing one design-touch-point or follow-up. Not squashed. This posture worked well because each commit is bisect-able against `cargo test --lib` (Layer-1 witnesses) and `cargo test --test roundtrip` (Layer-2 sentinels) independently: an eventual bisect narrowing a regression can pinpoint the exact touch-point or follow-up that introduced it. Recommend this posture as the default for future multi-touch-point C-series fixup arcs — reserve squash-merges for single-touch-point arcs (e.g., pure snapshot reblesses, pure test-name renames).

### Follow-up spawn recommendations

- **Mixed-width RecordPod generalization** — deferred at BRANCH-B.compound-in-arc. Unblocks any future mixed-width composed-async fixture (e.g., `record { a: u32, b: u8 }` at 8-byte-aligned 5-byte payload; `record { a: u64, b: u32 }` at 12-byte payload with mixed-width slots). Scope: generalize the emit-side inline lift closure in `element_descriptor_pair_for_prim`'s RecordPod arm to walk per-field offsets/widths driven by the aggregate's field layout rather than assuming uniform stride. Not urgent — no current fixture demands it. Trigger: any new fixture adding a mixed-width composed-async record payload; or a design pass that widens the fixture-set intentionally to exercise this axis.
- **Helper synthesis in `JS_RUNTIME`** — deferred at Touch-point A per Q3. `_liftListPod`, `_liftListOfString`, `_liftListOfHandleStringTuple`, `_liftListOfStringStringTuple`, `_liftListOfErrorContext`, `_liftResultListErr`, `_liftString`, `_liftVariant`, `_liftFlags`, `_liftEnum`. Each closes off a fail-loud throw arm in `element_descriptor_pair_for_prim`. Scope: for each helper, add a `~10-20 line` body to `JS_RUNTIME` and update the corresponding elemDesc arm's `deserialize` closure to call it. Kicks off fixup-9 territory IF fixture demand emerges — trigger is a new round-trip fixture whose payload prim reaches the `_liftFuture` fallback with an unhandled arm. No such fixture exists post-batch-9; the fixup-9 slot remains OPEN.
- **Layer-1 witness for sibling-instance alias emission** — retroactive gap flagged in §3 BRANCH-F. Currently the alias emission is covered indirectly by the round-trip fixtures 45-47. A direct emit-shape witness that greps the emitted `_schedulers` map for alias entries would refute future regressions of `emit_scope_primary_registry` that dropped the alias step. Bounded scope: one new Layer-1 test in `src/emit/mod.rs`, snapshot-shape assertion on `tests/expected/45-runtime/root.mjs`.
- **No fixup-9 candidate yet** — cascade paused pending fixture demand. Round-trip suite went from 3 passing to 6 passing at batch-9 arc-2. Zero `#[ignore]` blocks remain in `tests/roundtrip.rs` (verified `rg '^#\[ignore' tests/roundtrip.rs | wc -l == 0` at post-arc-2 tree). Next C-series slot activates on the next fixture-driven or design-driven trigger; no defect #11 in the canonical cascade sense is currently primed.
