# Phase C design — adversarial correctness + spec-fidelity review

Companion to [design-async-phase-c.md](./design-async-phase-c.md).
Findings that must be resolved before or during implementation.

I have enough to write concrete findings. Below is a prioritized list of the correctness / spec-fidelity problems I can substantiate against the wasmparser 0.254 canonicals reader and the P3 canonical-ABI reference semantics.

---

**1. `CallbackCode::POLL` (=3) is missing from the scheduler — POLL crashes as "bad callback code".**
Plan (§"Event codes and callback codes"):
```js
const CALLBACK_EXIT  = 0;
const CALLBACK_YIELD = 1;
const CALLBACK_WAIT  = 2;
```
`_runCallbackLoop`'s switch has `case CALLBACK_YIELD`, `case CALLBACK_WAIT`, `default: throw new WebAssembly.RuntimeError("bad callback code " + code);`.
Reference interpreter `definitions.py` defines `CallbackCode { EXIT=0, YIELD=1, WAIT=2, POLL=3 }` — POLL is a non-blocking peek that returns EVENT_NONE if the set is empty. Any P3-compliant guest that emits `POLL` traps under Phase C.
Fix: add `case CALLBACK_POLL: const set = this.waitableSets.get(si); const e = set.poll(); event = e ? {code: e.event, ...} : {code: EVENT_NONE, p1:0, p2:0}; break;`.

**2. Async-lift's non-callback mode is silently unsupported and null-crashes.**
Plan (§"Approach", §"Scheduler top-level"):
> `callbackFn: opts.callback, // canon lift callback`
and later `packed = this.callbackFn(event.code, event.p1, event.p2)`.
Per spec (CanonicalABI.md, `canon_lift`), the `Callback` canonical option is *optional*. Without it, the lifted export runs to `task.return` and returns "normally" — there is no callback re-entry. `callAsyncExport` always invokes `this.callbackFn(...)`; when `callback_core_index` was `None`, `callbackFn` is `null` → `TypeError` on first `WAIT`/`YIELD`. Two modes must be branched, not unified. Plan never mentions the no-callback lift mode.

**3. `AsyncIntrinsicKind` strips per-call `options` from `TaskReturn` / `StreamRead` / `StreamWrite` / `FutureRead` / `FutureWrite` / `ErrorContextNew` / `ErrorContextDebugMessage`.**
Plan (§"Emitter changes" step 2) enumerates:
```rust
enum AsyncIntrinsicKind { TaskReturn, ..., StreamRead, StreamWrite, FutureRead, FutureWrite, ..., ErrorContextNew, ErrorContextDebugMessage, ErrorContextDrop, ... }
```
carrying only `kind, core_func_index, options: CanonOptions` on the outer wiring. But `wasmparser-0.254.0/src/readers/component/canonicals.rs:98-103,144-158,194-208,242-253` shows each of those variants carries its own `options: Box<[CanonicalOption]>` — `Memory`, `Realloc`, `PostReturn`, and *string encoding* (UTF8 / UTF16 / CompactUTF16) are per-intrinsic. Silently dropping them means a `stream.write` declared UTF-16 gets emitted UTF-8. Fix: give `AsyncIntrinsicKind` per-variant `options: CanonOptions` in addition to (or replacing) the wiring-level options.

**4. Split handle tables (`futureEndpoints`, `streamEndpoints`, `waitableSets`, `subtasks`) violate the P3 single-waitables-table model.**
Plan (§"Scheduler top-level"):
```js
this.futureEndpoints = _makeHandleTable();
this.streamEndpoints = _makeHandleTable();
this.waitableSets    = _makeHandleTable();
this.subtasks        = _makeHandleTable();
```
Per `CanonicalABI.md` and `Concurrency.md`, each component instance owns a single `waitables` table keyed by handle; `waitable.join(h, set)` looks up `h` in that unified table (a subtask, a stream end, or a future end). With four independent tables, handle 5 can name a future in one and a subtask in another — `waitable.join(5, set)` has no way to know which. Cross-scope handle translation and `subtask.drop`/`waitable.join` interactions all break silently. Fix: single `waitables` handle table per scheduler; kind stored on the entry.

**5. `waitable.join` uniqueness constraint (a waitable is in at most one set) is not enforced.**
Plan (§"Waitable and WaitableSet"): `WaitableSet.add(w)` just does `this.members.add(w); w.subscribers.add(this)`. Reference interpreter (`definitions.py::Waitable.join`) enforces "if already joined to another set, remove from that set first" — the wire semantics assume single-set membership. Plan allows a waitable in multiple sets simultaneously, which then interacts with finding #6 to deliver phantom events.

**6. `Waitable.consume()` clears `ready` but leaves the waitable in every set's `readyQueue` with a stale `eventCode`.**
Plan (§"Waitable and WaitableSet"):
```js
_pop() {
    const w = this.readyQueue.shift();
    const evt = { waitable: w, event: w.kind, code: w.eventCode };
    w.consume();               // sets w.ready = false, does not touch other sets
    return evt;
}
```
If a waitable is in sets A and B (allowed by #5), a `signal` enqueues into both. `A.wait()` pops it and calls `consume()`; `B.readyQueue` still contains `w`; `B.wait()` pops it and reads `w.kind` + `w.eventCode`, delivering a phantom event that already fired. Even *without* multi-set membership: if the same waitable re-signals (subtask state transition) while in one set's readyQueue, the second signal is dropped by "if already ready, return" — see #7.

**7. `Waitable.signal`'s "idempotent while armed" silently drops subtask state transitions.**
Plan: `signal(code) { if (this.disposed || this.ready) return; ... }`.
A subtask transitions `STARTING → STARTED → RETURNED`, each firing `EVENT_SUBTASK` with a different `code` field. If the guest hasn't consumed the `STARTING` event before `STARTED` fires, `STARTED` is dropped and `code` remains `STARTING`. Then when the guest consumes and returns to the callback loop, it re-observes `STARTING` and re-parks — event storm at best, missed `RETURNED` at worst. Reference interpreter re-arms with the *newest* code on every state change. Fix: `signal` overwrites `eventCode` unconditionally; only "insertion into readyQueue" is deduped.

**8. Ready-queue race: `_onWaitableReady` captures `resolve` at signal time but calls `_pop()` in a microtask that runs after another `wait()` may have drained the queue.**
Plan:
```js
if (this._waiter) {
    const { resolve } = this._waiter;
    this._waiter = null;
    queueMicrotask(() => resolve(this._pop()));   // _pop() runs later
}
```
Between the sync signal and the microtask, another synchronous `wait()` may run (waiter was nulled → next `wait()` sees `readyQueue.length > 0` → returns `Promise.resolve(this._pop())`), drains the head. The queued microtask then calls `this._pop()` on an empty or different queue, returning `undefined` (crash on `.event`) or wrong waitable. Fix: `const evt = this._pop(); queueMicrotask(() => resolve(evt));`.

**9. `callAsyncExport` overwrites the state set by a synchronous `task.return`.**
Plan (§"Scheduler top-level"):
```js
try { packed = coreFn(...flatArgs); }
finally { this._currentTaskRef = null; }
t.state = STATE_STARTED;                // <-- unconditional
await this._runCallbackLoop(t, packed);
```
If the guest calls `[task-return]` synchronously and returns `CALLBACK_EXIT`, `taskReturn()` has already transitioned to `RETURNED` and validated invariants. The next line clobbers `RETURNED → STARTED`. `_runCallbackLoop` then sees `EXIT` and exits, but `t.state === STARTED` when the caller reads `t.returnPromise`. Any downstream check (subtask.drop trap, wasmtime-parity assertions) sees the wrong state. Fix: only set `STARTED` if state is still `STARTING`.

**10. `_currentTaskRef` restore uses `null` instead of the saved outer value; `_runCallbackLoop` never restores it.**
Plan:
```js
this._currentTaskRef = t;
let packed;
try { packed = coreFn(...flatArgs); }
finally { this._currentTaskRef = null; }        // <-- outer task lost
...
await this._runCallbackLoop(t, packed);         // callbackFn sees _currentTaskRef === null
```
Two bugs in the same three lines: (a) nested async export from a JS caller who is already inside a task loses parent linkage; and (b) `this.callbackFn(...)` inside `_runCallbackLoop` runs guest code that will invoke `[task-return]`, `[waitable-set-wait]`, and other intrinsics — all of which need `_currentTaskRef === t`. Under plan as written, every callback re-entry sees `null` and any intrinsic that dereferences it either NPEs or attributes to the wrong task. Fix: `const prev = this._currentTaskRef; try { this._currentTaskRef = t; packed = coreFn(...); } finally { this._currentTaskRef = prev; }` — and re-enter the same guard around each `this.callbackFn(...)` call.

**11. Backpressure gate: `if (backpressure > 0) await ...` races with concurrent callers and with immediate re-arm.**
Plan (§"Scheduler top-level"): single-shot `if`, not `while`. Two callers both see `backpressure === 0`, both proceed; or a released caller races with a concurrent `backpressureInc()`. Must be `while (this.backpressure > 0) await this._awaitBackpressureRelease();` and even then the "drain all" release below allows a thundering herd — see #12.

**12. `backpressureDec()` blast-drains `_bpQueue` at counter → 0 (comment claims wasmtime parity; it isn't).**
Plan:
```js
if (this.backpressure === 0 && this._bpQueue.length) {
    const q = this._bpQueue; this._bpQueue = [];
    for (const r of q) r();               // repartition — see wasmtime backpressure_modify
}
```
Wasmtime releases one waiter, lets it either proceed or re-park, then releases the next based on state. Blast-releasing N resolvers in one microtask makes them all wake, each check `backpressure > 0` again, and half re-park behind whoever incremented next — but the first re-parkers observe an empty queue for a microtask, so a starvation window exists. Fix: release one at a time; each released waiter re-checks then either exits or the next release cycle drains further.

**13. Backpressure counter width divergence with wasmtime; explicit u16 trap is a spec choice, not a spec rule.**
Plan (§"Naming corrections"): "16-bit counter, not a boolean; overflow **traps**." Nothing in `Explainer.md` §Concurrency built-ins or `CanonicalABI.md` mandates 16-bit width — wasmtime uses a wider counter in `crates/wasmtime/src/runtime/component/concurrent.rs`. A guest that runs 20k concurrent scheduled awaits traps under Phase C, does not trap under wasmtime — the guest is portable, our host isn't. Fix: either match wasmtime's width (u32) or document the choice as an explicit deviation.

**14. `liftHostImport` silently injects a trailing `{signal}` argument, breaking the JS import API contract.**
Plan (§"Scheduler top-level"):
```js
const result = await impl(...args, { signal: t.abort.signal });
```
Every user-authored async host import receives one extra positional arg. A WIT `func foo(a: u32) -> ()` today calls `impl(a)`; under Phase C it calls `impl(a, {signal})`. Users who wrote `function foo(a, opts) {...}` for their own reason now get the scheduler's `opts` instead of `undefined`. Every existing async-imports snapshot changes; every user's arity check breaks. Also, `liftHostImport` is a misnomer — this is the *lower* path (guest → host). Fix: either a documented breaking change with a migration note, or an opt-in wrapper that only injects `signal` when the impl declares interest (e.g. attached property).

**15. `liftHostImport` unconditionally aborts on success in `finally { t.dropSelf() }`.**
Plan:
```js
try {
    const result = await impl(...args, { signal: t.abort.signal });
    t.taskReturn(result);
    return result;
} catch (e) { ... }
finally { t.dropSelf(); }
```
`dropSelf` calls `this.abort.abort(new DOMException("task dropped", "AbortError"))` regardless of whether we successfully returned. Any downstream code that inspects the signal after the impl resolves (an outstanding `fetch` cleanup, a user's `signal.addEventListener('abort', ...)`) fires spuriously. Contradicts the plan's own §"task.return semantics" rule ("Do not drop pending waitables. The task keeps running."). Fix: drop only on error/cancel; on success let the parent's `subtask.drop` trigger the teardown.

**16. `liftHostImport` returns a raw JS value; async lower must produce a packed subtask handle `(state | subtask<<4)`.**
Plan's wrapper `return result` — but the ABI requires the lower to return an i32 packed as `_packSubtaskResult(state, subtaskHandle)`. Whatever the wire trampoline reads from this return is either the raw JS value (garbage) or Promise-shaped. The worked example under §"future<T> and stream<T>" *does* return `_packSubtaskResult(...)`, so the two shapes contradict each other; the scheduler's default `liftHostImport` cannot be reused for async lowers as written.

**17. `subtask.cancel` return codes and lifecycle-vs-drop separation are not modeled.**
Plan (§"Task class"): `subtaskCancel(sub)` returns nothing; sets `state = STATE_CANCEL_PENDING` and aborts. Spec (`Explainer.md` §Concurrency built-ins) says `subtask.cancel` returns one of `CANCELLED_BEFORE_STARTED` / `CANCELLED_BEFORE_RETURNED` / `RETURNED` (or `BLOCKED` when `async_`). Without those return codes, the guest can't distinguish "cancel arrived before start" from "cancel raced with return" — a strictly worse portability story than the "wasmtime-parity" claim in §"Interop with wasmtime". Fix: return an i32 discriminant per spec; distinguish cancel from drop on the wire.

**18. `AbortController` is one-shot; cancel-then-drop is indistinguishable.**
Every `Task` owns one `AbortController`. After `subtask.cancel` aborts, `dropSelf`'s second `abort.abort(...)` is a no-op — the signal already fired. Impls that read `signal.reason` see `AbortError("cancelled")`, never `AbortError("task dropped")`. Combined with #17, cancel and drop collapse observationally. Fix: two AbortControllers (`cancelController`, `dropController`) or a discriminant on `signal.reason`.

**19. `post_return` is read into `CanonOptions` but never invoked on `task.return`.**
Plan §"Emitter changes" step 1 records `post_return_core_index`. Plan §"task.return semantics" lists 8 steps; none call the post-return function. Per `CanonicalABI.md` `canon_lift`, after lifting the return values the host must call the post-return callback so the guest can free the return area. Async lift is *not* exempt; `task.return`'s lifted values were sourced from guest linear memory / return-area pointers. Without post-return, guests leak the return area on every async call.

**20. `stream.new` ring buffer (default 16) is not P3 semantics.**
Plan §"future<T> and stream<T>": "bounded ring buffer (default 16 elements, `SchedulerOptions.streamBufferSize`)". P3 `stream.read`/`stream.write` are rendezvous copies (each `write` waits for a `read` to consume) — no wire-level buffer. Injecting a 16-slot ring means the guest sees no backpressure until slot 17, which changes observable ordering versus wasmtime and versus reference-interpreter traces. The plan's own §"Interop with wasmtime" claim of byte-compatible round-trip is untrue in the presence of the ring. Fix: unbuffered rendezvous (writes park until a matching `stream.read`); or gate the ring behind an explicit non-default opt-in.

**21. Stream worked example event direction is inverted.**
Plan §"future<T> and stream<T>" step 7:
> Consumer `break`s. AsyncIterable's `return()` calls `readEnd.close()`; write side sees `EOF`; guest sees `EVENT_STREAM_READ` with `code=CLOSED`
When the *reader* end closes, it's the *writer* side that must be notified — the writer is the guest here. The event delivered to the guest is `EVENT_STREAM_WRITE` (write completed with 0 elements + `CLOSED` bit set on the code), not `EVENT_STREAM_READ`. As written, guest wakes on the wrong event and treats an outbound close as an inbound read close.

**22. Cross-scope trampoline for future/stream handles handwaves the hard part.**
Plan §"Emitter changes" step 5:
> the trampoline translates the handle between the two schedulers' endpoint tables (same shape as `_translateHandle` at `src/marshal.rs:288-330`, keyed off `_schedulers[i].futureEndpoints`, not `HANDLE_TABLES[i]`).
Resource-handle translation is a bare index remap because resources have JS-side identity. Future/stream endpoints are *live* waitables — the sending scheduler owns the signal source, the receiving scheduler owns the wait subscription. A bare remap doesn't propagate signals across schedulers. Requires either shared `Waitable` identity (breaks per-scheduler ownership) or a bridge waitable that forwards signal edges. Plan says neither.

**23. `context.get` / `context.set` (task-local storage) enumerated in intrinsics but Task has no context slots.**
Plan §"Emitter changes" step 2 lists `ContextGet { ty, slot }`, `ContextSet { ty, slot }`. Plan's `Task` class stores no per-task context array. Reference interpreter has `Task.context: array[i32|i64]`. Any P3 component using task-local storage (wit-bindgen guest-Rust uses it for its poll registry) reads/writes undefined; may crash the guest.

**24. `thread.yield` intrinsic (guest-callable) missing.**
Wasmparser 0.254 canonicals line 431-433: `0x0c => CanonicalFunction::ThreadYield { cancellable }`. Plan mentions `ThreadYield` only as a callback code (`CALLBACK_YIELD`), not as a guest-callable intrinsic. `AsyncIntrinsicKind` enumeration in plan doesn't include `ThreadYield` either. A guest calling `thread.yield` synchronously (distinct from returning `CALLBACK_YIELD` from callback mode — this is *non*-callback lift) has no handler.

**25. `WaitableSetPoll`'s `memory` and `cancellable` fields are ignored.**
Plan carries `WaitableSetPoll { cancellable, memory }` in the enum but the runtime implementation (`WaitableSet.poll()`) neither writes results to guest memory (per spec `waitable-set.poll` writes the payload to `memory[ptr]`) nor respects `cancellable`. Same for `WaitableSetWait`. Guest that expects the event payload at the passed pointer reads uninitialized bytes.

**26. `StreamNew` intrinsic missing from the AsyncIntrinsicKind enumeration.**
Plan lists `FutureNew` but not `StreamNew` (wasmparser 0.254 canonicals.rs:139-142). Prose says "and the parallel `Stream*` set" but `StreamNew` is not one of the four Read/Write/DropReadable/DropWritable parallels; it's a distinct required intrinsic. Emitter can't synthesize `[stream-new]` without an enum arm.

**27. Wasmtime interop-parity claim on `subtask.drop` trap is unverified against the actual guarantee.**
Plan §"Interop with wasmtime" claims:
> `subtask.drop` before resolved | Traps (spec-correct) | Silently leaks (jco bug) | **Traps** — matches wasmtime
The claim rests on the check "reached a terminal state and its event was consumed". Plan's scheduler tracks `state` but does *not* track "terminal event was consumed by the guest's `waitable-set.wait`" — `taskReturn` fires `onReturned` subscribers via `queueMicrotask`, so consumption is asynchronous. A guest that calls `subtask.drop` immediately after observing the callback event but before the microtask fan-out completes hits `state === RETURNED` but the event flag (which the plan doesn't have) hasn't been cleared. Plan claims parity it doesn't currently implement. Fix: add an `event_consumed` bit per subtask waitable and check that in `subtaskDrop`.

**28. Async caller → sync callee ABI seam under-specified for the "sync export from JS while a task is in flight" case.**
Plan §"The decision tree" row 8: "sync export called from JS — any — direct call. Default." But if JS is calling a sync export *from inside* an async callback (`_currentTaskRef !== null`), the sync export's implementation may itself call a host-import shim that consults `_currentTaskRef` to attach subtasks. Plan never says whether the direct-call sync path clears/preserves `_currentTaskRef`, so a sync export can invisibly acquire the "current task" of an unrelated concurrent activation. Fix: sync export wrapper must save/clear/restore `_currentTaskRef`.

**29. `wit-parser` `AsyncMethod` / `AsyncStatic` are enumerated but the plan never shows how the implicit `self` (borrow) parameter interacts with the scheduler task creation.**
`wit-parser-0.254.0/src/lib.rs:1004,1029` — `AsyncMethod(TypeId)` and `AsyncStatic(TypeId)` carry the resource type. Method-shape functions carry an implicit `borrow<T>` first param. Borrow lifetime interacts with the `num_borrows > 0 → trap` rule in `task.return` (plan §"task.return semantics" step 2). Plan doesn't say who counts borrows for async method calls, when the count drops, or how it relates to `subtask.drop` cleanup. Silent gap likely to manifest as spurious traps on any async method.

**30. `--async-abi=auto` detection criteria are underspecified and probably wrong for `future<T>` in a sync world.**
Plan §"Migration & compat" says "gated entirely on `f.kind.is_async()` and `CanonOptions::is_async`". But a *sync* WIT function can have parameters/returns of type `future<T>` or `stream<T>` (P3 allows waitable types in sync signatures). Plan's own §"future<T> and stream<T>" acknowledges call sites in the sync-lower path (`L1322-L1323, L1598-L1599`). Under the stated detection rule, a component with sync signatures carrying futures would *not* trip auto-activation, but *would* need the scheduler-backed waitables tables. Fix: detection must also trigger on any `TypeDefKind::{Future, Stream}` appearing in a lifted/lowered signature.

---

Speculative but worth flagging:

**S1.** Plan claims wit-bindgen tip `c36517b217b3` at 2026-08-11 supports async lift/lower. I cannot verify from this environment; treat as "TBD confirm" before C8 lands.

**S2.** Plan cites wasmtime 46.0.0 dated 2026-06-30. Version/date unverifiable here; the compatibility-matrix claims (traps vs. silent-leak for jco) depend on this specific reference implementation and should be pinned by exact commit before use as a conformance oracle.