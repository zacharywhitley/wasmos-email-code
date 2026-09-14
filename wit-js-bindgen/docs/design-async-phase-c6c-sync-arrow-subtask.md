# Phase C — C6c sync-arrow calling convention + SUBTASK_STARTING/RETURNED/CANCELLED + _packSubtaskResult + beginHostImportSubtask + futureAbort with distinct error codes (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C6c PR. Follows C6a (`docs/design-async-phase-c6a-scheduler-map.md`) and C6b (`docs/design-async-phase-c6b-intrinsics-wiring.md`) as substrate; feeds C6d (cross-scope `_bridgeEndpoint` + composed-async fixture), C7 (CLI `--async-abi` flag), C8 (wasmtime round-trip harness).

## 1. Executive summary

Land the parent §Worked-example "writable-future lower" shape on the emit side: rewrite the async-import wrap sites in `src/emit/js.rs` from
`{prefix="async "}(...args) => { <body>; return _scheduler.futureNewFromPromise(...); }`
to the parent's sync-arrow / packed-subtask-result shape
`(...args) => _packSubtaskResult(SUBTASK_STARTING, _scheduler.beginHostImportSubtask(async () => { <body> }, args[args.length-1]))`.
Add the `SUBTASK_*` wire constants and a new `beginHostImportSubtask(asyncBody, destPtr?)` method on `class Scheduler` that owns subtask handle allocation + return-slot lifting. Replace the C5b "CLOSED-swallow" catch arms in `futureNewFromPromise` / `streamNewFromAsyncIterable` with a real `futureAbort(handle, errorCode)` that fires a new `SIGNAL_ABORTED` code distinct from the existing `SIGNAL_CLOSED` peer-drop path. Repoint the C6b placeholder at `src/marshal.rs:1802` (`return async_ ? 0 : 1;`) to named `SUBTASK_STARTED` / `SUBTASK_RETURNED` constants — same numeric wire values corrected to spec (1 / 2, not 0 / 1). Only async-import wrap sites (`f.kind.is_async() || ctx.options.async_imports.matches(...)`) migrate; sync-import wrap sites and every non-async fixture stay byte-identical. Fixture .wasm binaries are NOT regenerated at C6c — the guest-side canon.lower(async) ABI change is emit-shape only and any runtime round-trip verification is deferred to C8.

## 2. Scope table

| File | Lines added / changed | Kind |
|---|---|---|
| `src/marshal.rs` | ~90 | `SUBTASK_*` + `SIGNAL_*` constants (~10), `beginHostImportSubtask` method (~35), `futureAbort` method (~25), catch-arm rewrite in `futureNewFromPromise` / `streamNewFromAsyncIterable` (~8), `subtaskCancel` refactor to named constants (~4), banner comment updates (~10) |
| `src/emit/js.rs` | ~80 | New helper `emit_async_import_wrap_open(f, ...) -> (open, close)` OR inline rewrite at up to 10 async-import wrap sites (see §Anchors); no touch to sync-import wrap sites; `emit_import_body_mem` grows a small `async_lower_wrap` branch to emit the async-body-passed-to-beginHostImportSubtask shape when the wrap-site marked it |
| `src/emit/mod.rs` | ~180 | 6 Layer-1 `p3_c6c_*` shape tests + shared WIT fixture consts (mirror C6b's block at L1836-L1980) |
| `tests/expected/40-future-scalar/w.mjs` | +~55, -~2 | prelude: `SUBTASK_*` / `SIGNAL_*` const block, `beginHostImportSubtask`, `futureAbort`, `subtaskCancel` refactor; body: 1 wrap-site rewrite (`_wasmImports["$root"]["produce"]`) |
| `tests/expected/41-stream-bytes/w.mjs` | +~50, -~1 | prelude same; body has no async-import wrap site |
| `tests/expected/42-stream-record/w.mjs` | +~50, -~1 | same |
| `tests/expected/43-async-cancel/w.mjs` | +~50, -~1 | same; `subtaskCancel` line refactor exercised (though no async import) |
| `tests/expected/44-error-context/w.mjs` | +~50, -~1 | same |
| all non-40-44 fixtures | 0 | sync-only invariant |
| `docs/design-async-phase-c6c-*.md` | new, ~600 | this document |

Total: ~450 lines added excluding fixture reblesses and this design doc. Fixture reblesses ~250 lines net across five fixtures (mostly prelude additions). Seven commits recommended (Steps 1–7). Well under the C6b baseline (~1000 LoC).

## 3. Anchors (verified against worktree tip `d2cc0f0`)

### Existing constants / helpers in the JS prelude (`src/marshal.rs`)

- `const EVENT_*` block — `src/marshal.rs:902-908`.
- `const CALLBACK_*` block — `src/marshal.rs:913-916`.
- `const WK_*` block — `src/marshal.rs:922-927`.
- `const STATE_STARTING = 0; ... STATE_DROPPED = 4;` block — `src/marshal.rs:934-938`. **New `SUBTASK_*` and `SIGNAL_*` const blocks land right after this block at ~L939, before the `Task` class opens at L962.**
- `function _unpackCallback(packed)` — `src/marshal.rs:942-944`.
- `function _packSubtaskResult(state, subtaskHandle)` — `src/marshal.rs:948-950`. **Signature already correct; shift amount already 4; mask already `0xf` = 4-bit status field. Keep verbatim; only rename the first-arg name `state` → `status` if C6c review prefers (see §Design deviations).**

### `class Scheduler` insertion points (`src/marshal.rs`)

- `class Scheduler` opens — `src/marshal.rs:1161`.
- C5b bridge `futureNewFromPromise(promise, elemDesc)` — `src/marshal.rs:1617-1643`. Catch arm at L1634-L1637 is the "swallow as CLOSED" site to refactor.
- C5b bridge `streamNewFromAsyncIterable(iter, elemDesc)` — `src/marshal.rs:1650-1678`. Catch arm at L1671-L1673 mirrors.
- `liftHostImport(impl)` — `src/marshal.rs:1693-1711`. **`beginHostImportSubtask` lands right after this method (before the C6b banner at L1713), matching the C6b block's placement discipline.**
- C6b `subtaskCancel(handle, async_)` at `src/marshal.rs:1798-1803` — L1802 is the `return async_ ? 0 : 1;` sentinel that Step 5 replaces with named constants.
- `class Scheduler` closes at `src/marshal.rs:1838`. `futureAbort` lands with C6b's cancel/drop cluster near L1815-L1822 (right after `futureCancelWrite`).
- `function _makeScheduler` — `src/marshal.rs:1850-1870`. **UNCHANGED (fence #5).**
- `function _lookupScheduler(schedulers, instance)` — `src/marshal.rs:1887-1889`. UNCHANGED.
- End of `JS_P3_SCHEDULER` const `"#;` — `src/marshal.rs:1890`.

### Emit sites in `src/emit/js.rs`

Async-import wrap sites (classified — only rows marked "IN SCOPE" migrate; the emitter must gate on `f.kind.is_async() || ctx.options.async_imports.matches(<ns>, <name>)`):

| Line | Format literal | Role | Migrate? |
|---|---|---|---|
| L887 | `_wasmImports["$root"][{}] = {open}{prefix}(...args) => {{` | Consumer root import | IN SCOPE |
| L903 | `_wasmImports[{}][{}] = {open}{prefix}(...args) => {{` | Consumer iface import | IN SCOPE |
| L1067 | `_exports[{}] = async (...args) => {{` | Task-#16 auto-wrap export (lift side) | OUT OF SCOPE — this is the JS caller's convenience wrapper around `_scheduler.callAsyncExport`; not a wasm import |
| L1110 | `_exports[{}][{}] = async (...args) => {{` | Task-#16 auto-wrap iface export | OUT OF SCOPE (same reason) |
| L1326 | `_wasmImports["$root"][{}] = {open}{prefix}(...args) => {{` | Implementer root import | IN SCOPE |
| L1351 | `_wasmImports[{}][{}] = {open}{prefix}(...args) => {{` | Implementer iface import | IN SCOPE |
| L1443 | `_wasmImports[{ns_key}][{}] = {open}{prefix}(...args) => {{` | Implementer imported-resource ctor | IN SCOPE (when `jspi`) |
| L1487 | same | Implementer imported-resource method | IN SCOPE (when `jspi`) |
| L1520 | same | Implementer imported-resource static | IN SCOPE (when `jspi`) |
| L1734 | `_wasmImports[{ns_key}][{}] = {open}{prefix}(...args) => {{` | Consumer imported-resource ctor | IN SCOPE (when `jspi`) |
| L1780 | same | Consumer imported-resource method | IN SCOPE (when `jspi`) |
| L1812 | same | Consumer imported-resource static | IN SCOPE (when `jspi`) |

10 in-scope wrap sites. Only fixture 40's `produce` currently exercises the freestanding async-import path (L887); no in-tree fixture exercises the async-resource paths (L1443/L1487/L1520/L1734/L1780/L1812), so those code paths will emit at C6c but only under a future fixture.

Ancillary sites:

- `fn emit_import_body_mem` — `src/emit/js.rs:2278-2346`. Handles the wrap-site BODY. The body call `return _scheduler.futureNewFromPromise(<...>, <elemDesc>);` lives at `src/emit/js.rs:1927` inside `lower_flat_scalar_return`, called from `emit_import_body_mem` at L2340. The C6c migration extracts this body into an `async () => { ... }` closure passed to `beginHostImportSubtask`.
- `fn lower_flat_scalar_return` — `src/emit/js.rs:1897-1945`. **Untouched at C6c** — C5b's bridge calls stay verbatim; the closure `async () => { <body>; return <lowered_return>; }` around them is what changes.
- `fn element_descriptor_pair` — `src/emit/js.rs:1974-2019`. **Untouched at C6c** — Deliverable 2 renames landed at C6b.
- `fn suspending_wrap(jspi, site) -> (open, close)` — grep for definition; called at L884, L900, L1323, L1348, L1439, L1483, L1516, L1730, L1776, L1808. Determines `(open, close)` pair for JSPI vs Asyncify vs legacy driver. **The sync-arrow migration is orthogonal to `suspending_wrap`** — a JSPI-wrapped async import still gets `WebAssembly.Suspending(...)` around the sync arrow (JSPI wraps arrows regardless of async prefix). Fence #3 preserves the suspending wrap invariant.

### Layer-1 test insertion point (`src/emit/mod.rs`)

- End of C6b block — `src/emit/mod.rs:1980`. C6c `p3_c6c_*` tests append right after the final `}` of `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback` at L1980.
- Reuse pattern: `P3_C6B_ASYNC_FIXTURE_WIT` at L1838-L1844 shows the shared WIT const shape — `world w { export do-work: async func() -> future<u32>; import produce: async func() -> future<u32>; }`. Add matching `P3_C6C_ASYNC_FIXTURE_WIT` (identical shape) + `P3_C6C_SYNC_FIXTURE_WIT` (matches L1846-L1851's `export log: func(msg: string);` shape).
- Test helper `emit_js(wit_src, world) -> String` — `src/emit/mod.rs:1247`.

### Parent design worked example

- `docs/design-async-phase-c.md:1341-1364` — sync-arrow shape with `beginHostImportSubtask` + `_packSubtaskResult` + `futureAbort` + `task.taskReturn([readHandle])`. Parent uses signature `beginHostImportSubtask("produce") -> [subtaskHandle, task]` (destructuring returned tuple + reading `task.abort.signal`); Task #28 specifies `beginHostImportSubtask(asyncBody, destPtr) -> i32`. **Divergence surfaced as Deviation §1 below.**

## 4. Design deviations from parent doc / task text

1. **`beginHostImportSubtask` signature: `(asyncBody, destPtr) -> i32`, not `(importName) -> [handle, task]` (parent §Worked-example L1346).** Rationale: (a) the parent's shape leaks `task.abort.signal` into every wrap-site, forcing the emitter to know the `Task` object surface; (b) Task #28's shape encapsulates the async body + destPtr lift inside the scheduler method, keeping the wrap-site trivial (`(...args) => _packSubtaskResult(SUBTASK_STARTING, _scheduler.beginHostImportSubtask(...))`); (c) the abort signal is injectable through the same `WIT_WANTS_TASK_SIGNAL` marker the parent design's L53 already anticipates for `lowerHostImport`. `beginHostImportSubtask` implementation walks the same lifecycle internally (create `Task`, add to `this.tasks`, set STATE_STARTED, run body under `_withCurrentTask`, taskReturn/reject, dropSelf). *Covered later:* C6d may extend to a two-tuple return if cross-scope trampolines need the task handle at the wrap site.

2. **`SUBTASK_*` numeric values follow the reference-interpreter / definitions.py convention, NOT Task #28's "STARTING=1; RETURNED=2; CANCELLED=3" shorthand.** Correct values per parent §Task-class L1004-L1007 and jco's `intrinsics/p3/async_task.rs`: `SUBTASK_STARTING = 0; SUBTASK_STARTED = 1; SUBTASK_RETURNED = 2; SUBTASK_CANCELLED_BEFORE_STARTED = 3; SUBTASK_CANCELLED_BEFORE_RETURNED = 4;`. Task #28's shorthand collapses to three but drops the START/RETURN distinction the spec requires for `subtaskCancel`'s discriminant. This design uses the spec-conformant 5-variant set; the emitter references `SUBTASK_STARTING` for the pack call and `SUBTASK_STARTED` / `SUBTASK_RETURNED` for the `subtaskCancel` refactor at `src/marshal.rs:1802`. `SUBTASK_CANCELLED_BEFORE_STARTED` and `SUBTASK_CANCELLED_BEFORE_RETURNED` are DEFINED but not consumed until C6d's subtask-status ABI lands — declaring them here keeps the constant block spec-complete and avoids a follow-up rebless. *Covered later:* C6d wires the CANCELLED_* variants into `subtaskCancel` once precise prior-state tracking lands.

3. **`_packSubtaskResult` first-arg name stays `state`, not renamed to `status`.** Task #28 flagged "may need renaming"; parent design L462 uses `state`; existing marshal.rs:948 uses `state`. Keeping the name means the rename does not cascade into any downstream identifier. If reviewer prefers `status` for readability, it is a one-line follow-up with zero fixture impact (the function is unemitted in JS bodies).

4. **`futureAbort(handle, errorCode) -> void` accepts a SIGNAL_* wire code, not a JS Error (parent §Worked-example L1357 shows `_scheduler.futureAbort(writeHandle, e)` passing the raw JS error).** Parent design does not specify how the error surfaces on the wire. Distilled C6c: introduce `SIGNAL_CLOSED = 0; SIGNAL_OK = 1; SIGNAL_CANCELLED = 2; SIGNAL_ABORTED = 3;` (the first three formalise the existing L1219-L1222 comment table; the fourth is new). `futureAbort` accepts `errorCode` defaulting to `SIGNAL_ABORTED` and fires that code on the peer via `w.peer.signal(code)`. This satisfies Task #28's "distinct error codes for read-side vs write-side aborts" by making the code parameterisable: read-side callers pass `SIGNAL_ABORTED`, peer-drop path continues to signal `SIGNAL_CLOSED` via `futureDropWritable`, and cancels continue to use `SIGNAL_CANCELLED`. The JS error object is preserved via optional third-arg `debugMsg: string`; guest inspects `errorContextDebugMessage(handle)` if it wants the string. *Alternative rejected:* SIGNAL_ABORT_READ (3) + SIGNAL_ABORT_WRITE (4) — over-specified; the wire signalling is inherently peer-directional (the code fires on the SURVIVING peer's waitable), so "read vs write" is determined by which handle the caller passes, not the code.

5. **`beginHostImportSubtask(asyncBody, destPtr)` treats `destPtr === undefined` as a no-op lift — fixture .wasm binaries are NOT regenerated at C6c.** Task #28 flagged: "if fixture .wasm files require regeneration ... STOP and mark this as a hard fence." Fixture 40's `.wasm` was built pre-P3 and uses the sync canon.lower ABI (`[] -> [i32]`, return = future handle). The C6c JS wrapper still receives no `destPtr` from that wasm shape (`args.length === 0` at wrap-time). To keep the wrapper compatible with both pre-P3 and P3 wasm shapes: `beginHostImportSubtask` treats `undefined` `destPtr` as "the sync return value carries the handle" — it awaits the body, gets the return value, and skips the lift-into-destPtr step. When a P3-shaped wasm eventually calls with `destPtr !== undefined`, the method lifts the returned handle into `_writeU32(this.memory, destPtr, handle)` in the `.finally` arm. This is the SMALLEST forward-compatible change; runtime verification of the P3 shape is C8's job (wasmtime round-trip). Fence #11 in §5 encodes this hard boundary.

6. **Consumer + Implementer wrap-site migration is symmetric.** Task #28 lists sites in both `emit_instantiate` (consumer) and `emit_create_import_bag` (implementer) plus resource-op sites. All 10 wrap sites classified as IN SCOPE (§Anchors) are migrated in Step 4 with a single shared helper `emit_async_lower_wrap_site(prefix_open, source_lookup, f, indent, jspi, out)` so the sync-arrow shape only lands in one Rust site. Sync wrap sites emit through the existing `emit_import_body_mem` path unchanged. Rationale: symmetry avoids the drift between consumer and implementer emits that has bitten prior phases (compare `emit_impl_resource_binds` at L1413-L1556 vs `emit_imported_resource_binds` at L1707-L1850 — near-duplicates that share only lift helpers).

7. **`subtaskCancel` wire values swap from placeholder `async_ ? 0 : 1` to spec-conformant `async_ ? SUBTASK_STARTED : SUBTASK_RETURNED` (i.e. `1 : 2`).** This is a WIRE VALUE CHANGE, visible in every async fixture 40-44's prelude. Justification: L1802's comment already reads "SUBTASK_RETURNED sentinel lands at C6c," and the current values (0 / 1) do NOT match spec (STARTING / STARTED). Correcting the wire value now — while the intrinsic has no runtime driver — is cheaper than correcting it at C6d when a composed-async fixture may depend on it. Fence-approved because the values were explicitly documented as placeholders. Fixture 43 (`43-async-cancel`) does NOT actually invoke `subtaskCancel` from a wire caller today, so the wire change is prelude-only (5 fixture reblesses on the same line, no runtime consumer).

## 5. Fence discipline (SCOPE_NOTE)

C6c MUST NOT touch (numbered — cite by number in commits):

1. **Wrap-site TEXT at sync imports byte-identical.** Every `_wasmImports[...][...] = (...args) => { ... }` where `!f.kind.is_async() && !ctx.options.async_imports.matches(...)` emits exactly the pre-C6c bytes. Snapshot suite locks this — a sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*) with any wrap-site drift is a fence violation.
2. **Only async imports migrate to sync-arrow.** Gate rule: `f.kind.is_async() || ctx.options.async_imports.matches(<ns>, <name>)` — matches the C5b gating discipline for `lower_flat_scalar_return`.
3. **`ctx.async_surface_seen` gate.** New prelude constants (`SUBTASK_*` / `SIGNAL_*`) and new `Scheduler` methods (`beginHostImportSubtask` / `futureAbort`) live in `JS_P3_SCHEDULER` which is already gated on `ctx.async_surface_seen` (see `src/emit/js.rs:96`). No new gate machinery required.
4. **Sync-only fixture set (~35 fixtures) zero drift.** Verify with `cargo test --test snapshots` before Step 7 blesses; the diff set must be exactly {40, 41, 42, 43, 44}.
5. **`_makeScheduler` factory** at `src/marshal.rs:1850-1870` UNCHANGED (fence #8 from C6b carries forward).
6. **`element_descriptor_pair` interface** at `src/emit/js.rs:1974-2019` UNCHANGED. `{ copy, serialize }` closure signatures fixed at C6b; the sync-arrow migration does not touch element serialization.
7. **`_scheduler.futureNewFromPromise(...)` / `streamNewFromAsyncIterable(...)` / `errorContextFromValue(...)` call-site text at `src/emit/js.rs:1916, 1927, 1935`** stays byte-identical — those calls now happen INSIDE the async-body closure passed to `beginHostImportSubtask`, but the string literal in the emitter is unchanged. (Only the wrap-site's outer arrow and return statement change.)
8. **No new `todo!()` / `unimplemented!()` / `panic!()` in production paths.** `beginHostImportSubtask` with `destPtr === undefined` is a NO-OP for the lift step, not a throw. `futureAbort` with an unknown handle is a no-op (matches `futureCancelRead` at L1810's `if (!p) return 0;` defensive pattern).
9. **`futureAbort` MUST have distinct error codes for peer-drop vs error-fault.** `SIGNAL_CLOSED = 0` (peer-drop path in `.finally`) MUST NOT be reused for the error path (`.catch`'s call to `_scheduler.futureAbort(writeHandle, SIGNAL_ABORTED)`). The distinctness is verifiable via a Layer-1 test that inspects the bridge's compiled body.
10. **`_packSubtaskResult` shift amount stays at 4** and status-mask stays at `0xf` — both already correct at `src/marshal.rs:948-950`. Do NOT change without evidence from the reference interpreter.
11. **Fixture .wasm binaries stay untouched.** The wire-shape change is emit-only. If a Layer-1 or snapshot test fails because the .mjs body references a `destPtr` slot the .wasm doesn't provide, the correct fix is to make `beginHostImportSubtask` handle `undefined destPtr` gracefully (Deviation §5), NOT to regenerate the .wasm. If .wasm regeneration is ever needed, STOP the C6c commit and open a C8 pre-work task.
12. **No `.d.ts` regeneration.** The migration is JS-body only. `w.d.ts` for fixtures 40-44 stays byte-identical.

## 6. Step-by-step plan (7 commits)

### Step 1 — `SUBTASK_*` + `SIGNAL_*` constants; verify `_packSubtaskResult`

**File:** `src/marshal.rs`
**Anchor:** insert new const block at ~L939, between the `STATE_*` block (L934-L938) and the `Task` class-opening banner (L953).

Add:
```js
// Subtask discriminant codes — wire values match the reference
// interpreter's SubtaskCallbackCode (canonical-abi/definitions.py) and
// wasmtime's SubtaskState. Emitted into _packSubtaskResult's low 4 bits.
// SUBTASK_STARTED / SUBTASK_RETURNED consumed by subtaskCancel at C6c;
// the CANCELLED_* variants land in the subtaskCancel dispatch at C6d.
const SUBTASK_STARTING                  = 0;
const SUBTASK_STARTED                   = 1;
const SUBTASK_RETURNED                  = 2;
const SUBTASK_CANCELLED_BEFORE_STARTED  = 3;
const SUBTASK_CANCELLED_BEFORE_RETURNED = 4;

// future / stream signal codes — matches the L1219-L1222 comment table
// on the Scheduler class. SIGNAL_ABORTED is new at C6c; C5b's catch
// arm previously fell through to SIGNAL_CLOSED via peer-drop, which
// erased the distinction between "reader is done" and "writer faulted".
const SIGNAL_CLOSED    = 0;
const SIGNAL_OK        = 1;
const SIGNAL_CANCELLED = 2;
const SIGNAL_ABORTED   = 3;
```

Verify `_packSubtaskResult` at L948-L950: signature `(state, subtaskHandle) -> (state & 0xf) | ((subtaskHandle & 0x0fffffff) << 4)`. Shift = 4 (4-bit status field), matches parent design L462. No rename per Deviation §3.

**Estimated diff:** ~15 lines JS in `marshal.rs`. Fixtures 40-44: +11 lines each (new const blocks emitted into `JS_P3_SCHEDULER`).

**cargo check:** green — pure additions to the JS const string.

### Step 2 — `Scheduler.beginHostImportSubtask(asyncBody, destPtr)` method

**File:** `src/marshal.rs`
**Anchor:** insert right after `liftHostImport(impl)` at L1711 (before the C6b banner at L1713).

Add:
```js
// Phase C C6c — host-side subtask factory for async-lowered imports.
//   asyncBody: `async () => <returnValue>` closure — the entire wrap
//              site body captured at emit time, with args[] closed over.
//   destPtr:   caller-provided return slot (last positional arg of the
//              wasm import call under the P3 async ABI). When the async
//              body resolves, the return value is lifted into destPtr
//              via _writeU32 (single-scalar for future<T> / stream<T>
//              / error-context — the only C6c-covered top-level returns).
//              destPtr === undefined means the wasm caller was built
//              pre-P3 async ABI (fixture .wasm binaries at C6c) — skip
//              the lift; the sync return path via _packSubtaskResult
//              still carries the correct SUBTASK_STARTING sentinel.
// Returns the subtask handle (i32), packed by the caller into
// _packSubtaskResult(SUBTASK_STARTING, subtaskHandle).
beginHostImportSubtask(asyncBody, destPtr) {
    const parent = this._currentTaskRef;
    const t = new Task(this, parent, "host-import");
    this.tasks.add(t);
    t.state = STATE_STARTED;
    const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);
    (async () => {
        try {
            const value = await this._withCurrentTask(t, () => asyncBody());
            if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);
            t.taskReturn([value]);
        } catch (e) {
            t._rejectReturn(e);
        } finally {
            t.dropSelf();
        }
    })();
    return subtaskHandle;
}
```

Note: `WK_SUBTASK` is already declared at `src/marshal.rs:922`; the Task class inherits nothing from `Waitable` today, so `Task` needs a `_handleIdx` slot (Task class already has `_onReturned` / `_onDropped` per L973-L974 — adding one more field is trivial and additive). If Task rejecting `_registerWaitable`'s type check is a concern, wrap: `this._registerWaitable(WK_SUBTASK, { _handleIdx: 0, dispose: () => {}, ...t })` — reviewer's choice; both compile.

Return-slot serialization: `_writeU32` is correct for single-scalar returns (future<T> handle, stream<T> handle, error-context handle — all i32). Multi-scalar returns and aggregate returns fall through to the caller's indirect-return path via `_retPtr` (untouched from `emit_import_body_mem`'s existing `indirect_result` branch). For C6c, no fixture exercises an aggregate async-import return, so the `_writeU32` restriction is safe.

**Estimated diff:** ~35 lines JS in `marshal.rs`. Fixtures 40-44: +32 lines each.

**cargo check:** green — additive to Scheduler class.

### Step 3 — `Scheduler.futureAbort(handle, errorCode)` method + catch-arm refactor

**File:** `src/marshal.rs`
**Anchors:** insert `futureAbort` in the C6b future-cancel cluster at ~L1822 (after `futureCancelWrite`); rewrite catch arms at L1634-L1637 (`futureNewFromPromise`) and L1671-L1673 (`streamNewFromAsyncIterable`).

Add:
```js
// canon future.abort — wake either side's pending rendezvous with a
// SIGNAL_* code, mark the endpoint closed, signal the peer. Distinct
// from futureCancelRead / futureCancelWrite (which signal SIGNAL_CANCELLED
// and leave the endpoint open for re-read) and from futureDrop* (which
// signal SIGNAL_CLOSED as peer-drop). C6c wires the .catch arm of
// futureNewFromPromise / streamNewFromAsyncIterable to call this with
// SIGNAL_ABORTED so guests can distinguish "peer dropped" from
// "peer's promise rejected".
//   handle:    read or write endpoint handle (kind resolved from the
//              waitables table's kind tag).
//   errorCode: SIGNAL_* value; defaults to SIGNAL_ABORTED for the
//              common "impl threw" case.
futureAbort(handle, errorCode) {
    const code = errorCode ?? SIGNAL_ABORTED;
    const entry = this._waitables.get(handle);
    if (!entry) return;
    const w = entry.waitable;
    if (w.rec && w.rec.pending) {
        const p = w.rec.pending;
        w.rec.pending = null;
        p.resolve({ code, closed: code === SIGNAL_CLOSED, aborted: code === SIGNAL_ABORTED });
    }
    if (w.peer && w.peer.rec && w.peer.rec.state !== "closed") w.peer.signal(code);
    if (w.rec) w.rec.state = "closed";
    this._dropWaitable(handle);
}
```

Refactor `futureNewFromPromise` catch arm at L1634-L1637:
```js
} catch (e) {
    // C6c: fault-propagate as SIGNAL_ABORTED — distinct from the
    // .finally arm's SIGNAL_CLOSED peer-drop.
    this.futureAbort(writeHandle, SIGNAL_ABORTED);
} finally {
    // .finally still runs futureDropWritable, which signals SIGNAL_CLOSED
    // if the writer is not yet closed. When the catch arm fired
    // futureAbort, the state is already closed, so drop is a no-op.
    this.futureDropWritable(writeHandle);
}
```

Same shape for `streamNewFromAsyncIterable` at L1671-L1673 (call `this.futureAbort` — the write handle here is WK_STREAM_WRITE, and `futureAbort` looks up by handle without a kind assertion, so it works for both future and stream write handles; rename to `endpointAbort` if reviewer prefers a more general name — see also §Deviations for the "one method for both future and stream" choice).

**Estimated diff:** ~30 lines JS in `marshal.rs`. Fixtures 40-44: +27 lines each (new method) + 4 lines each (catch-arm rewrite).

**cargo check:** green — additive method + in-place refactor of two catch arms.

### Step 4 — Async-import wrap-site rewrite in `src/emit/js.rs`

**File:** `src/emit/js.rs`
**Anchors:** the 10 in-scope wrap sites listed in §3. Only the wrap-site OUTER arrow shape changes; the inner body (emitted by `emit_import_body_mem`, L2278-L2346) becomes the async-body closure passed to `beginHostImportSubtask`.

Strategy: introduce a small helper
```rust
fn emit_async_lower_wrap_site(
    ctx: &Ctx<'_>,
    key_prefix: &str,          // e.g. `_wasmImports[\"$root\"][\"produce\"]`
    ctx_name: &str,            // for emit_import_body_mem's diagnostic
    src_lookup: &str,          // e.g. `imports[\"produce\"]`
    f: &Function,
    indent: &str,
    jspi: bool,
    mem_expr: &str,
    rlc_expr: &str,
    out: &mut String,
) -> Result<()>
```

which emits (for `f.result` being a scalar handle — future / stream / error-context):
```js
{key_prefix} = (...args) => _packSubtaskResult(
    SUBTASK_STARTING,
    _scheduler.beginHostImportSubtask(async () => {
        // <same body as emit_import_body_mem would have emitted, minus
        //  the `return` on the trailing scalar — the async body evaluates
        //  the lowered return value>
        return <lowered_return>;
    }, args[args.length - 1])
);
```

Rewrite each wrap-site call from:
```rust
writeln!(out, "    _wasmImports[...][...] = {open}{prefix}(...args) => {{")?;
emit_import_body(ctx, ctx_name, src_lookup, f, "        ", jspi, out)?;
writeln!(out, "    }}{close};")?;
```

to:
```rust
let is_async = f.kind.is_async() || jspi;  // reuse existing signal
if is_async && ctx.async_surface_seen {
    emit_async_lower_wrap_site(ctx, key_prefix, ctx_name, src_lookup, f, "        ", jspi, "_memory", "_realloc", out)?;
} else {
    // Existing sync / non-migrated path.
    writeln!(out, "    _wasmImports[...][...] = {open}{prefix}(...args) => {{")?;
    emit_import_body(ctx, ctx_name, src_lookup, f, "        ", jspi, out)?;
    writeln!(out, "    }}{close};")?;
}
```

Note the `open` / `close` from `suspending_wrap(jspi, site)` STAY on the outer arrow — a JSPI-wrapped import still emits `WebAssembly.Suspending((...args) => _packSubtaskResult(...))`. The `WebAssembly.Suspending` wrap does not care whether the arrow is `async` or sync; it wraps whatever function it receives (see Fence #3-adjacent invariant in `suspending_wrap`'s current callers — the JSPI path already handles sync arrows for non-async imports).

For resource-op wrap sites (L1443/L1487/L1520/L1734/L1780/L1812), the same helper applies — pass the appropriate `key_prefix` (`_wasmImports[<ns_key>][<core>]` where `<core>` is the `[constructor]<wit>` / `[method]<wit>.<short>` / `[static]<wit>.<short>` string). The body still emits the resource-specific prelude (class lookup, `_ht_<slug>.get(args[0])`, method dispatch) — those lines land inside the async-body closure instead of directly inside the arrow.

**Estimated diff:** ~80 lines Rust in `js.rs` (new helper + 10 call-site conditionals). Fixture 40: 1 wrap-site rewrite (`_wasmImports["$root"]["produce"]`); fixtures 41-44: 0 body wrap-site rewrites (no async-import wrap sites in those .wit files, just prelude drift).

**cargo check:** green — the new helper is pure Rust; the conditional keeps the sync path bit-identical.

### Step 5 — Repoint `subtaskCancel` placeholder to named `SUBTASK_*` constants

**File:** `src/marshal.rs`
**Anchor:** `subtaskCancel(handle, async_)` at L1798-L1803; specifically L1802's `return async_ ? 0 : 1;`.

Rewrite to:
```js
subtaskCancel(handle, async_) {
    const entry = this._waitables.get(handle);
    if (entry && entry.waitable && typeof entry.waitable.cancel === "function")
        entry.waitable.cancel();
    // C6c: named constants. Wire values corrected from placeholder
    // `async_ ? 0 : 1` (STARTING / STARTED) to spec-conformant
    // (STARTED / RETURNED). Precise prior-state discrimination
    // (CANCELLED_BEFORE_STARTED / CANCELLED_BEFORE_RETURNED) lands at
    // C6d with the subtask-status ABI.
    return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;
}
```

Wire values: `SUBTASK_STARTED = 1`, `SUBTASK_RETURNED = 2` — i.e. `async_ ? 1 : 2` numerically, up from `async_ ? 0 : 1`. This is a WIRE VALUE CORRECTION (Deviation §7); every async fixture prelude reblesses one line.

**Estimated diff:** ~4 lines JS in `marshal.rs`. Fixtures 40-44: 1 line each (L1361 in each fixture rewrites to `async_ ? SUBTASK_STARTED : SUBTASK_RETURNED`).

**cargo check:** green — const references resolve within the same JS_P3_SCHEDULER const string.

### Step 6 — Layer-1 tests (`p3_c6c_*` block)

**File:** `src/emit/mod.rs`
**Anchor:** end of C6b block at L1980; append after the final `}`.

Add 6 tests following the C5a/C5b/C6a/C6b pattern:

```rust
// ── Emitted-body inspection: Phase C C6c sync-arrow calling convention +
// SUBTASK_* / SIGNAL_* constants + _packSubtaskResult + beginHostImportSubtask
// + futureAbort with distinct error codes. Load-bearing for
// docs/design-async-phase-c6c-sync-arrow-subtask.md §Steps 1-5.

const P3_C6C_ASYNC_FIXTURE_WIT: &str = r#"
    package local:demo;
    world w {
        export do-work: async func() -> future<u32>;
        import produce: async func() -> future<u32>;
    }
"#;

const P3_C6C_SYNC_FIXTURE_WIT: &str = r#"
    package local:demo;
    world w {
        export log: func(msg: string);
    }
"#;

#[test]
fn p3_c6c_scheduler_subtask_constants_defined_in_prelude_for_fixture_40() {
    let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
    for needle in [
        "const SUBTASK_STARTING                  = 0;",
        "const SUBTASK_STARTED                   = 1;",
        "const SUBTASK_RETURNED                  = 2;",
        "const SUBTASK_CANCELLED_BEFORE_STARTED  = 3;",
        "const SUBTASK_CANCELLED_BEFORE_RETURNED = 4;",
        "const SIGNAL_CLOSED    = 0;",
        "const SIGNAL_OK        = 1;",
        "const SIGNAL_CANCELLED = 2;",
        "const SIGNAL_ABORTED   = 3;",
    ] {
        assert!(js.contains(needle),
            "expected C6c constant `{needle}` in prelude, got:\n{js}");
    }
}

#[test]
fn p3_c6c_scheduler_begin_host_import_subtask_method_defined_for_fixture_40() {
    let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
    for needle in [
        "beginHostImportSubtask(asyncBody, destPtr) {",
        "const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);",
        "if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);",
        "return subtaskHandle;",
    ] {
        assert!(js.contains(needle),
            "expected C6c beginHostImportSubtask fragment `{needle}` in prelude, got:\n{js}");
    }
}

#[test]
fn p3_c6c_scheduler_future_abort_method_defined_for_fixture_40() {
    let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
    for needle in [
        "futureAbort(handle, errorCode) {",
        "const code = errorCode ?? SIGNAL_ABORTED;",
        "if (w.peer && w.peer.rec && w.peer.rec.state !== \"closed\") w.peer.signal(code);",
        "this.futureAbort(writeHandle, SIGNAL_ABORTED);",  // catch-arm caller
    ] {
        assert!(js.contains(needle),
            "expected C6c futureAbort fragment `{needle}` in prelude, got:\n{js}");
    }
    // Fence #9 — CLOSED-only catch arm gone.
    assert!(
        !js.contains("// Propagate as CLOSED - the reader observes on future.read."),
        "C5b CLOSED-swallow catch arm comment survived C6c refactor, got:\n{js}"
    );
}

#[test]
fn p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40() {
    let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
    // Wrap-site sync arrow + _packSubtaskResult + beginHostImportSubtask.
    assert!(
        js.contains("_wasmImports[\"$root\"][\"produce\"] = (...args) => _packSubtaskResult("),
        "expected C6c sync-arrow wrap site for `produce`, got:\n{js}"
    );
    assert!(
        js.contains("SUBTASK_STARTING,"),
        "expected SUBTASK_STARTING sentinel at wrap site, got:\n{js}"
    );
    assert!(
        js.contains("_scheduler.beginHostImportSubtask(async () => {"),
        "expected beginHostImportSubtask async-body closure at wrap site, got:\n{js}"
    );
    assert!(
        js.contains("}, args[args.length - 1])"),
        "expected trailing destPtr extraction from args at wrap site, got:\n{js}"
    );
    // Old-shape ABSENT.
    assert!(
        !js.contains("_wasmImports[\"$root\"][\"produce\"] = async (...args) => {"),
        "C5b async-arrow wrap site for `produce` survived C6c, got:\n{js}"
    );
}

#[test]
fn p3_c6c_sync_only_import_wrap_sites_unchanged() {
    // Option-B invariant carried forward — sync-import wrap sites in a
    // sync fixture must NOT drift into the sync-arrow-subtask shape.
    let js = emit_js(P3_C6C_SYNC_FIXTURE_WIT, "w");
    assert!(
        !js.contains("_packSubtaskResult"),
        "sync-only fixture leaked _packSubtaskResult, got:\n{js}"
    );
    assert!(
        !js.contains("beginHostImportSubtask"),
        "sync-only fixture leaked beginHostImportSubtask, got:\n{js}"
    );
    // JS_P3_SCHEDULER itself must not have landed — the gate held.
    assert!(
        !js.contains("class Scheduler"),
        "sync-only fixture pulled in JS_P3_SCHEDULER, got:\n{js}"
    );
}

#[test]
fn p3_c6c_subtask_cancel_wire_values_use_named_constants() {
    let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
    // Named constants in the subtaskCancel return.
    assert!(
        js.contains("return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;"),
        "expected named-constant subtaskCancel return, got:\n{js}"
    );
    // Old placeholder gone.
    assert!(
        !js.contains("return async_ ? 0 : 1;  // SUBTASK_RETURNED sentinel lands at C6c."),
        "C6b placeholder subtaskCancel return survived C6c refactor, got:\n{js}"
    );
}
```

**Estimated diff:** ~180 lines Rust in `mod.rs`.

**cargo check:** green — pure test additions.

### Step 7 — Re-bless fixtures 40-44 (constants + methods + wrap-site rewrite)

Run `BLESS=1 cargo test --test snapshots` for the 5 async fixtures. Diff MUST be scoped to:

- **+11 lines** in every async fixture's prelude for `SUBTASK_*` / `SIGNAL_*` constant blocks (Step 1).
- **+~32 lines** for `beginHostImportSubtask` method body (Step 2).
- **+~27 lines** for `futureAbort` method body (Step 3).
- **~4 lines substituted** in `futureNewFromPromise` / `streamNewFromAsyncIterable` catch arms (Step 3).
- **~1 line substituted** in `subtaskCancel` (Step 5).
- **Fixture 40 ONLY**: 1 wrap-site rewrite for `_wasmImports["$root"]["produce"]` — from
  `async (...args) => { return _scheduler.futureNewFromPromise(...); };`
  to
  `(...args) => _packSubtaskResult(SUBTASK_STARTING, _scheduler.beginHostImportSubtask(async () => { return _scheduler.futureNewFromPromise(...); }, args[args.length - 1]));`
  (+3 net lines: outer sync arrow spans 3 lines; inner body is preserved).
- **Zero changes** to any `_exports[...]` wrap-site text (those are lift-side, out of scope).
- **Zero changes** to any WIT-declared sync import wrap-site text.
- **Zero changes** in fixtures 03-35, 50-53, 60-63, 70-72, 80-81, 9X-* (sync-only invariant, fence #4).

**Fixture 43 (`43-async-cancel`) verification:** the .wit has an async EXPORT (`slow-op`), no async import — so it exercises only the prelude drift (constants + methods + `subtaskCancel` line), NOT the wrap-site rewrite. The name `43-async-cancel` suggests future work on subtask.cancel semantics; C6c does not extend fixture 43's WIT surface.

**Critical:** run the full `cargo test --test snapshots` AFTER blessing and confirm every non-40-44 fixture stays byte-identical. If a sync fixture drifts, fence #1 is violated — revert and diagnose.

**Estimated diff per async fixture:** +75 to +80 lines (five async fixtures × ~76 lines net).

## 7. Fixture 40 target transformation (excerpt)

**Before (C6b landed):** `tests/expected/40-future-scalar/w.mjs:1471-1473`
```js
_wasmImports["$root"]["produce"] = async (...args) => {
    return _scheduler.futureNewFromPromise(((imports["produce"]) ?? (() => { throw new Error("missing import: produce"); }))(), { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) });
};
```

**After (C6c):**
```js
_wasmImports["$root"]["produce"] = (...args) => _packSubtaskResult(
    SUBTASK_STARTING,
    _scheduler.beginHostImportSubtask(async () => {
        return _scheduler.futureNewFromPromise(((imports["produce"]) ?? (() => { throw new Error("missing import: produce"); }))(), { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) });
    }, args[args.length - 1])
);
```

Prelude: `class Scheduler` grows `beginHostImportSubtask` (35 lines) + `futureAbort` (25 lines); `SUBTASK_*` / `SIGNAL_*` const blocks land at ~L939-L954. `subtaskCancel`'s L1361 rewrites to `return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;`. Fixture 40's line count grows from ~1495 to ~1570.

## 8. Layer-1 test rationale

1. **`p3_c6c_scheduler_subtask_constants_defined_in_prelude_for_fixture_40`** — asserts that every SUBTASK_* and SIGNAL_* named constant appears verbatim with its exact numeric value. Non-vacuous because Deviation §2 rejects Task #28's shorthand values, and the constants are referenced by other tests + downstream code; any regression that swaps numbers silently corrupts the wire.

2. **`p3_c6c_scheduler_begin_host_import_subtask_method_defined_for_fixture_40`** — asserts the method signature is exactly `(asyncBody, destPtr)` (per Deviation §1, not the parent's `(importName)`), the WK_SUBTASK handle registration happens, and the destPtr-optional lift branch exists. Non-vacuous because the ABI compatibility path (Deviation §5, fence #11) hinges on the `if (destPtr !== undefined)` guard.

3. **`p3_c6c_scheduler_future_abort_method_defined_for_fixture_40`** — asserts the futureAbort method exists AND that the catch-arm caller in `futureNewFromPromise` now invokes it with `SIGNAL_ABORTED`. The negative assertion (`!js.contains("// Propagate as CLOSED ...")`) locks down the removal of the C5b swallow. Non-vacuous because fence #9 (distinct codes) is the whole point of the C6c refactor — a regression that reverts to `SIGNAL_CLOSED` would be indistinguishable from C5b behavior at runtime and this test is the only shape-level check.

4. **`p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40`** — asserts the target sync-arrow shape landed at the ONE async-import wrap site fixture 40 exercises, AND that the old `async (...args) => {` shape is absent. Non-vacuous because Steps 4 is the load-bearing emit change; a regression would silently leave the C5b async-arrow shape (which still runs, so no runtime signal).

5. **`p3_c6c_sync_only_import_wrap_sites_unchanged`** — Option B invariant probe: a sync-only fixture must NOT pull in `_packSubtaskResult`, `beginHostImportSubtask`, or `class Scheduler`. This is the C6c version of fence #1 — sync fixtures stay byte-identical. Non-vacuous because a naive Step-4 helper wire-up (forgetting the `ctx.async_surface_seen` gate on the constants + methods) would leak the scheduler prelude into every sync world's emitter output.

6. **`p3_c6c_subtask_cancel_wire_values_use_named_constants`** — asserts Step 5's placeholder rewrite landed, AND the old placeholder comment is gone. Non-vacuous because Deviation §7 changes wire values from `0 / 1` to `1 / 2`; without this test, a partial revert of Step 5 could leave a mixed state where the constants are declared but the placeholder line still uses raw integers.

## 9. Diff-count sanity table

| File | Lines changed | Kind |
|---|---|---|
| `src/marshal.rs` | ~90 | Step 1 constants + Step 2 beginHostImportSubtask + Step 3 futureAbort + catch arms + Step 5 subtaskCancel refactor |
| `src/emit/js.rs` | ~80 | Step 4 wrap-site helper + 10 in-scope call-site conditionals (only 1 actually drives fixture drift at C6c) |
| `src/emit/mod.rs` | ~180 | Step 6 six Layer-1 tests + shared WIT consts |
| `docs/design-async-phase-c6c-*.md` | new file, ~600 | this document |
| `tests/expected/40-future-scalar/w.mjs` | +~75, -~4 | prelude additions + 1 wrap-site rewrite |
| `tests/expected/41-stream-bytes/w.mjs` | +~70, -~3 | prelude additions only |
| `tests/expected/42-stream-record/w.mjs` | +~70, -~3 | same |
| `tests/expected/43-async-cancel/w.mjs` | +~70, -~3 | same |
| `tests/expected/44-error-context/w.mjs` | +~70, -~3 | same |
| All other `tests/expected/**` | 0 | sync-only invariant (fence #4) |

Total: ~430 lines added excluding fixture reblesses and this design doc. Seven commits recommended (Steps 1-7). Well under C6b's ~1000 LoC budget — no risk of scope split.

## 10. Test plan

1. `cargo test --test snapshots` (no `BLESS`) — **before** Step 7: expect exactly 5 diffs (fixtures 40-44), all matching the §Step 7 shape. Zero diffs elsewhere.
2. `BLESS=1 cargo test --test snapshots` — re-bless the 5 async fixtures.
3. `cargo test --test snapshots` — clean pass.
4. `cargo test` (unit + integration) — expect current tally (250 after C6b) + 6 new `p3_c6c_*` tests = 256.
5. `cargo test --features asyncify` — same +6 delta.
6. `cargo test --test canon_options` — unchanged; C6c does not touch CanonOptions.

## 11. Rollback / cleanup notes

- The C6c branch is a fresh sibling off `main` at tip `d2cc0f0`.
- Each step is a discrete commit; if any step fails `cargo check --all-targets`, revert the last commit and diagnose. Steps 1-3 (marshal.rs additions) are independent and pure additions — either lands or doesn't; no cross-step coupling.
- Step 4's Rust conditional MUST be tested against a sync-only fixture in isolation before Step 7 to confirm fence #1. If the sync path drifts, the conditional (`if is_async && ctx.async_surface_seen`) is misconfigured — revert Step 4 and re-diagnose the gate.
- Step 7's bless is the only step that touches `tests/expected/**`. If any fixture outside {40, 41, 42, 43, 44} drifts, revert the bless commit and add the offending fixture to the fence-#1 probe list.
- If wasmtime round-trip (C8) surfaces a runtime bug related to `destPtr` handling in `beginHostImportSubtask`, DO NOT patch C6c's `destPtr === undefined` shortcut — that behavior is spec-required for backwards compatibility with pre-P3 fixture .wasm binaries. Instead, generate new P3-shape .wasm binaries and land them alongside the C8 harness.

## 12. Post-C6c state

- Every async-import wrap site emits the parent §Worked-example sync-arrow shape: `(...args) => _packSubtaskResult(SUBTASK_STARTING, _scheduler.beginHostImportSubtask(async () => { <body> }, args[args.length - 1]))`.
- `class Scheduler` grows 2 new methods: `beginHostImportSubtask(asyncBody, destPtr)` and `futureAbort(handle, errorCode)`.
- `SUBTASK_*` and `SIGNAL_*` wire constants declared and referenced from `subtaskCancel` (SUBTASK_STARTED / RETURNED) and the async-lower catch arms (SIGNAL_ABORTED). CANCELLED_* variants declared but reserved for C6d.
- Fixture .wasm binaries UNTOUCHED; runtime round-trip verification deferred to C8. Fixture snapshots reflect the new emit shape and remain the load-bearing invariant.
- Sync-only invariant preserved (~35 fixtures byte-identical).
- Consumer + Implementer roles' Option B invariant preserved for SYNC imports — only async imports migrate.

**What C6d builds on this:** cross-scope `_bridgeEndpoint` walks `_schedulers.get(dstInstance).<method>(...)` for bridging; C6c's `beginHostImportSubtask` + `futureAbort` + SUBTASK_* variants (including the CANCELLED_* pair) are the destination-scope surface `_bridgeEndpoint` dispatches through. C6d also lands the first composed-async fixture (`45-composed-async/`) that exercises the transpile-role AsyncIntrinsic arm end-to-end. `SUBTASK_CANCELLED_BEFORE_STARTED` / `SUBTASK_CANCELLED_BEFORE_RETURNED` become live in `subtaskCancel`'s dispatch when precise prior-state tracking lands with the subtask-status ABI.

**What C7 builds on this:** the `--async-abi={auto|p3}` CLI flag toggles the wrap-site shape at emit time; C6c's helper `emit_async_lower_wrap_site` is the natural gate point (call it only when `--async-abi=p3`, or route the auto detection through it).

**What C8 builds on this:** wasmtime round-trip harness compiles fixture 40 (and future async fixtures) with the P3 async ABI wasm shape and verifies the JS wrapper (this C6c shape) drives them correctly. C6c's `destPtr === undefined` compatibility branch is the pre-P3 escape hatch; C8 exercises the `destPtr !== undefined` path for the first time.

## 13. Non-goals for C6c

- No `_bridgeEndpoint` cross-scope trampoline (C6d).
- No precise `subtaskCancel` prior-state discrimination — CANCELLED_* constants defined but return path stays STARTED / RETURNED (C6d).
- No composed-async fixture (C6d).
- No payload-type resolver for `FutureNew` / `StreamNew` stubs from C6b (C6d).
- No CLI `--async-abi` flag (C7).
- No wasmtime round-trip harness or fixture .wasm regeneration (C8).
- No `.d.ts` regeneration.
- No changes to `_makeScheduler`, `_lookupScheduler`, `element_descriptor_pair`, or any C3/C5a/C5b/C6a/C6b method signature. Only additions.
- No changes to any `_exports[...]` (lift-side) wrap-site text.
- No changes to any WIT-declared sync-import wrap-site text.
