# Phase C — dual-table-migration (batch 19) — `_errCtxTable` / `_errCtxRefcountTable` consolidation + `_liftErrorContext` message-fidelity fix

Scout arc for batch 19 of the Phase-C runtime cascade. Successor in *finding* (not cascade) to `docs/design-async-phase-c8-runtime-fixup-10.md` §9.5 Live-bug findings. Baseline: `main` at `5242eee` (post fixup-10 landing + rebless). Branch: `scout/dual-table-migration`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/agent-acc5e25f7688fcd4a`. Implement arc (not this scout) spawns a fresh worktree.

This arc is EXPLICITLY out-of-cascade with the fixup-N chain — it is the "dedicated dual-table-migration arc" that fixup-10 §5 Touch-point B' + §8 BRANCH-D2 + §9.5 Finding-1 all deferred to. It is NOT `fixup-11`; fixup-11 (if it exists) targets whichever throw-stub arm surfaces next. This arc targets a *pre-existing architectural inconsistency* that fixup-10's shape-lock left unresolved.

## §1. Goal

**One-sentence statement.** Consolidate the two error-context handle tables — `_errCtxTable` (JS_RUNTIME, `src/marshal.rs:118`, refcount-less) and `_errCtxRefcountTable` (JS_P3_WAITABLES, `src/marshal.rs:1242`, refcounted) — so that `_liftErrorContext` (`src/marshal.rs:133-137`) resolves *every* live error-context handle to the producer-supplied instance and message rather than the current message-lossy `new ErrorContext("errctx#" + handle)` soft-fallback branch — addressing fixup-10 §9.5 **Finding-1 (MEDIUM)** and **Finding-2 (LOW)** in one atomic migration.

The comment at `src/marshal.rs:1238-1240` promised this migration under the label "C5a-b will migrate wrapper sites to this refcounted table" but C5a-b landed the *scheduler-side* wiring without touching the JS_RUNTIME wrapper sites, leaving the split live. Fixup-10's ErrorContext + ListOfErrorContext deserialize arms consume that split without repairing it — the two tables now carry overlapping but inconsistent state that a bridged error-context handle round-trips through with observable message loss.

## §2. Scope

**In-scope (grep-verified at baseline `5242eee`):**

1. **Table declarations** —
   - `const _errCtxTable = _makeHandleTable();` at `src/marshal.rs:118` (JS_RUNTIME).
   - `const _errCtxRefcountTable = _makeHandleTable();` at `src/marshal.rs:1242` (JS_P3_WAITABLES).

2. **Wrapper-side JS_RUNTIME helpers** consuming `_errCtxTable` —
   - `_liftErrorContext(handle)` at `src/marshal.rs:133-137` — reads `_errCtxTable.get(handle)`; on miss returns the message-lossy `new ErrorContext("errctx#" + handle)` (Finding-2 root cause).
   - `_lowerErrorContext(err)` at `src/marshal.rs:138-142` — inserts into `_errCtxTable`.

3. **Scheduler-side JS_P3_WAITABLES helpers** consuming `_errCtxRefcountTable` (all in class Scheduler body) —
   - `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at `:1252-1259` — cross-scope refcount bump.
   - `_copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc)` at `:1268-1276` — per-element delegate to `_bridgeErrorContext`.
   - `errorContextNew(msg)` at `:1926-1931`.
   - `errorContextDebugMessage(handle)` at `:1933-1936`.
   - `errorContextDrop(handle)` at `:1938-1943`.
   - `errorContextIncRef(handle)` at `:1946-1949`.
   - `errorContextFromValue(err)` at `:2263-2266` — thin wrapper that calls `errorContextNew`.
   - `errorContextNewFromMemory(msgPtr, msgLen)` at `:2516-2519` — thin wrapper.
   - `errorContextDebugMessageToMemory(handle, dstPtr)` at `:2522-…`.

4. **Cross-const emit-side references** in `src/emit/transpile.rs` —
   - Comment at `:6959-6964` documenting the *unresolved* dual-table probe as deferred to "a dedicated dual-table-migration arc" (this arc). The comment SHOULD be updated / removed as part of the acceptance criteria.
   - Comment at `:9230` referencing `_errCtxRefcountTable` (documentation-only; no code change required, but revisit under the naming choice — Q1).

5. **Layer-1 witnesses** in `src/emit/mod.rs` that assert on either table name — see §5.E for the exact witness enumeration.

6. **Snapshot fixtures** — every `.mjs` under `tests/expected/` that embeds either JS_RUNTIME or JS_P3_WAITABLES (see §8 activation matrix).

**Out-of-scope (explicit, so cascade drift does not creep):**

- Stream tables (`_streamTable`, `src/marshal.rs:117`) and future tables (`_futureTable`, `:116`) — they are `_makeHandleTable()` instances too, but neither has a "refcounted twin" living in JS_P3_WAITABLES. If the analysis surfaces that they *do* share this pattern (grep suggests they do NOT — `_streamTable` is single-scope by construction and `_futureTable` is the only future-side lookup), flag as a follow-up arc — do NOT expand scope in this arc.
- Non-error-context resource handles (`HANDLE_TABLES` / `_translateHandle`) — they follow a distinct scope-index / re-mint discipline. Untouched.
- `_liftFuture` / `_liftStream` soft-fallback branches at `src/marshal.rs:144-210` / `:216-220`. Distinct code paths; each has its own live-bug story. Not in-arc.
- Any fixture whose snapshot does not currently embed error-context surface (`rg -L ErrorContext tests/expected -g '*.mjs'` — 20 files). Per C6b fail-loud discipline.
- The scheduler-owned canon-ABI method surface (`errorContextNew` / `errorContextDebugMessage` / `errorContextDrop` / `errorContextIncRef`) is *renamed* only if Q1 resolves to a rename; the semantics (refcount discipline) do NOT change in this arc.

## §3. Anchors (baseline `5242eee` — grep-verified)

Every line-number in this section was re-verified against the baseline commit. Where the fixup-10 scout doc's anchor line has drifted, the drift delta is called out in the scout report.

**JS_RUNTIME const boundary:** `pub const JS_RUNTIME: &str = r#"…"#;` at `src/marshal.rs:7-619`. Every wrapper-body call site to `_liftErrorContext` / `_lowerErrorContext` sits inside this const and is embedded verbatim in every `.mjs` snapshot that carries a `_translateHandle` (51 fixtures at baseline).

**JS_P3_WAITABLES const boundary:** `pub const JS_P3_WAITABLES: &str = r#"…"#;` at `src/marshal.rs:1039-1301`. Every scheduler-side / bridge helper referencing `_errCtxRefcountTable` sits inside this const and is embedded verbatim in every `.mjs` that surfaces an async surface (18 fixtures at baseline).

**JS_P3_SCHEDULER const boundary:** `pub const JS_P3_SCHEDULER: &str = r#"…"#;` at `src/marshal.rs:1323-2582`. The scheduler-owned `errorContext*` methods live inside this const at `:1926-1949` + `:2263-2266` + `:2516-…`. This const is emitted in the SAME 18-fixture subset as JS_P3_WAITABLES (both gated on `async_surface_seen`).

### 3.1 `_errCtxTable` (JS_RUNTIME) — 5 anchors

```
src/marshal.rs:118 : const _errCtxTable = _makeHandleTable();
src/marshal.rs:135 :     try { return _errCtxTable.get(handle); }        # _liftErrorContext read
src/marshal.rs:141 :     return _errCtxTable.insert(e);                  # _lowerErrorContext write
src/marshal.rs:1017: /// The pre-existing `_futureTable` / `_streamTable` / `_errCtxTable`   # doc comment
src/marshal.rs:1238: // Distinct from _errCtxTable in JS_RUNTIME (which is refcount-less;    # C5a-b promise
```

### 3.2 `_errCtxRefcountTable` (JS_P3_WAITABLES + JS_P3_SCHEDULER) — 9 anchors

```
src/marshal.rs:1242: const _errCtxRefcountTable = _makeHandleTable();
src/marshal.rs:1246: // _errCtxRefcountTable so the dst peer can independently    # banner
src/marshal.rs:1249: // _errCtxRefcountTable is at module scope (single global   # banner
src/marshal.rs:1255:         const e = _errCtxRefcountTable.get(h);              # _bridgeErrorContext read
src/marshal.rs:1927:         return _errCtxRefcountTable.insert({                # errorContextNew write
src/marshal.rs:1934:         const e = _errCtxRefcountTable.get(handle);         # errorContextDebugMessage read
src/marshal.rs:1939:         const e = _errCtxRefcountTable.get(handle);         # errorContextDrop read
src/marshal.rs:1942:         if (e.refcount <= 0) _errCtxRefcountTable.remove(handle);  # errorContextDrop remove
src/marshal.rs:1947:         const e = _errCtxRefcountTable.get(handle);         # errorContextIncRef read
```

### 3.3 `_liftErrorContext` body + callers

**Body** (`src/marshal.rs:133-137`, VERBATIM):
```
function _liftErrorContext(handle) {
    if (handle === 0) return new ErrorContext("");
    try { return _errCtxTable.get(handle); }
    catch { return new ErrorContext("errctx#" + handle); }
}
```
The `catch` arm at `:136` is the message-lossy soft fallback (Finding-2).

**Callers within `src/marshal.rs`** (1 site):
- `:1297` — `out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));` inside `_liftListOfErrorContext` (fixup-10's new helper).

**Callers via `src/emit/js.rs`** (5 emit sites — each produces one `_liftErrorContext(…)` occurrence per matching WIT position):
- `:3090` — `Type::ErrorContext => (format!("_liftErrorContext({arr}[{cursor}])"), 1)` (result-flat cursor lift).
- `:3237` — same pattern (second cursor variant).
- `:3374` — `Type::ErrorContext => format!("_liftErrorContext({expr})")` (top-level bare lift).
- `:3407` — `Type::ErrorContext => format!("_liftErrorContext(_readU32({m}, {p}))")` (memory-lift).
- (Fixup-10 already added a sixth call from within `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6972` — the `_liftErrorContext(_readU32(m, ptr))` inside the ErrorContext arm's `deserialize` closure.)

### 3.4 The C5a-b latency-acknowledgement banner (verbatim)

`src/marshal.rs:1237-1241`:
```
// Error-context refcount slot: { message: string, refcount: i32 }.
// Distinct from _errCtxTable in JS_RUNTIME (which is refcount-less;
// C5a-b will migrate wrapper sites to this refcounted table). Kept at
// module scope because error-contexts are not owned by any single
// scheduler activation.
```

This banner is the design-time promise that this arc fulfils. On acceptance, the banner text should be re-written (not deleted — retain the archaeology) to point to the landed migration commit rather than the deferred C5a-b step.

### 3.5 Comment archaeology in `src/emit/transpile.rs` (Touch-point A1 banner, verbatim `:6959-6967`)

```
// bumped on `_errCtxRefcountTable` keeps the ErrorContext
// live until dropped. Under the wac-plug same-module lane the
// handle also resolves via `_errCtxTable`; under the cross-
// scope bridge lane the soft-fallback branch of
// `_liftErrorContext` (marshal.rs:135-136) returns
// `new ErrorContext("errctx#" + handle)` — legal but message-
// lossy. Full dual-table probe (`_errCtxTable` vs
// `_errCtxRefcountTable`) is deferred to a dedicated dual-
// table-migration arc (design §9.5 Finding-1). See
```

The banner MUST be updated by the implement arc to point to this design doc's landed migration commit.

## §4. Current-state analysis

### 4.1 What each table currently holds

**`_errCtxTable`** — pre-async, pre-C1, single-scope, refcount-less handle table populated by:
- `_lowerErrorContext(err)` at `src/marshal.rs:138-142` — when a JS caller lowers an ErrorContext into a WIT surface via a wrapper (5 emit sites at `src/emit/js.rs:3090/3237/3374/3407/3445`). Value stored: the `ErrorContext` instance itself.

Consumed by:
- `_liftErrorContext(handle)` at `src/marshal.rs:133-137` (5 lift emit sites at the same js.rs offsets).
- `_liftListOfErrorContext` at `:1292-1300` (via `_liftErrorContext`).

Origin: git-blame traces `_errCtxTable` to the initial MVP commit `5571269` (pre-Phase-C). It has been in every `.mjs` snapshot for the lifetime of the emitter.

**`_errCtxRefcountTable`** — post-C4, refcounted, populated by:
- `Scheduler.errorContextNew(msg)` at `:1926-1931` — canonical guest→JS bridge for `error-context.new`.
- Wrapper functions `errorContextFromValue`, `errorContextNewFromMemory` — both delegate to `errorContextNew`.

Bumped by:
- `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at `:1252-1259` — cross-scope endpoint pump refcount bump.
- `Scheduler.errorContextIncRef(handle)` at `:1946-1949` — canonical duplication on wrap-site.

Read by:
- `Scheduler.errorContextDebugMessage(handle)` at `:1933-1936` — reads `.message`, NOT the JS `ErrorContext` instance.

Freed by:
- `Scheduler.errorContextDrop(handle)` at `:1938-1943` — decrement + remove at zero.

Origin: git-blame shows `_errCtxRefcountTable` landed in `157172d feat(marshal): Phase C C4 Step 2 — Scheduler.{…,errorContextNew,errorContextDebugMessage,errorContextDrop,errorContextIncRef}`. The comment at `:1238-1240` was landed by the same commit and named the C5a-b arc as the migration target. C5a landed as `cec2c8b fix(async-c8-runtime-fixup-5)` and C5b (via the same fixup-5 sequence) shipped without touching the wrapper sites — the migration comment is now four batches stale.

### 4.2 How they diverge

- **Refcount semantics**: `_errCtxTable` slots have no refcount — insertion is one-shot; slots freed only if a caller invokes the (nonexistent) matching remove path. `_errCtxRefcountTable` slots carry `{ message, refcount }` and free at `refcount <= 0`.
- **Value type**: `_errCtxTable.get(handle)` returns the `ErrorContext` INSTANCE. `_errCtxRefcountTable.get(handle)` returns a `{ message: string, refcount: i32 }` slot record — NOT an `ErrorContext` instance.
- **Producer surface**: `_errCtxTable` is populated by JS callers via `_lowerErrorContext`. `_errCtxRefcountTable` is populated by wasm guests via `Scheduler.errorContextNewFromMemory` (canon `error-context.new` bridge) and by wrap-site host imports via `Scheduler.errorContextFromValue`.
- **Const boundary**: The two tables live in DIFFERENT `pub const` strings. `_errCtxTable` sits in JS_RUNTIME (always emitted); `_errCtxRefcountTable` sits in JS_P3_WAITABLES (gated on `async_surface_seen`). Any wrapper-side helper in JS_RUNTIME that references `_errCtxRefcountTable` would ReferenceError under sync-only fixtures. This is the *architectural blocker* fixup-10 flagged in §10 Q3.

### 4.3 What breaks TODAY

**Scenario 1 — guest-produced error-context, JS wrapper lifts (fixture 44 execution)**:
1. Guest calls `error-context.new(msg)` → wasm import table calls `Scheduler.errorContextNewFromMemory(msgPtr, msgLen)` → `Scheduler.errorContextNew(msg)` → `_errCtxRefcountTable.insert({ message: msg, refcount: 1 })` → returns handle `H`.
2. Guest returns `result<u32, error-context>` with `err(H)` to JS via async-lift.
3. JS wrapper reads discriminant then lifts `_liftErrorContext(_readU32(m, p + _payoff_anon0))` (grep-verified at `tests/expected/44-error-context/w.mjs:2163`).
4. `_liftErrorContext(H)` → `_errCtxTable.get(H)` → THROWS (H is in `_errCtxRefcountTable`, not `_errCtxTable`) → `catch` arm returns `new ErrorContext("errctx#" + H)`.
5. JS caller inspects `.message` — sees `"errctx#3"` instead of the guest-supplied `msg`. **DEFECT**.

**Scenario 2 — cross-scope bridged error-context (fixture 49 shape)**:
1. Peer A's guest calls `error-context.new(msg)` — H_A inserted in `_errCtxRefcountTable`.
2. Peer A returns `future<error-context>` — the writable's payload is H_A.
3. Cross-scope pump at `_bridgeEndpoint` invokes `elemDesc.copyCross` which calls `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at `:1252-1259` — reads H_A, bumps `_errCtxRefcountTable.get(H_A).refcount`, writes H_A verbatim into dstMem. (Same-handle-across-memories works because `_errCtxRefcountTable` is module-scope — single global.)
4. Peer B awaits the bridged future; `_liftFuture` fallback invokes `rec.deserialize(scratch, s.memory)` which is `(m, ptr) => _liftErrorContext(_readU32(m, ptr))` (fixup-10 emit at `src/emit/transpile.rs:6972`).
5. `_liftErrorContext(H_A)` → `_errCtxTable.get(H_A)` MISS → `catch` returns `new ErrorContext("errctx#" + H_A)`. **DEFECT**.

**Scenario 3 — JS-lowered error-context round-trips through guest (theoretical, not fixture-surfaced)**:
1. JS caller invokes an import wrapper passing an `ErrorContext` value.
2. `_lowerErrorContext(err)` inserts into `_errCtxTable`, returns handle H_J.
3. Guest calls `error-context.debug-message(H_J)` on the wire — routes to `Scheduler.errorContextDebugMessage(H_J)` at `:1933-1936` which reads `_errCtxRefcountTable.get(H_J)` — MISS (H_J is in `_errCtxTable`, not `_errCtxRefcountTable`).
4. `errorContextDebugMessage` returns `""` (empty string, per the `e ? e.message : ""` guard at `:1935`) — guest sees an EMPTY message. **DEFECT** (silent — no throw).

**Scenario 3** does not surface in any current fixture (no test-case has a JS caller passing an ErrorContext through an import that the guest then queries via `.debug-message`), but the code path is live. The migration MUST make scenarios 1, 2, and 3 all resolve consistently.

### 4.4 Why the split exists (archaeology)

Commit `157172d` landed `_errCtxRefcountTable` alongside the C4 scheduler surface AND added the "C5a-b will migrate wrapper sites to this refcounted table" comment. The intent was that C5a (async-lift emit) and C5b (async-lower emit) would rewrite the wrapper-side call sites at `src/emit/js.rs:3090/3237/3374/3407/3445` to use scheduler-mediated lookups (`_scheduler.errorContextDebugMessage(handle)` returning an `ErrorContext` wrapper, symmetric to `_scheduler.errorContextFromValue(err)` for lowering). C5a landed as `cec2c8b` and C5b as `d559ebb` + related, both without touching the `_errCtxTable` wrapper sites. The migration comment has been on the shelf for 4 batches.

## §4.5 Fixture activation matrix

Grep against baseline `5242eee` at `tests/expected/ -g '*.mjs'`:

| Query | File count |
|---|---|
| `rg -l 'function _translateHandle' tests/expected -g '*.mjs'` | **51** — JS_RUNTIME embedders. Contains `_errCtxTable` + `_liftErrorContext` + `_lowerErrorContext`. |
| `rg -l '_errCtxRefcountTable' tests/expected -g '*.mjs'` | **18** — JS_P3_WAITABLES + JS_P3_SCHEDULER embedders (async-surface-seen). |
| `rg -l 'ErrorContext' tests/expected -g '*.mjs'` | **51** — same as JS_RUNTIME embedders (the `class ErrorContext` sits in JS_RUNTIME). |

**Fixtures embedding BOTH tables (18)** — full list from `rg -l '_errCtxRefcountTable' tests/expected -g '*.mjs'`:
```
40-future-scalar               44-error-context               48-composed-async-string
41-stream-bytes                45-composed-async              48-composed-async-string-runtime
42-stream-record               46-composed-async-record       49-composed-async-error-context
43-async-cancel                46-composed-async-record-pod-runtime  49-composed-async-list-handle-string
47-composed-async-record-12    47-composed-async-record-12-runtime   49-composed-async-list-handle-string-runtime
50-composed-async-stream-error-context                        51-composed-async-list-error-context
52-composed-async-stream-list-error-context
```

**Fixtures that DEMONSTRABLY fire the message-lossy fallback** (grep: has `_liftErrorContext(_readU32(…))` call site + `_errCtxRefcountTable.insert(…)` via `errorContextNew` — i.e., the guest could produce a handle that the wrapper lifts):

| Fixture | Surface | Fallback firing surface |
|---|---|---|
| `44-error-context` | `export try-parse: async func … -> result<u32, error-context>` | `w.mjs:2163` — `_liftErrorContext(_readU32(m, p + _payoff_anon0))` inside `_lift_anon0` (result.err arm). Guest `error-context.new` populates `_errCtxRefcountTable`; wrapper reads `_errCtxTable` → MISS → soft fallback fires on every err-tagged return. **DEMONSTRABLE (no -runtime driver — snapshot-only, but code path is executable)**. |
| `49-composed-async-error-context` | composed-async `future<error-context>` | `root.mjs:2228 + :2278` — `_liftErrorContext(_readU32(m, ptr))` inside `_bridgeEndpoint` deserialize closure. Handle produced by peer's `_scheduler.errorContextNew` → `_errCtxRefcountTable`. Wrapper reads `_errCtxTable` MISS → soft fallback. **DEMONSTRABLE (snapshot-only)**. |
| `50-composed-async-stream-error-context` | composed-async `stream<error-context>` | Same emit pattern as fixture 49 (`_bridgeEndpoint` deserialize). **DEMONSTRABLE (snapshot-only)**. |
| `51-composed-async-list-error-context` | composed-async `future<list<error-context>>` | Emits `_liftListOfErrorContext` which invokes `_liftErrorContext` per-element (`marshal.rs:1297`). **DEMONSTRABLE (snapshot-only)**. |
| `52-composed-async-stream-list-error-context` | composed-async `stream<list<error-context>>` | Same as fixture 51 per-element pattern. **DEMONSTRABLE (snapshot-only)**. |

**Verdict**: Finding-2 (message-lossy fallback) is NOT dead code — it demonstrably fires on 5 fixtures under normal exercise. Fixup-10 §10 Q3's proposed BRANCH-C.temp-harness probe (never authored) would have surfaced `PROBE_OK errctx.message = "errctx#N"` on fixture 44. The soft fallback firing is not speculative.

**Fixtures where the soft fallback demonstrably does NOT fire** — 46 of 51 (every JS_RUNTIME-embedder that lacks an actual error-context lift call site). Those 46 fixtures embed `_liftErrorContext` in the runtime prelude but never invoke it, so the migration is snapshot-only from their perspective.

## §5. Migration touch points

### Group A: table declaration sites (marshal.rs)

**A1**: `const _errCtxTable = _makeHandleTable();` at `:118` (JS_RUNTIME).
- **Delete** if the migration consolidates to a single table in JS_P3_WAITABLES. **REPLACE-BY-CROSS-CONST-REF** blocked by the const-boundary rule.
- **KEEP-BUT-EMPTY** if the migration keeps a JS_RUNTIME stub table for backward compatibility (rejected — introduces the same divergence in reverse).

**A2**: `const _errCtxRefcountTable = _makeHandleTable();` at `:1242` (JS_P3_WAITABLES).
- **RENAME** to `_errCtxTable` if Q1 default (single-name) accepted. Adjacent banner at `:1237-1241` MUST be updated (per §3.4).

**A3 (NEW)**: If Q3 chooses the "additive shim in JS_RUNTIME + hoist consumers" path, add a hoisted `_errCtxTable` slot in JS_RUNTIME that's *populated at scheduler-init time* rather than at emit time. Detailed shape depends on Q3 resolution.

### Group B: table read/write call sites (marshal.rs)

**B1**: `_errCtxTable.get(handle)` at `:135` — inside `_liftErrorContext`. Must be widened to consult the (unified or fallback) table. Key decision: does the widening extract `.message` and rebuild an `ErrorContext`, or does the unified table store `ErrorContext` instances directly?
**B2**: `_errCtxTable.insert(e)` at `:141` — inside `_lowerErrorContext`. Must insert into the SAME table that `_bridgeErrorContext` / `errorContextNew` populate, otherwise the split reappears through the reverse-flow lane.
**B3**: `_errCtxRefcountTable.insert({ message, refcount: 1 })` at `:1927` — inside `Scheduler.errorContextNew`. Value SHAPE must remain compatible with the unified table's consumers (both the wrapper `_liftErrorContext` and the canonical `.debug-message`).
**B4-B7**: The four `_errCtxRefcountTable.get(handle)` sites at `:1255/1934/1939/1947` — all read-only. Post-migration each must resolve against the unified surface.
**B8**: `_errCtxRefcountTable.remove(handle)` at `:1942` — inside `errorContextDrop`. Semantics tied to Q2 (fold refcount vs parallel Map).

### Group C: `_liftErrorContext` fallback body (marshal.rs)

**C1**: Body at `:133-137`. Two sub-decisions:
- **Message fidelity** — MUST return an `ErrorContext` whose `.message` is the producer-supplied string, not `"errctx#N"`. Fallback path stays fail-soft only for the `handle === 0` case (the current `:134` guard); the `catch` at `:136` should either DISAPPEAR (if consolidation makes MISS impossible) or return a diagnostically-labeled instance (e.g., `new ErrorContext(...)` with a well-known sentinel the test harness can assert on for the "handle-not-found" case). Recommended: consolidate so MISS implies genuine defect and throws fail-loud per C6b, but wrap in a `catch` at the wrapper's outer boundary if needed.
- **Value shape** — if the unified table stores `{ message, refcount }` records (fold refcount discipline), the `_liftErrorContext` implementation must rehydrate a fresh `ErrorContext` from `.message` — potentially cached on the record so `.debugMessage()` identity is preserved.

### Group D: emit-side sites (transpile.rs)

**D1**: Comment at `:6959-6967` — dual-table probe deferral banner. UPDATE post-migration to point to the landed commit + this design doc.
**D2**: Comment at `:9230` — refcount-table reference in the guest-side wrapper doc. Verify still accurate after any rename (per Q1).
**D3**: `WitPrimType::ErrorContext` arm at `:6968-6973` and `WitPrimType::ListOfErrorContext` arm at `:6995-` — the emitted `deserialize` closures reference `_liftErrorContext` (unchanged if the helper is preserved) and `_liftListOfErrorContext` (unchanged). NO emit-arm change if Q1 default (keep JS_RUNTIME symbol names) accepted.
**D4**: `src/emit/js.rs:3090/3237/3374/3407/3445` — the five `_liftErrorContext` / `_lowerErrorContext` emit sites. UNCHANGED under Q1 default; would require sweep if Q1 goes to full-rename.

### Group E: Layer-1 witnesses (src/emit/mod.rs)

**E1**: `src/emit/mod.rs:1571` — `"_errCtxRefcountTable = _makeHandleTable()"` needle inside `p3_c4_endpoint_methods_emitted_for_fixture_40_shape`. Must be updated / preserved based on Q1 outcome.
**E2**: `src/emit/mod.rs:1612` — `"_errCtxRefcountTable"` absent-marker inside `p3_c4_endpoint_methods_absent_for_fixture_03_shape` (sync-only invariant lint). Must remain absent-marker under sync-only fixtures post-migration; the sync-only invariant is load-bearing.
**E3**: `src/emit/mod.rs:6785-6786` — `_errCtxRefcountTable.get(` assertion inside the C6h `_bridgeErrorContext` regression witness. Preserve or rename per Q1.
**E4**: `src/emit/mod.rs:4881-4894` and `:5020-5027` — fixup-10 `_liftListOfErrorContext` witnesses. Preserve; add sibling witness `p3_dual_table_migration_lift_error_context_message_fidelity` (new — see §7).

### Group F (NEW — cascade shakeout candidate): scheduler bridge helpers

**F1**: `Scheduler.errorContextFromValue(err)` at `:2263-2266` — a JS caller can call this from a host import wrapper. Post-migration, its return handle must be resolvable via `_liftErrorContext` (currently it inserts into `_errCtxRefcountTable` while the wrapper lift reads `_errCtxTable`). Migration should NOT need to change this method's body, but VERIFY at implement time.

## §6. Risk table

| # | Risk | Severity | Mitigation |
|---|------|----------|------------|
| R1 | Const-boundary ReferenceError: moving `_errCtxTable` reads into JS_RUNTIME to consult `_errCtxRefcountTable` fails under sync-only fixtures (which don't emit JS_P3_WAITABLES). | **HIGH** | Q3 default explicitly forbids the naive cross-const reference. Recommended: hoist the unified table into JS_RUNTIME (so it's always defined), and have the scheduler bridge helpers reach *down* from JS_P3_SCHEDULER (upward JS_P3_SCHEDULER → JS_RUNTIME references are legal because JS_RUNTIME is always emitted before the gated preludes). |
| R2 | Sibling-instance handle collision (mirrors batch-9 defect #12): the unified table is module-scope, but if the migration accidentally moves it to per-scheduler storage, sibling instances re-collide on handle numbers. | **MEDIUM** | Preserve module-scope. Explicit sibling-instance-alias lint added under §7 (Test 3). |
| R3 | Existing PASSING fixtures rebless with wrong content (e.g., the `class ErrorContext` slot values change shape). | **MEDIUM** | Value-shape decision (Q2) MUST preserve the observable-from-JS ErrorContext instance shape: `err instanceof ErrorContext` MUST hold; `err.name === "ErrorContext"` MUST hold; `err.message` MUST equal the producer-supplied string. Layer-1 witnesses at §7 assert this. |
| R4 | Round-trip harness tests silently pass despite defect because no `-runtime` sibling drives the assertion. Every listed fixture (44, 49, 50, 51, 52) is snapshot-only. | **HIGH** (for verification confidence, not landing) | Author a temp-harness OR a small new `-runtime` fixture that a) has JS caller invoke an async export returning `error-context`, b) asserts `err.message === "some producer message"`. Batch-9 sub-lesson #2 explicit application. See §7 Test 4. |
| R5 | Cross-scope pump `_bridgeEndpoint` at `:1103-1211` uses handle NUMBERS across memories. If unified-table semantics change (e.g., handles are per-scheduler rather than module-scope), the pump collapses. | **HIGH** | Freeze the "module-scope error-context handles" invariant explicitly in the migration commit. Add Layer-1 witness asserting `_errCtxTable`/unified-name is not per-scheduler-instantiated. |
| R6 | `_lowerErrorContext` inserts into `_errCtxTable` today (`:141`). If wrapper `_lowerErrorContext` is redirected to `_errCtxRefcountTable`, JS-lowered handles gain a `.refcount` field they didn't have before — every downstream `_bridgeErrorContext` bumps a refcount slot that was never refcount-tracked. Semantics benign (start refcount = 1 in both flows) but a mismatched `.drop` sequence could double-free. | **LOW** | Value-shape guard: `_lowerErrorContext` inserts a `{ message, refcount: 1 }` record symmetric to `errorContextNew`. |
| R7 | The `handle === 0` early-return at `:134` inside `_liftErrorContext` is semantically distinct from a MISS. Migration must preserve `_liftErrorContext(0) === new ErrorContext("")` (the empty ErrorContext sentinel). | **LOW** | Preserve unchanged. Layer-1 witness at §7. |
| R8 | Snapshot delta reach mis-projected (per `[[snapshot-delta-projection-flaw]]` — 3rd consecutive projection). This arc touches BOTH consts, so reach spans BOTH the 51-fixture JS_RUNTIME subset AND the 18-fixture JS_P3_WAITABLES subset. | **MEDIUM** | Explicit §8 projection with per-const breakdown + confidence rating + NET NEGATIVE flag if consolidation removes `_errCtxTable` declaration + soft-fallback body from JS_RUNTIME. |
| R9 | The `errorContextDebugMessage(handle)` scheduler method (`:1933-1936`) is called from the guest side via canonical `error-context.debug-message`. Its return contract is `""` on unknown handle (the `e ? e.message : ""` guard). If unification means `.message` is now sometimes null / missing, guest-side callers observe `""` instead of an error — silent defect. | **MEDIUM** | Preserve `e ? e.message : ""` contract; add witness. |
| R10 | Multiple Layer-1 witnesses in `src/emit/mod.rs` assert on the STRING literal `_errCtxRefcountTable`. A rename requires updating all of them atomically (§5.E). | **LOW** | Grep the sweep at implement time: `rg -c '_errCtxRefcountTable' src/emit/mod.rs`. |
| R11 | Cross-arc interference: no other queued arc references either table AFAICT, but `wac-plug shared-table pattern` (referenced by fixup-8/9/10) may be revisited by a future stream/future consolidation arc. If unified table lives in JS_RUNTIME, later arcs must not re-split. | **LOW** | Doc lock in the migration commit + a `p3_dual_table_migration_single_source_of_truth` witness that asserts no `_errCtxRefcountTable` symbol appears in JS_P3_WAITABLES post-migration (or a corresponding assertion under whichever unification target). |

## §7. Test plan

**Layer-1 witnesses to add (naming convention `p3_dual_table_migration_*`)**:

1. **`p3_dual_table_migration_single_table_declaration`** — locks that `JS_RUNTIME` (or the chosen unification target) declares EXACTLY ONE error-context handle table AND that the pre-migration OTHER name is absent from the *other* const. Refutes: accidental table re-split.
2. **`p3_dual_table_migration_lift_error_context_reads_unified_table`** — locks that `_liftErrorContext` body inside JS_RUNTIME contains the unified-table read pattern (per Q1 name) AND does NOT contain `new ErrorContext("errctx#" + handle)` (the soft-fallback message-lossy pattern). Refutes: Finding-2 regression.
3. **`p3_dual_table_migration_sibling_instance_module_scope_preserved`** — asserts the unified table is declared exactly ONCE (no per-scheduler shadow). Refutes: R2 regression.
4. **`p3_dual_table_migration_scheduler_error_context_new_uses_unified_table`** — asserts `Scheduler.errorContextNew` inserts into the unified table. Refutes: half-migrated state.
5. **`p3_dual_table_migration_bridge_refcount_bump_preserved`** — asserts `_bridgeErrorContext` still consults the unified table with a `.refcount++` bump (or the equivalent post-Q2-fold). Refutes: refcount discipline dropped.
6. **`p3_dual_table_migration_sync_only_invariant_holds`** — asserts sync-only fixtures (e.g., fixture 03-string-in) do NOT gain any reference to `_errCtxRefcountTable` OR whatever the unified table's *scheduler-side* helper family is named. Sync-only invariant preserved.
7. **`p3_dual_table_migration_predecessor_arcs_hold`** — inherits fixup-10's predecessor pattern; re-asserts every fixup-{1..10} witness + adds Finding-1/Finding-2 sentinels.
8. **`p3_dual_table_migration_message_fidelity_end_to_end`** *(NEW round-trip)* — see below.

**Snapshot delta expectations**: see §8 for the full projection. Fixtures splitting into TWO deltas (JS_RUNTIME piece + JS_P3_WAITABLES piece) rebless together.

**Round-trip harness — is a new fixture needed?**

Yes — this arc benefits substantially from an end-to-end message-fidelity assertion that no current `-runtime` fixture provides. Options:

- **Option A (recommended)**: Author `tests/roundtrip/run-error-context-message-fidelity.mjs` that drives a NEW small round-trip fixture (say `4A-error-context-runtime`, mirrors 44's shape but with a `-runtime` sibling + JS assertion) that asserts `err.message === "expected producer string"`. This is a single-fixture activation probe per batch-9 sub-lesson #2, sized ~40 lines (mimics `run-composed-async-string.mjs`). +1 fixture.
- **Option B**: Extend existing round-trip drivers with error-context assertion piggyback. Cheaper (no new fixture) but muddles the driver scope.
- **Option C**: Author a temp-harness (per fixup-10 §8 BRANCH-C.temp-harness pattern), run once locally, capture output, delete driver. NO permanent regression coverage — a future re-split would silently reintroduce Finding-2.

Recommended: **Option A** — a new `-runtime` fixture is the only guard against a future re-split silently regressing message fidelity. The +1 fixture cost is small; the coverage payoff is permanent.

## §8. Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` corrected method — apply BOTH const-boundary awareness AND the 2.5x comment-banner-inclusive multiplier. This is the 3rd scout arc after fixup-9 and fixup-10 to apply the rule; the projection method should improve.

**Verified const boundaries at baseline `5242eee`** (grep `pub const JS_` + `"#;`):
```
JS_RUNTIME              lines 7 - 619
JS_P3_WAITABLES         lines 1039 - 1301
JS_P3_SCHEDULER         lines 1323 - 2582
```
Fixup-10 scout's cited ranges (`JS_RUNTIME :7-619`, `JS_P3_WAITABLES :1039-1301`) — **UNCHANGED** at baseline `5242eee`. Zero drift.

**Fixture reach per const** (grep-verified):
- JS_RUNTIME reach: `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l` = **51** fixtures.
- JS_P3_WAITABLES reach: `rg -l '_errCtxRefcountTable' tests/expected -g '*.mjs' | wc -l` = **18** fixtures.
- JS_P3_SCHEDULER reach: matches JS_P3_WAITABLES (both async-surface-gated) = **18** fixtures.
- Intersection: All 18 JS_P3_WAITABLES fixtures are a subset of the 51 JS_RUNTIME fixtures.

**Naïve per-file delta** — with the unified-table-in-JS_RUNTIME + rename `_errCtxRefcountTable` → `_errCtxTable`:
- JS_RUNTIME: `_liftErrorContext` body changes (~3 lines net swap: replace `catch` fallback with unified-table access — approximately 0 net delta, or +2 if a helper is factored). Add a brief migration banner comment (~4 lines). Naïve estimate: **+2 to +7 lines** per JS_RUNTIME-embedder.
- JS_P3_WAITABLES: rename references + banner change. Naïve estimate: **-2 to +3 lines** per JS_P3_WAITABLES-embedder (the `_errCtxRefcountTable = _makeHandleTable()` declaration is REMOVED if consolidation truly deletes the second table).
- JS_P3_SCHEDULER: 5 `_errCtxRefcountTable.*` references renamed. Naïve estimate: **±0 to +2 lines** per JS_P3_SCHEDULER-embedder (rename-only unless a factored helper is added).

Applying the 2.5x multiplier per `[[snapshot-delta-projection-flaw]]` rule #3:
- JS_RUNTIME per-file worst-case: **+18 lines** per fixture (multiplier applied to the +7 estimate for banner-heavy variant).
- JS_P3_WAITABLES + JS_P3_SCHEDULER combined per-file worst-case: **+13 lines** per fixture (the 18 fixtures that carry both).

**Projected totals**:

*Scenario Q3-A (recommended default — hoist unified table into JS_RUNTIME, rename in place)*:
- 51 JS_RUNTIME-only fixtures × +18 lines worst-case = ~918 lines
- 18 JS_P3_WAITABLES fixtures × additional +13 lines = ~234 lines (on top of the JS_RUNTIME delta they also carry)
- **Total worst-case: ~1150 lines added across 51 files, of which 18 files carry a LARGER combined delta**.
- **Realistic mid-case: ~400-600 lines net** (banners typically 3-5 lines rather than the 2.5x ceiling).

*Scenario Q3-B (delete `_errCtxRefcountTable` entirely + relocate its ~10-line helper body)*:
- 18 JS_P3_WAITABLES fixtures × **NET NEGATIVE** ~5-10 lines per fixture (declaration + banner removed, absorbed into JS_RUNTIME's larger footprint).
- 51 JS_RUNTIME fixtures × +12-18 lines each.
- **Net total: ~450-700 lines added across 51 files, of which 18 lose ~5-10 lines each**.
- **NET NEGATIVE component**: 18 fixtures × ~-8 lines = **~-144 lines** in the JS_P3_WAITABLES contribution alone. Overall still net positive because JS_RUNTIME reach dominates.

*Scenario Q3-C (additive-only — add fallback probe in JS_RUNTIME wrapped in `typeof _errCtxRefcountTable !== "undefined"` guard)*:
- 51 JS_RUNTIME-only × +5-7 lines each = ~250-350 lines.
- 18 JS_P3_WAITABLES × ±0 lines (no removal). **Total: ~250-350 lines added across 51 files**. Smallest delta.

**Confidence**:
- **File count**: HIGH (grep-verified; per-const boundaries stable).
- **Per-file line delta**: MEDIUM. Depends on Q3 outcome + banner formatting variability.
- **Sign of overall delta**: POSITIVE (all scenarios add lines net; only some JS_P3_WAITABLES fixtures individually lose lines under scenario Q3-B).

**Explicit NET NEGATIVE call-out**: Under scenario Q3-B, the JS_P3_WAITABLES-embedding subset (18 fixtures) sees a NET NEGATIVE per-file delta because the `const _errCtxRefcountTable = _makeHandleTable();` declaration + surrounding banner + no longer needed comment archaeology can be removed. This does NOT translate to an overall NET NEGATIVE — the JS_RUNTIME contribution swamps it — but the per-file negatives are real and should be logged in the implement commit body per `[[snapshot-delta-projection-flaw]]` rule #4.

**Implement commit body MUST log actual vs projection** — command: `git diff main..HEAD -- tests/expected/ --stat | tail -1` + per-file breakdown for at least one fixture from each subset (JS_RUNTIME-only, JS_P3_WAITABLES-additional).

## §9. Open questions (with recommended defaults)

Every question has a **DEFAULT** so the implement arc can proceed on accept-defaults if the review round is skipped (fixup-9 → fixup-10 rhythm).

1. **Q1 — Unified table name**: Should the migration land as `_errCtxTable` (existing JS_RUNTIME name preserved, `_errCtxRefcountTable` deleted) or `_errCtxRegistry` (new distinctive name, both old names deleted)?
   **DEFAULT**: keep `_errCtxTable`. Rationale: minimizes emit-side sweep; the existing name is already correct after migration; renaming would touch 5+ js.rs emit sites plus every Layer-1 witness. Rename adds noise without carrying meaning.

2. **Q2 — Fold refcount into the same object, or keep parallel Map?**: The current `_errCtxRefcountTable` stores `{ message, refcount }`; the current `_errCtxTable` stores raw `ErrorContext` instances.
   **DEFAULT**: fold into one shape — `{ instance: ErrorContext, refcount: i32 }`. `_liftErrorContext` returns `.instance`; `errorContextDebugMessage` returns `.instance.message`. Refcount discipline preserved via the scheduler methods. `_lowerErrorContext` inserts `{ instance: err, refcount: 1 }`. Rationale: one-record-per-handle simplifies drop discipline; JS ErrorContext identity is preserved across lifts (same instance returned for the same handle).

3. **Q3 — Migration strategy: atomic swap, additive shim, or hoist-first?**: Three viable paths (see §8 scenarios):
   - **Q3-A (recommended)**: Hoist the unified table declaration into JS_RUNTIME (always-emitted), keep the scheduler-side helpers where they are (they can safely upward-reference JS_RUNTIME). Delete `_errCtxRefcountTable`. Rename its call sites to `_errCtxTable`.
   - **Q3-B**: Same as Q3-A but also relocate `_bridgeErrorContext` + `_copyListOfErrorContext` + `_liftListOfErrorContext` up into JS_RUNTIME so all error-context helpers live in one const. Larger delta; deeper consolidation.
   - **Q3-C**: Additive — leave both tables; widen `_liftErrorContext` with a `typeof _errCtxRefcountTable !== "undefined"` guarded probe. Legal JS; small delta; PRESERVES the split (Finding-1 not really resolved).
   **DEFAULT**: **Q3-A**. Rationale: cleanly resolves both findings; sync-only invariant preserved (async-gated helpers stay gated); no `typeof` guards required. Q3-B is a piggyback follow-up if the implement arc is bold; Q3-C is a stopgap only.

4. **Q4 — Preserve message for bridged handles — HOW exactly?**: Once the unified table stores `{ instance, refcount }`, `_liftErrorContext(H)` returns `.instance`. But `_bridgeErrorContext` at `:1252-1259` currently only carries the handle NUMBER across memories, not the instance. The bridge relies on module-scope tables — which unified consolidation preserves (the unified table is module-scope by default under Q3-A). So no additional bridging is needed — `_bridgeErrorContext` refcount-bumps + the destination-side `_liftErrorContext(H)` reads the same module-scope unified table and returns the SAME `.instance`.
   **DEFAULT**: no extra bridging. The unified module-scope table IS the bridge. Verify at implement time with a Layer-1 witness that a same-handle-two-memories lift returns instance-identity-equal `ErrorContext` values.

5. **Q5 — Sibling-instance handle collision (batch-9 rule)**: Per `[[batch-9-scope-drift-latent-defect-cascade]]`, sibling instances share a scheduler map key; handles collide across sibling instances (fixture 47-runtime's pair-A / pair-B). Do error-context handles inherit this collision?
   **DEFAULT**: NO collision under the migrated scheme — error-context handles are module-scope (single `_errCtxTable` for the whole `.mjs`), NOT per-scheduler. This is already true today for `_errCtxRefcountTable`; the migration preserves the invariant explicitly via witness #3 in §7. Add Layer-1 witness `p3_dual_table_migration_module_scope_not_per_scheduler` to make the invariant load-bearing.

6. **Q6 — Layer-1 witness scope**: Should witnesses assert (a) the OLD `_errCtxRefcountTable` name is gone from JS_P3_WAITABLES, (b) the NEW unified `_errCtxTable` is present, or (c) both?
   **DEFAULT**: **both** (asymmetric — (a) gone from JS_P3_WAITABLES per Q1 default, (b) present in JS_RUNTIME with unified shape). Rationale: matches fixup-10's throw-stub-gone + helper-present pattern.

7. **Q7 — Const-boundary target — JS_RUNTIME or JS_P3_WAITABLES?**: (Directly binds Q3.) Under Q3-A, the unified table lives in JS_RUNTIME. Alternative: consolidate the OTHER way — move `_liftErrorContext`/`_lowerErrorContext` DOWN into JS_P3_WAITABLES. But this breaks the sync-only invariant: 33 fixtures embed JS_RUNTIME but NOT JS_P3_WAITABLES (51 - 18 = 33), and 5 of those 33 fixtures have plain non-async error-context surface via bare typedef references. If the helpers move to JS_P3_WAITABLES, sync-only fixtures would ReferenceError at load time.
   **DEFAULT**: unified table in JS_RUNTIME (Q3-A). Per `[[snapshot-delta-projection-flaw]]` sub-lesson: promoting to JS_RUNTIME triples reach vs keeping in JS_P3_WAITABLES; call out in the projection as the dominant cost driver.

8. **Q8 — Introduce a `-runtime` fixture for message-fidelity coverage?**: Per §7 Option A, a new `4A-error-context-runtime` (or a piggyback on `44-error-context`) locks message fidelity via a JS-side assertion.
   **DEFAULT**: **YES, author `4A-error-context-runtime`** — sized ~40 lines driver + ~30 lines WAT/fixture. Rationale: only guard against future re-split silently regressing Finding-2. Piggyback on 44-error-context's shape.

## §10. Fallback-path activation probe (batch-9 rule application)

Trace what happens when the NEW unified table sees a bridged handle for the first time under the recommended Q3-A migration:

**Path**: Peer A guest calls `error-context.new(msg)` → `Scheduler.errorContextNewFromMemory` → `Scheduler.errorContextNew(msg)` → `_errCtxTable.insert({ instance: new ErrorContext(msg), refcount: 1 })` returning handle H. Peer A returns `future<error-context>` with H. Cross-scope pump calls `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at (new) `_errCtxTable.get(H).refcount++`, writes H to dstMem. Peer B's `_liftFuture` fallback fires `rec.deserialize(scratch, s.memory)` → `_liftErrorContext(H)` → `_errCtxTable.get(H).instance` — returns the *same* `ErrorContext` instance the producer created. `.message` is the producer's `msg`. **FIXED**.

**What helpers get called**:
- `Scheduler.errorContextNewFromMemory` at `:2516-2519` (unchanged)
- `Scheduler.errorContextNew` at `:1926-1931` (BODY CHANGES: insert new record shape)
- `_bridgeErrorContext` at `:1252-1259` (BODY CHANGES: `.refcount++` still works because record shape has `.refcount`)
- `_liftErrorContext` at `:133-137` (BODY CHANGES: return `.instance` instead of raw slot)

**What tables get read**:
- Unified `_errCtxTable` (module-scope, in JS_RUNTIME). Only ONE table lookup per lift.

**What could be missing at that moment**:
- **Missing helper**: `Scheduler.errorContextDebugMessage` at `:1933-1936` (currently reads `_errCtxRefcountTable` — needs body change to read unified `_errCtxTable.get(H).instance.message`). If missed, guest-side `.debug-message` returns `""` for a live handle. **Add sentinel test**.
- **Missing helper**: `Scheduler.errorContextDrop` at `:1938-1943` (currently `_errCtxRefcountTable.get + refcount-- + remove` — needs body change to unified name). If missed, drop is a no-op → refcount stays high → slot leaks. Non-fatal but observable in long-running tests.
- **Missing helper**: `Scheduler.errorContextIncRef` at `:1946-1949` — same shape as `errorContextDrop`.

**Aliasing gaps**:
- Sibling-instance alias emission for schedulers (per `[[batch-9-scope-drift-latent-defect-cascade]]`): error-context handles are module-scope so aliasing at the scheduler level doesn't apply — but VERIFY at implement time via the sibling-instance probe (§7 Test 3).
- `_liveSchedulerMaps` (fixup-8): unaffected — error-context is not routed through the scheduler-map fallback.

## §11. Speculative cascade defects (continuing the fixup-10 enumeration)

Fixup-9 enumerated #13, #14; fixup-10 §9 enumerated #15, #16. This arc adds:

- **#17 — Refcount underflow on JS-lowered error-context that crosses to guest and gets `.dropped` twice**: With the unified table and JS-side `_lowerErrorContext` inserting `{ instance, refcount: 1 }`, a guest that receives the handle then calls `error-context.drop` twice (or the wac-plug shared-table pattern refcount-bumps then double-drops) can drive `refcount` below zero. Current `errorContextDrop` at `:1941-1942` guards with `if (e.refcount <= 0)` — but the guard fires at zero, not below zero, so no explicit underflow catch. **Probe at implement time**: instrument `errorContextDrop` with a `console.warn` if `refcount < 0` before remove. Add Layer-1 witness that the guard exists.

- **#18 — Same-instance identity: `_liftErrorContext(H) === _liftErrorContext(H)` should hold**: Under the unified shape (record stores `.instance`), two lifts of the same handle return the SAME JS ErrorContext object. Callers may rely on identity for weak-map keys or ErrorContext deduplication. Today the split-tables scheme returns DIFFERENT instances (soft-fallback creates a new one every time). **Probe**: add a temp-harness assertion that identity holds. Layer-1 witness locking `_liftErrorContext(H_A) === _liftErrorContext(H_A)`.

- **#19 — Cross-scope instance identity: does `_liftErrorContext(H)` on peer B return the SAME instance as on peer A?** With module-scope unified table, YES — but only if peer A and peer B share the same emitted `.mjs` (composed-async fixtures do). Cross-`.mjs` composition (theoretical, no current fixture) would create separate module-scope tables — identity breaks. **Probe**: verify composed-async fixture 49's structure emits one `.mjs`; add a compile-time comment noting the single-`.mjs` invariant. Not fixture-surfaced today; flag for future arcs that introduce multi-`.mjs` composition.

- **#20 — Late-arriving `_lowerErrorContext` from JS after guest already `.dropped` its refcount**: JS calls `_lowerErrorContext(err)` inserting `{ instance: err, refcount: 1 }` at H_J. JS passes H_J to guest as an argument. Guest calls `error-context.drop(H_J)` — `refcount` goes from 1 to 0, slot removed. JS still holds `H_J` outside any reference; a subsequent `_liftErrorContext(H_J)` MISSES. Under the migrated scheme, MISS behavior is fail-loud (Finding-2 fixed) — throws. But JS callers today may expect the soft fallback. **Migration break-glass**: preserve the `handle === 0 → new ErrorContext("")` early return; the `catch` fallback should probably throw with a diagnostic message rather than silently synthesize; if backward-compat is critical, retain a `catch` arm that returns a labeled instance but log a warning.

- **#21 — Message string containing `"errctx#"`**: A malicious or accidental producer message equal to `"errctx#3"` is INDISTINGUISHABLE from a fallback-fabricated message. Post-migration this ambiguity disappears (soft fallback removed under Q3-A). **Zero-touch benefit**; call out in commit body.

- **#22 — Empty error-context (handle === 0) semantics**: `_liftErrorContext(0)` returns `new ErrorContext("")` — a fresh instance per call. Identity NOT preserved for handle 0 (which is by construction — handle 0 is the "no error-context" sentinel). Under Q2 default (record stores `.instance`), handle 0 semantics are preserved but the `handle === 0` early return branch remains distinct (never touches the table). **Preserve**.

- **#23 — `Scheduler.errorContextDebugMessage` returns `""` on MISS**: Even post-migration, if a guest queries a handle that was never valid, `errorContextDebugMessage(H)` returns `""` (current behavior at `:1935`). Should it throw fail-loud per C6b? **DEFAULT**: retain the `""` return — canonical `error-context.debug-message` has no error channel. Callers must synthesize their own MISS detection. Preserve.

## §12. Acceptance criteria

Match the fixup-9/10 acceptance style. Every fence is landing-gate:

1. **BRANCH-A migration landing**:
   - `crate::marshal::JS_RUNTIME` contains exactly ONE error-context handle table declaration (Q1 default: `_errCtxTable`).
   - `crate::marshal::JS_P3_WAITABLES` does NOT contain `_errCtxRefcountTable = _makeHandleTable()` (deleted under Q3-A/Q3-B).
   - `_liftErrorContext` body contains the unified-record access pattern AND does NOT contain `new ErrorContext("errctx#" + handle)` (Finding-2 sentinel).
   - `Scheduler.errorContextNew` / `errorContextDebugMessage` / `errorContextDrop` / `errorContextIncRef` all read/write the unified table.
   - `_bridgeErrorContext` refcount-bump still fires (refcount discipline preserved).
   - `_lowerErrorContext` inserts records matching the unified shape.

2. **Sync-only invariant hold**:
   - `p3_c4_endpoint_methods_absent_for_fixture_03_shape` (existing witness at `src/emit/mod.rs:1582`) still passes — sync-only fixture emit contains no `_errCtxRefcountTable` (still absent) AND no unified-table scheduler-side helper leakage.
   - `cargo test --lib` count matches or exceeds pre-arc baseline.

3. **Predecessor arcs hold**:
   - `cargo test --lib p3_c8_runtime_fixup_1_ ... p3_c8_runtime_fixup_10_ p3_dual_table_migration_ 2>&1 | rg 'test result: ok\.'` — count matches or exceeds pre-arc baseline.

4. **Snapshot rebless**:
   - `git diff main..HEAD -- tests/expected/ --stat | tail -1` — actual file count within HIGH-confidence prediction range (51 files or subset thereof; if less, the migration hit fewer fixtures than reachable).
   - Actual line delta logged in commit body per `[[snapshot-delta-projection-flaw]]` rule #4.

5. **Fixture activation matrix witness**:
   - All 5 previously-message-lossy fixtures (44, 49, 50, 51, 52) now emit lifts that resolve to the producer instance rather than the `"errctx#N"` fallback (Layer-1 witness at §7).
   - The new `-runtime` fixture (if Q8 default accepted) asserts `err.message === "expected"` under `cargo test --test roundtrip`.

6. **Fixup-N invariants hold**:
   - `__liftFutureFallbackCount` unchanged at `src/marshal.rs:197`.
   - `_liftString` / `_liftListOfHandleStringTuple` / `_liftListOfErrorContext` bodies unchanged.
   - `composed_async_string_round_trip` still passes.

7. **Message-fidelity end-to-end (per Q8 default)**:
   - `cargo test --test roundtrip error_context_message_fidelity 2>&1 | rg 'test result: ok\. 1 passed'`.

8. **Documentation banners updated**:
   - `src/marshal.rs:1237-1241` comment revised to point to the migration commit.
   - `src/emit/transpile.rs:6959-6967` dual-table deferral banner revised or removed.

## §13. Cross-links

- **Source findings**: `docs/design-async-phase-c8-runtime-fixup-10.md` §9.5 (Finding-1 + Finding-2 verbatim), §10 Q3 (dual-table lift semantics decision + BRANCH-D2 blocker), §5 Touch-point B' (conditional widening branch), §8 BRANCH-C.temp-harness (recommended activation probe never authored).
- **Related fixup docs**:
  - `docs/design-async-phase-c8-runtime-fixup-9.md` — precedent for scout→implement rhythm.
  - `docs/design-async-phase-c8-runtime-fixup-8.md` — `_liftFuture` bridged-endpoint fallback (the code path whose lift closure this migration cleans up).
  - `docs/design-async-phase-c6h-error-context-bridge.md` — original `_bridgeErrorContext` + `_errCtxRefcountTable` design; §Two-table divergence at §10 explicitly deferred the migration to a follow-up arc (**this arc**).
  - `docs/design-async-phase-c4-waitable-table-migration.md` — the C4 arc that landed the `C5a-b will migrate wrapper sites` comment. This arc fulfils the deferred migration.
- **Memory files applied**:
  - `[[snapshot-delta-projection-flaw]]` — three-sub-lesson delta projection method applied throughout §8.
  - `[[batch-9-scope-drift-latent-defect-cascade]]` — fallback-path activation probe applied at §10; sibling-instance alias concern applied at Q5.
  - `[[batch-7-design-oversights]]` — anchor-line function-START discipline applied throughout §3.
- **Origin commits (that flagged this arc)**:
  - `f458d87 refactor(marshal): add _liftListOfErrorContext helper (batch 18 fixup-10)` — topic commit.
  - `a0dc3b9 feat(transpile): fixup-10 ErrorContext + ListOfErrorContext deserialize (batch 18)` — rebless commit.
  - `acf47cf chore(snapshots): rebless for C8-runtime-fixup-10 (batch 18)` — snapshot commit.
  - `5242eee merge(impl): C8-runtime-fixup-10 implement — ErrorContext + ListOfErrorContext deserialize (batch 18)` — landing merge.
  - `157172d feat(marshal): Phase C C4 Step 2 — Scheduler.{…,errorContextNew,…}` — original commit that landed both `_errCtxRefcountTable` AND the deferral comment at `:1238-1240`.
- **Baseline SHA**: `5242eee97e6b662a60ffbaf873bdb3480ef8b34d` (main, worktree HEAD at scout branch start).
