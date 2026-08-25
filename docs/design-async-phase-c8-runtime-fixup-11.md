# Phase C C8-runtime-fixup-11 — fixture-49 end-to-end round-trip: host-side resource insertion + bridge-pump list-of-handle-tuple cross-mint

Cascade link 15 of the C-series runtime-fixup arc. Successor to `docs/design-async-phase-c-dual-table-migration.md` (batch 20, landing merge `8237adb`) and `docs/design-async-phase-c8-runtime-fixup-10.md` (batch 18, landing merge `5242eee`). Fixup-10 explicitly deferred fixture-49-runtime end-to-end round-trip; the WAT header at `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` is the authoritative "why deferred" line. Fixup-11 delivers that deferred round-trip: (a) the `_hostResources.insertT` helper must populate BOTH the JS-instance `_ht_` table AND the cross-scope `_rt_` resource table so `_translateHandle` in the bridge pump resolves the guest-emitted handle, (b) a `tests/roundtrip/run-composed-async-list-handle-string.mjs` driver that pre-inserts a host `T` instance and awaits the async `do-work()` `Promise<Promise<Array<[handle, string]>>>`, and (c) a `#[test] fn composed_async_list_handle_string_round_trip()` entry in `tests/roundtrip.rs` that shells out to the driver and asserts a `ROUNDTRIP_OK` sentinel. Baseline: `main` at `7bb7bac` (post dual-table-migration + runtime-guest.wasm refresh). This arc's implement step spawns `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-11/`.

## §1. Goal

**One-sentence statement.** Deliver end-to-end round-trip execution for fixture `49-composed-async-list-handle-string-runtime` — the FIRST fixture that exercises the bridge-pump cross-scope re-mint path over a `list<tuple<own<T>, string>>` payload — by fixing the current `_hostResources.insertT` under-registration (populates only `_ht_`, misses `_rt_`) and landing a Node driver that asserts a lifted `[[handle:number, "hi"]]` shape with `ROUNDTRIP_OK ...` sentinel.

**Deferred-quote (WAT header, verbatim, `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47`)**:

```
;; SEMANTICS NOTE — the "runtime" suffix denotes intrinsic-dispatch
;; wiring for snapshot fidelity, NOT that this WAT round-trips end-
;; to-end under Node. Actual round-trip execution requires (a) a
;; live host-side T resource insertion via `_hostResources.insertT`
;; and (b) the bridge pump's list-of-handle-tuple cross-mint path
;; to survive; neither is exercised by `cargo test --lib`. The
;; snapshot ensures the emit path lays out every helper correctly.
```

Fixup-11 closes both bullets: (a) `_hostResources.insertT` becomes load-bearing at execution time via the driver, and its emit body is widened so the insertion lands in every table `_translateHandle` may scan; (b) the bridge pump's list-of-handle-tuple cross-mint path — `_copyListOfHandleStringTuple` at `src/marshal.rs:448` → `_translateHandle` at `:554` — is exercised for the first time by real bytes on a payload whose per-element handle is guest-hardcoded to `1`.

**Defect #24 signature (extrapolated from tracing fixture-49-runtime's execution path against `_translateHandle`'s fallback scan)**:

```
Uncaught (in promise) Error: resource handle 1 not present in scope 0 (freed or out-of-range)
    at _translateHandle (…/49-composed-async-list-handle-string-runtime.mjs:581)
    at _copyListOfHandleStringTuple (…:456)
    at <anonymous pump IIFE> (…:1177)
```

Root cause: `_hostResources.insertT(inst)` inserts into `_ht_root_iface_host__T` (plain `_makeHandleTable`) but the pump's cross-copy consults `_translateHandle`, which reads `HANDLE_TABLES[scopeIdx]` = `_rt_root_iface_host__T` (`_makeResourceTable(0)`, module-scope registered). Fixup-11's Touch-point A closes this table-split by making `insertT` populate BOTH tables at the SAME handle number.

## §2. Scope statement

**IN-SCOPE (3 core changes + 1 helper wire-up + witness family):**

1. **`_hostResources.insertT` widening** at `src/emit/transpile.rs:5994-6015` (`_hostResources` emit block) — emit body changes from `insert{ts}(inst) { return _ht_{slug}.insert(inst); }` to a dual-insertion form that populates `_rt_{slug}` (the cross-scope-registered resource table) AND `_ht_{slug}` (the JS-instance table) at matching handle numbers. Symmetric change in `src/emit/js.rs:1189-1217` (consumer-side emit). See §5 Touch-point A.

2. **Round-trip driver** at `tests/roundtrip/run-composed-async-list-handle-string.mjs` (NEW) — Node script that imports the emitted `.mjs`, calls `exports._hostResources.insertT({})` first (allocating handle 1 in both tables), invokes `await exports["do-work"]()`, awaits the returned `Promise<Promise<Array<[number, string]>>>`, and asserts the shape + values + fallback-counter fire. See §5 Touch-point C.

3. **Round-trip test entry** at `tests/roundtrip.rs:~665` (NEW, appended after `error_context_runtime_message_fidelity`) — `#[test] fn composed_async_list_handle_string_round_trip()` that transpiles the .wasm, writes to tmpdir, shells out to the driver, asserts `ROUNDTRIP_OK` sentinel. Layout-independent guardrails match the fixup-9 String sibling pattern (`_bridgeEndpoint(_schedulers,`, `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,`, `≥2 schedulers.set` counts). See §5 Touch-point D.

4. **Layer-1 witness family `p3_c8_runtime_fixup_11_*`** (§7) — pins the widened `insertT` emit shape, the driver-file presence, the round-trip test presence, and the predecessor-arcs-hold chain extension. Mirror the fixup-9/10 witness rhythm (5-8 witnesses, all Layer-1 rebless-free).

5. **Snapshot rebless** — 3 fixtures pick up the widened `insertT` emit: `49-composed-async-list-handle-string-runtime/root.mjs:2437`, `49-composed-async-list-handle-string/root.mjs:2379`, `4A-composed-list-handle-string-sync/root.mjs:816`. No JS_RUNTIME delta this arc (all work lives in the emitted per-fixture accessor body). See §11 snapshot-delta projection.

**OUT-OF-SCOPE:**

- Extending fixup-11 to any fixture other than 49-composed-async-list-handle-string-runtime for round-trip. Fixture 49 (async, no `-runtime` sibling) and 4A (sync) both PICK UP THE EMIT CHANGE (§8 activation matrix — zero-marginal cost) but neither gets a round-trip driver in-arc — 4A has no async payload to bridge, and 49-async's stub bodies deadlock at `await t.returnPromise` per the same rationale that motivated fixture 49-runtime.
- Consolidation of the `_hostResources` emission surface between `src/emit/js.rs` and `src/emit/transpile.rs` (they emit near-identical blocks). Symmetric edit lands atomically, but a shared helper factor is deferred as a follow-up refactor per fixup-9/10 BRANCH-F precedent.
- Widening `_liftListOfHandleStringTuple`'s handleVal to lift the underlying JS instance (currently returns the numeric handle). The driver can call `exports._ht_root_iface_host__T.get(handle)` if it needs the instance — but that requires exposing `_ht_...` for tests, which is scope-creep for this arc. See §10 Q4.
- Extending `_hostResources` to handle constructor-carrying resources (fixture 30 pattern). The `host_created` filter at `src/emit/transpile.rs:5994-5998` already restricts emission to `!r.exported && r.constructor.is_none()`; that's correct for host-created resources without a `[constructor]`.
- Fixup-10's deferred deserialize arms (RecordAggregate, Variant, Flags, Enum, ListPod, ListOfString, ListOfStringStringTuple, ResultListErr, mixed-width RecordPod). Those remain fail-loud throw stubs. Fixup-11 does NOT touch the elemDesc factory.

**IN-SCOPE IF ZERO MARGINAL COST (piggyback candidates, per fixup-9/10 BRANCH-D discipline):**

- **BRANCH-D1**: `p3_c8_runtime_fixup_11_predecessor_arcs_hold` chain extension. Mandatory per widening-cascade discipline. LAND.
- **BRANCH-D2**: Layer-1 assert that the widened `insertT` emit contains BOTH `_rt_` AND `_ht_` sentinels in the SAME emitted accessor block. LAND (§7 witness 3).
- **BRANCH-D3**: If the temp-harness probe surfaces a genuine defect (e.g. handle-number mismatch between the two tables' `insert` returns), fix in-arc under cascade-shakeout discipline per fixup-8 sub-lesson #3.

## §3. Anchor lines (function-START, per batch-7 lesson #4 — grep-verified at baseline `7bb7bac`)

- **WAT header rationale (authoritative deferral)**: `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` — quoted verbatim in §1. Header block continues to `:54` (also documents imported-memory pattern per §Q2 of `c8-wat-fixup`).
- **`_hostResources` emit (transpile.rs — primary edit site)**: `src/emit/transpile.rs:5994` — `let host_created: Vec<&crate::emit::ResourceInfo> = ctx.resources.iter().filter(|r| !r.exported && r.constructor.is_none()).collect();`. Emit block spans `:5994-6015` (22 lines). Insert-accessor at `:6008`: `insert{}(inst) {{ return _ht_{}.insert(inst); }}` — the SINGLE line that fixup-11 widens.
- **`_hostResources` emit (js.rs — consumer-side symmetric edit)**: `src/emit/js.rs:1189-1217` — parallel block, insert-accessor at `:1210`. Same widening. (Both files must be edited atomically per fixup-9 Q3 pattern.)
- **`_translateHandle` (fail-loud consumer of `_rt_`)**: `src/marshal.rs:554-596` — reads `HANDLE_TABLES[srcScopeIndex]` at `:555`, scans all HANDLE_TABLES entries as fallback at `:565-578`, throws at `:580-582` (`"resource handle " + handle + " not present in scope " + srcScopeIndex`). This is the THROW that fires today under fixture 49's execution.
- **`_copyListOfHandleStringTuple` (bridge-pump caller of `_translateHandle`)**: `src/marshal.rs:448-465` — pump's per-element cross-copy at `:456` (`handleFirst` branch) invokes `_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx, ...)`.
- **`_liftListOfHandleStringTuple` (post-fixup-9 helper, invoked in `_liftFuture` fallback)**: `src/marshal.rs:482-501` — per-element lift at `:490` invokes `_translateHandle(handleScopeIdx, handleScopeIdx, ...)`. This is where the LIFT path (post-pump) also hits the same table-split gap for the returned tuple's handle field.
- **`_bridgeEndpoint` (pump wrapper)**: `src/marshal.rs:1124-1232`. Pump IIFE body at `:1153-1228`; per-iteration cross-mint at `:1176-1184` (`elemDesc.copyCross(...)`); catch-arm at `:1214-1219`.
- **`_liftFuture` bridged-endpoint fallback**: `src/marshal.rs:165-231`. Fallback scan at `:180-227`; scratch alloc + read at `:219-220`; deserialize invocation at `:224` (`rec.deserialize(s.memory, scratch)`). Fallback counter fires at `:218`.
- **Fixture-49 emitted execution path (per snapshot at baseline)**:
  - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:2233` — `const _rt_root_iface_host__T = _makeResourceTable(0);` (registered in HANDLE_TABLES[0], but NEVER populated).
  - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:2249` — `const _ht_root_iface_host__T = _makeHandleTable();` (populated by `insertT`, `_lift_anon2` at `:2255`, `[resource-drop]T` at `:2287`).
  - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:2425` — cross-scope trampoline that calls `_bridgeEndpoint(..., { ..., copyCross: (...) => _copyListOfHandleStringTuple(..., true, false, 0, srcScopeIdx, dstScopeIdx), ..., deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, true, false, 0), ... })`.
  - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:2435-2440` — `_hostResources` block; `insertT` at `:2437`.
- **Layer-1 witness insertion anchor**: `src/emit/mod.rs:4974` — `fn p3_c8_runtime_fixup_10_predecessor_arcs_hold()` (spans `:4974-5050`). Fixup-11's block lands immediately after — line to be resolved at implement-time. Batch 20 dual-table witnesses start at `:5066` (`fn p3_dual_table_migration_old_table_gone`); fixup-11 lands BEFORE that group (i.e. between `:5050` and `:5066`).
- **Existing round-trip test group**: `tests/roundtrip.rs:509` (`composed_async_string_round_trip` — fixup-9 fixture 48), `:595` (`error_context_runtime_message_fidelity` — batch 20 fixture 4A). Fixup-11's `composed_async_list_handle_string_round_trip` lands after `:665` (end of file group).
- **Reference driver (fixup-9 pattern)**: `tests/roundtrip/run-composed-async-string.mjs` (102 lines). Fixup-11's driver mirrors this shape but adds the `_hostResources.insertT` pre-call and the tuple-shape assertions.
- **Reference driver (batch 20 pattern, most recent)**: `tests/roundtrip/run-error-context-runtime.mjs` (112 lines). Mirrors the `error_context_runtime_message_fidelity` test.

**Anchor drift verification (per `[[snapshot-delta-projection-flaw]]` sub-lesson #1)**: Fixup-10's doc cited `_errCtxTable` at `:118` and `_liftErrorContext` at `:133`. Post-dual-table-migration those are at `:131` and `:155` respectively (drift = +13 for `_errCtxTable`, +22 for `_liftErrorContext`). Fixup-11's anchors above were verified against baseline `7bb7bac` (post-dual-table + runtime-guest.wasm refresh).

## §4. Current-state execution trace

**What fixture 49-runtime emits today** (baseline `7bb7bac`, snapshot at `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs`):

The emit contains everything structurally needed for the round-trip except one gap:

1. **`_rt_root_iface_host__T`** at `:2233` — registered in `HANDLE_TABLES[0]` (via `_makeResourceTable(0)`), but never populated. This is the table `_translateHandle` reads.
2. **`_ht_root_iface_host__T`** at `:2249` — populated by `insertT`, consumed by `_lift_anon2` and `[resource-drop]T`.
3. **Cross-scope trampoline for root's `do-work`** at `:2414-2428` — calls target (c1's `do-work`), receives `_retH` (readable-future handle in c1's scheduler), bridges to c0 via `_bridgeEndpoint(..., "future.readable", { copy, copyCross: _copyListOfHandleStringTuple(...), serialize, deserialize: _liftListOfHandleStringTuple(...), size: 8, align: 4 })`, then task-returns the bridged handle on c0.
4. **`_liftFuture` fallback** at `src/marshal.rs:165-231` — invoked by `_exports["do-work"] = async (...args) => { return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0])); }` at `:2430-2432`.
5. **`_hostResources.insertT`** at `:2437` — inserts JS instance into `_ht_` and returns a handle number.

**What happens when you run it today (without fixup-11)**:

```javascript
const exports = await mod.instantiate({});
exports._hostResources.insertT({});                // returns 1; populates _ht_[1] only
const outer = await exports["do-work"]();
const value = await outer;                          // Promise<Promise<...>> unwrap
// EXCEPTION at pump-time before value resolves:
// Uncaught (in promise) Error: resource handle 1 not present in scope 0 (freed or out-of-range)
//   at _translateHandle (marshal.rs:581)
//   at _copyListOfHandleStringTuple (marshal.rs:456)
//   at <bridge pump IIFE> (marshal.rs:1177)
```

**Trace, step-by-step**:

- Guest producer writes handle=1 into its list-body at `[list_body+0]` (WAT `:155-156`).
- Guest producer calls `[future.write](writable, list_header)` — scheduler-side. Data lives in producer's memory.
- Bridge pump (c1→c0) fires its background IIFE, calls `srcScheduler.futureRead(srcHandle, srcPtr, 1)`. `srcPtr` is in c1's memory; the read copies producer's `list_header` bytes into `srcPtr`.
- Pump invokes `elemDesc.copyCross(srcMem=c1, srcOff=srcPtr, dstMem=c0, dstOff=dstPtr, srcRealloc=c1, dstRealloc=c0, srcScopeIdx=0, dstScopeIdx=0)` — dispatches to `_copyListOfHandleStringTuple(..., handleFirst=true, handleBorrow=false, handleScopeIdx=0, srcScopeIdx=0, dstScopeIdx=0)`.
- `_copyListOfHandleStringTuple`:
  - Reads `p = _readU32(c1.mem, srcPtr) = list_body_ptr_in_c1`.
  - Reads `l = _readU32(c1.mem, srcPtr+4) = 1` (one element).
  - Allocates `newP = c0.realloc(0, 0, 4, 12) = new_list_body_ptr_in_c0`.
  - For i=0: reads `handle = _readU32(c1.mem, list_body_ptr_in_c1+0) = 1`. Calls `_translateHandle(0, 0, 1, false)`.
- `_translateHandle`:
  - Reads `srcTable = HANDLE_TABLES[0] = _rt_root_iface_host__T`.
  - Reads `dstTable = HANDLE_TABLES[0] = _rt_root_iface_host__T`.
  - `entry = srcTable.slots[1] = null` (never populated).
  - Fallback scan of all HANDLE_TABLES for slots[1] — only one entry exists (`_rt_root_iface_host__T`); still null.
  - Throws: `"resource handle 1 not present in scope 0 (freed or out-of-range)"`.
- Pump's `try { … } catch (_) { … dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED); }` — aborts the destination writable.
- The outer `_liftFuture` bridged-endpoint fallback (which was already awaiting `s.futureRead(handle, scratch, 1)` on the destination side) receives `r.aborted = true` and throws `"bridged future#N closed/aborted before payload arrived"`.
- The user's `await exports["do-work"]()` rejects with that error, which surfaces as `Uncaught (in promise) Error: ...`.

**What's missing**: `insertT(inst)` allocates a slot only in `_ht_root_iface_host__T`. It never touches `_rt_root_iface_host__T`. The pump's cross-mint path consults `_rt_`. Fix: `insertT(inst)` must populate BOTH tables at the SAME handle number. Since both tables start empty (slot 0 reserved, first insert returns 1), a "dual-insert with sanity check" body suffices.

## §4.5. Fixture activation matrix — who benefits from the widened `_hostResources.insertT`

Grep at baseline: `grep -l 'insertT\|_hostResources' tests/expected/*/root.mjs` → 3 fixtures:

| Fixture | Type | Would round-trip work in-arc? | Notes |
|---------|------|-------------------------------|-------|
| `49-composed-async-list-handle-string-runtime` | Async, runtime intrinsics | **YES (target)** | The one fixture fixup-11's driver targets. |
| `49-composed-async-list-handle-string` | Async, stub bodies | NO — deadlocks at `await t.returnPromise` (same rationale as fixture 45-composed-async → 45-runtime split) | Snapshot-only; picks up the emit change transparently. |
| `4A-composed-list-handle-string-sync` | Sync | Not applicable — no async surface, no bridge pump | Snapshot-only; picks up the emit change transparently. |

All 3 fixtures pick up the widened `insertT` emit (snapshot delta bounded to the accessor body). Only fixture 49-runtime is EXECUTED in-arc.

**Broader `list<tuple<own<T>, string>>` reach**: `grep -c '_liftListOfHandleStringTuple(m, ptr, true, false, 0)' tests/expected/*/root.mjs | grep -v :0` returns:

- `49-composed-async-list-handle-string-runtime/root.mjs:4` (bridge trampoline + intrinsic-emit at `_bag["[future.new]"]`)
- `49-composed-async-list-handle-string/root.mjs:3` (bridge trampoline only)

Only fixture 49-runtime has both LOHST arm activation AND `_hostResources.insertT` — natural single target.

**Beyond LOHST**: The dual-insertion `insertT` fix generalizes to ANY host-created imported resource where the guest hands the handle number through a cross-scope pump. Grep for `host_created` shape (constructor-less imported resources) across the fixture set:

- `4A-composed-list-handle-string-sync` — sync, no pump
- `49-composed-async-list-handle-string(-runtime)` — the one target

Zero-marginal-cost extension: none currently. Future fixtures with host-created resources + cross-scope async payloads inherit the fix.

## §5. Touch points

### Touch-point A — `_hostResources` insert-body widening at `src/emit/transpile.rs:6008` (and `src/emit/js.rs:1210`)

**Kind**: Emitter-source per-insert-accessor body expansion.

**Approximate line-count delta**: +3-5 lines per emit site × 2 emit sites = +6-10 lines in Rust source.

**Current text (transpile.rs:6005-6012, verbatim)**:

```rust
for r in &host_created {
    writeln!(
        out,
        "            insert{}(inst) {{ return _ht_{}.insert(inst); }},",
        r.ts_class, r.slug
    )?;
}
```

**Proposed text (design default — dual-insert with sanity-guard)**:

```rust
for r in &host_created {
    // Phase C C8-runtime-fixup-11 — insertT must populate BOTH the
    // JS-instance table `_ht_<slug>` (consumed by _lift_{r.slug} + the
    // canonical `[resource-drop]<T>` accessor) AND the cross-scope-
    // registered resource table `_rt_<slug>` (consumed by the bridge
    // pump's `_translateHandle`). Both tables start empty (slot 0
    // reserved), so first insertion returns 1 in each. Under the
    // shared-scope wac-plug pattern, the two handles ALWAYS match
    // because allocation is single-threaded per instantiate. A defense-
    // in-depth throw fires if they diverge (future subsystem freeing
    // one table but not the other). See design
    // docs/design-async-phase-c8-runtime-fixup-11.md §5 Touch-point A.
    writeln!(
        out,
        "            insert{}(inst) {{\n\
        \x20               const _hh = _ht_{}.insert(inst);\n\
        \x20               const _rh = _rscTableCreateOwn(_rt_{}, _hh);\n\
        \x20               if (_hh !== _rh) throw new Error(\"_hostResources.insert{}: table drift — _ht_={{\" + _hh + \"}} _rt_={{\" + _rh + \"}}\");\n\
        \x20               return _hh;\n\
        \x20           }},",
        r.ts_class, r.slug, r.slug, r.ts_class
    )?;
}
```

**Emitted JS output (fixture 49-runtime `:2437` — projected)**:

```javascript
insertT(inst) {
    const _hh = _ht_root_iface_host__T.insert(inst);
    const _rh = _rscTableCreateOwn(_rt_root_iface_host__T, _hh);
    if (_hh !== _rh) throw new Error("_hostResources.insertT: table drift — _ht_=" + _hh + " _rt_=" + _rh);
    return _hh;
},
```

**Design rationale — why `_rscTableCreateOwn(_rt_, _hh)` with `_hh` as rep**: The `_rt_` table stores `{rep, owned}` entries. `rep` is what `_lookupRep` / `_rscTableGet` return. Using `_hh` (the `_ht_` handle) as rep means: when `_translateHandle` scans the `_rt_` table and finds slot 1, its entry has `rep = 1` — matching the guest's handle number. Since srcTable === dstTable under this fixture's topology, `_translateHandle` returns `handle` unchanged (fast-path at `:592-594`). No re-mint happens; the handle stays 1 across the bridge.

**Alternative (Q1 in §10)**: fall back to widening `_translateHandle` to also scan `_ht_` tables. Rejected: cross-cuts pump/lift/method surface (`_translateHandle` is invoked from many arms); widens the scope of fixup-11 beyond insertT. Also `_ht_` tables have no scopeIndex or rep field, so the scan semantics differ. Keep the fix localised to insertT.

**Dependencies**: `_rscTableCreateOwn` — present at `src/marshal.rs:299`; `_rt_<slug>` — emitted at `src/emit/transpile.rs:5401` per Phase 2f resource-table emission (fixture 49 already emits both `_rt_` and `_ht_`).

**Precondition check**: This widening is safe ONLY when `_rt_<slug>` exists in the emitted `.mjs`. `_rt_` is emitted by Phase 2f (`fn emit_resource_tables`) for every imported resource — fixture 30 (host-resource sync) actually does NOT emit `_rt_local_demo_logger__session` (single-scope, no cross-scope machinery). VERIFY at implement-time: grep the affected 3 fixtures for `_rt_<slug>` matching the `_ht_<slug>` from the insertT block. If any fixture emits `_ht_` without `_rt_`, the widening throws a `ReferenceError` at load. See §10 Q2 for the recovery plan.

### Touch-point B — no JS_RUNTIME changes

**Kind**: N/A. Zero-line delta in `src/marshal.rs`.

**Rationale**: All existing runtime helpers are correct-as-is. `_translateHandle`, `_copyListOfHandleStringTuple`, `_liftListOfHandleStringTuple`, `_bridgeEndpoint`, `_liftFuture` — all landed in prior arcs (fixup-{1..10} + dual-table-migration). Fixup-11 is a PURE emit-side fix.

### Touch-point C — round-trip driver `tests/roundtrip/run-composed-async-list-handle-string.mjs` (NEW)

**Kind**: New Node driver file.

**Approximate line-count delta**: +130 lines (mirrors `run-composed-async-string.mjs` at 102 + tuple-shape assertions + insertT pre-call + fallback-counter guard).

**Sketch**:

```javascript
// Node driver for the C8-runtime-fixup-11 list<tuple<own<T>, string>>
// round-trip harness. Imports the emitted .mjs bindings for fixture
// 49-composed-async-list-handle-string-runtime, pre-inserts a host
// `T` resource via `_hostResources.insertT({})` (populating BOTH _ht_
// AND _rt_ tables per fixup-11 Touch-point A), invokes the exported
// async `do-work()`, awaits the returned Promise<Promise<Array<
// [handle:number, string]>>>, and asserts the round-tripped shape.
//
// Success sentinel:  ROUNDTRIP_OK [[1,"hi"]]
// Failure sentinels: ROUNDTRIP_FAIL <reason>
//
// See docs/design-async-phase-c8-runtime-fixup-11.md §5 Touch-point C
// + §8 fixture activation plan + §12 acceptance.

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-list-handle-string.mjs <emitted-mjs>");
    process.exit(2);
}

process.on("unhandledRejection", (reason) => {
    console.error(`ROUNDTRIP_FAIL unhandled rejection: ${reason?.stack ?? reason}`);
    process.exit(3);
});

function withTimeout(promise, ms, label) {
    let timer;
    const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`timeout after ${ms}ms: ${label}`)), ms);
    });
    return Promise.race([
        Promise.resolve(promise).finally(() => clearTimeout(timer)),
        timeout,
    ]);
}

try {
    const mod = await import(pathToFileURL(mjsPath).href);
    if (typeof mod.instantiate !== "function") {
        console.error("ROUNDTRIP_FAIL emitted mjs did not export `instantiate`");
        process.exit(4);
    }

    const exports = await withTimeout(mod.instantiate({}), 5000, "instantiate");

    // Guardrail: prove the two schedulers actually have distinct memories.
    const inst0 = exports._instances?.[0];
    const inst4 = exports._instances?.[4];  // c1 primary in fixture 49
    if (!inst0 || !inst4) {
        console.error(`ROUNDTRIP_FAIL _instances[0]/[4] not present on exports`);
        process.exit(5);
    }
    if (inst0.memory === inst4.memory) {
        console.error("ROUNDTRIP_FAIL producer + consumer share one WebAssembly.Memory");
        process.exit(6);
    }

    if (!exports._hostResources || typeof exports._hostResources.insertT !== "function") {
        console.error(`ROUNDTRIP_FAIL exports._hostResources.insertT not a function`);
        process.exit(7);
    }
    // Fixup-11 load-bearing pre-call: allocates handle 1 in BOTH _ht_
    // AND _rt_ tables (dual-insert). The guest hardcodes handle=1 in
    // its list body; without this insertT the bridge pump's
    // _translateHandle throws on the first cross-mint.
    const HOST_T = { name: "host-T-instance-for-fixup-11" };
    const insertedHandle = exports._hostResources.insertT(HOST_T);
    if (insertedHandle !== 1) {
        console.error(`ROUNDTRIP_FAIL expected insertT to return 1 (first insert), got ${insertedHandle}`);
        process.exit(8);
    }

    if (typeof exports["do-work"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["do-work"] not a function`);
        process.exit(9);
    }

    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(Promise.resolve(outer), 5000, "future<list<tuple<own<T>, string>>> resolve");

    // Shape assertions — the lifted payload is Array<[handleNumber, string]>.
    if (!Array.isArray(value)) {
        console.error(`ROUNDTRIP_FAIL expected Array, got ${typeof value}: ${JSON.stringify(value)}`);
        process.exit(10);
    }
    if (value.length !== 1) {
        console.error(`ROUNDTRIP_FAIL expected 1 element, got ${value.length}`);
        process.exit(11);
    }
    const [h, s] = value[0];
    if (h !== 1 || s !== "hi") {
        console.error(`ROUNDTRIP_FAIL expected [[1,"hi"]], got ${JSON.stringify(value)}`);
        process.exit(12);
    }

    // Q4 gate — the un-thrown deserialize path is what fixup-9 landed;
    // fixup-11 keeps that path load-bearing here.
    if (!globalThis.__liftFutureFallbackCount || globalThis.__liftFutureFallbackCount === 0) {
        console.error("ROUNDTRIP_FAIL fallback path never fired");
        process.exit(13);
    }

    console.log(`ROUNDTRIP_OK ${JSON.stringify(value)}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
```

### Touch-point D — round-trip test entry `tests/roundtrip.rs:~665` (NEW, appended at file end)

**Kind**: New `#[test]` function in `tests/roundtrip.rs`.

**Approximate line-count delta**: +75 lines (mirrors `composed_async_string_round_trip` at `:509-579`).

**Sketch**:

```rust
// Phase C C8-runtime-fixup-11 — end-to-end round-trip harness for the
// FIRST fixture that exercises the bridge-pump list-of-handle-tuple
// cross-mint path over a `list<tuple<own<T>, string>>` payload. Pre-
// inserts a host T resource via `_hostResources.insertT({})` (populating
// BOTH _ht_ AND _rt_ tables per fixup-11 Touch-point A), invokes
// `do-work()`, and asserts the lifted `[[1,"hi"]]` shape.
//
// See docs/design-async-phase-c8-runtime-fixup-11.md §12 acceptance.
#[test]
fn composed_async_list_handle_string_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => { eprintln!("skip: no `node` on PATH"); return; }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/49-composed-async-list-handle-string-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!("skip: fixture 49-composed-async-list-handle-string-runtime .wasm missing at {}", wasm_path.display());
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 49-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 49-runtime");

    // Layout-independent guardrails.
    assert!(js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 49-runtime must contain _bridgeEndpoint call site");
    assert!(js.contains("deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,"),
        "emitted 49-runtime must carry the LOHST deserialize arm");
    assert!(js.contains("_rscTableCreateOwn(_rt_root_iface_host__T,"),
        "emitted 49-runtime must carry the fixup-11 dual-insert insertT body");
    assert!(js.matches("_schedulers.set(_instances[").count() >= 2,
        "emitted bindings must register at least 2 per-instance schedulers");

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-fixup-11-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("49-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir().join("tests/roundtrip/run-composed-async-list-handle-string.mjs");
    if !driver.exists() { eprintln!("skip: driver script missing at {}", driver.display()); return; }

    let out = Command::new(&node).arg(&driver).arg(&mjs).output().expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(),
        "C8-runtime-fixup-11 round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code());
    assert!(stdout.contains(r#"ROUNDTRIP_OK [[1,"hi"]]"#),
        r#"expected `ROUNDTRIP_OK [[1,"hi"]]` sentinel: stdout={stdout}, stderr={stderr}"#);
}
```

### Touch-point E — Layer-1 witness block in `src/emit/mod.rs:~5050` (immediately after `p3_c8_runtime_fixup_10_predecessor_arcs_hold` at `:4974-5050`, before batch 20 dual-table witnesses at `:5066`)

**Kind**: New Layer-1 test group.

**Approximate line-count delta**: +100 lines (5-7 witnesses; smaller than fixup-9/10 since fixup-11 has ONE emit-arm widening + NO JS_RUNTIME delta).

Details in §7.

## §6. Risk table

### G-series (WL-B interaction)

- **G1**: Does widening the `insertT` accessor body trip WL-B lints? **NO** — WL-B lints anchor on cross-scope trampoline shapes (`_bridgeEndpoint(_schedulers,` prefix + `taskReturn(_bridged);` follow-up), none of which reference `_hostResources` / `insertT`.
- **G2**: Does the fixup-8 elemDesc `deserialize` fallback sentinel still hold? **YES** — fixup-11 doesn't touch `element_descriptor_pair_for_prim`.
- **G3**: Does dual-insertion trip existing `insertT` witnesses? **Verify at implement-time**: `rg 'insertT' tests/ src/` includes `tests/transpile.rs:224-228` (`_hostResources.insertSession` witness for fixture 30). Fixture 30 does NOT emit `_rt_local_demo_logger__session` (single-scope, no cross-scope pump — Phase 2f gates `_rt_` emission on cross-scope needs). If the widened body references `_rt_...` unconditionally, fixture 30's emitted body would say `_rscTableCreateOwn(_rt_local_demo_logger__session, ...)` where that symbol is undefined → ReferenceError at load. **§10 Q2 covers**: gate the dual-insert on `_rt_<slug>` being emitted OR fall back to `_ht_`-only when `_rt_` is absent.

### F-series (fixture parity + snapshot delta — batch-9 corollary applied per `[[snapshot-delta-projection-flaw]]`)

- **F1 (fixture reach)**: 3 fixtures pick up the widened `insertT` body: 49-runtime, 49-async (no runtime), 4A-sync. Per-fixture per-file line delta: +4 lines/site (5-line body vs 1-line body). 1 site per fixture × 3 fixtures = 3 site edits = **~12 lines net** across snapshots.
- **F2 (JS_RUNTIME zero-delta)**: NO change to `src/marshal.rs`. **Zero fixtures rebless for JS_RUNTIME reasons** — this is the SMALLEST snapshot arc in the fixup-{1..11} cascade. Distinct from fixup-{9,10}'s 51-file JS_RUNTIME widening and dual-table-migration's 50-file scheduler-side rewrite.
- **F3 (guard-rail — witnesses for `insertT` count)**: `rg 'insertT' tests/transpile.rs` includes at least one shape witness expecting `insertSession(inst) { return _ht_local_demo_logger__session.insert(inst); }` at `tests/transpile.rs:224-228`. Fixture 30 does NOT emit `_rt_`, so if the emit is gated on `_rt_<slug>` presence (§10 Q2), fixture 30's snapshot is unchanged. LAYERED WITNESS MAY NEED LOOSENING per fixup-8/9 loosening precedent — verify at implement time.
- **F4 (per-fixture rebless verification)**: 3 fixtures rebless. Total: ~12 lines net snapshot insertion. Confidence: file count HIGH (grep-verified); per-file line delta HIGH (widening body is bounded; no comment-banner instrumentation).
- **F5 (sync fixtures byte-identical)**: FALSE for fixture 4A (sync fixture with `insertT` — picks up the change). TRUE for every other sync fixture (no `_hostResources` emission).

### B-series (batch-9 fallback-path activation probe applied at design time)

- **B1 (missing helpers)**: Widened insertT body needs `_rscTableCreateOwn` — present at `src/marshal.rs:299`. Requires `_rt_<slug>` to be emitted BEFORE the `_hostResources` block. In the current emit ordering, `_rt_` is emitted around `:2233` and `_hostResources` at `:2435` — safe.
- **B2 (ambiguity in handle numbering)**: If `_ht_.insert(inst)` returns H1 and `_rscTableCreateOwn(_rt_, ...)` returns H2, and H1 ≠ H2, the driver's later `_translateHandle` and `_lift_anon2` see different numbers. Defense-in-depth throw at design catches this at first divergence. **LOW RISK in practice**: both tables start empty (slot 0 reserved), and insertion is single-threaded per instantiate — first insert always returns 1 in each. If ever a subsystem removes from one but not the other, the drift-throw fires on the NEXT insert.
- **B3 (aliasing gaps)**: `_hostResources.insertT` is scope-index 0 (`_rt_root_iface_host__T = _makeResourceTable(0)`). Under fixture 49's topology, both schedulers have `scopeIndex = 0` (opts.scopeIndex ?? 0 default). Handle 1 in `_rt_[0]` is visible from any scope via HANDLE_TABLES[0]. No aliasing concern.
- **B4 (batch-9 sub-lesson #2 — fallback-path activation probe)**: This IS the first activation of `_copyListOfHandleStringTuple`'s `_translateHandle` invocation against a REAL guest-emitted handle. Under fixup-9, the LOHST arm's `deserialize` was the first activation of `_liftListOfHandleStringTuple`'s `_translateHandle` — but the LIFT-side path went through the `srcTable === dstTable` fast return (single-scope). Fixup-11 is the FIRST time the COPY-side `_translateHandle` fires (bridge pump copyCross), which reads the source table's slots proactively. **NEW ACTIVATION**: `_rt_root_iface_host__T.slots[1]` — must not be null.
- **B5 (drift-throw catches subsequent divergence)**: If future insertion patterns free from `_ht_` (e.g. `[resource-drop]T` at `:2287` calls `_ht_.remove`) without freeing from `_rt_`, the drift-throw fires. Design decision: `[resource-drop]T` MUST also symmetrically drop from `_rt_` — currently at `src/emit/transpile.rs` under Phase 2f. **§10 Q3 covers**: symmetric drop widening OR accept the drift-throw's fail-loud discipline.

### C-series (arm-body soundness)

- **C1**: What if `_rt_<slug>` is not emitted for a given host-created resource (e.g. sync-only single-scope fixture 30)? Widened body emits `_rscTableCreateOwn(_rt_..., ...)` referring to an undefined symbol → ReferenceError at load. **§10 Q2 covers**: gate the widening on Phase 2f emitting `_rt_`; fall back to `_ht_`-only when absent. Preferred: probe at emit time via the resource's cross-scope-usage flag.
- **C2**: What if a driver calls `insertT` multiple times? Each call: `_ht_.insert` returns i, `_rscTableCreateOwn(_rt_, i)` returns i (matches). Drift check passes. Both tables grow in lockstep. Safe.
- **C3**: What if `[resource-drop]T` fires from the guest? Current emit at `:2287` calls `_ht_.remove(handle)` only. `_rt_.slots[handle]` stays populated with `{rep: handle, owned: true}`. NEXT `insertT(inst)` will get handle 2 from `_ht_.insert` (slot 1 was removed) but `_rscTableCreateOwn(_rt_, 2)` gets handle 3 (from _rt_.slots.push). DRIFT → throws. **In-scope for fixup-11 if the temp-harness probe triggers a drop**; otherwise deferred to a follow-up. Fixup-11's driver does NOT exercise drop; the guest fixture holds handle 1 until the pump completes. **LOW RISK for the target fixture.**

### D-series (JS_RUNTIME propagation)

- **D1 (fixture-count reach)**: 0 fixtures rebless for JS_RUNTIME reasons — fixup-11 is a PURE emit-side arc. Distinct from every prior fixup arc.
- **D2 (per-file line delta)**: Only the 3 fixtures with `insertT` rebless, and each picks up a ~4-line net widening in their `_hostResources` accessor body. Total: **~12 lines net across 3 files**.

## §7. Test plan

### Layer 1 (`cargo test --lib`) — new fixup-11 tests in `src/emit/mod.rs`

Insert after `p3_c8_runtime_fixup_10_predecessor_arcs_hold` (line ~5050 at baseline `7bb7bac`).

1. **`p3_c8_runtime_fixup_11_insertT_emits_dual_insertion`** — Layer-1 emitter-source test. Locks: `src/emit/transpile.rs` contains `_rscTableCreateOwn(_rt_` inside a block also containing `_ht_` AND `.insert(inst)`. Refutes: reversion to single-table insertion.

2. **`p3_c8_runtime_fixup_11_insertT_emits_dual_insertion_js`** — Layer-1 emitter-source test. Locks: `src/emit/js.rs` contains the same shape (parallel Consumer-side emit).

3. **`p3_c8_runtime_fixup_11_snapshot_insertT_body`** — Layer-1 snapshot-shape lint on `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs`, `tests/expected/49-composed-async-list-handle-string/root.mjs`, `tests/expected/4A-composed-list-handle-string-sync/root.mjs`. Assert each contains the `_rscTableCreateOwn(_rt_root_iface_host__T, _hh);` line. Refutes: partial-widening or transpile-vs-js emit divergence.

4. **`p3_c8_runtime_fixup_11_roundtrip_driver_present`** — Filesystem existence test on `tests/roundtrip/run-composed-async-list-handle-string.mjs`. Refutes: accidental deletion.

5. **`p3_c8_runtime_fixup_11_marshal_helpers_intact`** — Layer-1 marshal-source test. Assert `crate::marshal::JS_RUNTIME` still contains `function _rscTableCreateOwn(t, rep)` AND `function _translateHandle(srcScopeIndex, dstScopeIndex, handle, borrowOverride)` (both pre-existing; fixup-11 depends on them). Refutes: unrelated regression while landing.

6. **`p3_c8_runtime_fixup_11_snapshot_45_family_untouched`** — Snapshot-shape guardrail. Assert fixtures 45-composed-async and 45-runtime do NOT contain `_hostResources` (no host-created resource; verifies fixup-11 doesn't leak into unrelated fixtures).

7. **`p3_c8_runtime_fixup_11_predecessor_arcs_hold`** — Extends the widening pattern from fixup-{1..10} + dual-table. Re-asserts every fixup-{1..10} witness + adds fixup-11 sentinels (`_rscTableCreateOwn(_rt_` in transpile.rs, `_rscTableCreateOwn(_rt_` in js.rs, the widened body's `if (_hh !== _rh)` guard).

### Layer 2 (`cargo test --test roundtrip`) — NEW round-trip

- **`composed_async_list_handle_string_round_trip`** at `tests/roundtrip.rs:~665`. See Touch-point D. Fixup-11 adds ONE round-trip; total goes from 5 passing (scalar, record-pod, record-12, string-fixup9, error-context-4A) to 6.

**Expected sentinel**: `ROUNDTRIP_OK [[1,"hi"]]`.

### Layer 3 (widening-lint witness — OPTIONAL)

- Fixup-9's `__liftFutureFallbackCount` at `src/marshal.rs:218` fires on fixup-11's round-trip. Driver asserts count > 0 at exit-code 13. NO NEW COUNTER — reuse the pre-existing fixup-9 counter.

### `--features asyncify` cold-build cost mitigation

Same pre-warm strategy as fixup-9/10: Step 0 of implement runs `cargo build --features asyncify --test roundtrip --release` in the background before code edits. Fixup-11 asyncify parity: no NEW asyncify-scoped tests; the fixup-9 String round-trip continues to pass unperturbed.

## §8. Fixture activation plan

### Fixture 49-composed-async-list-handle-string-runtime — the target

- **First activation of `_copyListOfHandleStringTuple`'s `_translateHandle` invocation against a REAL guest-emitted handle**.
- **First activation of `_ht_/`_rt_` dual-populated resource path**.
- **Reuses fixup-9's `_liftListOfHandleStringTuple` deserialize arm** (bridged-endpoint fallback path — Q4 counter fires).

### Verification path

- **Snapshot-shape witnesses**: land Layer-1 tests 1-6 above.
- **Round-trip driver + test**: Layer-2 test 7 shells out to the Node driver, asserts `ROUNDTRIP_OK [[1,"hi"]]`.

### Temp-harness probe (implement-time, NOT committed — BRANCH-C.temp-harness from fixup-10 §8)

If the LANDED driver surfaces a defect not anticipated in §6, the implement author authors `/tmp/fixup11-probe.mjs` with additional instrumentation (dumping HANDLE_TABLES contents, watching pump IIFE progress, etc.). Delete post-verification.

## §9. Cascade projection (batch-9 rule — speculative defects primed for implement to probe)

**Speculative defect #24 — DESIGN-TIME CONFIRMED (§4 trace)**: `_hostResources.insertT` under-populates handle tables — inserts into `_ht_` but not `_rt_`. Pump's `_translateHandle` throws. Landing target of fixup-11.

**Speculative defect #25 — potential**: If a driver calls `insertT` multiple times AND the guest calls `[resource-drop]T` between them, `_ht_` and `_rt_` handle numbers drift. Drift-throw fires on the NEXT insertT. Defense-in-depth mitigation lands in-arc; symmetric drop lands only if the temp-harness probe fires the drift. Otherwise: DEFER to fixup-12 / a dedicated resource-lifecycle arc.

**Speculative defect #26 — potential**: Fixture 30 (host-resource with `[constructor]session`) emits `_hostResources.insertSession` but does NOT emit `_rt_local_demo_logger__session` — single-scope, no Phase 2f cross-scope registration. Widening the emit unconditionally would emit `_rscTableCreateOwn(_rt_local_demo_logger__session, ...)` referencing an undefined symbol → ReferenceError. **In-scope**: gate the widening on Phase 2f emission of `_rt_<slug>`. See §10 Q2.

## §9.5. Live-bug findings (flagged during scout, in-scope for implement to fix)

**Finding-1 (design-time discovery, HIGH confidence — LANDING TARGET)**: `_hostResources.insertT` at `src/emit/transpile.rs:6008` (and `src/emit/js.rs:1210`) inserts only into `_ht_<slug>`. The cross-scope pump's `_translateHandle` at `src/marshal.rs:554` reads from `HANDLE_TABLES[scopeIdx]` = `_rt_<slug>`. Handle numbers written by the guest (fixture 49 hardcodes 1) never resolve in the pump. **Severity: HIGH under real Node execution**; **Severity: NONE under `cargo test --lib`** (no snapshot fixture exercises pump execution). Disposition: **IN-ARC FIX** — this is the primary fixup-11 landing target.

**Finding-2 (design-time discovery, MEDIUM confidence — DEFERRABLE)**: The `_rt_<slug>` emission at Phase 2f is unconditional (registered in HANDLE_TABLES[0] regardless of use). For fixtures where cross-scope machinery never fires (fixture 30, other constructor-carrying resources), `_rt_` is dead code. Fixup-11 does NOT clean this up (it's beyond scope). Disposition: **DEFER**. Potential future arc: gate `_rt_` emission on cross-scope-usage flag; would reduce snapshot bytes for sync-only fixtures.

**Finding-3 (design-time discovery, LOW confidence — DEFERRABLE)**: `[resource-drop]T` at `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:2287` calls `_ht_.remove(handle)` only. After fixup-11 lands the dual-insertion, `_rt_.slots[handle]` retains the freed entry — memory-leak on `_rt_` side. Not a functional bug under fixup-11's target fixture (guest never drops). Disposition: **DEFER** to a dedicated resource-lifecycle arc. If fixup-11's temp-harness probe surfaces the drift-throw, escalate in-arc.

## §10. Open questions (5-8 that unlock implement)

1. **Q1 — Widen `insertT` OR widen `_translateHandle`?** Two design paths for closing the table-split: (A) `insertT` dual-populates both tables; (B) `_translateHandle` (or `_copyListOfHandleStringTuple`) falls back to scan `_ht_` tables when `_rt_` misses. **DEFAULT: (A) — widen `insertT`**. Rationale: localised change (1 emit site × 2 files), matches WIT semantics (host insertion should register everywhere the runtime tracks the resource), no cross-cutting churn. (B) would need a bidirectional `_ht_` ↔ `_rt_` scan discipline that widens every cross-scope helper.

2. **Q2 — Conditional emit or unconditional?** Fixture 30 emits `_ht_local_demo_logger__session` but no `_rt_`. Widened body referencing `_rt_<slug>` unconditionally → ReferenceError at load. **DEFAULT: Conditional** — probe at emit time (`ctx.resources.iter().any(|r| r.slug == slug && r.needs_cross_scope)`, or equivalent via the same `_rt_` emission gate used by Phase 2f at `src/emit/transpile.rs:5401`). Fall back to `_ht_`-only body for resources where `_rt_` is absent. **Implement-time verification**: `rg -l '_rt_root_iface_host__T' tests/expected/` matches the same 3 fixtures as `_hostResources.insertT`; `rg -l '_rt_local_demo_logger__session' tests/expected/` returns 0 files. Confirms fixture 30 escapes the widening.

3. **Q3 — Symmetric `[resource-drop]T` widening?** Currently `[resource-drop]T` removes from `_ht_` only. After fixup-11 lands dual-insert, drop paths desync tables. **DEFAULT: DEFER** — fixup-11's target fixture never invokes drop; drift-throw catches the case at next insert. Follow-up arc handles the drop widening if temp-harness surfaces it or if any fixture exercises drop.

4. **Q4 — Should `_liftListOfHandleStringTuple` return `[jsInstance, string]` or `[handleNumber, string]`?** Currently returns numeric handles (`_translateHandle` output). Driver asserts `[1, "hi"]`. Widening to return `[_ht_...get(handle), "hi"]` = `[HOST_T, "hi"]` gives caller direct JS instance access. **DEFAULT: KEEP handleNumber return** — matches fixup-9's landed shape; changing it would rebless fixture 49-async as well and touch the fixup-9 witness assertion. Driver-side `exports._ht_root_iface_host__T?.get(handle)` accessor is available if callers need instance; but exposing `_ht_` publicly is scope-creep. Revisit in a dedicated `own<T>-lift-instance-resolution` arc.

5. **Q5 — Round-trip driver assertion shape**: assert `[[1, "hi"]]` (positional array-of-arrays) OR `[{handle: 1, str: "hi"}]` (object shape)? Fixup-9's `_liftListOfHandleStringTuple` returns `[[handleVal, string]]` (positional). **DEFAULT: positional `[[1, "hi"]]`** — matches the landed lift shape; driver's `stdout.contains(r#"ROUNDTRIP_OK [[1,\"hi\"]]"#)` sentinel matches trivially.

6. **Q6 — Snapshot delta projection**: **DEFAULT: 3 files, ~12 lines net snapshot insertion** (very small compared to fixup-9/10's 50+ files). Confidence: HIGH (file count + line delta both grep-verified). Per `[[snapshot-delta-projection-flaw]]` rule #4, log actual vs projection in implement commit body.

7. **Q7 — Piggyback consolidation (`_hostResources` emit factor)?** `src/emit/transpile.rs:5994-6015` and `src/emit/js.rs:1189-1217` emit near-identical blocks. Fixup-11's widening lands the SAME expansion in both. Consolidation via a shared `fn emit_host_resources_block(ctx, out)` helper is feasible. **DEFAULT: DEFER** — 22 lines of duplication is a low-value refactor target; fixup-11 scope is already 4 touch-points. Follow-up: `C8-consolidate-host-resources-emit` arc.

8. **Q8 — Should fixup-11 also add a permanent JS_RUNTIME counter for `_translateHandle` cross-mint activation?** Symmetric with fixup-9's `__liftFutureFallbackCount`. **DEFAULT: NO** — the fixup-9 counter already fires on any `_liftFuture` bridged-endpoint fallback (which is upstream of the pump's copy). Adding a `__crossScopeTranslateCount` counter is speculative until a fixture actually exercises multiple cross-mint paths. Defer to a dedicated observability arc.

## §11. Snapshot delta projection (batch-9 corollary applied; `[[snapshot-delta-projection-flaw]]` cited)

**Corrected sizing method per `[[snapshot-delta-projection-flaw]]`**:

- **Fixture reach (HIGH confidence)**: 3 fixtures pick up the widened `insertT` body: `49-composed-async-list-handle-string-runtime/root.mjs`, `49-composed-async-list-handle-string/root.mjs`, `4A-composed-list-handle-string-sync/root.mjs`. Grep-verified: `grep -l 'insertT' tests/expected/*/root.mjs` = 3.

- **Per-file line delta (HIGH confidence)**: 5-line body (dual-insert + drift-guard + return) replaces 1-line body. Net: +4 lines per site × 1 site per fixture = **+4 lines/fixture** × 3 fixtures = **+12 lines net snapshot insertion**. Applying `[[snapshot-delta-projection-flaw]]`'s 2.5x ceiling multiplier → ~30 lines/site worst-case, but the widening is bounded (no comment banner emission — the design puts commentary in Rust source, not JS output).

- **JS_RUNTIME zero-delta**: No `src/marshal.rs` edit. 0 files rebless for JS_RUNTIME reasons — sharpest contrast with the fixup-{9,10} pattern of 51-file widening.

- **Total projected snapshot rebless**: **3 files, ~12 lines net snapshot insertion**. Confidence: HIGH both dimensions. This is the SMALLEST snapshot delta of any fixup-{1..11} arc.

- **Post-implement verification (per `[[snapshot-delta-projection-flaw]]` rule #4)**: implement commit body MUST log actual vs projection.  Command: `git diff main..HEAD -- tests/expected/ --stat | tail -1`.

- **Cite in commit body**: reference `[[snapshot-delta-projection-flaw]]` explicitly per the memory's rule #4.

- **`[[batch-9-scope-drift-latent-defect-cascade]]` cross-application (sub-lesson #3)**: In-arc fixes are correct-by-design; new topology gates a new arc. Fixup-11 adds one new topology (dual-insert insertT) — atomicity discipline holds.

## §12. Acceptance

Every fixup-11 fence is landing-gate:

1. **BRANCH-A landing acceptance**:
   - `tests/expected/49-composed-async-list-handle-string-runtime/root.mjs:~2437-2441` emits the 5-line dual-insert body (insertT).
   - `tests/expected/49-composed-async-list-handle-string/root.mjs:~2379-2383` emits the same.
   - `tests/expected/4A-composed-list-handle-string-sync/root.mjs:~816-820` emits the same.
   - `tests/roundtrip/run-composed-async-list-handle-string.mjs` present and executable.
   - `tests/roundtrip.rs` contains `fn composed_async_list_handle_string_round_trip()`.
   - `cargo test --test roundtrip composed_async_list_handle_string_round_trip 2>&1 | rg 'test result: ok\. 1 passed'`.
   - Driver stdout contains `ROUNDTRIP_OK [[1,"hi"]]`.
   - `__liftFutureFallbackCount` fires ≥1 during the round-trip (asserted by driver exit-code 13).

2. **Cascade-hold acceptance**:
   - `cargo test --lib p3_c8_runtime_fixup_1_ p3_c8_runtime_fixup_2_ ... p3_c8_runtime_fixup_10_ p3_c8_runtime_fixup_11_ p3_dual_table_migration_ 2>&1 | rg 'test result: ok\.'` count matches or exceeds pre-arc baseline.
   - Every prior fixup witness continues to pass (`p3_c8_runtime_fixup_11_predecessor_arcs_hold`).

3. **Snapshot rebless acceptance**:
   - `git diff main..HEAD -- tests/expected/ --stat | tail -1` shows ~3 files changed, ~12 lines net insertion.

4. **Round-trip suite growth**:
   - `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. [0-9]+ passed'` shows count ≥ 6 passing (5 pre-arc + 1 new).

5. **Fixup-{9,10} + dual-table invariant acceptance**:
   - `_liftString`, `_liftListOfHandleStringTuple`, `_liftListOfErrorContext`, unified `_errCtxTable` bodies unchanged.
   - `composed_async_string_round_trip`, `error_context_runtime_message_fidelity` still pass.

6. **Backward-compat acceptance**:
   - Fixture 30 (`host-resource` with constructor) snapshot UNCHANGED. Verify `git diff main..HEAD -- tests/expected/30-host-resource/w.mjs` empty.

## §13. Piggyback / atomicity discipline

Land BRANCH-A (dual-insert emit) + BRANCH-D1 (predecessor-arcs-hold chain) + BRANCH-D2 (snapshot-shape lint witnesses) atomically per commit series. If BRANCH-D3 (temp-harness surfaced defect) fires, fix in-arc under cascade-shakeout discipline PROVIDED the fix is bounded (< 20 lines); else defer to fixup-12.

Q3 (symmetric drop widening) DEFER unless temp-harness triggers drift. Q7 (host-resources emit consolidation) DEFER. Q8 (translate-handle counter) DEFER.

## §14. Reference cross-links

- `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` — the deferred WAT header rationale that motivates this arc (quoted verbatim in §1).
- `docs/design-async-phase-c8-runtime-fixup-10.md` — immediate predecessor arc (ErrorContext + LOEC deserialize shape-lock; deferred fixture-49-runtime to fixup-11 per §2 explicit deferral).
- `docs/design-async-phase-c-dual-table-migration.md` — batch 20 landing (merge `8237adb`). Fixup-11's baseline sits post-migration; `_errCtxTable` now unified in JS_RUNTIME (line 131), NO fixture-49 interaction (`_errCtxTable` and `_ht_root_iface_host__T` are independent tables).
- `docs/design-async-phase-c8-runtime-fixup-9.md` — pattern precedent (String + LOHST deserialize helpers + Q4 fallback counter). Fixup-11 REUSES the Q4 counter as its own liveness gate (no new counter added).
- `docs/design-async-phase-c8-runtime-fixup-8.md` — bridged-endpoint fallback origin (`_liftFuture` at `src/marshal.rs:165-231`).
- `tests/roundtrip/run-composed-async-string.mjs` — fixup-9 batch-16 driver pattern that fixup-11's driver mirrors (add: insertT pre-call, tuple-shape assertions).
- `tests/roundtrip/run-error-context-runtime.mjs` — batch-20 batch-fresh driver pattern; assertion style + skip-cleanly discipline that fixup-11's driver mirrors.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` — batch-9 fallback-path activation probe rule applied at §5.B-series and §8. Fixup-11's new activation (cross-scope pump `_translateHandle` on real handle) is design-analyzed here and executed at implement-time via the round-trip driver.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/snapshot-delta-projection-flaw.md` — corrected snapshot-delta projection method applied throughout §6.F-series, §10 Q6, and §11. Fixup-11 is the SMALLEST snapshot delta arc (3 files, ~12 lines) — a natural stress test for the projection method's accuracy on the low end.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-7-design-oversights.md` — batch-7 elemDesc field enumeration guarding applied at §6.G-series (WL-B non-interaction confirmed since fixup-11 leaves elemDesc factory alone).
- Landing merges providing baseline context:
  - `8237adb` — dual-table-migration merge (batch 20).
  - `5242eee` — fixup-10 implement merge (batch 18).
  - `991c3b7` — fixup-9 landing (batch 16).
  - `d290134` — fixture 49-runtime landing (batch 14 arc B).
