# Phase C — C6d cross-scope `_bridgeEndpoint` trampoline + composed-async fixture 45 + FutureNew/StreamNew payload resolution + CANCELLED_* subtask discrimination (distilled)

Scope-focused distilled excerpt from `docs/design-async-phase-c.md` for the C6d PR. This is the FINAL sub-arc of the C6 series. Follows C6a (`docs/design-async-phase-c6a-scheduler-map.md`), C6b (`docs/design-async-phase-c6b-intrinsics-wiring.md`), and C6c (`docs/design-async-phase-c6c-sync-arrow-subtask.md`) as substrate; feeds C7 (CLI `--async-abi` flag) and C8 (wasmtime round-trip harness).

## 1. Executive summary

Expand the C1-landed `_bridgeEndpoint(srcCiIdx, argHandle, dstCiIdx, side, elemTy)` stub at `.claude/worktrees/phase-c-c6d/src/marshal.rs:829` into a real cross-scope trampoline that translates a `future<T>` / `stream<T>` endpoint handle from a source component's scheduler space to a destination component's scheduler space, paralleling the existing resource-side `_translateHandle` trampoline at `src/marshal.rs:288` (Option E Phase 2ℓ.12 prior art). Land the first composed-async fixture (`45-composed-async`) — a two-scope hand-authored component-form WAT built with `wasm-tools parse` — where nested scope A produces a `future<u32>` handle and nested scope B canon-lowers `future.read` against it, driving the transpile-role `_schedulers` map, the `AsyncIntrinsic` dispatch arm at `src/emit/transpile.rs:6139`, AND the new `_bridgeEndpoint` call site end-to-end. Resolve C6b's FutureNew/StreamNew fail-loud stubs at `src/emit/transpile.rs:6229` by extending `AsyncIntrinsicKind::FutureNew` / `StreamNew` to carry the wasmparser `ty: u32` payload index (currently discarded), adding a `resolve_future_stream_payload_prim` walker over each scope's `comp_type_provenance` table (populated at `src/emit/transpile.rs:1668`), and emitting a payload-typed `elemDesc` from a shared factory (extracted from `src/emit/js.rs:1970`'s `element_descriptor_pair`). Activate CANCELLED_* variant discrimination in `subtaskCancel` at `src/marshal.rs:1873` by inspecting the resolved subtask task's `state` (STATE_STARTING → SUBTASK_CANCELLED_BEFORE_STARTED; STATE_STARTED / STATE_CANCEL_PENDING → SUBTASK_CANCELLED_BEFORE_RETURNED; STATE_RETURNED → SUBTASK_RETURNED). Additive-safe: sync-only fixtures stay byte-identical; async fixtures 40-44 re-bless prelude only for the `_bridgeEndpoint` body swap and the `subtaskCancel` state-discrimination refactor; fixture 45 is a fresh add.

## 2. Baseline / anchors (verified against worktree tip `9debeb8`)

Baseline: `main` at tip `9debeb8 merge(async): Phase C C6c sync-arrow calling convention + SUBTASK_* + futureAbort`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6d/`.

### Anchors validated with `rg -n`

- `_bridgeEndpoint` C1 stub — `src/marshal.rs:829-834` (throws `"cross-scope future/stream bridging is not wired until Phase C C6 (docs/design-async-phase-c.md §Step 8)"`).
- Prior-art `_translateHandle` — `src/marshal.rs:288-330`.
- Prior-art `_lookupRep` (rep-as-handle scan) — `src/marshal.rs:364-373`.
- End of `JS_P3_WAITABLES` const `"#;` — `src/marshal.rs:866`.
- `const SUBTASK_STARTING/STARTED/RETURNED/CANCELLED_BEFORE_STARTED/CANCELLED_BEFORE_RETURNED` — `src/marshal.rs:945-949`.
- `const SIGNAL_CLOSED/OK/CANCELLED/ABORTED` — `src/marshal.rs:955-958`.
- `class Task` — `src/marshal.rs:982`; `Task.state` field init L987; STATE_STARTED assignment `if (t.state === STATE_STARTING) t.state = STATE_STARTED;` at L1519; state-set inside `beginHostImportSubtask` at L1770; `dropSelf` at L1039-L1047.
- `class Waitable` — `src/marshal.rs:1060`; `class WaitableSet` — L1093; `Waitable.signal(code)` at L1074-L1079.
- `class Scheduler` — `src/marshal.rs:1181`.
  - `constructor(instance, opts = {})` L1182; `_waitables = _makeHandleTable()` L1198.
  - `_registerWaitable(kind, w)` L1203; `_lookupWaitable(idx, expectedKind)` L1208; `_dropWaitable(idx)` L1216.
  - `futureNew(elemDesc)` L1248-L1271 (returns `[readHandle, writeHandle]`; each side stores `rec.copy = elemDesc.copy` + `rec.pending`).
  - `futureRead / futureWrite / futureDropReadable / futureDropWritable` L1275-L1329.
  - `streamNew(elemDesc)` L1334; `streamRead / streamWrite / streamDropReadable / streamDropWritable` up to L1435.
  - `futureNewFromPromise` L1637-L1674 (catch arm fires `futureAbort(writeHandle, SIGNAL_ABORTED)` at L1664).
  - `streamNewFromAsyncIterable` L1681-L1717 (catch arm same shape at L1709).
  - `liftHostImport(impl)` L1732-L1750.
  - `beginHostImportSubtask(asyncBody, destPtr)` L1766-L1784 (registers `WK_SUBTASK` waitable at L1771; sets `t.state = STATE_STARTED` at L1770 BEFORE the IIFE begins).
  - `subtaskCancel(handle, async_)` L1873-L1878 (returns `async_ ? SUBTASK_STARTED : SUBTASK_RETURNED` — the placeholder to activate CANCELLED_* on).
  - `futureAbort(handle, errorCode)` L1917-L1932.
- End of `class Scheduler` closing `}` — `src/marshal.rs:1948`.
- `_makeScheduler(instance, opts)` — `src/marshal.rs:1960-1980`.
- `_lookupScheduler(schedulers, instance)` — `src/marshal.rs:1997-1999`.
- End of `JS_P3_SCHEDULER` `"#;` — `src/marshal.rs:2000`.

### Emit-side anchors

- `element_descriptor_pair(ctx, inner)` — `src/emit/js.rs:1970-2015` (all scalar arms emit real `{ copy, serialize }` pair; string / Id / ErrorContext arms return unit stub).
- Bridge-swap consumer call sites — `src/emit/js.rs:1911-1935` (`_scheduler.futureNewFromPromise(...)` / `_scheduler.streamNewFromAsyncIterable(...)` / `_scheduler.errorContextFromValue(...)`).
- `emit_import_wrap_open` / `emit_import_wrap_close` — `src/emit/js.rs:2484-2526` (C6c helpers; the `migrate` branch is the sync-arrow shape).
- Consumer `_schedulers` map binding — `src/emit/js.rs:1003-1020`.
- Implementer `_schedulers` map — `src/emit/js.rs:1267-1278` (verify with `rg -n "_schedulers\.set\(_mp" src/emit/js.rs`).
- `enum WitPrimType` — `src/emit/transpile.rs:684-860` (Aggregate variant at L860).
- `enum CoreFuncProv::AsyncIntrinsic { kind, options }` — `src/emit/transpile.rs:1020-1026`.
- `enum AsyncIntrinsicKind` (30 variants incl. `FutureNew` L1262 and `StreamNew` L1269 — unit variants today) — `src/emit/transpile.rs:1247-1279`.
- Recording site for FutureNew/StreamNew (pattern `CanonicalFunction::FutureNew { .. }` at L1507 discards `ty`) — `src/emit/transpile.rs:1479-1533`.
- `map_async_intrinsic` — `src/emit/transpile.rs:3059-3161`; specifically `CanonicalFunction::StreamNew { .. } => (K::StreamNew, CanonOptions::default())` at L3108 and `CanonicalFunction::FutureNew { .. } => (K::FutureNew, CanonOptions::default())` at L3127.
- `Payload::ComponentTypeSection` walker + `CompTypeProv` — `src/emit/transpile.rs:1149-1179` (variants) and L1668-L1691 (population). `ComponentDefinedType::Future(_) | Stream(_)` currently collapses to `WitPrimType::Aggregate` at `src/emit/transpile.rs:2628-2630`.
- `resolve_core_func_ref` AsyncIntrinsic arm — `src/emit/transpile.rs:6139-6158`.
- `emit_async_intrinsic_dispatch` — `src/emit/transpile.rs:6194-6262`; FutureNew/StreamNew fail-loud stub at L6229-L6233.
- Test-only shim `emit_async_intrinsic_dispatch_task_return_for_test` — `src/emit/transpile.rs:6174-6176`.
- `struct ScopePrimary` — `src/emit/transpile.rs:7516`; `detect_scope_primaries` — L7532; `emit_scope_primary_registry` — L7638.
- Transpile `_schedulers` map emission — `src/emit/transpile.rs:5304-5336`.
- Cross-scope trampoline prior art: `emit_cross_scope_trampoline_body` — `src/emit/transpile.rs:8148-8500+`; `emit_cross_scope_trampoline_from_sig` — L8001; `emit_cross_scope_trampoline` — L8020. The `WitPrimType::Handle` arm at L8251-L8288 is the direct parallel we mirror for future/stream endpoints (translate via `_translateHandle` / `_bridgeEndpoint`).

### Test / fixture anchors

- Layer-1 test helpers — `src/emit/mod.rs:1247` (`emit_js`), `src/emit/mod.rs:1726` (`emit_impl_js`).
- End of C6c `p3_c6c_*` block (final `}` closing `p3_c6c_subtask_cancel_wire_values_use_named_constants`) — `src/emit/mod.rs:2120` (mod closes at L2121). C6d tests append after L2120 inside the same mod.
- Snapshots harness — `tests/snapshots.rs`; `run` at L14, `run_wasm(name, wasm_name, world)` at L25 (used at L114-L117 for the `wasm/60-*.wasm` family); `future_scalar()` at L100 (`run("40-future-scalar")`). C6d adds one line: `#[test] fn composed_async() { run_wasm("45-composed-async", "45-composed-async", Some("root")); }` (or `None`) near L104.
- Composed-fixture prior-art WAT set — `tests/fixtures/wat/91-wac-plug` / `93-plug` / `94-plug` / `9E-plug` / `A1-multi-inst-nested.wat` / `A2-multi-inst-nested-async.wat` per `tests/fixtures/wat/README.md:851-868`. `A2-multi-inst-nested-async` is the closest structural sibling — a nested multi-instance shape with an async allow-list. `.wac` files are NOT used in the tree today (verified: `rg --files -g '*.wac' tests/` returns nothing); all composed fixtures live as pre-built `.wasm` blobs under `tests/fixtures/wasm/`.
- Existing async fixtures WIT — `tests/fixtures/40-future-scalar.wit` (`world w { export do-work: async func() -> future<u32>; import produce: async func() -> future<u32>; }`), `41-stream-bytes.wit`, `42-stream-record.wit`, `43-async-cancel.wit`, `44-error-context.wit`.

### `ctx.async_surface_seen` gate

- Definition — `src/emit/mod.rs:266`. Population — `src/emit/mod.rs:371-432` (flipped when any world function surfaces `future<T>` / `stream<T>` / `error-context`).
- Usage sites in transpile — `src/emit/transpile.rs:331` and `src/emit/transpile.rs:5304` (both C6a-landed scheduler-map emission).
- The gate is the sole switch that controls emission of `JS_P3_WAITABLES` (which is where the expanded `_bridgeEndpoint` lives) and `JS_P3_SCHEDULER` (subtaskCancel resides there). C6d MUST NOT add any new gate.

## 3. Deliverables (four wins, closes out C6 arc)

1. **`_bridgeEndpoint` cross-scope trampoline** — expand the C1 stub at `src/marshal.rs:829-834` into a full signal-forwarding + refcount-pinning bridge helper. Signature stays `_bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)` per Deviation §1. New emit site: at every FromExports canon-lower whose WIT signature carries a future/stream handle across scope boundaries, the transpile-role `emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8148` grows a `WitPrimType::Endpoint { side, payload_prim }` arm that calls `_bridgeEndpoint(...)` with the source and destination scope schedulers resolved from the `_schedulers` map. (Note: `WitPrimType::Endpoint` is NEW — added in Step 2; every named enum variant below is validated as either existing at a cited line or explicitly marked NEW.)

2. **First composed-async fixture (`45-composed-async`)** — hand-authored two-scope nested component-form WAT (`tests/fixtures/wat/45-composed-async.wat`) built via `wasm-tools parse` into `tests/fixtures/wasm/45-composed-async.wasm`. WIT world: `package local:composed; world root { export do-work: async func() -> future<u32>; }` with two nested components (`producer` and `consumer`) linked so that `producer.produce()` mints the `future<u32>` and `consumer.receive(f)` calls `future.read` on it, forcing the handle to cross scope boundaries. Registered in `tests/snapshots.rs` as `#[test] fn composed_async() { run_wasm("45-composed-async", "45-composed-async", Some("root")); }` near L104. This is the ONLY snapshot that exercises the transpile-role `AsyncIntrinsic` dispatch arm end-to-end; fixtures 40-44 are Consumer-role single-scope and never reach `resolve_core_func_ref`.

3. **FutureNew / StreamNew payload-type resolution (deferred from C6c/C6b)** — extend `AsyncIntrinsicKind::FutureNew` at `src/emit/transpile.rs:1262` and `StreamNew` at L1269 to carry the wasmparser payload `ty: u32` (currently discarded by the `{ .. }` catch-all pattern at L1507/L1500 and by `map_async_intrinsic` at L3127/L3108). Add a new `fn resolve_future_stream_payload_prim(wiring: &Wiring, scope_path: &[u32], ty_idx: u32) -> Option<WitPrimType>` helper next to `detect_scope_primaries` at `src/emit/transpile.rs:7532`; walks `scope.comp_type_provenance` (populated at `src/emit/transpile.rs:1668`) for `ComponentDefinedType::Future(Some(vt))` / `Stream(Some(vt))` at the given `ty_idx`, returning the resolved `WitPrimType` for the inner `ComponentValType` via the existing `defined_to_prim` machinery at `src/emit/transpile.rs:2322`. Extract `element_descriptor_pair`'s JS-literal generation from `src/emit/js.rs:1970-2015` into a shared free function `element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` (living in `src/emit/js.rs` — the same file, exposed as `pub(crate)`) so `emit_async_intrinsic_dispatch` can call it from transpile-side. Rewrite the fail-loud stub at `src/emit/transpile.rs:6229-6233` to emit real dispatchers.

4. **CANCELLED_* variant activation in `subtaskCancel`** — rewrite `src/marshal.rs:1873-1878` to look up the subtask waitable's underlying `Task`, inspect `task.state`, and return the spec-correct `SUBTASK_CANCELLED_BEFORE_STARTED` (task was still `STATE_STARTING` when cancel arrived — the async body hadn't started running), `SUBTASK_CANCELLED_BEFORE_RETURNED` (task was `STATE_STARTED` or `STATE_CANCEL_PENDING` — body was running but hadn't called `taskReturn`), or `SUBTASK_RETURNED` (task was `STATE_RETURNED` — cancel is a no-op). Also actively fire `t.abort.abort(new DOMException("cancelled", "AbortError"))` so the running async body observes the AbortSignal (matches parent `docs/design-async-phase-c.md` §F29 discipline). C6c's placeholder `return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED` — which incorrectly reported STARTED for every cancel-before-return case — is replaced verbatim.

## 4. Prior art the design parallels

The Option E Phase 2ℓ.12 (V7) rep-as-handle cross-scope resource trampoline is the load-bearing prior art. Verified anchors:

| Concern | Resource-side (existing) | C6d future/stream-side (parallel) |
|---|---|---|
| Handle-table lookup | `HANDLE_TABLES[srcScopeIndex].slots[handle]` at `src/marshal.rs:294` | `_lookupScheduler(srcSchedulers, srcInstance)._waitables.get(srcHandle)` |
| Cross-scope translate | `_translateHandle(srcScopeIndex, dstScopeIndex, handle, borrowOverride)` at `src/marshal.rs:288-330` | `_bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)` (this design) |
| Fallback scan | Iterate every `HANDLE_TABLES[i]` if primary miss (L299-L313) | Iterate every entry in `srcSchedulers.values()` if primary miss (Deviation §3) |
| Fail-loud policy | `throw new Error("resource handle X not present in scope Y (freed or out-of-range)")` at L315 | `throw new Error("_bridgeEndpoint: handle X not present in source scope's scheduler")` — same shape |
| Emit-time call site | `emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8281` emits `const {dst_handle} = _translateHandle({idx}, {idx}, {handle_slot}, {borrow});` inside the `WitPrimType::Handle` arm at L8251-L8288 | `emit_cross_scope_trampoline_body` grows a new `WitPrimType::Endpoint { side, payload_prim }` arm that emits `const {dst_handle} = _bridgeEndpoint(srcSchedulers, srcInstance, {handle_slot}, dstSchedulers, dstInstance, {side_literal}, {elemDesc_literal});` |
| Cross-scope closure captures | `srcMem` / `dstMem` / `dstRealloc` captured at trampoline construction (see `emit_cross_scope_trampoline_body` locals — `let src_key = scope_key_str(src_scope_path)` at L8157) | Additionally capture `srcSchedulers` / `srcInstance` / `dstSchedulers` / `dstInstance` — all in the same enclosing JS scope where the trampoline closes over `_scopeMem[<src_key>]` |
| Type-index resolution | `WitPrimType::Handle { borrow, resource_scope_idx }` at `src/emit/transpile.rs:703` — carries resource-scope index recovered from `ctx.resources` | `WitPrimType::Endpoint { side, payload_prim: Box<WitPrimType> }` (NEW) — carries payload scalar prim recovered from `resolve_future_stream_payload_prim` per Deliverable 3 |

The DEEP structural parallel is that both trampolines answer the same question ("caller passes a scope-owned index; produce the destination-scope equivalent index in whatever the destination scope's table registration API is") but through different tables:

- Resources → `HANDLE_TABLES[dstScopeIndex]` (module-scope array, keyed by scope index).
- Futures/streams → `dstSchedulers.get(dstInstance)._waitables` (per-scheduler unified table, keyed by scheduler-owned entry).

Both use the ambient `_scopeMem[<key>]` / `_scopeRealloc[<key>]` registries emitted by `emit_scope_primary_registry` at `src/emit/transpile.rs:7638`. The C6a `_schedulers` map at `src/emit/transpile.rs:5313` is the additional substrate C6d consumes but the resource path does not.

Where the parallel diverges: `_translateHandle` re-mints a fresh handle in the destination table (same rep, same or renewed own/borrow flag) — endpoint state is stateless / structural. `_bridgeEndpoint` cannot re-mint because the destination scheduler's endpoint state (`pending`, `state = open|closing|closed`, peer link) is a live rendezvous slot; the correct semantics is to **pair** — install a NEW writable in dst that forwards signals from the src readable, or vice versa, per Deviation §2. This is why `_bridgeEndpoint` has NO fast "same table = pass-through" branch (contrast `src/marshal.rs:326-328`).

## 5. Design deviations from parent doc / task text

Numbered; each states the spec + the divergence + the reason.

**§1. `_bridgeEndpoint` signature: `(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)` NOT the C1 stub's `(srcCiIdx, argHandle, dstCiIdx, side, elemTy)`.** The C1 stub at `src/marshal.rs:829` used scope-index integers (`srcCiIdx` / `dstCiIdx`) as a placeholder before the C6a `_schedulers` Map existed. Distilled C6d passes the scheduler-map + instance-object pair directly — matches the `_lookupScheduler(schedulers, instance)` surface at `src/marshal.rs:1997`, avoids threading a reverse `instance_of_scope_idx` table through the trampoline, and mirrors the parameter shape the transpile emit already has in scope (`_schedulers`, `_instances[N]`). The `elemTy` parameter graduates to a full `elemDesc = { copy, serialize }` object — the same shape `Scheduler.futureNew(elemDesc)` at `src/marshal.rs:1248` and `Scheduler.streamNew(elemDesc)` at L1334 accept, and the same shape `element_descriptor_pair_for_prim` (NEW helper per Deliverable 3) generates. This unifies the descriptor pipeline: consumer-role wrap sites, transpile-role AsyncIntrinsic dispatch, and cross-scope bridge all synthesize the same object.

**§2. `_bridgeEndpoint` does NOT re-mint a handle — it installs a *paired* endpoint that forwards signals and copies bytes through the destination scheduler's ambient memory.** The obvious "handle translation" (like `_translateHandle`'s copy-and-rewrite) does not work because future/stream endpoints have per-scheduler live state (pending rendezvous, peer pointer, closed flag). Distilled C6d: `_bridgeEndpoint` calls `dstScheduler.futureNew(elemDesc)` (or `streamNew(elemDesc)` when `side === "stream"`) to allocate a fresh peer pair `[dstReadHandle, dstWriteHandle]` in the destination scope, then wires a background pump: for `side === "readable"` (source is a *readable* being handed to consumer, which needs to *read* from it) the pump reads one element from src via `srcScheduler.futureRead(srcHandle, ptr, 1)`, writes it into dst via `dstScheduler.futureWrite(dstWriteHandle, ptr, 1)`; for `side === "writable"` symmetric. When src closes (peer signal `SIGNAL_CLOSED`), the pump calls `dstScheduler.futureDropWritable(dstWriteHandle)`. When src faults (peer signal `SIGNAL_ABORTED`), the pump calls `dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED)` — reuses C6c's `futureAbort` at `src/marshal.rs:1917`. Returns `dstReadHandle` (or `dstWriteHandle`) to the caller. *Alternative rejected:* a "zero-copy" shared-rec pattern where dst's `Waitable.rec` points at src's `rec` directly. Rejected because src's rec's `copy` closure closes over `srcScheduler.memory` — invoking it from a dst-side rendezvous would write to the wrong buffer. The pump-and-copy approach is O(bytes) per element but correct across memories.

**§3. `_bridgeEndpoint` scans `srcSchedulers.values()` on primary miss.** Parent `docs/design-async-phase-c.md` §Cross-scope trampoline (F22) does not specify miss handling. Mirroring `_translateHandle`'s fallback scan at `src/marshal.rs:299-313` — when wac-plug's shared-table linking makes the caller-provided scope wrong — the distilled `_bridgeEndpoint` iterates every scheduler in `srcSchedulers` looking for a `_waitables` entry with the given `srcHandle`. If found, that scheduler becomes the effective source. If not, throw a `"handle X not present in any source-scope scheduler"` fail-loud error — matches the resource-side discipline that "silent misdispatch is the worst outcome". *Alternative rejected:* pin the primary scheduler lookup by requiring an accurate `srcInstance` at every call site. Rejected because wac-plug composed shapes hand the same handle across multiple `_instances[i]` (the same core module is instantiated multiple times); a static instance-per-handle mapping would need extra bookkeeping the current wiring layer doesn't provide.

**§4. Fixture 45 is a hand-authored component-form WAT + `wasm-tools parse` binary, NOT a `wac plug`-composed .wasm.** Task text mentions "WAC-plugged world where component A produces a `future<T>` that component B consumes". Prior WAC-plug fixtures (91, 93, 94, 96, 97, 98, 9B-9I) all live as pre-built `.wasm` blobs with plug+socket WAT sources; the `wac` CLI is a build-time prerequisite that this repo does not gate CI on. Distilled C6d ships fixture 45 as a SINGLE component-form WAT (`tests/fixtures/wat/45-composed-async.wat`) — the same shape as `A1-multi-inst-nested.wat` (`tests/fixtures/wat/A1-multi-inst-nested.wat` per `tests/fixtures/wat/README.md:833`) but with an async surface. This avoids the `wac`-on-PATH dependency, keeps the build-instruction inline (`wasm-tools parse tests/fixtures/wat/45-composed-async.wat -o tests/fixtures/wasm/45-composed-async.wasm`), and still exercises the "two nested components exchange a future" invariant. *Consequence:* the transpile role's cross-scope resolver walks a hand-authored `ComponentInstance::Instantiate` chain instead of a `wac plug`-produced one; every fixture in `tests/fixtures/wat/9*.wat` today follows this discipline. See §"New fixture (45)" for the exact WAT skeleton.

**§5. `AsyncIntrinsicKind::FutureNew { ty_idx: u32 }` / `StreamNew { ty_idx: u32 }` at C6d — parent §"P3 canonical async ABI" enumerates FutureNew/StreamNew as unit variants and the current tree matches (`src/emit/transpile.rs:1262`, L1269).** The wasmparser upstream already carries the `ty: u32` payload (verified in `wasmparser-0.255.0/src/readers/component/canonicals.rs`: `StreamNew { ty: u32 }` at variant 0x0e, `FutureNew { ty: u32 }` at 0x15). Distilled C6d migrates the two variants to `FutureNew { ty_idx: u32 }` + `StreamNew { ty_idx: u32 }`. Rationale: (a) resolving the payload type at emit time requires the index and only the index — deferring resolution until emit lets us reuse the scope's already-populated `defined` map (built once per scope during `extract_boundary_sigs_all_scopes` at `src/emit/transpile.rs:1921`); (b) `map_async_intrinsic` at `src/emit/transpile.rs:3127` can trivially extract `ty` from the variant; (c) the new field is `#[allow(dead_code)]`-safe for the C6c bless (C6c's Layer-1 tests for the fail-loud stub do not assert on variant Debug repr). *Deviation from strict wire-alignment:* keeping the field name `ty_idx` rather than `ty` — the local `ty` field name on other variants (e.g. `ContextGet { ty: u8, slot: u32 }` at L1254) refers to a `valtype_to_u8` byte tag, not a component-type index; renaming for clarity avoids reader confusion.

**§6. Payload-type resolution short-circuits to `WitPrimType::Aggregate` for compound payloads at C6d.** Fixture 45's `future<u32>` payload is a scalar (matches fixture 40). Any future composed fixture with `future<record>` / `stream<list<T>>` would fall out of scope; `resolve_future_stream_payload_prim` returns `Some(WitPrimType::Aggregate)` in that case, and the emitted `element_descriptor_pair_for_prim` produces the `{ copy: () => {}, serialize: () => {} }` unit stub (already used at `src/emit/js.rs:2011-2013` for the string / Id / ErrorContext arms). Rendezvous still works — the guest observes the peer-drop / SIGNAL_ABORTED path — but element data is not copied through the bridge. A future PR extends the pair to real aggregate copies; C6d unblocks the scalar-payload lane. Justification: (a) fixture 45 is scalar; (b) parent design §"Aggregate element migration is deferred"; (c) the fail-loud alternative would make even fixture 45's `future<u32>` reach the stub for its `FutureRead`/`FutureWrite` boundary trampoline calls.

**§7. `subtaskCancel`'s CANCELLED_* discrimination reads `Task.state` from the WK_SUBTASK waitable's underlying Task object, NOT from a separate "subtask status" ABI as parent §Worked-example L1357 hinted.** Parent design imagined a scheduler-side subtask-status ledger. Distilled C6d: the WK_SUBTASK waitable IS a Task instance (registered via `this._registerWaitable(WK_SUBTASK, t)` at `src/marshal.rs:1771`), so the state is directly readable via `entry.waitable.state`. No new ledger. Task's `.state` field is set to `STATE_STARTED` at `beginHostImportSubtask` L1770 BEFORE the async IIFE begins — but the async body has not actually started running until a microtask tick. The distinction between STARTING and STARTED for cancel purposes therefore requires an additional flag `t._bodyStarted` (NEW field on Task at `src/marshal.rs:993`-adjacent) toggled inside the IIFE's first line. `subtaskCancel` inspects `t._bodyStarted`: false → SUBTASK_CANCELLED_BEFORE_STARTED, true (and state !== RETURNED) → SUBTASK_CANCELLED_BEFORE_RETURNED, RETURNED → SUBTASK_RETURNED. *Alternative rejected:* set `t.state = STATE_STARTING` at IIFE entry and flip to STATE_STARTED inside the body. Rejected because C6c's `beginHostImportSubtask` already sets STATE_STARTED at L1770 to satisfy Task's `taskReturn` state-check at L1004; downgrading would break C6c's Layer-1 test at `src/emit/mod.rs:2024`.

**§8. `_bridgeEndpoint` is gated on `ctx.async_surface_seen` (via its residence in `JS_P3_WAITABLES`, itself gated at `src/emit/mod.rs`).** No new gate.

**§9. Fixture 45 uses `world root` (not `world w`) to align with the transpile fixture-set naming convention** — every `wasm/6*-*.wasm` and `wasm/9*.wasm` fixture in the tree that goes through `run_wasm` yields `root.mjs` (verified: `ls tests/expected/63-record-component/` shows `root.mjs`). Fixture 40-44 use `w.mjs` (Consumer role); fixture 45 is transpile-role so `root.mjs`. This means fixture 45's snapshot lives at `tests/expected/45-composed-async/root.mjs` — the plural directory naming (`45-composed-async` matches the wasm-blob stem) is consistent with the `run_wasm(name, wasm_name, world)` convention.

## 6. Fence discipline (SCOPE_NOTE)

C6d MUST NOT touch (numbered — cite by number in commits):

**#1. `_makeScheduler` factory** at `src/marshal.rs:1960-1980` UNCHANGED. Fence carried from C5a/C6a/C6b/C6c. Tripwire: `rg -n "fn _makeScheduler|^function _makeScheduler" src/marshal.rs` — output line-range must match.

**#2. `_lookupScheduler` at `src/marshal.rs:1997-1999` UNCHANGED.** Signature and body byte-identical. Tripwire: `rg -n "function _lookupScheduler\(schedulers, instance\)" src/marshal.rs` must return exactly `1997:function _lookupScheduler(schedulers, instance) {` (or the same line-offset shifted by any prelude additions in Steps 1-4).

**#3. Every C4/C5a/C5b/C6a/C6b/C6c-landed Scheduler method signature is UNCHANGED.** `futureNew(elemDesc)` L1248, `streamNew(elemDesc)` L1334, `futureNewFromPromise(promise, elemDesc)` L1637, `streamNewFromAsyncIterable(iter, elemDesc)` L1681, `errorContextFromValue(err)` L1723, `liftHostImport(impl)` L1732, `beginHostImportSubtask(asyncBody, destPtr)` L1766, `futureAbort(handle, errorCode)` L1917, and all 16 C6b intrinsic dispatch methods (`taskReturn`, `taskCancel`, `contextGet/Set`, `threadYield`, `waitableSetNew/Drop/Wait/Poll`, `waitableJoin`, `subtaskDrop`, `futureCancelRead/Write`, `errorContextNewFromMemory`, `errorContextDebugMessageToMemory`). Only `subtaskCancel` (L1873) BODY changes per Deliverable 4; its signature `(handle, async_)` stays identical. Tripwire: `rg -n "^\s+(taskReturn|taskCancel|subtaskDrop|subtaskCancel|contextGet|contextSet|threadYield|waitableSetNew|waitableSetDrop|waitableJoin|waitableSetWait|waitableSetPoll|futureNew|streamNew|futureRead|futureWrite|streamRead|streamWrite|futureCancelRead|futureCancelWrite|futureDropReadable|futureDropWritable|streamDropReadable|streamDropWritable|streamCancelRead|streamCancelWrite|errorContextNew|errorContextDebugMessage|errorContextDrop|errorContextIncRef|backpressureInc|backpressureDec|callAsyncExport|drain|liftHostImport|beginHostImportSubtask|futureAbort|futureNewFromPromise|streamNewFromAsyncIterable|errorContextFromValue|errorContextNewFromMemory|errorContextDebugMessageToMemory)\(" src/marshal.rs | wc -l` — the count must be stable through Steps 1-7 (only `subtaskCancel`'s body changes; the `(` on its signature line is invariant).

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every `_wasmImports[...][...] = (...args) => { ... }` where the WIT function is NOT async and NOT `--async-imports`-matched emits pre-C6d bytes. Tripwire (after Step 7): `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` must be zero for every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*).

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline** at `src/marshal.rs:1766-1784` UNCHANGED. Specifically the `.finally` arm's `t.dropSelf()` at L1780 MUST be the sole drop site; the C6c fix `4351ccb` established that `futureAbort` does NOT drop and the caller's finally owns the drop. `subtaskCancel`'s CANCELLED_* activation MUST NOT insert a `dropSelf()` call — the abort signal fires and the IIFE's `.finally` continues to own teardown. Tripwire: `rg -n "dropSelf" src/marshal.rs` — the count of live `dropSelf()` invocations inside Scheduler methods stays at exactly the current count.

**#6. `element_descriptor_pair` closure signatures at `src/emit/js.rs:1970-2015` unchanged.** `copy(memory, srcPtr, dstPtr)` and `serialize(memory, value, dstPtr)` semantics locked at C6b. Deliverable 3 extracts a SHARED underlying helper `element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` but the JS output is byte-identical for the scalar arms. Tripwire: for fixture 40 `rg -n 'copy: \(m, src, dst\)' tests/expected/40-future-scalar/w.mjs` must return the same lines pre and post C6d.

**#7. `ctx.async_surface_seen` gate machinery UNCHANGED.** No new gate; every C6d emission piggybacks the existing gate. `JS_P3_WAITABLES` (where `_bridgeEndpoint` lives) is emitted only when async_surface_seen is true — verify via `rg -n "JS_P3_WAITABLES" src/emit/mod.rs`.

**#8. Fixture .wasm regeneration boundary.** Fixture 45's .wasm is NEW; fixtures 40-44's .wasm are NOT regenerated. Every emit-side change is JS-body / prelude only. If a Step-7 bless fails because a fixture 40-44 .wasm shape can't be marshaled by the new emit, STOP the commit and open a C8 pre-work ticket (mirrors C6c Fence #11).

**#9. `emit_cross_scope_trampoline_body` invariants** at `src/emit/transpile.rs:8148-8500+` UNCHANGED for scalar / string / list / handle arms. The new `WitPrimType::Endpoint` arm inserts BEFORE the final `_ =>` fallthrough (arm-order preserved otherwise). Tripwire: for the transpile fixture set `wasm_wit_pkg_record()` at `tests/snapshots.rs:114` and siblings, `git diff tests/expected/60-*/ tests/expected/61-*/ tests/expected/62-*/ tests/expected/63-*/` MUST be empty.

**#10. `.d.ts` fixture files unchanged for every fixture except the NEW 45.** Every `w.d.ts` / `root.d.ts` in `tests/expected/` for 03-44 / 50-72 / 80-9X stays byte-identical.

**#11. No `todo!()` / `unimplemented!()` / `panic!()` in production paths.** The FutureNew/StreamNew stubs at `src/emit/transpile.rs:6229-6233` graduate to real dispatchers; they do NOT stay as fail-loud stubs. `_bridgeEndpoint` grows a real body, does not throw for the "no matching scheduler" case UNLESS also missing in the fallback scan (then a Deviation-§3-compliant `throw new Error(...)` is the correct fail-loud).

**#12. Prior-art fence: `_translateHandle` at `src/marshal.rs:288-330` UNCHANGED.** C6d does not touch the resource-side trampoline. Tripwire: `rg -n "function _translateHandle" src/marshal.rs` returns exactly one line at 288.

## 7. Step-by-step plan (7 commits)

### Step 1 — `_bridgeEndpoint` cross-scope trampoline body

**File:** `.claude/worktrees/phase-c-c6d/src/marshal.rs`
**Anchor:** replace stub body at `src/marshal.rs:829-834` (inside `JS_P3_WAITABLES` const, before closing `"#;` at L866). Adjacent site: `_translateHandle` at L288 lives in `JS_RUNTIME` which is UNCONDITIONALLY emitted; `_bridgeEndpoint` lives in `JS_P3_WAITABLES` which is gated on `async_surface_seen` — this is why the two families cannot share the same helper file even though they parallel each other.

Rewrite `_bridgeEndpoint`:
```js
// Phase C C6d — cross-scope future/stream endpoint trampoline. Parallels
// _translateHandle (marshal.rs L288-L330) for the future/stream family:
// - Sources' waitables live inside their scheduler's _waitables table
//   (per-scheduler in C6a's per-instance _schedulers map), not the
//   module-scope HANDLE_TABLES that _translateHandle scans.
// - Endpoints have LIVE STATE (pending rendezvous, peer, closed flag),
//   so we CANNOT re-mint like _translateHandle. Instead we allocate a
//   fresh peer pair on the destination scheduler and pump signals +
//   element bytes across via a background async loop.
//
// Args:
//   srcSchedulers: Map<instance, Scheduler> — the caller-side map.
//   srcInstance:   caller-side wasm instance key into srcSchedulers.
//   srcHandle:     endpoint handle in srcScheduler._waitables.
//   dstSchedulers: Map<instance, Scheduler> — destination map (may be
//                  the same as srcSchedulers for intra-transpile bridges).
//   dstInstance:   destination-side wasm instance key.
//   side:          "future.readable" | "future.writable" | "stream.readable"
//                  | "stream.writable" — determines pump direction and
//                  which peer method (futureRead vs futureWrite) fires.
//   elemDesc:      { copy, serialize } — the payload's memory copier +
//                  value-to-memory serializer, per C6b/C6c convention.
// Returns: destination-scope endpoint handle to hand to the dst wasm.
function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc) {
    // Primary lookup.
    let srcScheduler = srcSchedulers?.get(srcInstance) ?? null;
    let srcEntry = srcScheduler?._waitables.get(srcHandle) ?? null;
    // Fallback scan — parallels _translateHandle's L299-L313 discipline
    // for wac-plug composed shapes where the caller-provided instance
    // key does not match the scheduler that actually holds the handle.
    if (!srcEntry && srcSchedulers) {
        for (const s of srcSchedulers.values()) {
            const e = s._waitables.get(srcHandle);
            if (e) { srcScheduler = s; srcEntry = e; break; }
        }
    }
    if (!srcEntry) throw new Error(
        "_bridgeEndpoint: endpoint handle " + srcHandle +
        " not present in any source-scope scheduler"
    );
    const dstScheduler = dstSchedulers?.get(dstInstance) ?? null;
    if (!dstScheduler) throw new Error(
        "_bridgeEndpoint: no destination scheduler for instance"
    );
    // Allocate the peer pair on the destination scheduler.
    const isStream = side.startsWith("stream.");
    const [dstReadHandle, dstWriteHandle] = isStream
        ? dstScheduler.streamNew(elemDesc)
        : dstScheduler.futureNew(elemDesc);
    // Background pump — one element per rendezvous (matches
    // streamNewFromAsyncIterable's per-next() discipline at L1690-L1701).
    const srcIsReadable = side.endsWith(".readable");
    (async () => {
        try {
            while (true) {
                // Allocate an 8-byte scratch slot in the DESTINATION memory
                // (that is where the copy closure ultimately reads/writes).
                const ptr = dstScheduler.realloc(0, 0, 8, 8);
                if (srcIsReadable) {
                    // Read one from src into dst-mem, then write into dst-peer.
                    const r = await (isStream
                        ? srcScheduler.streamRead(srcHandle, ptr, 1)
                        : srcScheduler.futureRead(srcHandle, ptr, 1));
                    if (r.closed) break;
                    if (r.aborted) { dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED); break; }
                    await (isStream
                        ? dstScheduler.streamWrite(dstWriteHandle, ptr, 1)
                        : dstScheduler.futureWrite(dstWriteHandle, ptr, 1));
                    if (!isStream) break;      // futures: one shot then done
                } else {
                    // Symmetric — src is writable; read from dst-peer's peer,
                    // write into src. Caller returned dstReadHandle in this
                    // orientation.
                    const r = await (isStream
                        ? dstScheduler.streamRead(dstReadHandle, ptr, 1)
                        : dstScheduler.futureRead(dstReadHandle, ptr, 1));
                    if (r.closed) break;
                    if (r.aborted) { srcScheduler.futureAbort(srcHandle, SIGNAL_ABORTED); break; }
                    await (isStream
                        ? srcScheduler.streamWrite(srcHandle, ptr, 1)
                        : srcScheduler.futureWrite(srcHandle, ptr, 1));
                    if (!isStream) break;
                }
            }
        } catch (_) {
            // Fault-propagate: the pump throw path fires SIGNAL_ABORTED
            // on the destination writable (mirrors futureNewFromPromise's
            // catch at L1664).
            if (srcIsReadable) dstScheduler.futureAbort(dstWriteHandle, SIGNAL_ABORTED);
            else               srcScheduler.futureAbort(srcHandle,       SIGNAL_ABORTED);
        } finally {
            // Owns the destination-side writable drop when source ran to
            // completion; source-side drop is the src caller's responsibility.
            if (srcIsReadable) {
                if (isStream) dstScheduler.streamDropWritable(dstWriteHandle);
                else          dstScheduler.futureDropWritable(dstWriteHandle);
            }
        }
    })();
    // Caller wanted the DESTINATION-scope handle in whichever side matches
    // the semantic role the wire is passing.
    return srcIsReadable ? dstReadHandle : dstWriteHandle;
}
```

**Estimated diff:** ~90 lines JS in `marshal.rs` (replaces the ~5-line stub). Fixtures 40-44: +85 lines each in prelude (`_bridgeEndpoint` body).

**cargo check:** green — pure additions to a JS string constant.

**Commit subject:** `feat(async-c6d): Step 1 — _bridgeEndpoint cross-scope trampoline body`

### Step 2 — Extend `WitPrimType` with `Endpoint { side, payload_prim }` variant

**File:** `.claude/worktrees/phase-c-c6d/src/emit/transpile.rs`
**Anchors:** `enum WitPrimType` at L684; insertion point after `Enum` (before `Aggregate` at L860). Also extend `AsyncIntrinsicKind::FutureNew` (L1262) and `StreamNew` (L1269) to carry `ty_idx: u32`; update `map_async_intrinsic` L3108 + L3127; update recording site L1500/L1507 (the currently-catch-all `{ .. }` patterns must extract `ty`).

Add:
```rust
// Phase C C6d — future/stream endpoint at a cross-scope boundary. The
// bridge trampoline (_bridgeEndpoint) is called for these; the payload
// prim resolves via resolve_future_stream_payload_prim (§Step 3).
Endpoint {
    /// "future.readable" | "future.writable" | "stream.readable" |
    /// "stream.writable" — matches _bridgeEndpoint's `side` arg.
    side: EndpointSide,
    /// Payload prim recovered from the wasmparser future/stream `ty`
    /// index. Aggregate for compound-payload futures (Deviation §6).
    payload_prim: Box<WitPrimType>,
},
```

Plus a new `enum EndpointSide { FutureReadable, FutureWritable, StreamReadable, StreamWritable }` (private to `transpile.rs`) with a helper `fn side_literal(&self) -> &'static str` yielding the JS string literal.

Extend `AsyncIntrinsicKind`:
```rust
FutureNew { ty_idx: u32 },
StreamNew { ty_idx: u32 },
```

Update the L1500/L1507 recording patterns to name the field:
```rust
| CanonicalFunction::StreamNew { ty }
| CanonicalFunction::FutureNew { ty }
```
and pass the `ty` through the `map_async_intrinsic` call:
```rust
CanonicalFunction::StreamNew { ty } => (K::StreamNew { ty_idx: ty }, CanonOptions::default()),
CanonicalFunction::FutureNew { ty } => (K::FutureNew { ty_idx: ty }, CanonOptions::default()),
```

**Estimated diff:** ~40 lines Rust in `transpile.rs`. ZERO fixture drift (no fixture on main hits either variant until Step 6 lands fixture 45; the AsyncIntrinsic dispatch stub at L6229 for FutureNew/StreamNew stays fail-loud until Step 3 replaces it).

**cargo check:** green — additive variant + field extension; every `AsyncIntrinsicKind` match site currently pattern-matches by name so `K::FutureNew` becomes `K::FutureNew { ty_idx: _ }` and `K::StreamNew` becomes `K::StreamNew { ty_idx: _ }` at the single dispatch site (`src/emit/transpile.rs:6229`) — that site is rewritten in Step 3.

**Commit subject:** `feat(async-c6d): Step 2 — WitPrimType::Endpoint + AsyncIntrinsicKind ty_idx`

### Step 3 — Payload-type resolver + real FutureNew/StreamNew dispatchers + shared elemDesc factory

**Files:**
- `.claude/worktrees/phase-c-c6d/src/emit/js.rs` — factor `element_descriptor_pair` at L1970-L2015 into a `pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` free function. `element_descriptor_pair(ctx, inner)` at L1970 becomes a thin wrapper that converts `Type` → `WitPrimType` via a small `wit_type_to_prim` shim then calls the shared helper.
- `.claude/worktrees/phase-c-c6d/src/emit/transpile.rs` — add `fn resolve_future_stream_payload_prim(wiring: &Wiring, scope_path: &[u32], ty_idx: u32) -> Option<WitPrimType>` next to `detect_scope_primaries` at L7532. Body walks `wiring.scope(scope_path)?.comp_type_provenance[ty_idx as usize]` — for `CompTypeProv::DefinedInline { .. }` re-walks the type via the same `defined_to_prim` at L2322 (extracted into a callable helper if not already, or re-driven from the raw scope's `ComponentDefinedType`). For `Import` / `AliasedFromInstance` / `OuterAlias` follows the alias chain; for `Other` returns `None`. When the type is `ComponentDefinedType::Future(Some(vt))` or `Stream(Some(vt))`, the inner `ComponentValType` is resolved via the scope's `defined` map (built during `extract_boundary_sigs_all_scopes` at L1921 — the map is currently local to that function; C6d threads it into a per-scope `HashMap<u32, WitPrimType>` field on `ScopeWiring` — NEW field, ~5 lines).

Rewrite `src/emit/transpile.rs:6229-6233`:
```rust
K::FutureNew { ty_idx } | K::StreamNew { ty_idx } => {
    let payload = resolve_future_stream_payload_prim(wiring, scope_path, *ty_idx)
        .unwrap_or(WitPrimType::Aggregate);
    let is_stream = matches!(kind, K::StreamNew { .. });
    let elem_desc = crate::emit::js::element_descriptor_pair_for_prim(&payload);
    let method = if is_stream { "streamNew" } else { "futureNew" };
    format!("() => {sched}.{method}({elem_desc})")
},
```

Note: `emit_async_intrinsic_dispatch` at `src/emit/transpile.rs:6194` currently takes `(kind: &AsyncIntrinsicKind, g: u32)`. Extend the signature to `(kind: &AsyncIntrinsicKind, g: u32, wiring: &Wiring, scope_path: &[u32])` — every caller (only `resolve_core_func_ref` L6158 and the test shim L6174-L6176) is updated. Test shim adds two synthetic args (`&Wiring::default(), &[]`) — the TaskReturn branch does not consume them.

**Estimated diff:** ~120 lines Rust (extraction + resolver + dispatcher rewrite + signature threading + test shim update). Fixture drift at C6d itself: ZERO for 40-44 (their imports do not surface FutureNew/StreamNew wire intrinsics); fixture 45 (Step 6) DOES exercise the new dispatchers and its snapshot bless captures them.

**cargo check:** green.

**Commit subject:** `feat(async-c6d): Step 3 — FutureNew/StreamNew payload resolution + shared elemDesc factory`

### Step 4 — `subtaskCancel` CANCELLED_* discrimination

**File:** `.claude/worktrees/phase-c-c6d/src/marshal.rs`
**Anchors:**
- `subtaskCancel(handle, async_)` at L1873-L1878 (BODY rewrite; signature unchanged).
- `beginHostImportSubtask` at L1766-L1784 (add `t._bodyStarted = false;` field initialization at L1770-adjacent; toggle to `true` at the FIRST line inside the IIFE at L1773).
- `class Task` constructor at L983-L1000 (add `this._bodyStarted = false;` field for defensive default — every Task starts un-body-started; `beginHostImportSubtask` and `liftHostImport` both flip on entry into the async body).

Rewrite `subtaskCancel`:
```js
// canon subtask.cancel — cancel subtask; discriminate CANCELLED_*
// variants by inspecting the underlying Task's state. Fires the abort
// signal so the running async body observes the cancel (§F29 in
// docs/design-async-phase-c.md).
//   Prior state STATE_STARTING + _bodyStarted=false → SUBTASK_CANCELLED_BEFORE_STARTED
//   Prior state STATE_STARTED (or CANCEL_PENDING) with _bodyStarted=true
//     but not yet RETURNED                          → SUBTASK_CANCELLED_BEFORE_RETURNED
//   Prior state STATE_RETURNED                     → SUBTASK_RETURNED (cancel is a no-op)
subtaskCancel(handle, async_) {
    const entry = this._waitables.get(handle);
    if (!entry || entry.kind !== WK_SUBTASK) {
        // Best-effort: bail out with STARTED sentinel (async caller will
        // fault-clean; sync caller retries). Matches the pre-C6d
        // permissive no-op discipline.
        return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;
    }
    const t = entry.waitable;      // WK_SUBTASK's waitable IS the Task
    const priorState        = t.state;
    const priorBodyStarted  = t._bodyStarted;
    // Fire abort so the body's await observes AbortError.
    if (priorState !== STATE_RETURNED && priorState !== STATE_DROPPED)
        t.abort.abort(new DOMException("cancelled", "AbortError"));
    if (priorState === STATE_STARTED || priorState === STATE_CANCEL_PENDING) {
        t.state = STATE_CANCEL_PENDING;
    }
    if (priorState === STATE_RETURNED)                return SUBTASK_RETURNED;
    if (!priorBodyStarted)                            return SUBTASK_CANCELLED_BEFORE_STARTED;
    return SUBTASK_CANCELLED_BEFORE_RETURNED;
    // Note: `async_` no longer changes the return code. The bit
    // controls WHETHER a subtask-status event will be enqueued (deferred
    // completion); the CODE the caller sees is the same either way per
    // the reference interpreter's subtask.cancel semantics. If a future
    // wire-level distinction re-emerges we surface it here.
}
```

Adjust `Task` constructor at L983-L1000 to add `this._bodyStarted = false;` near the existing field cluster.

Adjust `beginHostImportSubtask` at L1766-L1784 — inside the async IIFE, add `t._bodyStarted = true;` as the very first line of the `try` block (before `const value = await this._withCurrentTask(...)` at L1774):
```js
(async () => {
    try {
        t._bodyStarted = true;
        const value = await this._withCurrentTask(t, () => asyncBody());
        ...
```

Also adjust `liftHostImport` at L1732-L1750 similarly (inside the returned `async function(...args)` at L1734, first line of the try at L1739):
```js
return async function(...args) {
    const parent = self._currentTaskRef;
    const t = new Task(self, parent, "host-import");
    self.tasks.add(t);
    t.state = STATE_STARTED;
    try {
        t._bodyStarted = true;
        ...
```

**Estimated diff:** ~30 lines JS in `marshal.rs`. Fixtures 40-44: +6 lines each in prelude (subtaskCancel body ~15 lines, Task ctor +1, beginHostImportSubtask +1, liftHostImport +1 — the C6c compact `return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;` becomes ~10 lines).

**cargo check:** green.

**Commit subject:** `feat(async-c6d): Step 4 — subtaskCancel activates CANCELLED_* via Task state discrimination`

### Step 5 — Layer-1 tests (`p3_c6d_*` block)

**File:** `.claude/worktrees/phase-c-c6d/src/emit/mod.rs`
**Anchor:** end of C6c block, after final `}` of `p3_c6c_subtask_cancel_wire_values_use_named_constants` at L2120. Insert before the mod's closing `}` at L2121.

Add 7 tests (aim: 5-8 per task text; landing 7 covers all four deliverables plus the C6a-deferred transpile-driver test):

```rust
// ── Emitted-body inspection: Phase C C6d cross-scope _bridgeEndpoint +
// composed-async fixture + FutureNew/StreamNew payload resolution +
// CANCELLED_* subtask discrimination. Load-bearing for
// docs/design-async-phase-c6d-bridge-endpoint.md §Steps 1-4.

const P3_C6D_ASYNC_FIXTURE_WIT: &str = P3_C6C_ASYNC_FIXTURE_WIT;

#[test]
fn p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40() {
    let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
    // Function signature (Deviation §1 — six params) present.
    assert!(
        js.contains("function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)"),
        "expected _bridgeEndpoint six-arg signature, got:\n{js}"
    );
    // Fallback scan (Deviation §3) present.
    assert!(
        js.contains("for (const s of srcSchedulers.values())"),
        "expected _bridgeEndpoint fallback scan, got:\n{js}"
    );
    // Peer-pair allocation via scheduler.futureNew/streamNew.
    assert!(
        js.contains("dstScheduler.futureNew(elemDesc)")
            && js.contains("dstScheduler.streamNew(elemDesc)"),
        "expected peer-pair allocation via scheduler.{{future,stream}}New, got:\n{js}"
    );
    // Old C1 stub GONE.
    assert!(
        !js.contains("cross-scope future/stream bridging is not wired"),
        "C1 _bridgeEndpoint stub survived C6d, got:\n{js}"
    );
}

#[test]
fn p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape() {
    let js = emit_js(
        r#"
            package local:demo;
            world w { export log: func(msg: string); }
        "#,
        "w",
    );
    assert!(
        !js.contains("_bridgeEndpoint"),
        "sync-only fixture leaked _bridgeEndpoint, got:\n{js}"
    );
}

#[test]
fn p3_c6d_subtask_cancel_discriminates_cancelled_variants() {
    let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
    for needle in [
        "if (priorState === STATE_RETURNED)                return SUBTASK_RETURNED;",
        "if (!priorBodyStarted)                            return SUBTASK_CANCELLED_BEFORE_STARTED;",
        "return SUBTASK_CANCELLED_BEFORE_RETURNED;",
        "t.abort.abort(new DOMException(\"cancelled\", \"AbortError\"));",
    ] {
        assert!(
            js.contains(needle),
            "expected C6d subtaskCancel fragment `{needle}`, got:\n{js}"
        );
    }
    // C6c placeholder GONE.
    assert!(
        !js.contains("return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;"),
        "C6c subtaskCancel placeholder survived C6d activation, got:\n{js}"
    );
}

#[test]
fn p3_c6d_task_body_started_flag_toggled_in_scheduler_entry_points() {
    let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
    // Task ctor initialises.
    assert!(js.contains("this._bodyStarted = false;"),
        "expected Task._bodyStarted init, got:\n{js}");
    // beginHostImportSubtask + liftHostImport both flip at IIFE entry.
    let hits = js.matches("t._bodyStarted = true;").count();
    assert!(hits >= 2,
        "expected _bodyStarted=true in both entry points (>=2), got {hits}:\n{js}");
}

#[test]
fn p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub() {
    // Fixture 40 has no wire-level FutureNew (guest-lowered future.new
    // requires a canon.lower(async) with a future<T> return in a nested
    // scope — landed at fixture 45). Drive the emitter directly through
    // the test shim, extended in Step 3 to accept ty_idx.
    let dispatch = crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test(3);
    assert!(
        dispatch.contains(".futureNew({"),
        "expected FutureNew dispatch to call scheduler.futureNew, got: {dispatch}"
    );
    assert!(
        !dispatch.contains("future.new/stream.new intrinsic pending payload type resolution"),
        "C6b fail-loud stub survived C6d payload resolution, got: {dispatch}"
    );
    assert!(
        dispatch.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
        "expected u32 elemDesc.copy in FutureNew dispatch, got: {dispatch}"
    );
}

#[test]
fn p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub() {
    let dispatch = crate::emit::transpile::emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test(3);
    assert!(
        dispatch.contains(".streamNew({"),
        "expected StreamNew dispatch to call scheduler.streamNew, got: {dispatch}"
    );
    assert!(
        dispatch.contains("copy: (m, src, dst) => _writeU8(m, dst, _readU8(m, src))"),
        "expected u8 elemDesc.copy in StreamNew dispatch, got: {dispatch}"
    );
}

#[test]
fn p3_c6d_composed_async_fixture_45_snapshot_emits_bridge_site() {
    // C6a §Step 5 deferred a transpile-driver test; picked up here now
    // that fixture 45 exists as a real .wasm. Reads the blessed
    // snapshot and asserts the cross-scope bridge site appears in the
    // emitted transpile body.
    let snap = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected/45-composed-async/root.mjs"),
    ).expect("fixture 45 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async)");
    assert!(
        snap.contains("_bridgeEndpoint("),
        "fixture 45 must emit at least one _bridgeEndpoint call site, got:\n{snap}"
    );
    assert!(
        snap.contains("_lookupScheduler(_schedulers, _instances["),
        "fixture 45 must route intrinsic dispatch through _lookupScheduler, got:\n{snap}"
    );
    assert!(
        snap.contains(".futureNew({"),
        "fixture 45 must land a real futureNew dispatcher (not the C6b fail-loud stub), got:\n{snap}"
    );
}
```

The last test's `emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test` and `..._stream_new_scalar_u8_for_test` shims are NEW helpers next to `emit_async_intrinsic_dispatch_task_return_for_test` at `src/emit/transpile.rs:6174-6176`. They pass a synthetic wiring with a pre-populated `defined` map, or (simpler) short-circuit the resolver by inlining `WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4 }` directly into `element_descriptor_pair_for_prim` — see Step 3's helper factorization.

**Estimated diff:** ~180 lines Rust in `mod.rs` (7 tests + shim invocation sites).

**cargo check:** green.

**Commit subject:** `test(async-c6d): Step 5 — Layer-1 p3_c6d_* shape tests`

### Step 6 — Compose fixture 45 (composed-async two-scope hand-authored WAT)

**Files (NEW):**
- `.claude/worktrees/phase-c-c6d/tests/fixtures/wat/45-composed-async.wat` — component-form WAT with nested `$producer` and `$consumer` components. Producer exports `produce: async func() -> future<u32>`; consumer imports it (from an instance-typed import satisfied by the outer scope's `component.instantiate`) and exports `do-work: async func() -> future<u32>` at the root. The root world re-exports `consumer.do-work` as `root.do-work`. Detailed skeleton in §"New fixture (45)".
- `.claude/worktrees/phase-c-c6d/tests/fixtures/wasm/45-composed-async.wasm` — built via `wasm-tools parse tests/fixtures/wat/45-composed-async.wat -o tests/fixtures/wasm/45-composed-async.wasm`. Commit the binary blob (matches the discipline for every other pre-built fixture in `tests/fixtures/wasm/`).
- `.claude/worktrees/phase-c-c6d/tests/expected/45-composed-async/root.mjs` (auto-blessed via `BLESS=1 cargo test --test snapshots composed_async`).
- `.claude/worktrees/phase-c-c6d/tests/expected/45-composed-async/root.d.ts` (auto-blessed).
- Update `.claude/worktrees/phase-c-c6d/tests/fixtures/wat/README.md` with a `## 45-composed-async.wasm — composed-async two-scope future<u32> hand-off (Phase C C6d)` section documenting the build command (mirrors the `90-nested-simple.wasm` section format at `tests/fixtures/wat/README.md:78-92`).

**Update `.claude/worktrees/phase-c-c6d/tests/snapshots.rs`** — add one line near L104 (after `error_context()` for 44):
```rust
#[test] fn composed_async()        { run_wasm("45-composed-async", "45-composed-async", Some("root")); }
```

**Estimated diff:**
- WAT: ~100 lines (nested component authoring is verbose; parallels `A1-multi-inst-nested.wat` size).
- wasm blob: ~2-3 KB binary.
- snapshots.rs: +1 line.
- README.md: ~15 lines documentation.
- Blessed snapshot: ~600-800 lines (transpile-role fixtures average ~800 lines per `tests/expected/63-record-component/root.mjs`).

**cargo check:** green.

**Commit subject:** `feat(async-c6d): Step 6 — composed-async fixture 45 (two-scope future<u32> hand-off)`

### Step 7 — Re-bless fixtures 40-44 (prelude drift for `_bridgeEndpoint` body + `subtaskCancel` refactor) + bless fixture 45 snapshot

Run `BLESS=1 cargo test --test snapshots future_scalar stream_bytes stream_record async_cancel error_context composed_async`.

Expected diff per fixture:

- **Fixture 40-44 (async, Consumer-role, all 5)**:
  - **+~85 lines** in prelude for the `_bridgeEndpoint` full body (replaces ~5-line stub — net +80).
  - **+~10 lines** in prelude for `subtaskCancel` state-discrimination refactor.
  - **+1 line** in `Task` constructor (`this._bodyStarted = false;`).
  - **+1 line each** in `beginHostImportSubtask` + `liftHostImport` IIFE entries.
  - **Zero changes** to `_wasmImports[...]` wrap-site text.
  - **Zero changes** to any other wrap-site or `_exports[...]` text.

- **Fixture 45 (NEW, transpile-role)**: full ~700-line snapshot blessed. Must contain (asserted by the Layer-1 test in Step 5):
  - `_bridgeEndpoint(` call site — for the future<u32> handle crossing the producer → consumer scope boundary.
  - `_lookupScheduler(_schedulers, _instances[N])` inside the AsyncIntrinsic dispatch closures.
  - `.futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` for the guest-lowered `future.new` at the producer scope.

- **All other fixtures (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, 40-44 non-prelude)**: BYTE-IDENTICAL.

**Critical:** run `cargo test --test snapshots` (no BLESS) AFTER blessing to confirm every non-{40,41,42,43,44,45} snapshot stays byte-identical.

**Estimated diff:** across the 5 async fixtures ~500 lines total prelude diff; fixture 45 ~700-line NEW file; ~10-line docs README diff; 1-line `tests/snapshots.rs`.

**Commit subject:** `test(async-c6d): Step 7 — re-bless fixtures 40-44 for _bridgeEndpoint + fixture 45 snapshot`

## 8. New Layer-1 shape tests (assertion strategy)

Each test's non-vacuous refutation strategy:

1. **`p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40`** — Non-vacuous because a naive Step 1 that landed the body but forgot to remove the C1 stub comment would pass every positive assertion; the negative assertion `!js.contains("cross-scope future/stream bridging is not wired")` catches it. Also asserts the six-arg signature (Deviation §1) — a regression that reverts to `_bridgeEndpoint(srcCiIdx, argHandle, dstCiIdx, side, elemTy)` would silently compile but the fixture 45 snapshot would fail (its call sites use the new signature).

2. **`p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape`** — Non-vacuous. Fence #7 requires `_bridgeEndpoint` stays inside `JS_P3_WAITABLES` (gated). A misplaced insert into `JS_RUNTIME` (unconditional) would leak into every sync fixture and this test catches it before Step 7's bless would.

3. **`p3_c6d_subtask_cancel_discriminates_cancelled_variants`** — Non-vacuous. Deliverable 4 replaces the C6c placeholder; without the positive assertion the fixture 40-44 re-bless could silently accept a mixed state (constants defined but return path uses the placeholder). The negative assertion locks the placeholder gone.

4. **`p3_c6d_task_body_started_flag_toggled_in_scheduler_entry_points`** — Non-vacuous. Deviation §7 introduces `_bodyStarted` as the discriminator between STARTING and STARTED for cancel purposes. A regression that flips only in `beginHostImportSubtask` but forgets `liftHostImport` would let cancels during `liftHostImport`-hosted tasks return SUBTASK_CANCELLED_BEFORE_STARTED incorrectly. The `>=2` occurrence check refutes.

5. **`p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub`** — Non-vacuous. Deliverable 3 replaces the C6b fail-loud stub at `src/emit/transpile.rs:6229`. Without this test a naive Step 3 that changed the dispatch match arm shape but forgot to remove the stub string would silently produce a dispatcher that references `.futureNew(...)` but retains the stub — the negative `!js.contains("future.new/stream.new intrinsic pending payload type resolution")` catches it. Also refutes a regression that ships FutureNew dispatch but with a stub elemDesc — the positive assertion on the u32 `copy` closure locks the shared factory contract.

6. **`p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub`** — Non-vacuous mirror of #5 for StreamNew (a naive Step 3 that patched only the FutureNew arm and forgot StreamNew would pass #5 but fail #6).

7. **`p3_c6d_composed_async_fixture_45_snapshot_emits_bridge_site`** — Non-vacuous. Fixture 45's snapshot is the ONLY place `_bridgeEndpoint(` appears as a call site in the tree (fixtures 40-44 have it only in prelude). This test reads the blessed file directly and asserts three end-to-end shape invariants: bridge call site present, `_lookupScheduler` routing used (C6a substrate live), and the real `.futureNew({...})` dispatch (Deliverable 3 wired). A snapshot bless that "worked" but lost the bridge site (e.g. because `emit_cross_scope_trampoline_body`'s new `Endpoint` arm was gated on the wrong condition) would fail this test.

## 9. New fixture (45) — full spec

### Directory layout

```
tests/fixtures/wat/45-composed-async.wat       (NEW)
tests/fixtures/wasm/45-composed-async.wasm     (NEW, built from .wat)
tests/expected/45-composed-async/root.mjs      (NEW, auto-blessed)
tests/expected/45-composed-async/root.d.ts     (NEW, auto-blessed)
tests/snapshots.rs:104-adjacent                (+1 test line)
tests/fixtures/wat/README.md                   (+~15 doc lines)
```

### Component-form WAT skeleton

`tests/fixtures/wat/45-composed-async.wat`:
```wasm
;; Fixture 45 — composed-async future<u32> hand-off between two nested
;; components. Producer canon-lifts `produce: async func() -> future<u32>`;
;; consumer canon-lowers it (importing an instance from the outer scope)
;; and re-exports as `do-work`. The root world exports `do-work`, so the
;; transpile emitter must synthesise a cross-scope bridge on the
;; future<u32> handle when it flows from producer → consumer.
(component $root
  (component $producer
    (core module $prod_mod
      (memory (export "memory") 1)
      (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (func (export "prod_produce") (param i32) i32.const 0)     ;; canon-lowered wire
      (func (export "prod_future_new") (result i32 i32) unreachable)
      ;; ... additional exports the canon-lift needs for the async ABI
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "memory"      (core memory $prod_mem))
    (alias core export $prod_ci "cabi_realloc" (core func $prod_realloc))
    ;; canon lift `produce: async func() -> future<u32>`
    (func $produce (result (future u32))
      (canon lift (core func $prod_ci "prod_produce")
        (memory $prod_mem) (realloc $prod_realloc)
        async (callback (core func $prod_ci "cb"))))
    (export "produce" (func $produce))
  )
  (instance $prod_inst (instantiate $producer))

  (component $consumer
    (import "prod" (instance $imp
      (export "produce" (func (result (future u32))))))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (memory (export "memory") 1)
      (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (func (import "cons_wire" "produce") (result i32))         ;; canon-lowered
      (func (import "cons_wire" "future.read") (param i32 i32) (result i32))
      (func (export "cons_do_work") (param i32) i32.const 0)
      ;; ... callback / task.return / future.drop-readable imports
    )
    (core func $lowered_produce
      (canon lower (func $import_produce) async))
    (core func $future_read_u32
      (canon future.new (type 0)))    ;; ty index 0 = future<u32>
    (core instance $cons_ci (instantiate $cons_mod
      (with "cons_wire" (instance
        (export "produce"    (core func $lowered_produce))
        (export "future.read" (core func (canon future.read (type 0)))))
    )))
    (alias core export $cons_ci "memory"        (core memory $cons_mem))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))
    (func $do_work (result (future u32))
      (canon lift (core func $cons_ci "cons_do_work")
        (memory $cons_mem) (realloc $cons_realloc)
        async (callback (core func $cons_ci "cb"))))
    (export "do-work" (func $do_work))
  )
  (instance $cons_inst (instantiate $consumer
    (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
```

(Exact opcodes are approximate — the author refines each `canon` block against `wasm-tools validate` iteratively; the key structural invariants are: two nested components, producer canon-lifts `future<u32>`, consumer's `canon lower async` on the imported `produce` mints an async subtask whose return-value is a `future<u32>` handle in producer's scope, and the consumer's own canon-lift lifts a fresh `future<u32>` handle in consumer's scope. The transpile emitter observes the cross-scope handle flow and inserts `_bridgeEndpoint` at the boundary.)

### Expected `root.mjs` snapshot skeleton (structural — asserted by Layer-1 test)

Every claim below is what the Layer-1 test `p3_c6d_composed_async_fixture_45_snapshot_emits_bridge_site` will refute if absent:

- **Prelude** — `JS_RUNTIME` + `JS_P3_WAITABLES` (with the new `_bridgeEndpoint` body) + `JS_P3_SCHEDULER` (with all C6a/b/c/d additions). Prelude is IDENTICAL to fixtures 40-44's prelude at this point (all async fixtures share the gated preludes).
- **`instantiate()` body**:
  - `_instances = new Array(2)` (producer + consumer core instances).
  - `_scopeMem["p:0"]` and `_scopeMem["p:1"]` populated by `emit_scope_primary_registry` for the two scopes.
  - `_schedulers = new Map();` + two `_schedulers.set(_instances[0], _makeScheduler(_instances[0], { memory: _scopeMem["p:0"], realloc: _scopeRealloc["p:0"] }));` and similarly for `_instances[1]`.
  - `const _scheduler = _schedulers.get(_instances[<primary>]);` (the primary alias).
- **Cross-scope bridge site** — inside the consumer's FromExports bag for the `cons_wire` import: the lowered `produce` call trampolines from consumer scope back into producer's scope. The `future<u32>` return handle flows from producer-scope to consumer-scope, triggering `_bridgeEndpoint(_schedulers, _instances[0], <produced_handle>, _schedulers, _instances[1], "future.readable", { copy: (m,src,dst) => _writeU32(m,dst,_readU32(m,src)), serialize: (m,val,dst) => _writeU32(m,dst,val) })`.
- **AsyncIntrinsic dispatch closures** — the consumer's `canon future.new (type 0)` and `canon future.read` intrinsics resolve to `(_lookupScheduler(_schedulers, _instances[1]) ?? _scheduler).futureNew({ copy: ..., serialize: ... })` and `(_lookupScheduler(_schedulers, _instances[1]) ?? _scheduler).futureRead(h, p, 1)` respectively (C6b substrate + C6d payload-typed dispatchers).
- **`_exports["do-work"]`** — same async-lift wrapper shape fixtures 40-44 use (`_scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]))`).

### What fixture 45 proves that fixtures 40-44 don't

- **Cross-scope handle flow.** Fixtures 40-44 are single-instance; the `_bridgeEndpoint` body is emitted in their prelude but never called. Fixture 45's snapshot contains a live `_bridgeEndpoint(` call site — the ONLY such site in the tree.
- **Transpile-role AsyncIntrinsic dispatch.** Fixtures 40-44 are Consumer-role; they never surface P3 wire intrinsics as `_wasmImports[...]` entries. Fixture 45's consumer nested-component canon-lowers `future.new`, `future.read`, `future.drop-readable`, `task.return`, etc.; each resolves through `resolve_core_func_ref`'s AsyncIntrinsic arm at `src/emit/transpile.rs:6139`. This is the FIRST snapshot that exercises the C6b + C6d intrinsic dispatch end-to-end.
- **FutureNew payload-type resolution.** Fixture 45 has a `canon future.new (type 0)` in the consumer scope; C6d's resolver walks the scope's `comp_type_provenance` to recover `future<u32>` and emits the real `.futureNew({...})` dispatch. Fixtures 40-44 never surface a guest-lowered future.new (their futures are created via `_scheduler.futureNewFromPromise`, host-side).
- **Per-instance scheduler map exercised.** Fixtures 40-44 have `_schedulers` populated with exactly one entry (single-instance fallthrough). Fixture 45 has two entries (producer + consumer); the AsyncIntrinsic dispatch closures use `_lookupScheduler` to disambiguate.
- **CANCELLED_* discrimination pathway.** Fixture 45's async producer + consumer chain means a `subtask.cancel` at consumer against the producer's produce-subtask reaches the new state-discriminating `subtaskCancel` at `src/marshal.rs:1873`. The snapshot's prelude contains the discrimination code; runtime exercise is a future C8 concern.

## 10. Verification plan (Verify agent adversarial checklist)

The Verify agent should probe each concern below and refute the design if any fails:

1. **`_bridgeEndpoint` closure captures.** Verify the generated transpile body's `_bridgeEndpoint(...)` call site closes over the correct `_schedulers` (single map for the whole world) + `_instances[N]` (the specific instance-object references). Refutation: if the arrow captures `_scheduler` (ambient alias) instead of `_schedulers`, the multi-scope routing collapses to single-scope and fixture 45's bridge silently misdispatches.

2. **`_bridgeEndpoint` `side` string alignment.** Verify the four `side` strings emitted at trampoline sites match the four strings the runtime body inspects (`"future.readable"`, `"future.writable"`, `"stream.readable"`, `"stream.writable"`). A typo (`"future-readable"`) would cause an incorrect `srcIsReadable` and pump direction inverts.

3. **`_bridgeEndpoint` background pump termination.** The IIFE inside `_bridgeEndpoint` must terminate after ONE iteration for futures (single-shot semantics) and continue for streams. Verify by inspecting the body: `if (!isStream) break;` appears in BOTH arms of the `srcIsReadable` conditional.

4. **`futureAbort` distinct from `futureDrop*`.** The pump's catch arm fires `futureAbort(dstWriteHandle, SIGNAL_ABORTED)`, and the finally arm fires `futureDropWritable(dstWriteHandle)`. Verify these are DISTINCT method names on Scheduler at `src/marshal.rs:1324-L1329` (drop) vs `src/marshal.rs:1917` (abort) — fence #3 requires unchanged signatures.

5. **`subtaskCancel` refactor cannot lose the entry check.** The C6c body checked `entry.waitable.cancel` typeof (a soft no-op path). C6d's rewrite must NOT accidentally dereference `entry.waitable.state` when `entry === undefined` (handle-table miss). Verify the guard `if (!entry || entry.kind !== WK_SUBTASK)` is present.

6. **`_bodyStarted` field placement.** Task's `_bodyStarted = false` must be a per-instance field, NOT a prototype/static field. Verify by searching for `this._bodyStarted = false;` (per-instance) and confirming no `Task.prototype._bodyStarted =` (shared state).

7. **FutureNew/StreamNew `ty_idx` propagation.** Verify the wasmparser variant's `ty` is not silently dropped again anywhere between recording (`src/emit/transpile.rs:1500-L1533`) and dispatch (L6229). A regression that shortcuts back to unit variant would collapse the resolver.

8. **`element_descriptor_pair_for_prim` extraction preserves byte identity.** The Step 3 refactor must produce byte-identical `{ copy, serialize }` output for the scalar arms. Verify by diffing `element_descriptor_pair(ctx, Some(&Type::U32))` vs `element_descriptor_pair_for_prim(&WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4 })` — they MUST return the same string. Fence #6 caught by regression.

9. **`ctx.async_surface_seen` gate coverage.** Verify that every new emission (bridge body, subtaskCancel refactor, FutureNew dispatcher) lives inside a gated const string OR is only reached from a gated code path. Refutation: emit a sync fixture 03 and confirm zero of `_bridgeEndpoint`, `SUBTASK_CANCELLED_BEFORE_STARTED`, `.futureNew({` appear in the output.

10. **Fence #4 (sync-only invariant).** Run `cargo test --test snapshots` post-bless and confirm the diff set is exactly `{40, 41, 42, 43, 44, 45}`. Any sync fixture drift is a fence violation — revert Step 7 and re-diagnose the gate.

11. **Fixture 45 WAT compilability.** Verify `wasm-tools validate tests/fixtures/wasm/45-composed-async.wasm` returns clean. If the hand-authored WAT fails validation (canonical-ABI type mismatches are common), the fixture must be revised — DO NOT ship a wasm blob that `wasm-tools` rejects.

12. **Bridge pump does not block export completion.** The IIFE inside `_bridgeEndpoint` uses `queueMicrotask`-based awaits; it must not `await` on any external Promise chain that could deadlock export completion. Verify by inspecting: the pump only awaits `srcScheduler.futureRead/futureWrite` / `dstScheduler.futureWrite/futureRead` calls (all resolve via the scheduler's own signal mechanism).

## 11. Task closeout — Task #29 completion note

When the C6d PR lands on main, write to Task #29's completion note:

```
Phase C C6d LANDED — closes out the C6 arc.

Deliverables:
- _bridgeEndpoint cross-scope trampoline (marshal.rs:829 stub → full
  body); parallels _translateHandle (marshal.rs:288) for future/stream.
- Composed-async fixture 45 (tests/fixtures/wat/45-composed-async.wat +
  tests/fixtures/wasm/45-composed-async.wasm + tests/expected/45-
  composed-async/root.mjs); first snapshot to exercise the transpile-
  role AsyncIntrinsic dispatch arm end-to-end AND the _bridgeEndpoint
  call site.
- FutureNew / StreamNew payload-type resolution activated —
  AsyncIntrinsicKind::{FutureNew, StreamNew} now carry ty_idx; new
  resolve_future_stream_payload_prim walks the scope's
  comp_type_provenance; emit_async_intrinsic_dispatch (transpile.rs:6229)
  emits real .futureNew / .streamNew dispatchers with elemDesc built
  through the shared element_descriptor_pair_for_prim factory.
- subtaskCancel (marshal.rs:1873) discriminates SUBTASK_CANCELLED_
  BEFORE_STARTED vs BEFORE_RETURNED via Task._bodyStarted (new field);
  fires the AbortController so the running async body observes
  cancellation.

Layer-1 tests added: 7 (p3_c6d_*). Fixture 45 blessed. Fixtures 40-44
re-blessed for prelude drift only (no wrap-site text changes).

Fences held:
- Sync-only invariant preserved (~40 sync fixtures byte-identical).
- No .d.ts drift for 03-44 / 50-72 / 80-9X (fixture 45's .d.ts is new).
- C6a/b/c method signatures unchanged.
- ctx.async_surface_seen gate unchanged.
- No .wasm regeneration of fixtures 40-44 (only fixture 45 adds a
  new .wasm blob; runtime verification of the P3 shape is C8).

Follow-ups (out of scope for C6d):
- C7: CLI --async-abi flag toggles the sync-arrow shape at emit time
  (emit_import_wrap_open at src/emit/js.rs:2484 is the gate).
- C8: wasmtime round-trip harness; fixture 45 becomes the seed for
  cross-runtime cross-scope verification.
- Aggregate payload types in future/stream/error-context positions
  (Deviation §6 — currently degrades to unit-stub elemDesc).
- Bridge pump batched multi-element rendezvous for streams (currently
  one-element per iteration).

Test tally target after C6d:
- Default: ~256 → ~263 (+7 p3_c6d_* tests).
- Snapshots: 40 → 41 (fixture 45 added; 40-44 re-blessed; 0 sync drift).
```
