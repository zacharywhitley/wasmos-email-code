# Phase C — C6b async intrinsics wiring + unified elemDesc closure signatures (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C6b PR. Follows C6a (`docs/design-async-phase-c6a-scheduler-map.md`) as substrate; feeds C6c (sync-arrow calling convention) and C6d (cross-scope trampoline + composed-async fixture).

## 1. Executive summary

Wire the ~30 `AsyncIntrinsicKind` variants that C2 records — currently emit-inert — through the C6a `_lookupScheduler(_schedulers, instance)` substrate into concrete `Scheduler.<method>(...)` calls. The dispatch lands in the transpile role only (`resolve_core_func_ref`'s `CoreFuncProv::Other` arm at `src/emit/transpile.rs:6118`, which today raises "unsupported intrinsic"); the Consumer role's WIT-declared imports don't surface these — fixture 40-44 wire imports stay the same shape. In parallel, split the `elemDesc` pair — currently a single `{ elemLift, elemLower }` object whose `elemLower` slot is called with two incompatible signatures (`(memory, value, dstPtr)` from the C5b bridges vs. `(memory, srcPtr, dstPtr)` from the C4 wire rendezvous) — into two named slots: `{ serialize(memory, value, dstPtr), copy(memory, srcPtr, dstPtr) }`. The rename runs through `element_descriptor_pair` (`src/emit/js.rs:1969`) and the four Scheduler internals that store the closures (`futureNew` / `streamNew`) and the six that call them (`futureRead/Write`, `streamRead/Write`, `futureNewFromPromise`, `streamNewFromAsyncIterable`). Additive-safe: C5a/C5b wrap-site TEXT is preserved (Option B invariant from C6a); no `.d.ts` drift; sync-only fixtures stay byte-identical.

## 2. Anchors (verified against main tip 68ff6dc)

### AsyncIntrinsic variant recording (already landed at C2)
- `enum AsyncIntrinsicKind` — `src/emit/transpile.rs:1237-1269` (30 variants incl. `TaskReturn`, `SubtaskCancel { async_ }`, `WaitableSetWait { cancellable, memory_core_index }`, `FutureRead`, `StreamWrite`, `ErrorContextNew`, `ThreadYield { cancellable }`, etc.).
- `enum CanonFunctionWiring::AsyncIntrinsic { kind, core_func_index, options }` — `src/emit/transpile.rs:1220-1226`.
- Recording site (canonical section walk) — `src/emit/transpile.rs:1476-1519`: pushes `CanonFunctionWiring::AsyncIntrinsic { … }` into `scope.canon_functions` AND `CoreFuncProv::Other` into `scope.core_func_provenance` at `src/emit/transpile.rs:1511` — the kind info is lost at the provenance layer today. **This is the crux: C6b must widen the provenance variant so the emit-side dispatcher can recover it.**
- `fn map_async_intrinsic(entry) -> (AsyncIntrinsicKind, CanonOptions)` — `src/emit/transpile.rs:3044-3147` — maps every wasmparser P3 canonical variant to `AsyncIntrinsicKind`.

### Where AsyncIntrinsic dispatch must land
- `enum CoreFuncProv` (currently: `Alias`, `Lower`, `ResourceDrop`, `ResourceNew`, `ResourceRep`, `Other`) — `src/emit/transpile.rs:997-1017`.
- `fn resolve_core_func_ref(ctx, tree, wiring, scope_path, core_func_index) -> Result<String>` — `src/emit/transpile.rs:6027-6124` — returns a JS expression that yields the callable for a scope-local core-func slot. Called at `src/emit/transpile.rs:5957-5959` from `emit_one_core_instance`'s FromExports arm — this is the exact site where nested-scope wasm modules receive their canonical async intrinsic imports as `_bag[<name>]` values. Today `CoreFuncProv::Other` (L6118) returns `Err(anyhow!("… unsupported component-model intrinsic"))` — every AsyncIntrinsic-minted core func would fail here if any fixture actually reached it, which is why no composed-async transpile fixture exists yet.

### Scheduler class + existing methods (verify by grep in worktree)
- `class Task` — `src/marshal.rs:957`
  - `taskReturn(values)` L978, `contextGet(slot)` L992, `contextSet(slot, val)` L993, `taskWait(set)` L995, `taskPoll(set)` L1001, `subtaskCancel(sub)` L1005.
- `class Waitable` — `src/marshal.rs:1035`; `class WaitableSet` — `src/marshal.rs:1068`.
- `class Scheduler` — `src/marshal.rs:1156`; `_registerWaitable` L1178, `_lookupWaitable` L1183, `_dropWaitable` L1191.
  - **C4 wire endpoints (KEEP method signatures unchanged — C6b only renames internal `w.rec.elemLift` / `elemLower` fields to `w.rec.copy` / `serialize`):** `futureNew(elemDesc)` L1219, `futureRead(readHandle, ptr, cap)` L1248, `futureWrite(writeHandle, ptr, cap)` L1270, `futureDropReadable(readHandle)` L1290, `futureDropWritable(writeHandle)` L1297, `streamNew(elemDesc)` L1307, `streamRead(readHandle, ptr, cap)` L1339, `streamWrite(writeHandle, ptr, n)` L1360, `streamCancelRead(readHandle)` L1382, `streamCancelWrite(writeHandle)` L1390, `streamDropReadable(readHandle)` L1400, `streamDropWritable(writeHandle)` L1407, `errorContextNew(msg)` L1415, `errorContextDebugMessage(handle)` L1422, `errorContextDrop(handle)` L1427, `errorContextIncRef(handle)` L1435.
  - **Backpressure (unchanged, wire-callable as-is):** `backpressureInc()` L1441, `backpressureDec()` L1445.
  - **Task lifecycle (C5a/C5b — KEEP unchanged):** `_withCurrentTask(t, fn)` L1468, `callAsyncExport(coreFn, flatArgs, liftReturn)` L1477, `_runCallbackLoop(t, packed)` L1528, `drain()` L1574, `futureNewFromPromise(promise, elemDesc)` L1612, `streamNewFromAsyncIterable(iter, elemDesc)` L1642, `errorContextFromValue(err)` L1676, `liftHostImport(impl)` L1685.
- `_makeScheduler(instance, opts)` factory L1716 — **UNCHANGED at C6b**.
- `_lookupScheduler(schedulers, instance)` — `src/marshal.rs:1753-1755` (landed at C6a).
- End of `JS_P3_SCHEDULER` const insertion point for new methods — top-of-class-body insertion recommended between L1174 and L1178 (constructor end + before waitable helpers) to keep the C4/C5a/C5b blocks contiguous.

### elemDesc closure sites (Deliverable 2)
- Emit-side helper: `fn element_descriptor_pair(ctx, inner) -> String` — `src/emit/js.rs:1969-2013`. Emits `{ elemLift: (m, src, dst) => …, elemLower: (m, val, dst) => … }` per scalar; unit stub `{ elemLift: () => {}, elemLower: () => {} }` for complex/unknown.
- Call sites of `element_descriptor_pair`: `src/emit/js.rs:1926` (Future arm), `src/emit/js.rs:1934` (Stream arm) — both inside `lower_flat_scalar_return`.
- **Scheduler-internal readers of `elemDesc.elemLift` / `elemDesc.elemLower` (Deliverable 2 rename targets):**
  - `futureNew` L1225-L1235 — stores `elemLift`/`elemLower` in the readable + writable `w.rec`. Rename in-place: `copy: elemDesc.copy, serialize: elemDesc.serialize`.
  - `streamNew` L1313-L1323 — mirror.
  - `futureRead` L1255: `w.rec.elemLift(this.memory, src.ptr, ptr)` → `w.rec.copy(this.memory, src.ptr, ptr)` (rendezvous copy).
  - `futureWrite` L1276: `w.rec.elemLower(this.memory, ptr, dst.ptr)` → `w.rec.copy(this.memory, ptr, dst.ptr)` (rendezvous copy).
  - `streamRead` L1347: `w.rec.elemLift(this.memory, src.ptr, ptr, i)` → `w.rec.copy(this.memory, src.ptr, ptr, i)`.
  - `streamWrite` L1368: `w.rec.elemLower(this.memory, ptr, dst.ptr, i)` → `w.rec.copy(this.memory, ptr, dst.ptr, i)`.
  - `futureNewFromPromise` L1624: `elemDesc.elemLower(this.memory, value, ptr)` → `elemDesc.serialize(this.memory, value, ptr)` (value → memory).
  - `streamNewFromAsyncIterable` L1660: `elemDesc.elemLower(this.memory, step.value, ptr)` → `elemDesc.serialize(this.memory, step.value, ptr)`.
- `_makeReadableFuture(handle, elemLift)` / `_makeWritableFuture(handle, elemLower)` / `_makeReadableStream(handle, elemLift)` / `_makeWritableStream(handle, elemLower)` at `src/marshal.rs:810-820` — these `_p3` shape adapters for aggregate positions are NOT in scope for C6b (they're pre-C4 legacy for lower_flat_scalar in complex-element positions and their consumers are gated to the sync path; noted as design deviation below).

### Layer-1 test insertion point
- `src/emit/mod.rs:1833` (end of C6a `p3_c6a_*` block ending with `p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape` at L1812).
- Test helper `emit_js` at `src/emit/mod.rs:1247`, `emit_impl_js` at L1726.

### C6a substrate the design references
- `_schedulers` Map binding — Consumer `src/emit/js.rs:1004-1012` + L1013-L1014 (the two `_schedulers.set(...)` lines); Implementer `src/emit/js.rs:1268-1278`; Transpile `src/emit/transpile.rs:5283-5315`.
- Prelude helper `_lookupScheduler(schedulers, instance)` — `src/marshal.rs:1753-1755`.

## 3. Design deviations from an "obvious" implementation

1. **Extend `CoreFuncProv` with a new `AsyncIntrinsic` variant rather than pushing `Other` and consulting a side map.** Parent `docs/design-async-phase-c.md` §10 sketches AsyncIntrinsic wire-emit as "walk canon_functions in parallel with core_func_provenance and dispatch by index alignment". Distilled C6b introduces `CoreFuncProv::AsyncIntrinsic { kind: AsyncIntrinsicKind, options: CanonOptions }` and switches L1511's `push(CoreFuncProv::Other)` to `push(CoreFuncProv::AsyncIntrinsic { kind, options })` (values already computed on the line above). Rationale: (a) `resolve_core_func_ref` already dispatches on `CoreFuncProv` — the new arm is a natural extension; (b) avoids a parallel-index-space discipline that couples `canon_functions` and `core_func_provenance` layouts (which today insert only for real canon-lowered intrinsics but not for aliases); (c) `AsyncIntrinsicKind` is `Clone` (see `#[derive(Debug, Clone)]` at L1235-1236) so cloning into the variant is cheap. *Covered later:* no follow-up — the new variant subsumes the intent.

2. **AsyncIntrinsic wire emission fires ONLY in `resolve_core_func_ref` (transpile role).** Consumer and Implementer roles do NOT surface AsyncIntrinsic wire imports — they walk WIT-declared imports (`ctx.import_funcs`, `ctx.import_ifaces`) and emit one `_wasmImports[<ns>][<name>]` per WIT function, never per canon intrinsic. Fixtures 40-44 don't emit `_wasmImports[…]["task.return"]` etc. today, and C6b does not change that. **Consequence:** fixtures 40-44 re-bless ONLY for Deliverable 2 (elemDesc rename) and for the new Scheduler methods added to `JS_P3_SCHEDULER` (which flows into every async-surface prelude); the transpile-role dispatcher is exercised by Layer-1 tests only until C6d's composed-async fixture lands.

3. **Emit dispatch shape: `(_lookupScheduler(_schedulers, _instances[<primary_g>]) ?? _scheduler).<method>(...args)`.** The scope's primary global-CI index (computed by C6a's `detect_scope_primaries` at `src/emit/transpile.rs:7394+`) is available at emit time to `resolve_core_func_ref` — thread it through as a new parameter (`scope_primary_g: u32`). The `?? _scheduler` fallback matches C6a's Option B fallback and lets the single-instance shape resolve even if `_schedulers` is empty (defensive; C6a guarantees non-empty for async surfaces, but the fallback is free). No wrap-site closure or per-instance capture needed — the closure body reads `_schedulers` and `_instances[N]` at CALL time, and both are in JS scope by then. *Alternative rejected:* inline `_scheduler.taskReturn(args[0])` (skip the lookup for single-instance) — but that hard-codes the ambient alias into wire imports, which C6d's composed-async fixture will have to rewrite. Pay the tiny per-call lookup cost now to keep C6d additive.

4. **New Scheduler methods use `this._currentTaskRef` for task-local intrinsics rather than accepting a task handle.** For `taskReturn`, `taskCancel`, `contextGet`, `contextSet`, `threadYield`: the P3 spec says these operate on the current task, and C5a's `_withCurrentTask` around `callAsyncExport` (L1468, L1483) plus `liftHostImport` (L1685) ensures `_currentTaskRef` is set whenever a guest calls into these. C6b's new Scheduler methods delegate: `taskReturn(...values) { return this._currentTaskRef.taskReturn(values); }` etc. *Alternative rejected:* accept an explicit task handle (would require a wire-level task index which P3 doesn't provide for these intrinsics).

5. **`FutureNew` / `StreamNew` emit STUB dispatchers at C6b — the wire signature is `[] -> [i32, i32]` and requires an `elemDesc` that is resolvable only from the payload wit type on `CanonicalFunction::FutureNew { ty }` (currently discarded by `map_async_intrinsic` at L3112).** The stub is `(...args) => { throw new WebAssembly.RuntimeError("future.new intrinsic not yet wired — resolve payload type at C6d"); }` — fail-loud, no `todo!()` on the Rust side. Rationale: (a) guest-side `future.new` is minted BY THE GUEST creating a future to hand to the host; the more common shape at C6b (guest-consuming host-published futures via `future.read`) does NOT go through `FutureNew`; (b) resolving payload types requires walking the component's type space from the `ty` index (a new resolver method), and that machinery lands at C6d with the composed-async fixture. *Covered later:* C6d adds a `resolve_future_stream_payload_type(wiring, scope, ty_idx) -> Option<Type>` helper and turns the stub into a real dispatcher that calls a new `Scheduler.futureNewForPayload(payloadElemDesc)` (elemDesc built at emit time from the resolved wit type).

6. **`WaitableSetWait { cancellable, memory_core_index }` and `WaitableSetPoll { cancellable, memory_core_index }` write the event triple into memory via `this.memory` (the scheduler's captured memory), NOT the `memory_core_index` from CanonOptions.** In every single-instance shape (the only supported shape at C6b), `memory_core_index` resolves to the scope primary's memory, which IS `this.memory` on the resolved scheduler. Rationale: honoring `memory_core_index` per-call would require a per-scope memory registry the scheduler doesn't carry; deferring to C6d lets the composed-async fixture drive the requirement. Guard: emit `if (opts.memory_core_index !== undefined && opts.memory_core_index !== <primary>) throw …` in the emitted closure so a wire that references a non-primary memory fails loud rather than writing to the wrong buffer.

7. **`StreamCancelRead { async_ }` / `StreamCancelWrite { async_ }` / `FutureCancelRead { async_ }` / `FutureCancelWrite { async_ }` — the C4 methods `streamCancelRead(handle)` and `streamCancelWrite(handle)` already exist with a single-arg signature (`src/marshal.rs:1382, 1390`). C6b keeps those signatures byte-identical (the fence forbids modifying C4/C5a/C5b method signatures) and adds NEW methods `futureCancelRead(handle, async_)` and `futureCancelWrite(handle, async_)` on Scheduler.** For the stream side, the emit dispatcher discards the `async_` bit and calls the existing `streamCancelRead(handle)` / `streamCancelWrite(handle)`. Design record: parent §"cancel-* async_ bit" — the `async_` bit affects whether the cancel returns synchronously or via a subtask-status event; the C6c sync-arrow work will re-plumb this, so C6b intentionally under-specifies.

8. **`ContextGet { ty, slot }` / `ContextSet { ty, slot }` — the `ty` byte (i32 vs i64 vs f32 vs f64) is discarded at C6b; every context slot is stored as a JS number/BigInt with the guest's raw byte pattern.** Task's `context` array (L966) is `[]` of untyped values; no type-tagging is added. This matches definitions.py's `task.context: List[Any]`. *Deviation from strict spec:* future extension for typed slots would need a per-slot type tag; not needed at C6b.

## 4. Fence discipline (SCOPE_NOTE for the workflow)

C6b MUST NOT touch:
1. **`SUBTASK_STARTING` / `SUBTASK_RETURNED` / `SUBTASK_CANCELLED` constants** — that's C6c.
2. **`_packSubtaskResult`, `beginHostImportSubtask`, `futureAbort`** — that's C6c. C5b's async-arrow `_scheduler.futureNewFromPromise(...)` shape STAYS.
3. **`_bridgeEndpoint` cross-scope trampoline** — that's C6d.
4. **No new composed-async fixture** — C6d adds the first (tentative `45-composed-async/`).
5. **No `.d.ts` drift** — only fixtures 40-44 (async) may re-bless; sync-only fixtures 03-35, 50-53, 60-63, 70-72, 80-81, 9X-* must have zero drift.
6. **No wrap-site TEXT changes at C5a/C5b sites.** `_scheduler.callAsyncExport(...)` at `src/emit/js.rs:2205,2212,2219` and `_scheduler.futureNewFromPromise(...)` / `streamNewFromAsyncIterable(...)` / `errorContextFromValue(...)` at `src/emit/js.rs:1916,1927,1935` stay byte-identical. Option B invariant from C6a preserved. The elemDesc-pair TEXT that these calls PASS AS ARGUMENT does change (Deliverable 2) — the wrap-site text around it (`_scheduler.futureNewFromPromise((...)(), <elemDesc>)`) is unchanged.
7. **No changes to existing Scheduler method signatures** from C3/C5a/C5b — additive only. `class Scheduler`'s constructor L1157, `futureNew(elemDesc)` L1219, `streamNew(elemDesc)` L1307, `callAsyncExport(coreFn, flatArgs, liftReturn)` L1477, `drain()` L1574, `futureNewFromPromise(promise, elemDesc)` L1612, `streamNewFromAsyncIterable(iter, elemDesc)` L1642, `errorContextFromValue(err)` L1676, `liftHostImport(impl)` L1685 all keep their signatures. Internal `w.rec` field renames (elemLift → copy, elemLower → copy/serialize) are IMPLEMENTATION detail and OK — they don't leak past the class body.
8. **No changes to `_makeScheduler`** at `src/marshal.rs:1716` — only ADD to the `class Scheduler` body that it produces.
9. **`ctx.async_surface_seen` gate** — every new emission must be gated (`JS_P3_SCHEDULER` is already gated; the new `resolve_core_func_ref` arm is only reached when an AsyncIntrinsic core-func was recorded, which cannot happen for a sync-only world).
10. **`_makeReadableFuture` / `_makeWritableFuture` / `_makeReadableStream` / `_makeWritableStream`** at `src/marshal.rs:810-820` STAY — those are the pre-C4 `_p3` shape adapters for aggregate positions and are consumed by legacy paths gated to sync-only. Not renamed at C6b (they use `elemLift` / `elemLower` field names on their own object literal, unrelated to the C4 wire pair).

## 5. Step-by-step plan (7 commits)

### Step 1 — `CoreFuncProv::AsyncIntrinsic` variant + preserve kind at recording

**File:** `src/emit/transpile.rs`
**Anchors:** enum at L997-1017; recording site at L1507-1519.

Add:
```rust
enum CoreFuncProv {
    Alias { … },
    Lower { … },
    ResourceDrop { … },
    ResourceNew { … },
    ResourceRep { … },
    /// Phase C C6b — canon P3 async intrinsic minted a fresh core func
    /// in this scope. The kind + options carry enough information for
    /// `resolve_core_func_ref` to emit a per-variant scheduler dispatch.
    AsyncIntrinsic { kind: AsyncIntrinsicKind, options: CanonOptions },
    Other,
}
```

Swap the L1511 push:
```rust
let (kind, options) = map_async_intrinsic(entry);
scope.core_func_provenance.push(CoreFuncProv::AsyncIntrinsic {
    kind: kind.clone(),
    options: options.clone(),
});
scope.canon_functions.push(
    CanonFunctionWiring::AsyncIntrinsic { kind, core_func_index, options },
);
```

**Estimated diff:** ~10 lines Rust; ZERO fixture drift (no composed-async fixture drives the new arm at C6b).

### Step 2 — New Scheduler methods (added to `class Scheduler` in `JS_P3_SCHEDULER`)

**File:** `src/marshal.rs`
**Anchor:** end of `class Scheduler` body, before the closing `}` at L1704 — recommended placement inside a `// Phase C C6b — canon async intrinsic dispatch surface.` banner block after `liftHostImport` (L1685-L1703).

Add these methods (bodies are stubs where a full implementation depends on C6c/C6d work, but no `throw new … "unimplemented"` / no Rust `todo!()`; every method returns a spec-compliant value or does the correct minimal work):

```js
// -----------------------------------------------------------------
// Phase C C6b — canon P3 intrinsic dispatch surface. Emit-side wire
// closures in resolve_core_func_ref call these directly through
// `(_lookupScheduler(_schedulers, _instances[N]) ?? _scheduler).X(...)`.
// Task-local intrinsics (task.return, context.get/set, thread.yield)
// delegate to `this._currentTaskRef` (set by _withCurrentTask around
// every guest re-entry — see §F10 discipline at L1459).
// See docs/design-async-phase-c6b-intrinsics-wiring.md.
// -----------------------------------------------------------------

// canon task.return(flat_result…) - delegates to current task.
taskReturn(...values) {
    if (!this._currentTaskRef)
        throw new WebAssembly.RuntimeError("task.return outside of any task");
    this._currentTaskRef.taskReturn(values);
}

// canon task.cancel() - transition current task to cancelled state.
taskCancel() {
    if (!this._currentTaskRef)
        throw new WebAssembly.RuntimeError("task.cancel outside of any task");
    // Reject returnPromise so awaiters observe cancellation. Full
    // subtask-status propagation lands at C6c.
    this._currentTaskRef._rejectReturn(new Error("task cancelled"));
    this._currentTaskRef.state = STATE_DROPPED;
}

// canon context.get<T>(slot) / context.set<T>(slot, val).
// Delegates to current task's context array; ty byte discarded per
// C6b design deviation §8.
contextGet(slot)      { return this._currentTaskRef?.contextGet(slot) ?? 0; }
contextSet(slot, val) { this._currentTaskRef?.contextSet(slot, val); }

// canon thread.yield(cancellable) - yield a microtask; return event
// code if cancelled, EVENT_NONE otherwise.
async threadYield(cancellable) {
    await new Promise(r => queueMicrotask(r));
    if (cancellable && this._currentTaskRef?.abort.signal.aborted)
        return EVENT_TASK_CANCELLED;
    return EVENT_NONE;
}

// canon waitable-set.new - allocate WaitableSet, register in
// unified _waitables table under WK_WAITABLE_SET.
waitableSetNew() {
    const set = new WaitableSet();
    return this._registerWaitable(WK_WAITABLE_SET, set);
}
waitableSetDrop(setHandle) { this._dropWaitable(setHandle); }
waitableJoin(setHandle, waitableHandle) {
    const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
    // Cross-kind lookup - waitable can be any kind, so don't pass
    // expectedKind. Undefined expectedKind bypasses the type check.
    const w = this._lookupWaitable(waitableHandle);
    set.add(w);
}

// canon waitable-set.wait(setHandle, dstPtr) - block until set is
// ready, write {event, p1, p2} 12-byte triple into memory at dstPtr.
async waitableSetWait(setHandle, dstPtr, cancellable) {
    const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
    const t = this._currentTaskRef;
    const e = t ? await t.taskWait(set) : await set.wait();
    _writeU32(this.memory, dstPtr,     e.event);
    _writeU32(this.memory, dstPtr + 4, e.waitable?._handleIdx ?? 0);
    _writeU32(this.memory, dstPtr + 8, e.code);
    return e.event;
}
waitableSetPoll(setHandle, dstPtr, cancellable) {
    const set = this._lookupWaitable(setHandle, WK_WAITABLE_SET);
    const t = this._currentTaskRef;
    const e = t ? t.taskPoll(set) : (set.poll() ?? { event: EVENT_NONE, waitable: null, code: 0 });
    _writeU32(this.memory, dstPtr,     e.event);
    _writeU32(this.memory, dstPtr + 4, e.waitable?._handleIdx ?? 0);
    _writeU32(this.memory, dstPtr + 8, e.code);
    return e.event;
}

// canon subtask.drop - remove subtask waitable from table.
subtaskDrop(handle) { this._dropWaitable(handle); }

// canon subtask.cancel - cancel subtask; async_ bit determines
// synchronous vs. deferred completion. C6b: sync path only; async
// path lands at C6c with the subtask-status event wire.
subtaskCancel(handle, async_) {
    // Cross-kind lookup for a subtask waitable (WK_SUBTASK constants
    // land at C6c). At C6b treat as best-effort drop.
    const entry = this._waitables.get(handle);
    if (entry && entry.waitable && typeof entry.waitable.cancel === "function")
        entry.waitable.cancel();
    return async_ ? 0 : 1;  // SUBTASK_RETURNED sentinel lands at C6c.
}

// canon future.cancel-read / future.cancel-write - wake pending
// rendezvous with CANCELLED sentinel.
futureCancelRead(readHandle, async_) {
    const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
    const p = w.rec.pending;
    if (!p) return 0;
    w.rec.pending = null;
    p.resolve({ code: 2, closed: false, cancelled: true });
    return async_ ? 0 : 2;
}
futureCancelWrite(writeHandle, async_) {
    const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
    const p = w.rec.pending;
    if (!p) return 0;
    w.rec.pending = null;
    p.resolve({ code: 2, closed: false, cancelled: true });
    return async_ ? 0 : 2;
}

// canon error-context.new(msgPtr, msgLen) - wire form; lifts UTF-8
// string from memory then delegates to existing errorContextNew(msg).
errorContextNewFromMemory(msgPtr, msgLen) {
    const msg = _readString(this.memory, msgPtr, msgLen);
    return this.errorContextNew(msg);
}
// canon error-context.debug-message(handle, dstPtr) - wire form;
// writes 8-byte (ptr, len) pair into memory at dstPtr.
errorContextDebugMessageToMemory(handle, dstPtr) {
    const msg = this.errorContextDebugMessage(handle);
    const [ptr, len] = _writeString(this.memory, this.realloc, msg);
    _writeU32(this.memory, dstPtr,     ptr);
    _writeU32(this.memory, dstPtr + 4, len);
}
```

Sync-only fixtures: no change (JS_P3_SCHEDULER stays gated on `ctx.async_surface_seen`).
Async fixtures 40-44: **+~110 lines of prelude** (methods + banner comment).

**Estimated diff:** ~130 lines JS in `marshal.rs`.

### Step 3 — Deliverable 2: rename `elemLift` / `elemLower` fields in Scheduler internals

**File:** `src/marshal.rs`
**Anchors:** `futureNew` L1225-1235 (writable + readable `w.rec`), `futureRead` L1255, `futureWrite` L1276, `streamNew` L1313-1323, `streamRead` L1347, `streamWrite` L1368, `futureNewFromPromise` L1624, `streamNewFromAsyncIterable` L1660.

Renames (in-place):
- `elemLift: elemDesc.elemLift` → `copy: elemDesc.copy`
- `elemLower: elemDesc.elemLower` (rendezvous stored copy) → `copy: elemDesc.copy` (single field — both readable and writable use the same copy closure since the wire semantics are symmetric)
- `w.rec.elemLift(...)` → `w.rec.copy(...)`
- `w.rec.elemLower(...)` → `w.rec.copy(...)`
- `elemDesc.elemLower(this.memory, value, ptr)` (bridge) → `elemDesc.serialize(this.memory, value, ptr)`

Also update banner comments at L1206-1213 and L848-851 (`Future readable: … elemLift` etc.) to reference `copy` / `serialize` per the new naming.

**Estimated diff:** ~30 lines JS in `marshal.rs`. Every async-surface fixture 40-44 re-blesses ~10 line-substitutions (identifier renames) inside the JS_P3_SCHEDULER prelude.

### Step 4 — Deliverable 2: emit `element_descriptor_pair` in the new shape

**File:** `src/emit/js.rs`
**Anchor:** `fn element_descriptor_pair(ctx, inner) -> String` — L1969-2013.

Rewrite the scalar arms:
```rust
Type::U8 | Type::S8 | Type::Bool => "{ \
copy: (m, src, dst) => _writeU8(m, dst, _readU8(m, src)), \
serialize: (m, val, dst) => _writeU8(m, dst, val) \
}".to_string(),
// … same rewrite for U16/S16, U32/S32/Char, U64/S64, F32, F64
Type::String | Type::Id(_) | Type::ErrorContext =>
    "{ copy: () => {}, serialize: () => {} }".to_string(),
```

Update the two unit stubs at L1973, L2010, L2011, L2012 to the new field names. Update the doc-comment at L1947-1968 to describe the new signature contract (serialize = value→memory; copy = memory→memory).

**Estimated diff:** ~30 lines Rust in `js.rs`. Fixtures 40-42 re-bless one line each (the `_scheduler.futureNewFromPromise((...)(), { elemLift: …, elemLower: … })` and `_scheduler.streamNewFromAsyncIterable(...)` lines rewrite in-place).

### Step 5 — AsyncIntrinsic dispatch in `resolve_core_func_ref`

**File:** `src/emit/transpile.rs`
**Anchor:** `fn resolve_core_func_ref` L6027-L6124; the `CoreFuncProv::Other` arm at L6118 currently returns `Err(…)`. Also thread scope-primary index into the signature (or resolve inline via `detect_scope_primaries` in the arm).

Add a new `AsyncIntrinsic` arm BEFORE the `Other` arm:
```rust
CoreFuncProv::AsyncIntrinsic { kind, options: _ } => {
    // Resolve the scope's primary global CI - the scheduler that
    // owns this intrinsic's canonical dispatch. Compute lazily
    // rather than threading through the signature; the map is
    // small (one entry per scope).
    let scope_primaries = detect_scope_primaries(wiring)?;
    let prim_g = scope_primaries
        .get(scope_path)
        .map(|p| p.global_ci)
        .ok_or_else(|| anyhow!(
            "transpile: async intrinsic in scope {:?} with no primary",
            scope_path
        ))?;
    Ok(emit_async_intrinsic_dispatch(kind, prim_g))
}
```

Add a new helper `fn emit_async_intrinsic_dispatch(kind: &AsyncIntrinsicKind, primary_g: u32) -> String` next to `resolve_core_func_ref`:
```rust
fn emit_async_intrinsic_dispatch(kind: &AsyncIntrinsicKind, g: u32) -> String {
    use AsyncIntrinsicKind as K;
    let sched = format!(
        "(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)"
    );
    match kind {
        K::TaskReturn => format!("(...args) => {sched}.taskReturn(...args)"),
        K::TaskCancel => format!("() => {sched}.taskCancel()"),
        K::SubtaskDrop => format!("(h) => {sched}.subtaskDrop(h)"),
        K::SubtaskCancel { async_ } => format!(
            "(h) => {sched}.subtaskCancel(h, {a})", a = async_
        ),
        K::BackpressureInc => format!("() => {sched}.backpressureInc()"),
        K::BackpressureDec => format!("() => {sched}.backpressureDec()"),
        K::ContextGet { ty: _, slot } => format!(
            "() => {sched}.contextGet({slot})"
        ),
        K::ContextSet { ty: _, slot } => format!(
            "(v) => {sched}.contextSet({slot}, v)"
        ),
        K::ThreadYield { cancellable } => format!(
            "async () => {sched}.threadYield({cancellable})"
        ),
        K::WaitableSetNew => format!("() => {sched}.waitableSetNew()"),
        K::WaitableSetDrop => format!("(h) => {sched}.waitableSetDrop(h)"),
        K::WaitableJoin => format!("(s, w) => {sched}.waitableJoin(s, w)"),
        K::WaitableSetWait { cancellable, .. } => format!(
            "async (s, p) => {sched}.waitableSetWait(s, p, {cancellable})"
        ),
        K::WaitableSetPoll { cancellable, .. } => format!(
            "(s, p) => {sched}.waitableSetPoll(s, p, {cancellable})"
        ),
        // FutureNew/StreamNew: stub - payload type resolution defers
        // to C6d (see design deviation §5).
        K::FutureNew | K::StreamNew => format!(
            "() => {{ throw new WebAssembly.RuntimeError(\
             \"future.new/stream.new intrinsic pending payload type \
             resolution (C6d)\"); }}"
        ),
        K::FutureRead => format!("(h, p) => {sched}.futureRead(h, p, 1)"),
        K::FutureWrite => format!("(h, p) => {sched}.futureWrite(h, p, 1)"),
        K::FutureCancelRead { async_ } => format!(
            "(h) => {sched}.futureCancelRead(h, {async_})"
        ),
        K::FutureCancelWrite { async_ } => format!(
            "(h) => {sched}.futureCancelWrite(h, {async_})"
        ),
        K::FutureDropReadable => format!("(h) => {sched}.futureDropReadable(h)"),
        K::FutureDropWritable => format!("(h) => {sched}.futureDropWritable(h)"),
        K::StreamRead => format!("(h, p, n) => {sched}.streamRead(h, p, n)"),
        K::StreamWrite => format!("(h, p, n) => {sched}.streamWrite(h, p, n)"),
        K::StreamCancelRead { async_: _ } => format!(
            "(h) => {sched}.streamCancelRead(h)"
        ),
        K::StreamCancelWrite { async_: _ } => format!(
            "(h) => {sched}.streamCancelWrite(h)"
        ),
        K::StreamDropReadable => format!("(h) => {sched}.streamDropReadable(h)"),
        K::StreamDropWritable => format!("(h) => {sched}.streamDropWritable(h)"),
        K::ErrorContextNew => format!(
            "(p, l) => {sched}.errorContextNewFromMemory(p, l)"
        ),
        K::ErrorContextDebugMessage => format!(
            "(h, p) => {sched}.errorContextDebugMessageToMemory(h, p)"
        ),
        K::ErrorContextDrop => format!("(h) => {sched}.errorContextDrop(h)"),
    }
}
```

Note: `detect_scope_primaries` is currently called from `emit_transpile_instantiate` at L5220 — calling it a second time inside `resolve_core_func_ref` is O(n²) across intrinsics but n is small; alternatively thread the map through the signature. **Decision: thread through** — extend `resolve_core_func_ref` signature to accept `&HashMap<Vec<u32>, ScopePrimary>` (already passed to `emit_one_core_instance` at L5227). All existing callers of `resolve_core_func_ref` (`src/emit/transpile.rs:5957`, and two inside `resolve_core_func_ref` itself for aliases at L6049 and recursion at L6227) get the map propagated.

**Estimated diff:** ~90 lines Rust in `transpile.rs` (dispatch helper + `AsyncIntrinsic` arm + signature threading). ZERO fixture drift at C6b (no composed-async fixture on main).

### Step 6 — Layer-1 tests (`p3_c6b_*` block)

**File:** `src/emit/mod.rs`
**Anchor:** end of C6a block at L1833; insert after (before any existing terminator).

Add 6 tests following the C5a/C5b/C6a pattern:

```rust
// ── Emitted-body inspection: Phase C C6b async intrinsic wiring +
// unified elemDesc closure signatures. Load-bearing for
// docs/design-async-phase-c6b-intrinsics-wiring.md §Steps 2-5.

#[test]
fn p3_c6b_scheduler_task_return_method_defined_in_prelude_for_fixture_40() {
    let js = emit_js(FIXTURE_40_WIT, "w");
    for needle in [
        "taskReturn(...values)",
        "taskCancel()",
        "contextGet(slot)",
        "contextSet(slot, val)",
        "async threadYield(cancellable)",
        "waitableSetNew()",
        "waitableSetDrop(setHandle)",
        "waitableJoin(setHandle, waitableHandle)",
        "async waitableSetWait(setHandle, dstPtr, cancellable)",
        "waitableSetPoll(setHandle, dstPtr, cancellable)",
        "subtaskDrop(handle)",
        "subtaskCancel(handle, async_)",
        "futureCancelRead(readHandle, async_)",
        "futureCancelWrite(writeHandle, async_)",
        "errorContextNewFromMemory(msgPtr, msgLen)",
        "errorContextDebugMessageToMemory(handle, dstPtr)",
    ] {
        assert!(
            js.contains(needle),
            "expected C6b intrinsic method `{needle}` in prelude, got:\n{js}"
        );
    }
}

#[test]
fn p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_03_shape() {
    let js = emit_js(FIXTURE_03_WIT, "w");
    for needle in [
        "taskReturn(...values)",
        "waitableSetNew",
        "subtaskDrop",
        "errorContextNewFromMemory",
    ] {
        assert!(
            !js.contains(needle),
            "sync-only fixture leaked C6b intrinsic `{needle}`, got:\n{js}"
        );
    }
}

#[test]
fn p3_c6b_element_descriptor_pair_uses_copy_serialize_naming() {
    let js = emit_js(FIXTURE_40_WIT, "w");
    // New-shape emit at wrap site.
    assert!(
        js.contains("{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) }"),
        "expected new copy/serialize elemDesc emit for u32 future payload, got:\n{js}"
    );
    // Old-shape ABSENT (no elemLift / elemLower on the wire).
    assert!(
        !js.contains("elemLift:"),
        "old elemLift: field survived rename, got:\n{js}"
    );
    assert!(
        !js.contains("elemLower:"),
        "old elemLower: field survived rename, got:\n{js}"
    );
}

#[test]
fn p3_c6b_scheduler_internals_use_copy_and_serialize_slots() {
    let js = emit_js(FIXTURE_40_WIT, "w");
    // Bridge uses .serialize (value -> memory).
    assert!(
        js.contains("elemDesc.serialize(this.memory, value, ptr)"),
        "futureNewFromPromise must call elemDesc.serialize, got:\n{js}"
    );
    assert!(
        js.contains("elemDesc.serialize(this.memory, step.value, ptr)"),
        "streamNewFromAsyncIterable must call elemDesc.serialize, got:\n{js}"
    );
    // Wire rendezvous uses .copy (memory -> memory).
    assert!(
        js.contains("w.rec.copy(this.memory, src.ptr, ptr)"),
        "futureRead must call w.rec.copy, got:\n{js}"
    );
    assert!(
        js.contains("w.rec.copy(this.memory, ptr, dst.ptr)"),
        "futureWrite must call w.rec.copy, got:\n{js}"
    );
}

#[test]
fn p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged() {
    let js = emit_js(FIXTURE_40_WIT, "w");
    // C5a/C5b wrap-site TEXT is byte-identical (Option B fence #6).
    assert!(
        js.contains("_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"),
        "wrap-site callAsyncExport text drifted, got:\n{js}"
    );
    assert!(
        js.contains("_scheduler.futureNewFromPromise("),
        "wrap-site futureNewFromPromise text drifted, got:\n{js}"
    );
}

#[test]
fn p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback() {
    // Drive the dispatch-emitter helper directly (no composed-async
    // fixture on main). Confirms the emit shape uses the C6a
    // `_lookupScheduler(_schedulers, _instances[N]) ?? _scheduler`
    // substrate rather than hard-coding the ambient alias.
    let dispatch = crate::emit::transpile::emit_async_intrinsic_dispatch_for_test(
        &crate::emit::transpile::AsyncIntrinsicKindForTest::TaskReturn,
        3, // primary global CI
    );
    assert!(
        dispatch.contains("_lookupScheduler(_schedulers, _instances[3])"),
        "dispatch expression must reference _lookupScheduler substrate, got: {dispatch}"
    );
    assert!(
        dispatch.contains("?? _scheduler"),
        "dispatch expression must fall back to ambient alias, got: {dispatch}"
    );
    assert!(
        dispatch.contains(".taskReturn(...args)"),
        "TaskReturn dispatch must call scheduler.taskReturn, got: {dispatch}"
    );
}
```

The last test requires a `#[doc(hidden)] pub fn emit_async_intrinsic_dispatch_for_test` shim + a `pub` re-export of the `AsyncIntrinsicKind` enum (or a mirror `AsyncIntrinsicKindForTest`). Mirrors the `wiring_reverse_lookup_for_test` shim at `src/emit/transpile.rs:4421`. If the shim adds too much surface for a Layer-1 test, DEFER this last test to C6d when a composed-async fixture exercises the same code path via snapshots — document the deferral in the commit message.

**Estimated diff:** ~130 lines Rust in `mod.rs`.

### Step 7 — Re-bless fixtures 40-44 (elemDesc rename + new Scheduler methods)

Run `BLESS=1 cargo test --test snapshots` for the 5 async fixtures and verify by inspection each fixture's diff is scoped to:

- **+~110 lines** in the prelude for new Scheduler methods (`class Scheduler` body between the C5b `liftHostImport` end and the class closing brace).
- **~10 line-substitutions** in the prelude for `elemLift`/`elemLower` → `copy`/`serialize` (both in `class Scheduler` internals and in the L806-L820 banner comment / L848-L851 field layout comment).
- **1 line substitution** in each `instantiate()` body for `element_descriptor_pair` output — the elemDesc argument to `_scheduler.futureNewFromPromise` / `streamNewFromAsyncIterable`.
- **Zero changes** to any wrap-site text (`_scheduler.callAsyncExport(...)`, `_scheduler.futureNewFromPromise((...)(), <elemDesc>)`).
- **Zero changes** in fixtures 03-35, 50-53, 60-63, 70-72, 80-81, 9X-* (sync-only invariant).

**Critical:** run the full `cargo test --test snapshots` afterward and confirm every non-40-44 fixture stays byte-identical.

**Estimated diff per fixture (5 fixtures):** ~120 lines of `.mjs` additions each (110 new methods + 10 renames + 1 wrap-site arg). Zero `.d.ts` changes. Zero sync-only fixture drift.

## 6. Fixture 40 target transformation (excerpt)

**Before (C6a landed):** `tests/expected/40-future-scalar/w.mjs:1338`

```js
_wasmImports["$root"]["produce"] = async (...args) => {
    return _scheduler.futureNewFromPromise(((imports["produce"]) ?? …)(), { elemLift: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), elemLower: (m, val, dst) => _writeU32(m, dst, val) });
};
```

**After (C6b):** wrap-site text unchanged; elemDesc argument rewritten:

```js
_wasmImports["$root"]["produce"] = async (...args) => {
    return _scheduler.futureNewFromPromise(((imports["produce"]) ?? …)(), { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) });
};
```

Additionally, prelude `class Scheduler` body picks up ~110 lines of new methods after `liftHostImport(impl)` at L1237-L1255 of the fixture (positions shift by the C4/C5a/C5b block sizes). Fixture 40's line count grows from 1360 to ~1480.

## 7. Layer-1 test additions (tally target)

C6a landed 4 `p3_c6a_*` tests (default tally 244; not the 245 the C6a doc projected — the 5th `transpile_scheduler_map_emitted_for_composed_async_shape` was deferred per its own §Step 5 note). C6b adds 6 `p3_c6b_*` tests (see §Step 6). Tally target after C6b lands:

- **Default:** 244 → **250** (+6 new Layer-1 shape tests).
- **`--features asyncify`:** current + 6 (same set — asyncify does not gate on these).
- **Snapshots:** **40/40** (5 async fixtures 40-44 re-blessed; 0 sync drift).

If the transpile-driver test in Step 6 is deferred, the default tally is 249.

## 8. Diff-count sanity table (cumulative, per parent §M10)

| File | Lines changed | Kind |
|---|---|---|
| `src/emit/transpile.rs` | ~100 | `CoreFuncProv::AsyncIntrinsic` variant (~10) + `resolve_core_func_ref` arm + `emit_async_intrinsic_dispatch` helper (~90) + signature threading |
| `src/marshal.rs` | ~160 | 16 new Scheduler methods (~130) + elemLift/Lower → copy/serialize renames in internals (~30) |
| `src/emit/js.rs` | ~30 | `element_descriptor_pair` field rename to copy/serialize |
| `src/emit/mod.rs` | ~130 | 6 Layer-1 shape tests |
| `docs/design-async-phase-c6b-*.md` | new file, ~500 | this document |
| `tests/expected/40-*/w.mjs` | +~120 | prelude methods (~110) + renames (~10) |
| `tests/expected/41-*/w.mjs` | +~120 | same |
| `tests/expected/42-*/w.mjs` | +~120 | same |
| `tests/expected/43-*/w.mjs` | +~120 | same |
| `tests/expected/44-*/w.mjs` | +~120 | same |
| All other `tests/expected/**` | **0** | sync-only invariant |

Total: ~1000 lines added (excluding doc), ~30 lines removed (in-place renames). Seven commits recommended (Steps 1-7).

## 9. Test plan

1. `cargo test --test snapshots` (no `BLESS`) — **before** Step 7: expect exactly 5 diffs (fixtures 40-44), all matching the §Step 7 shape. Zero diffs elsewhere.
2. `BLESS=1 cargo test --test snapshots` — re-bless the 5 async fixtures.
3. `cargo test --test snapshots` — clean pass.
4. `cargo test` (unit + integration) — expect 250/250 including the 6 new `p3_c6b_*` tests from Step 6.
5. `cargo test --features asyncify` — same +6 delta.
6. `cargo test --test canon_options` — the `CanonFunctionWiring::AsyncIntrinsic` debug shape must still print the same `Debug` output (variant name + fields); Step 1's `CoreFuncProv::AsyncIntrinsic` addition does NOT touch the `canon_functions` vec, only `core_func_provenance`, so this test stays green byte-identically.

## 10. Post-C6b state

- Every P3 canonical async intrinsic minted into a scope's core-func space resolves to a JS closure that dispatches through `(_lookupScheduler(_schedulers, _instances[<primary_g>]) ?? _scheduler).<method>(...)` in the transpile role's FromExports bag population path.
- `class Scheduler` grows 16 new methods (13 fully wired, 3 stubs: FutureNew/StreamNew fail-loud pending C6d payload-type resolution; SubtaskCancel returns a placeholder sentinel pending C6c's subtask-status ABI).
- `elemDesc` closure pair has a single, unambiguous naming: `.copy` for memory→memory rendezvous (used by wire endpoints), `.serialize` for value→memory (used by host-side bridges). The C5b bug (bridge and wire calling the SAME field with incompatible signatures) is neutralised.
- Consumer + Implementer + Transpile roles' Option B invariant preserved — every C5a/C5b wrap-site text stays byte-identical for the single-instance shape.
- Sync-only invariant: byte-identical (~35 fixtures).
- Composed-async transpile fixture: still no snapshot exercises the new dispatch arm; Layer-1 test drives via `emit_async_intrinsic_dispatch_for_test` (or deferred to C6d).

**What C6c builds on this:** sync-arrow rewrite of async imports needs `beginHostImportSubtask` on Scheduler and `SUBTASK_STARTING`/`SUBTASK_RETURNED`/`SUBTASK_CANCELLED` constants; C6b's `subtaskCancel(handle, async_)` and `subtaskDrop(handle)` are the counterpart wire dispatchers waiting for the subtask-status ABI. C6c also completes `futureAbort` with distinct error codes on the bridge side; C6b's `futureCancelRead/Write` are the guest-side counterparts.

**What C6d builds on this:** cross-scope `_bridgeEndpoint` calls `_schedulers.get(dstInstance).<method>(...)` for bridging; C6b's ~16 methods are exactly the surface the bridge dispatches through. C6d also introduces the payload-type resolver that turns C6b's `FutureNew`/`StreamNew` stubs into real dispatchers, and adds the first composed-async fixture (`45-composed-async/`) that exercises the transpile-role AsyncIntrinsic arm end-to-end.

## 11. Non-goals for C6b

- No `beginHostImportSubtask` / `SUBTASK_*` constants / `_packSubtaskResult` / sync-arrow import wrapper emit (C6c).
- No `futureAbort` with distinct error codes on the bridge side (C6c).
- No `_bridgeEndpoint` cross-scope trampoline (C6d).
- No payload-type resolution for `future<T>` / `stream<T>` at the wire-level `FutureNew`/`StreamNew` intrinsic (C6d — stubs at C6b).
- No composed-async fixture (C6d).
- No changes to `_makeScheduler` factory (fence #8).
- No changes to existing C3/C5a/C5b Scheduler method signatures (fence #7); internal `w.rec` field renames are OK — they don't leak past the class.
- No `.d.ts` regeneration.
- No CLI `--async-abi` (C7).
- No wasmtime round-trip harness (C8).
