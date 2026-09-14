# Phase C — WASI P3 async ABI as the primary abstraction

## Amendments log

This doc has been revised against the adversarial correctness (30 findings) and
migration (20 findings) reviews in
[design-async-phase-c-critique-correctness.md](./design-async-phase-c-critique-correctness.md)
and [design-async-phase-c-critique-migration.md](./design-async-phase-c-critique-migration.md).
The revisions folded in as of the current version:

### Cluster: migration-compat
Findings addressed: M1, M2, M3, M4, M5, M6, M7, M8, M9, M10, M11, M12, M13, M14, M15, M16, M17, M18, M19, M20

- M1 (sync-only snapshot invariant): reconciled by adopting Option A in C1 — top-level `_futureTable` / `_streamTable` / `_errCtxTable` primitives stay in unconditional `JS_RUNTIME`; only the *new* P3 endpoint accessors and scheduler binding move to gated `JS_P3_WAITABLES` / `JS_P3_SCHEDULER`. Sync-only fixtures now re-bless zero times across the whole C-series.
- M2, M4, M14, M15 (CLI surface): added `--async-abi=legacy` escape hatch; split "async surface" into P3-required vs waitable-only for `none`; published a nine-row flag interaction table for `--async-imports` × `--async-abi`; reclassified the `--async-imports` docstring reword as a code change with explicit before/after quotes for `src/main.rs:142-151`; added `// p3: async surface detected` emitter header.
- M3 (Promise-resolution semantics): documented three concrete timing breaks on `async func` exports (settlement moment, post-return execution, microtask ordering); updated the compat guarantee wording from "public API unchanged" to "public types unchanged; timing changes as documented"; added `await inst.$scheduler.drain()` as the quiescence hook.
- M5 (`instantiate()` signature): decided that `SchedulerOptions` rides on `imports.$scheduler`, preserving the `extraImports` positional slot for Phase A/B callers; the emitted `.d.ts` gains `imports?: Imports & { $scheduler?: SchedulerOptions }` and a `.d.ts`-declared `extraImports?` in C5a.
- M6 (`memoryProvider.scheduler`): resolved the two-option split by making `.scheduler()` a hard-required method on P3 surfaces; documented the throw shape and error message parallel to the existing `.memory` / `.realloc` fail.
- M7 (Release / semver): added a pre-release track — `0.1.0-p3.1` off C4, `0.1.0-p3.2` off C5b, `0.1.0` after two weeks of green wasmtime round-trips, `0.2.0` removes `--async-abi=legacy` and the reach-in aliases (≥90 days after `0.1.0`); added an `EmitOptions::default()` runtime-behaviour table across the C-series.
- M8 (docs enumeration): expanded the C7 docs checklist from a single line to ten items covering `docs/design.md` §"Async surface" and §"Error-context", Phase B introduction, `wasmcm-interpreter-replacement-option-e-phase2k.md`, `README.md`, `CHANGELOG.md`, CLI arg doc-comments, `src/lib.rs` rustdoc, `src/emit/mod.rs` rustdoc, and `src/marshal.rs` module comment.
- M9, M11, M17 (test toolchain and feature-gate testing): added a pinned Toolchain table (wasm-tools 1.230.0 / wit-bindgen v0.44.0 / wasmtime 46.0.1 / wit-parser 0.254 / wasmparser 0.254) checked in via `.tool-versions` and `rust-toolchain.toml`; added a wit-parser Future/Stream coverage audit subsection; added a `component-model-p3-extended` CI matrix (feature off + on) with a per-fixture `feature-p3-extended/` sibling-directory storage strategy.
- M10 (per-step diff counts): each of C1/C2/C3/C4/C5a/C5b now names an expected fixture-file count and a diff-line-range estimate; C4/C5a/C5b explicitly hit the same 5 async fixtures three times; sync-only diff count is 0 at every step, restated as the cumulative invariant.
- M12 (`EmitOptions` library-surface): added a C0 preparatory PR to mark `EmitOptions` `#[non_exhaustive]`; enumerated `EmitOptions::default()` emit behaviour at each C-series milestone so struct-literal callers know when their output shape changes without a type-signature diff.
- M13 (.d.ts verification): per-fixture table verifying `.d.ts` declarations for 40-44 against Phase C emit; introduced the single-return-array unwrap in C5a so `Promise<T>` (not `Promise<[T]>`) keeps working.
- M16 (runtime primitive reach-in): added a one-cycle `console.warn` alias for the seven reach-in primitives, plus `export const __wit_js_bindgen_version` / `__wit_js_bindgen_async_abi` version-detection constants emitted unconditionally.
- M18 (aggregate-embedded future/stream): explicitly deferred to Phase D; Phase C emits a `bail!` under `--async-abi={auto,p3}` when future/stream appears in record fields, list elements, or variant cases; worked example included; `legacy` / `none` continue to compile (broken at runtime, matching today).
- M19 (compat matrix if only Phase C ships): added a new subsection under "Interaction with Phase A + B" restating every Phase B artifact's fate when Phase B is abandoned; enumerated the three user personas (pure-P3, mixed-on-JSPI, mixed-on-non-JSPI) and their outcomes.
- M20 (bundle-size numbers): replaced the qualitative "no growth" claim with a four-row table — ±0 bytes for sync-only (plus ~50 bytes for version constants); ±0 for `--async-abi=legacy`; +~500 lines / ~15 KB uncompressed / ~3.5 KB gzipped for async-using consumers.

### Cluster: scheduler-core-A
Findings addressed: F1, F2, F4, F5, F6, F7, F8, F9, F10, F23, F24, F25, F26, F28, F29

- §F1 CallbackCode::POLL missing → added CALLBACK_POLL=3 constant plus a POLL case in `_runCallbackLoop` that drains one event if present, else yields a microtask and re-enters with EVENT_NONE (see §The scheduler / Event codes and callback codes; §The scheduler / Scheduler top-level).
- §F2 Non-callback async lift null-crashed → `callAsyncExport` now branches on `this.callbackFn !== null`; no-callback lifts skip the callback loop and just await `returnPromise`, and a non-zero packed value from a no-callback guest traps loudly (see §The scheduler / Scheduler top-level).
- §F4 Split handle tables violated single-waitables-table model → merged `futureEndpoints` / `streamEndpoints` / `waitableSets` / `subtasks` into a unified `_waitables` table with `WK_*` kind tags; every lookup goes through `_lookupWaitable(idx, expectedKind)` (see §The scheduler / Event codes and callback codes; §The scheduler / Scheduler top-level).
- §F5 Waitable-in-at-most-one-set uniqueness unenforced → `Waitable.ownerSet` tracks the sole owner; `WaitableSet.add` removes from the prior owner first, matching definitions.py `Waitable.join` (see §The scheduler / Waitable and WaitableSet).
- §F6 `consume()` left stale readyQueue entries → `_popEvent` shifts the waitable from `readyQueue` and re-pushes to tail only if more transitions are pending; otherwise it's absent from `readyQueue` until the next `signal` (see §The scheduler / Waitable and WaitableSet).
- §F7 Signal idempotence dropped subtask transitions → `Waitable.signal` now enqueues every transition code onto `events[]`; only readyQueue-insertion is deduped, so the guest observes every STARTING → STARTED → RETURNED step (see §The scheduler / Waitable and WaitableSet).
- §F8 Ready-queue microtask race → `_maybeWakeOne` captures the event triple synchronously via `_popEvent()` and only defers `resolve(evt)` to a microtask; a synchronous `wait()` between signal and microtask can no longer steal the head (see §The scheduler / Waitable and WaitableSet).
- §F9 `callAsyncExport` clobbered synchronous `task.return` state → the STARTING → STARTED transition is now conditional on `t.state === STATE_STARTING`, preserving a synchronous RETURNED set by the guest (see §The scheduler / Scheduler top-level).
- §F10 `_currentTaskRef` restore leaked outer task → introduced `_withCurrentTask(t, fn)` save/restore helper; used around `coreFn(...)` in `callAsyncExport` and around every `callbackFn(...)` re-entry in `_runCallbackLoop` (see §The scheduler / Scheduler top-level).
- §F23 `context.get` / `context.set` had no backing storage → `Task` carries `context: Array<number|bigint>` with `contextGet` / `contextSet` accessors defaulting unset slots to 0; `ContextGet` / `ContextSet` intrinsics route through `_currentTaskRef.context[slot]` (see §The scheduler / Task class; §Emitter changes / step 2).
- §F24 `thread.yield` intrinsic missing → added `ThreadYield { cancellable }` arm to `AsyncIntrinsicKind`, emitting a microtask-yielding body that reports EVENT_TASK_CANCELLED when `cancellable` and the current task is aborted (see §Emitter changes / step 2).
- §F25 `WaitableSetPoll` / `WaitableSetWait` memory + cancellable ignored → per-intrinsic emit now threads `memory + payloadPtr` and writes `[eventCode, p1, p2]` to `memory[ptr..ptr+12]`; cancellable variants race the wait against the current task's abort signal (see §Emitter changes / step 2).
- §F26 `StreamNew` missing → added `StreamNew` arm to `AsyncIntrinsicKind` as a distinct intrinsic separate from the Read / Write / Drop parallels (see §Emitter changes / step 2).
- §F28 Async caller → sync callee could leak `_currentTaskRef` → sync-export wrappers now clear `_currentTaskRef` via `_scheduler._withCurrentTask(null, ...)` around the direct call, preserving the invariant that a sync export never adopts an ambient task (see §The scheduler / Scheduler top-level / Sync exports invoked while a task is in flight).
- §F29 Async method borrow lifetime unspecified → `Task` carries `numBorrows`; `taskReturn` traps if `numBorrows > 0`; scheduler increments on async-method entry and decrements at `subtask.drop` (host imports) or when the caller-side wrapper drops the lowered borrow (guest imports) (see §The scheduler / Task class; §The scheduler / `task.return` semantics step 2).

### Cluster: lifthostimport-cancellation
Findings addressed: F14, F15, F16, F17, F18, F27, F30

- Task class: split cancel/drop into two AbortControllers with combinedSignal() helper; added eventConsumed bit; subtaskCancel returns spec-conformant SUBTASK_* discriminant; dropSelf now fires dropController only. Defines SUBTASK_STARTING/STARTED/RETURNED/CANCELLED_BEFORE_STARTED/CANCELLED_BEFORE_RETURNED wire constants. (F17, F18, F27)
- Scheduler `lowerHostImport` (renamed from `liftHostImport` for accuracy — this is the lower path): signal injection is opt-in via `WIT_WANTS_TASK_SIGNAL = Symbol.for("wit-js-bindgen.wantsTaskSignal")` marker or via the synchronous `_scheduler.currentTaskSignal()` helper; default call arity into the impl matches pre-Phase-C emit byte-for-byte; wrapper returns `_packSubtaskResult(SUBTASK_STARTING, subtaskHandle)`; impl's Promise is detached into the subtask lifecycle; unhandled throw fires cancelController only, never dropController on success. (F14, F15, F16)
- Interop with AbortController for cancellation: rewritten around the two-controller design; observable-state matrix documents which controller fires when; adds `subtask.cancel` return-code table and separation-from-`subtask.drop` protocol. (F15, F17, F18)
- `subtask.drop` plumbing: added the `eventConsumed` bit per task, set inside `WaitableSet._pop()` on terminal EVENT_SUBTASK, checked in step 2 of subtask.drop — makes the wasmtime `SubtaskDropNotResolved` trap-parity claim actually verifiable; `dropController` fires (not `cancelController`) so a drop after clean return does not spuriously look like a cancel. (F27, F15, F18)
- Migration & compat: widened `ctx.async_surface_seen` trigger to explicitly include `TypeDefKind::{Future, Stream}` anywhere in a signature — sync WIT functions carrying future<T>/stream<T> now correctly activate the scheduler-backed waitables path. Testable invariant added: pure-sync fixtures must snapshot-match byte-for-byte. (F30)

### Cluster: backpressure-intrinsics-postreturn
Findings addressed: F3, F11, F12, F13, F19

- F3 — `AsyncIntrinsicKind` variants that wasmparser decodes with their own `options: Box<[CanonicalOption]>` (TaskReturn, StreamRead, StreamWrite, FutureRead, FutureWrite, ErrorContextNew, ErrorContextDebugMessage) now carry a per-variant `CanonOptions` field; outer `AsyncIntrinsic` wiring dropped its shared `options` field. Prevents silent UTF-8-for-UTF-16 / wrong-memory lowers on per-call intrinsics.
- F11 — Backpressure admission gate replaced with a Promise-chained serialising lock (`_gateAdmission`). Every async-export entry `await`s the lock, which re-checks the counter under the chain via `while (backpressure > 0)`. Two concurrent callers can no longer both observe zero and slip past; a released caller cannot race a concurrent `backpressureInc()`.
- F12 — `backpressureDec()` releases **one** waiter per dec that reaches zero (via `queueMicrotask(this._bpQueue.shift())`), matching wasmtime's `backpressure_modify`. Blast-drain of the entire queue removed; each released waiter re-enters `_gateAdmission()` and either commits or re-parks before the next dec releases another.
- F13 — Backpressure counter widened from u16 to u32 to match wasmtime's effectively-unbounded counter; the "16-bit" wording in §"Naming corrections" and §"backpressure.inc/dec" reframed as an explicit Phase C implementation choice rather than a spec rule. Guests that legally run > 2¹⁶ concurrent scheduled awaits stay portable.
- F19 — `task.return` now invokes `post_return` after resolving the caller's Promise and before firing `onReturned` subscribers (new step 6 in §"task.return semantics"). The pointer is read from `_scheduler.postReturnFn`, populated at scheduler-bind time from `CanonOptions.post_return_core_index`. Async lift no longer leaks the return area.

### Cluster: future-stream-cross-scope
Findings addressed: F20, F21, F22

- F20 (future-stream-cross-scope): removed the stream default 16-element ring buffer in `Phase C shape` — P3 streams are caller-negotiated rendezvous copies. Replaced with a channel record holding at most one `pendingRead` and one `pendingWrite` slot per side. Any prefetch is a documented opt-in via `SchedulerOptions.streamPrefetch` (default 0), JS-side buffering only, invisible to the wire ABI.
- F21 (future-stream-cross-scope): corrected the writable-stream worked example — when the reader end closes, the writer-side guest wakes on `EVENT_STREAM_WRITE` with `n=0` and the `CLOSED` bit set on `code`, not `EVENT_STREAM_READ`. Steps 4–7 rewritten for the rendezvous model. Added a normative event-code direction table so the invariant ("event name identifies which operation just completed on the surviving end, not which end initiated the close") is checkable in tests.
- F22 (future-stream-cross-scope): replaced the cross-scope trampoline handwave with a bridge-waitable design. The `_bridgeEndpoint(srcSch, srcHandle, dstSch, side, elemTy)` helper installs a signal-forwarding subscriber on the source endpoint, exposes a destination-local endpoint to the guest, and pins the source via refcount. Signal edges cross scheduler boundaries via `queueMicrotask` on the destination to preserve the F8 single-callback invariant. All three drop lifecycles (destination-first, source-first, concurrent) are enumerated with a `detached` flag that suppresses spurious signals; A→B→C transitive bridging composes; error-context refcount fan-out reuses the same mechanism.

### Follow-up TODOs from the mechanical splice

The revision splice applied 16 of 25 proposed chunks cleanly.
The remaining 9 chunks need manual application.

**Chunks whose old_anchor or old_end_anchor did not match the current doc verbatim** (agent hallucinated the surrounding text):

- **[migration-compat]** claimed to address M1, M2, M3, M4, M5, M6, M7, M8, M9, M10, M11, M12, M13, M14, M15, M16, M17, M18, M19, M20 in a chunk anchored at `**C1 — waitables extraction.** Move `_futureTable` / `_streamTable` /...` → `**C6 — transpile-role scheduler map.** Per-instance `_schedulers[i]`...` — not located.
  - Rationale: Addresses M10 (per-step expected fixture diff counts for C1/C2/C3/C4/C5a/C5b) and follows through on M1 by restating C1 as the Option A split rather than the earlier 'move out of unconditional JS_RUNT

- **[lifthostimport-cancellation]** claimed to address F14, F15, F16, F17, F18, F27, F30 in a chunk anchored at `    // Host-import wrapper factory — invoked by the emitted per-import glue....` → `### Interop with AbortController for cancellation...` — not located.
  - Rationale: Surgical replacement of the scheduler's host-import wrapper. Fixes F14 (signal is now opt-in via `WIT_WANTS_TASK_SIGNAL` well-known symbol or `currentTaskSignal()` runtime helper — default is byte-ide

- **[lifthostimport-cancellation]** claimed to address F14, F15, F16, F17, F18, F27, F30 in a chunk anchored at `**Sync-only worlds (fixtures 03-39, 50-72, 80+): no output change.** The...` → `**Async fixtures need re-blessing.**...` — not located.
  - Rationale: Fixes F30 by widening the async-surface detection rule to explicitly include future/stream types anywhere in a signature — even in a WIT-sync function. The earlier text 'gated entirely on f.kind.is_as

- **[backpressure-intrinsics-postreturn]** claimed to address F3, F11, F12, F13, F19 in a chunk anchored at `    constructor(instance, opts = {}) {...` → `    // canon backpressure.inc / backpressure.dec — counter, trap on overflow....` — not located.
  - Rationale: F11/F13/F19 constructor prep: adds the Promise-chain lock (`_gateChain`) that F11 needs, retags the counter as u32 per F13, and reinforces (via comment) that `postReturnFn` is what `task.return` will 

- **[backpressure-intrinsics-postreturn]** claimed to address F3, F11, F12, F13, F19 in a chunk anchored at `    // canon backpressure.inc / backpressure.dec — counter, trap on overflow....` → `    // Async-lifted export entry — called from _exports[name] wrapper....` — not located.
  - Rationale: F11/F12/F13 core fix: (a) widens the trap threshold to u32 (F13), (b) releases exactly one waiter per dec via `queueMicrotask(this._bpQueue.shift())` instead of blast-draining (F12), (c) introduces `_

- **[backpressure-intrinsics-postreturn]** claimed to address F3, F11, F12, F13, F19 in a chunk anchored at `        if (this.backpressure > 0) await this._awaitBackpressureRelease();...` → `        const t = new Task(this, this._currentTaskRef, "guest-export");...` — not located.
  - Rationale: F11 point-of-use: swap the racy `if (this.backpressure > 0) await ...` peek inside `callAsyncExport` for a call into the Promise-chained `_gateAdmission()` lock defined above. Surgical one-line replac

- **[future-stream-cross-scope]** claimed to address F20, F21, F22 in a chunk anchored at `**Cross-scope trampoline** (`emit_cross_scope_trampoline_body`,...` → `**Deferred starts** (`emit_deferred_starts`, referenced at L3437 in...` — not located.
  - Rationale: Addresses F22. Replaces the handwave ("same shape as _translateHandle, keyed off futureEndpoints") with a fully-specified bridge-waitable design that a Phase C implementer can build. Covers: (a) why a

**Chunks skipped due to first-cluster-wins overlap resolution:**

- **[lifthostimport-cancellation]** rewrite of `### Task class...` was preempted by another cluster's overlapping rewrite. Manually merge if the two clusters' concerns for that section were genuinely disjoint.
  - Rationale: Rewrites the Task class to fix F17 (subtask.cancel return codes), F18 (one-shot AbortController) and F27 (missing eventConsumed bit). Splits the single `abort` AbortController into `cancelController` 

- **[backpressure-intrinsics-postreturn]** rewrite of `### 2. `CanonFunctionWiring` extension — `src/emit/transpile.rs:844-855`...` was preempted by another cluster's overlapping rewrite. Manually merge if the two clusters' concerns for that section were genuinely disjoint.
  - Rationale: F3 fix: hoists per-call `CanonicalOptions` off the outer `AsyncIntrinsic` wiring and onto the individual `AsyncIntrinsicKind` variants that actually decode them in wasmparser (TaskReturn / StreamRead 



### Follow-up TODOs from the mechanical splice

The mechanical splice applied 16 of 25 proposed chunks cleanly. The
remaining 9 chunks did not splice — either the agents anchored their
replacements on text that does not appear verbatim in the current doc,
or two clusters overlapped on the same section. Each is listed below
by cluster + finding IDs so the manual follow-up is scoped.

**Anchor-not-found chunks (7):** the revising agent quoted anchor text
that does not appear verbatim in the current doc — the fix content is
in the workflow's per-agent journal at
`.claude/projects/…/subagents/workflows/wf_9aae0a97-6b2/journal.jsonl`
if a human wants to fold it in by hand.

- **[migration-compat]** M1..M20: chunk anchored at `**C1 — waitables extraction.** …` → `**C6 — transpile-role scheduler map.** …` — the C1-C6 sequencing block was not found. The migration-compat cluster addressed most of M1-M20 via the other 4 chunks it did land, but the per-step diff counts (M10) may be incomplete.
- **[lifthostimport-cancellation]** F14-F18, F27, F30: two chunks anchored on scheduler / migration text that didn't match; specifically the host-import wrapper factory rewrite and the sync-only-worlds override. Task-class overlap (below) covers most of F17/F18/F27; F14-F16 lift-to-lower rename + opt-in-signal design should be spot-checked.
- **[backpressure-etc]** F3, F11-F13, F19: three chunks (constructor prep, backpressure primitive body, and the point-of-use gate swap in callAsyncExport) failed to anchor. Task class overlap (below) has the u32 counter + gate-chain notes; the intrinsic-per-call CanonicalOptions fix (F3) is captured in the emitter overlap below.
- **[future-stream-cross-scope]** F22: the cross-scope trampoline bridge-waitable design chunk failed to anchor. F22 fix content is preserved in the amendments-log entry above; the full bridge-waitable spec (source-drop / dest-drop / concurrent-drop lifecycles, refcount, transitive A→B→C) needs re-splicing by hand into §Emitter changes.

**Cluster-overlap skipped chunks (2):**

- **[lifthostimport-cancellation]** rewrite of `### Task class` was preempted by scheduler-core's overlapping rewrite of the same section. The Task-class merger note in the "Cluster-overlap resolutions" block above claims both concerns fold into one class — verify by reading §The scheduler / Task class and checking that BOTH the `context`/`numBorrows` slots (F23, F29) AND the two-controller/`eventConsumed`/`SUBTASK_*` constants (F17, F18, F27) are present.
- **[backpressure-etc]** rewrite of `### 2. CanonFunctionWiring extension` was preempted by scheduler-core's rewrite of the same section. The Emitter-step-2 merger note in "Cluster-overlap resolutions" claims per-variant CanonicalOptions (F3) + ThreadYield/StreamNew intrinsics (F24, F26) + memory/cancellable payload writes (F25) all coexist — verify by reading §Emitter changes / step 2.

## Status

- **State:** design / not started
- **Owner:** TBA
- **Feeds into:** `docs/design.md` §"Async surface" (lines 230–286) — that
  section will be rewritten alongside the first Phase C PR to separate
  `async func` (Phase C) from `--async-imports` (Phase A/B).
- **Sibling:** [`design-async-phase-b.md`](./design-async-phase-b.md) — Asyncify
  fallback for the sync-declared / async-JS-impl seam. Phase B and Phase C
  address orthogonal problems and ship independently; §"Interaction with
  Phase A + B" below covers the seam-of-two-seams.
- **Spec target:** the state of `WebAssembly/component-model` `main` at the
  time of WASI 0.3.0 ratification (2026-06-11), plus additive 0.3.1 changes
  that do not touch the async surface. See §"Spec target".

## Reality-check preamble

Neither Phase A nor Phase B has landed. What is on `main` today:

- `src/emit/js.rs:37,63-79,1468,1480-1486` — the JSPI wrap emitted for
  `--async-imports`-matched imports, plus the loud-fail guard that throws
  at load time when `WebAssembly.Suspending` is absent.
- `src/emit/js.rs:593,609,663,685,786,811` and `src/emit/transpile.rs:3291,3310,3496,3509`,
  `src/emit/ts.rs:305,395` — every consult of `f.kind.is_async()` today
  does one thing: prepend `async ` to the emitted arrow so it may
  internally `await`. **The ABI lowering is unchanged from the sync path**;
  the emitted body still `_lowerFuture(...)`s a Promise into a handle
  table.
- `src/marshal.rs:116-156` — `_futureTable`, `_streamTable`, `_errCtxTable`,
  `_liftFuture`/`_lowerFuture`, `_liftStream`/`_lowerStream`. The tables
  store `Promise` and `AsyncIterable` values keyed by i32 handles. The
  subtask scheduler is BYO — `docs/design.md:277-286` explicitly notes
  "wit-js-bindgen emits the call sites; it does not embed the scheduler."
- `src/emit/transpile.rs:2392-2400,857-861` — `read_canon_options` matches
  only `Memory` / `Realloc`; every other `CanonicalOption` variant
  (including `Async`, `Callback(u32)`, `PostReturn(u32)`) is silently
  discarded. `CanonOptions` has no fields for them.
- `Cargo.toml:18-24` — `wit-parser = "0.254"`, `wasmparser = "0.254"` —
  the full P3 canonical-option / canonical-function surface is already
  exposed by these pins (§"Spec target"). **No dep bump needed to start.**

Phase C therefore introduces:

1. The canonical-option reader extensions for `Async` / `Callback` / `PostReturn`.
2. A JS-native P3 scheduler embedded in the emitted module, in a gated
   `JS_P3_SCHEDULER` constant appended to `out` only when the emitter
   observed an async lift/lower site.
3. Replacement of the `_futureTable` / `_streamTable` opaque-Promise shape
   with scheduler-owned waitable endpoints.
4. Per-role emit changes at `src/emit/js.rs:577-826` (consumer/implementer)
   and `src/emit/transpile.rs:3271-3554` (transpile) so `async func` lifts
   and lowers speak to the scheduler.
5. A three-value `--async-abi={auto|p3|none}` flag with WIT-driven
   auto-activation as the default.

Where this doc refers to Phase A/B identifiers (`_SUSPENSION_BACKENDS`,
`_drivers[i]`, `AsyncFallback`, `--async-fallback`), it means "the
identifier documented in `design-async-phase-b.md`". If Phase C lands
before Phase B, its scheduler owns no dependency on those symbols and
adds none; see §"Sequencing".

## Problem

Two design conversations converged on the same conclusion this cycle. The
first: the current `docs/design.md:277-286` shape — "the runtime keeps a
`_futureTable` / `_streamTable` and lifts/lowers Promise↔handle at the
boundary; wit-js-bindgen emits the call sites; it does not embed the
scheduler" — is not a P3-compliant lowering. It is a Phase-2-era
convenience: the wasm side treats the i32 handle as a Promise proxy and
the JS side pretends the Promise itself is the future. Under P3 the wire
carries a *readable end handle* and a *writable end handle* distinct
from each other; the guest expects to signal completion through
`task.return` and observe waitable events through `waitable-set.wait`.
Nothing in the current tree implements that state machine.

The second: the "polyfill P3 with JSPI" alternative — take a P3 component,
lower every `async func` through `WebAssembly.Suspending`, treat futures
and streams as Promises — cannot express `subtask.cancel`, cannot express
`backpressure.inc/dec`, cannot express a `waitable-set` with more than
one arm without leaking Promise-race subscribers, and requires JSPI on
every host that wants to run any P3 code. JSPI is not universally
available and will not be for the WasmOS timeframe (Safari lacks it as
of 2026-08-18).

The Bytecode Alliance's own framing on 2026-06-11 (WASI 0.3.0 ratification
announcement, [bytecodealliance.org/articles/WASI-0.3](https://bytecodealliance.org/articles/WASI-0.3))
is that async is now "part of the Canonical ABI itself" and that
bindings generators should "map async to the language's native async
model" — for JS that means `Promise` and `AsyncIterable` at the surface,
but with the underlying task machinery driven by an in-process scheduler,
not by host-provided suspension primitives. That is what Phase C
implements. WasmOS targets WASI P3 as the primary abstraction; Phase C
makes wit-js-bindgen carry that abstraction directly.

## The decision tree

Three orthogonal axes: (1) WIT function kind, (2) JS impl shape at the
boundary, (3) host suspension capability. The layered emit picks one
backend per (WIT function, JS impl) cell; the host-capability probe only
matters for one of them.

| # | WIT kind | JS impl | Host | Backend | Note |
|---|---|---|---|---|---|
| 1 | `func` (sync) | sync | any | direct call | Today's default. No wrap. |
| 2 | `func` (sync) | async (Promise) | JSPI | **Phase A** — `new WebAssembly.Suspending(...)` per `src/emit/js.rs:1480-1486`. | Per-instance `_driver.suspend` under Phase B. |
| 3 | `func` (sync) | async (Promise) | non-JSPI | **Phase B** — Asyncify-transformed core + JS unwind/rewind driver. | Selection per-core-instance via `_selectSuspensionBackend(instance)`. |
| 4 | `async func` | any (Promise-returning or waitable-producing) | JSPI | **Phase C scheduler.** JSPI is *irrelevant to the ABI*. | See row 8/9 for whether JSPI accelerates anything. |
| 5 | `async func` | any | non-JSPI | **Phase C scheduler.** No Asyncify needed. | The scheduler polls waitables from JS; nothing needs to be unwound. |
| 6 | mixed world, JSPI | mixed | JSPI | **Phase C** for `async func` + **Phase A** for `--async-imports`-matched cells | Coexist in one emit; independent driver + scheduler bindings. |
| 7 | mixed world, non-JSPI | mixed | non-JSPI | **Phase C** for `async func` + **Phase B** for `--async-imports`-matched cells | Same. |
| 8 | sync export called from JS | — | any | direct call | Default. Rows 1–7 describe imports. |
| 9 | `async` export called from JS | — | any | Phase C wraps the immediately-returned subtask handle in a `Promise<T>` via `_scheduler.callAsyncExport(...)`. JSPI is not on this path. | |
| 10 | `future<T>` / `stream<T>` in either direction | — | any | Phase C: scheduler owns the waitable; the i32-handle wire is preserved; the JS surface stays `Promise<T>` / `AsyncIterable<T>`. | See §"future<T> and stream<T>". |
| 11 | Reactor `_initialize` / start-shim | — | any | Phase C only when a start-shim invokes an async-lifted callee. Otherwise unchanged. `_driver.invoke(_startFn)` (Phase B `transpile.rs:5199-5268` per design doc) remains for JSPI/Asyncify sync-lowering acceleration. | |

Two subtleties:

- **Sync caller → async callee at the ABI level is not permitted.** An
  `async func` returns a subtask handle in its flat lowering; a sync
  callsite cannot make sense of it. `wit-component` rejects this
  configuration; wit-js-bindgen must fail loud at emit if it observes
  a sync WIT function calling an async-lifted export via a synthesized
  wrapper. Async caller → sync callee is fine and cheap: no task
  created, just a direct call inside the parent task's frame.
- **Guest → host `async` imports do not require the JS impl to be a
  Promise-returning function.** Under P3 the scheduler subscribes to
  whatever waitable the impl produces; a Promise is one shape, an
  `EventTarget`, `AsyncIterator`, or user-authored waitable is another.
  Phase C's default liftHostImport bridge normalises Promise-returning
  impls; users may register raw waitables through a scheduler helper.

## Approach

Emit a JS-native cooperative scheduler alongside the existing marshaller.
For every WIT function whose kind is `AsyncFreestanding` / `AsyncMethod` /
`AsyncStatic` (`wit-parser-0.254.0/src/lib.rs:972-1029`), route the lift
and lower through scheduler entry points that speak the canonical async
ABI directly: `task.return`, `subtask.drop`, `subtask.cancel`,
`waitable-set.{new,wait,poll,drop}`, `waitable.join`,
`backpressure.{inc,dec}`, and the `future.*` / `stream.*` intrinsic
families. The scheduler owns tasks (with parent/child links + an
`AbortController` each), waitable sets (Promise-collector, never
`Promise.race`), and the future/stream endpoint tables. The wire keeps
i32 handles; the JS-facing surface keeps `Promise<T>` / `AsyncIterable<T>`;
what changes is the machinery underneath.

JSPI is not part of Phase C's ABI. It remains available under Phase A
as an *optimisation* for the sync-declared / async-JS-impl seam, and
Phase B remains available as its non-JSPI fallback. All three layers
coexist without stepping on each other.

Feature-gated at emit time: pure-sync users pay nothing. When the WIT
walker observes any `async func`, `future<T>`, or `stream<T>` in a
signature the emitter must lift/lower, a `ctx.async_surface_seen` flag
flips and `JS_P3_SCHEDULER` + `JS_P3_WAITABLES` prelude constants are
appended to `out`. Absent that, the emitted module matches today's shape
byte-for-byte.

## Spec target

**Freeze against the WASI 0.3.0 ratification state of `WebAssembly/component-model`,
expressed via the wasmparser 0.254 built-in surface, with a feature-gated
on-ramp for 0.3.x additions.**

Concrete pins already correct in `Cargo.toml:18-24`:

```toml
wit-parser = "0.254"
wasmparser = { version = "0.254", default-features = false,
               features = ["validate", "component-model", "hash-collections"] }
```

**Why 0.254 suffices** — inspection of `wasmparser-0.254.0/src/readers/component/canonicals.rs`
confirms the full P3 canonical surface is already there:

- `CanonicalOption` at `canonicals.rs:7-36`: `UTF8`, `UTF16`, `CompactUTF16`,
  `Memory(u32)`, `Realloc(u32)`, `PostReturn(u32)`, **`Async`**,
  **`Callback(u32)`**, `CoreType(u32)`, `Gc`.
- `CanonicalFunction` at `canonicals.rs:38-314`: the full P3 built-in
  enum, including `TaskReturn`, `TaskCancel`, `SubtaskCancel`,
  `SubtaskDrop`, `BackpressureInc`, `BackpressureDec`, `ContextGet`,
  `ContextSet`, `ThreadYield`, `WaitableSetNew`, `WaitableSetWait`,
  `WaitableSetPoll`, `WaitableSetDrop`, `WaitableJoin`, `FutureNew`,
  `FutureRead`, `FutureWrite`, `FutureCancelRead`, `FutureCancelWrite`,
  `FutureDropReadable`, `FutureDropWritable`, and the parallel `Stream*`
  set, plus `ErrorContextNew` / `ErrorContextDebugMessage` /
  `ErrorContextDrop`.
- `wit-parser-0.254.0/src/lib.rs:972-1029` already carries
  `FunctionKind::{AsyncFreestanding, AsyncMethod, AsyncStatic}` and
  `TypeDefKind::{Future, Stream}`.

**Where the spec lives** — the async ABI has no dedicated tag in
`WebAssembly/component-model`; the closest identification is "state of
`main` at 2026-06-11 (WASI 0.3.0 ratification)". Cite it by commit hash
in the design doc:

- [`design/mvp/Explainer.md`](https://raw.githubusercontent.com/WebAssembly/component-model/main/design/mvp/Explainer.md)
  §"Canonical Definitions → Canonical Built-ins → Concurrency built-ins"
  — full list of async built-ins with the `🔀` gate.
- [`design/mvp/CanonicalABI.md`](https://raw.githubusercontent.com/WebAssembly/component-model/main/design/mvp/CanonicalABI.md)
  — async lift/lower semantics; `CanonicalOptions` dataclass; sync→async
  translation via `Thread.wait_until`.
- [`design/mvp/Concurrency.md`](https://raw.githubusercontent.com/WebAssembly/component-model/main/design/mvp/Concurrency.md)
  — task/thread model, backpressure counter semantics, waitable/waitable-set
  rules, subtask lifetime, cross-instance sync↔async translation.
- [`design/mvp/canonical-abi/definitions.py`](https://raw.githubusercontent.com/WebAssembly/component-model/main/design/mvp/canonical-abi/definitions.py)
  — reference interpreter: `flatten_functype`, `canon_lift`, `canon_lower`,
  `Subtask.State`, `EventCode`, `CallbackCode`, `unpack_callback_result`,
  `canon_future_new/read/write`, `canon_stream_read`.

**Naming corrections vs the original P3 task brief** (folded into Phase C
throughout):

- `task.wait` → `waitable-set.wait` (no `task.wait` built-in exists).
- `backpressure.set` → `backpressure.inc` / `backpressure.dec` — a
  counter, not a boolean; overflow **traps**. Counter *width* is a
  Phase C implementation choice, **not** a spec rule — `Explainer.md`
  §Concurrency built-ins and `CanonicalABI.md` mandate no width, and
  wasmtime keeps the counter effectively unbounded (`crates/wasmtime/
  src/runtime/component/concurrent.rs`). Phase C picks u32 to match
  wasmtime's portability envelope; see §"backpressure.inc /
  backpressure.dec" for the trade-off. Earlier drafts of this doc
  said "16-bit counter"; that was the Phase C pick at that time and
  is now stale — a guest that runs > 2¹⁶ concurrent scheduled awaits
  must not trap under wit-js-bindgen while running fine under
  wasmtime.
- `always-task-return` canonical option → does not exist. The `task.return`
  built-in covers the semantic.
- `future.close-*` / `stream.close-*` → `future.drop-{readable,writable}` /
  `stream.drop-{readable,writable}` — matches `resource.drop`.

**Conformance target.** Wasmtime 46.0.0 (2026-06-30,
[github.com/bytecodealliance/wasmtime/releases/tag/v46.0.0](https://github.com/bytecodealliance/wasmtime/releases/tag/v46.0.0))
ships WASI 0.3.0 by default and enables `component-model-async` by
default. Use it as the reference host for Phase C round-trip tests. When
component-model issue [#571](https://github.com/WebAssembly/component-model/issues/571)
lands the async test suite in the spec repo, adopt it directly.

**When the spec moves under us.** 0.3.1 additions (`map<K,V>`,
`implements`, `external-id`) are non-async. Any 0.3.x async addition
that requires a new built-in will land in a wasmparser bump; the emitter
extends its `CanonFunctionWiring` match. Gate any *behaviour* change on
0.3.x additions behind a `component-model-p3-extended` Cargo feature
(off by default) so downstream users pin to 0.3.0 semantics
deterministically.

**Open tracking issues** worth watching:

- [component-model#571](https://github.com/WebAssembly/component-model/issues/571)
  (open, 2025-10-21) — upstream Wasmtime's async test suite.
- [component-model#460](https://github.com/WebAssembly/component-model/issues/460)
  (open, `0.3.x`) — background-task shape; if this adds a new state or
  built-in, Phase C's task model needs a knob.

## The scheduler

The scheduler is one JS module — roughly 500 lines in flesh — emitted as
a gated prelude constant `JS_P3_SCHEDULER` after `JS_RUNTIME` and before
the per-instance code. It owns:

- a `Task` per activation of an async lift or lower;
- `WaitableSet` instances mapped to waitable-set handles;
- `Future` / `StreamEnd` waitables backing the future and stream endpoint
  tables;
- a per-instance backpressure counter and its release queue;
- a "current task" TLS slot the emitted host-import wrappers consult when
  creating child tasks.

Portable choices (see §"Microtask ordering across engines"):

- Uses only `Promise`, `queueMicrotask`, and `AbortController` — all
  cross-platform since 2022 (Node 22+, browsers ≥2023, Bun, JSC on
  iOS 17+, Cloudflare Workers).
- Never uses `Promise.race` — it leaks unresolved arms across `wait`
  cycles and re-subscribes O(n) per wait. All waiting goes through a
  hand-rolled Promise-collector.
- Never uses `setImmediate`, `setTimeout(..., 0)`, or
  `Promise.resolve().then(cb)` for internal enqueuing — different
  engines clamp/queue those differently. `queueMicrotask` everywhere.

### Event codes and callback codes

Wire values match the reference interpreter and wit-bindgen guest-Rust
(`canonical-abi/definitions.py::EventCode`, `CallbackCode`), which in
turn match jco (`intrinsics/p3/async_task.rs`) and wasmtime
(`crates/wasmtime/src/runtime/component/concurrent.rs`). The
compatibility matrix in §"Interop with wasmtime" depends on holding
these constants stable.

```js
const EVENT_NONE           = 0;
const EVENT_SUBTASK        = 1;
const EVENT_STREAM_READ    = 2;
const EVENT_STREAM_WRITE   = 3;
const EVENT_FUTURE_READ    = 4;
const EVENT_FUTURE_WRITE   = 5;
const EVENT_TASK_CANCELLED = 6;

const CALLBACK_EXIT  = 0;
const CALLBACK_YIELD = 1;
const CALLBACK_WAIT  = 2;
const CALLBACK_POLL  = 3;   // §critique F1 — non-blocking peek; drain any
                            //  ready waitable from the set if present,
                            //  else yield a microtask and re-enter with
                            //  EVENT_NONE. Reference interpreter has all
                            //  four codes; earlier draft's three-code
                            //  switch trapped POLL as "bad callback code".

// Waitable-kind discriminant on the unified _waitables table (§critique
// F4). Every entry in `_waitables` is tagged so `waitable-set.wait` and
// `waitable.join` can route by kind rather than by "which of four side
// tables happens to hold this integer".
const WK_SUBTASK      = 1;
const WK_STREAM_READ  = 2;
const WK_STREAM_WRITE = 3;
const WK_FUTURE_READ  = 4;
const WK_FUTURE_WRITE = 5;
const WK_WAITABLE_SET = 6;   // waitable-set handles live in the same
                             //  table; makes drop/lookup uniform.

// unpack_callback_result: (code, waitableSetIdx)
function _unpackCallback(packed) {
    return [packed & 0xf, packed >>> 4];
}

// canon_lower(async): returns i32 = state | (subtaskHandle << 4)
function _packSubtaskResult(state, subtaskHandle) {
    return (state & 0xf) | ((subtaskHandle & 0x0fff_ffff) << 4);
}
```

**`CALLBACK_POLL` shape (§critique F1).** The guest returns
`(CALLBACK_POLL, si)` when it wants a non-blocking peek at waitable-set
`si`. `_runCallbackLoop` calls `set.poll()`; if an event is available,
that event is delivered on the next callback re-entry, otherwise a
microtask is yielded and the callback re-enters with `EVENT_NONE`.
Never blocks. Contrast `CALLBACK_WAIT`, which parks on
`set.wait()` indefinitely.

### Task class

Five states, mirroring the reference interpreter's `Task.State` plus jco's
`AsyncTask.State` (`intrinsics/p3/async_task.rs`):

```
STARTING → STARTED         (guest reached first waitable-set.wait or callback returned WAIT/YIELD)
STARTED  → RETURNED        (task.return fired)
STARTED  → CANCEL_PENDING  (subtask.cancel from parent; guest not yet acked)
RETURNED → DROPPED         (subtask.drop from parent, or self-drop after task.return)
CANCEL_PENDING → RETURNED  (guest acked with an early task.return; permitted by spec)
CANCEL_PENDING → DROPPED   (guest ignored cancel and terminated)
```

A `Task` is not a `Promise`; it *has* a `Promise` (`returnPromise`) that
resolves at `task.return` time, distinct from teardown. Two lifecycle
event lists (`onReturned`, `onDropped`) let subscribing `Subtask`
waitables signal the correct event code.

Two per-task side channels the reference interpreter carries and Phase C
must too:

- **Context slots (§critique F23).** Reference-interpreter
  `Task.context: array[i32|i64]` is task-local storage that
  `context.get` / `context.set` intrinsics read and write.
  wit-bindgen guest-Rust uses it for its poll registry; a guest
  reading an unset slot in the earlier draft (which had no backing
  storage at all) got `undefined` and crashed non-deterministically.
  Phase C's `Task` carries `context: Array<number|bigint>` — sparse,
  grows on first `context.set`, zero-initialised on `context.get` of
  an unset slot to match the reference interpreter. `ContextGet` /
  `ContextSet` intrinsics route through
  `_currentTaskRef.context[slot]`; see §"Emitter changes" step 2.
- **Method-borrow counter (§critique F29).** `AsyncMethod` and
  `AsyncStatic` (per `wit-parser-0.254.0/src/lib.rs:1004,1029`) carry
  an implicit `borrow<T>` `self` param; the reference interpreter's
  `task.return` traps if `num_borrows > 0`. Phase C's scheduler
  increments `t.numBorrows` at each async-method entry and decrements
  it at `subtask.drop` time on the host-import side, or when the
  caller-side wrapper drops the lowered borrow on the guest-import
  side. The counter lives on the *callee* task, not the caller —
  `task.return` in the callee sees exactly the borrows still owed to
  the parent. Cross-scope trampolines increment on entry to the
  callee's scheduler and decrement on the return-side handle drop, so
  a method that fans out into nested async calls doesn't leak the
  borrow count into the parent activation.

```js
class Task {
    constructor(scheduler, parent, purpose) {
        this.scheduler  = scheduler;
        this.parent     = parent;
        this.purpose    = purpose;                // 'guest-export' | 'host-import'
        this.state      = STATE_STARTING;
        this.parkedOn   = null;                   // WaitableSet or null
        this.children   = new Set();
        this.abort      = new AbortController();  // for subtask.cancel / drop
        this.context    = [];                     // §F23 — task-local storage
        this.numBorrows = 0;                      // §F29 — method-borrow counter
        this._onReturned = [];
        this._onDropped  = [];
        let resR, rejR;
        this.returnPromise = new Promise((r, e) => { resR = r; rejR = e; });
        this._resolveReturn = resR;
        this._rejectReturn  = rejR;
        if (parent) parent.children.add(this);
    }

    // canon task.return — validate state, check borrows, lift values, resolve caller.
    taskReturn(values) {
        if (this.state !== STATE_STARTED && this.state !== STATE_CANCEL_PENDING)
            throw new Error("task.return in state " + this.state);
        if (this.numBorrows > 0)                                // §F29
            throw new WebAssembly.RuntimeError(
                "task.return with num_borrows > 0 (" + this.numBorrows + ")");
        // Note: children and parkedOn are NOT torn down — a task may
        // return values while still owning outbound stream writes.
        this.state = STATE_RETURNED;
        this._resolveReturn(values);
        for (const cb of this._onReturned) queueMicrotask(cb);
    }

    // §F23 — task-local storage; slots default to 0 to match definitions.py.
    contextGet(slot) { return this.context[slot] ?? 0; }
    contextSet(slot, val) { this.context[slot] = val; }

    async taskWait(set) {
        this.parkedOn = set;
        try { return await set.wait(); }
        finally { this.parkedOn = null; }
    }

    taskPoll(set) {
        return set.poll() ?? { event: EVENT_NONE, waitable: null, code: 0 };
    }

    subtaskCancel(sub) {
        // Deliver EVENT_TASK_CANCELLED to the child's next callback tick.
        sub.child.abort.abort(new DOMException("cancelled", "AbortError"));
        if (sub.child.state === STATE_STARTED) sub.child.state = STATE_CANCEL_PENDING;
    }

    onReturned(cb) { this._onReturned.push(cb); }
    onDropped(cb)  { this._onDropped.push(cb);  }

    dropSelf() {
        if (this.state === STATE_DROPPED) return;
        for (const c of this.children) c.dropSelf();
        this.abort.abort(new DOMException("task dropped", "AbortError"));
        if (this.state !== STATE_RETURNED) this._rejectReturn(new Error("task dropped before return"));
        this.state = STATE_DROPPED;
        if (this.parent) this.parent.children.delete(this);
        for (const cb of this._onDropped) queueMicrotask(cb);
    }
}
```

### Waitable and WaitableSet

Each `Waitable` on the unified `_waitables` table (see §critique F4) has
a `kind` tag (`WK_*` from §"Event codes and callback codes"), at most
one `ownerSet` (§critique F5), and a **transition-event queue** holding
unconsumed event codes (§critique F7). `signal(code)` pushes the new
code onto the queue and, on transition from empty, notifies the owner
set; the guest observes every transition. `consume()` pops the head
event; the owner set removes stale entries from its `readyQueue`
automatically on pop (§critique F6). Wake-up of a parked
`waitable-set.wait` binds the concrete event triple synchronously at
signal time, so a concurrent `wait()` between signal and microtask
cannot race the queue (§critique F8).

Ordering: `WaitableSet.readyQueue` is FIFO by first-signal-per-waitable
within the current arm-cycle; transition codes inside a single
waitable are FIFO by signal time and rotate through the queue tail so
no waitable starves others. Two waitables signalling in the same
microtask order by insertion into `ownerSet.members` (Set iteration
order is insertion order in every conforming engine).

```js
class Waitable {
    constructor(kind) {
        this.kind        = kind;    // WK_* from §"Event codes and callback codes"
        this.ownerSet    = null;    // §F5 — at most one waitable-set
        this.events      = [];      // §F7 — pending transition codes, FIFO
        this.disposed    = false;
        this._handleIdx  = 0;       // unified _waitables handle (populated on insert)
    }

    // §F7 — signal is NOT idempotent-while-armed. Every transition
    // (STARTING → STARTED → RETURNED for subtasks; per-chunk-ready for
    // streams) enqueues a distinct event code. The earlier draft's
    // "if (this.ready) return" dropped fast state transitions and
    // caused the guest to re-observe STARTING or miss RETURNED.
    signal(code) {
        if (this.disposed) return;
        const wasEmpty = this.events.length === 0;
        this.events.push(code);
        if (wasEmpty && this.ownerSet) this.ownerSet._onWaitableReady(this);
    }

    // Pop the head event; the owning set decides re-enqueue vs. remove.
    consume() { return this.events.shift() ?? 0; }

    peekCode() { return this.events[0] ?? 0; }

    dispose() {
        this.disposed = true;
        if (this.ownerSet) { this.ownerSet.remove(this); this.ownerSet = null; }
        this.events.length = 0;
    }
}

class WaitableSet {
    constructor() {
        this.members    = new Set();
        this.readyQueue = [];
        this._waiters   = [];       // FIFO of parked waiters
    }

    // §F5 — single-set membership. If `w` is already joined to another
    // set, remove it there first — matches definitions.py Waitable.join.
    add(w) {
        if (w.ownerSet === this) return;
        if (w.ownerSet) w.ownerSet.remove(w);
        this.members.add(w);
        w.ownerSet = this;
        if (w.events.length) this._onWaitableReady(w);
    }

    remove(w) {
        this.members.delete(w);
        if (w.ownerSet === this) w.ownerSet = null;
        this._removeFromReadyQueue(w);
    }

    _removeFromReadyQueue(w) {
        const i = this.readyQueue.indexOf(w);
        if (i >= 0) this.readyQueue.splice(i, 1);
    }

    _onWaitableReady(w) {
        if (this.readyQueue.includes(w)) return;
        this.readyQueue.push(w);
        this._maybeWakeOne();
    }

    // §F8 — bind wake to a specific event triple SYNCHRONOUSLY. The
    // earlier draft called `_pop()` inside queueMicrotask, so a
    // synchronous wait() between signal and microtask could drain the
    // head and hand the scheduled resolve garbage / undefined.
    _maybeWakeOne() {
        if (this._waiters.length === 0 || this.readyQueue.length === 0) return;
        const { resolve } = this._waiters.shift();
        const evt = this._popEvent();               // capture NOW, not in microtask
        queueMicrotask(() => resolve(evt));
    }

    // §F6 — after consume(), if `w` still has queued transitions push
    // it to the tail so other waitables aren't starved; else it's
    // simply absent from readyQueue and re-arms on next signal(). No
    // stale entries survive.
    _popEvent() {
        const w = this.readyQueue.shift();
        const code = w.consume();
        if (w.events.length) this.readyQueue.push(w);
        return { waitable: w, event: w.kind, code };
    }

    wait() {
        // Take an event immediately only when no waiter is ahead of us —
        // preserves FIFO across parked waiters.
        if (this.readyQueue.length && this._waiters.length === 0)
            return Promise.resolve(this._popEvent());
        return new Promise((resolve, reject) =>
            this._waiters.push({ resolve, reject }));
    }

    poll() { return this.readyQueue.length ? this._popEvent() : null; }

    dispose() {
        for (const w of this.members) if (w.ownerSet === this) w.ownerSet = null;
        this.members.clear();
        this.readyQueue.length = 0;
        for (const w of this._waiters) w.reject(new Error("waitable-set disposed"));
        this._waiters.length = 0;
    }
}
```

**Consequence of the transition-event queue.** A subtask that races
from `STARTING` → `STARTED` → `RETURNED` before the guest consumes any
of them delivers three events in order — the guest sees every state
transition instead of only the latest. This matches
`definitions.py::Subtask.notify`, which appends per transition. Streams
and futures signal per-chunk / per-value-ready, and the same queue
semantics deliver each without coalescing.

### Scheduler top-level

The `Scheduler` binds per core instance in the transpile role (mirrors
Phase B's per-instance `_drivers[i]` map) and once per module in the
consumer/implementer roles.

**Handle model (§critique F4).** One unified `_waitables` handle table
per scheduler, keyed by i32 handle, tagged with a `WK_*` kind. Subtasks,
future ends, stream ends, and waitable-sets all live in the same table.
`waitable-set.wait` and `waitable.join` route by the entry's `kind`
rather than by "which of four side tables holds this integer" — that
four-table shape (`futureEndpoints` / `streamEndpoints` / `waitableSets`
/ `subtasks` in the pre-critique draft) let handle 5 name a subtask in
one table and a future in another, so `waitable.join(5, set)` had no
way to know which. Cross-scope handle translation is now a single
lookup per side; the trampoline reads the kind tag off the entry and
re-inserts on the peer scheduler with the same tag.

```js
class Scheduler {
    constructor(instance, opts = {}) {
        this.instance         = instance;
        this.memory           = opts.memory;
        this.realloc          = opts.realloc;
        this.callbackFn       = opts.callback ?? null;  // may be null — §F2
        this.postReturnFn     = opts.postReturn;
        this.tasks            = new Set();
        this.backpressure     = 0;                      // counter, not bool
        this._bpQueue         = [];
        this._bpQueueMax      = opts.backpressureQueueMax ?? 1024;
        this.streamBufferSize = opts.streamBufferSize ?? 16;
        this._currentTaskRef  = null;                   // TLS for host-import wrappers
        // §F4 — single unified waitables table with a kind discriminant.
        // Entries: { kind: WK_*, waitable: Waitable|WaitableSet }
        this._waitables       = _makeHandleTable();
    }

    // Handle-table helpers keep call sites terse and enforce the
    // kind-tag check on every read.
    _registerWaitable(kind, w) {
        const idx = this._waitables.insert({ kind, waitable: w });
        w._handleIdx = idx;
        return idx;
    }
    _lookupWaitable(idx, expectedKind) {
        const entry = this._waitables.get(idx);
        if (!entry) throw new WebAssembly.RuntimeError("bad waitable handle " + idx);
        if (expectedKind !== undefined && entry.kind !== expectedKind)
            throw new WebAssembly.RuntimeError(
                "waitable kind mismatch: expected " + expectedKind + " got " + entry.kind);
        return entry.waitable;
    }
    _dropWaitable(idx) {
        const entry = this._waitables.get(idx);
        if (entry) { entry.waitable.dispose?.(); this._waitables.remove(idx); }
    }

    // canon backpressure.inc / backpressure.dec — counter, trap on overflow.
    backpressureInc() {
        if (this.backpressure === 0xffff) throw new WebAssembly.RuntimeError("backpressure overflow");
        this.backpressure++;
    }
    backpressureDec() {
        if (this.backpressure === 0) throw new WebAssembly.RuntimeError("backpressure underflow");
        this.backpressure--;
        if (this.backpressure === 0 && this._bpQueue.length) {
            const q = this._bpQueue; this._bpQueue = [];
            for (const r of q) r();               // repartition — see wasmtime backpressure_modify
        }
    }
    async _awaitBackpressureRelease() {
        if (this._bpQueue.length >= this._bpQueueMax)
            throw new Error("SchedulerOverflow: backpressure queue at " + this._bpQueueMax);
        return new Promise(res => this._bpQueue.push(res));
    }

    // §F10 — save/clear/restore _currentTaskRef around every call into
    // guest wasm. Every mutation of _currentTaskRef must use this
    // helper. Direct assignment leaks stale refs across reentrant calls
    // (e.g. an async export invoked while another one is already parked
    // in a callback loop), and re-setting to `null` in a finally block
    // discards the outer activation's task rather than restoring it.
    _withCurrentTask(t, fn) {
        const prev = this._currentTaskRef;
        this._currentTaskRef = t;
        try { return fn(); }
        finally { this._currentTaskRef = prev; }
    }

    // Async-lifted export entry — called from _exports[name] wrapper.
    async callAsyncExport(coreFn, flatArgs, liftReturn) {
        if (this.backpressure > 0) await this._awaitBackpressureRelease();
        const t = new Task(this, this._currentTaskRef, "guest-export");
        this.tasks.add(t);
        let packed;
        try {
            packed = this._withCurrentTask(t, () => coreFn(...flatArgs));   // §F10
        } catch (e) {
            t.dropSelf();
            throw e;
        }
        // §F9 — only advance to STARTED if the guest hasn't already
        // driven the task through task.return synchronously (which
        // would put us in RETURNED). Blindly overwriting clobbers a
        // valid RETURNED and causes downstream state-machine checks
        // (subtask.drop trap, wasmtime-parity assertions) to see the
        // wrong state.
        if (t.state === STATE_STARTING) t.state = STATE_STARTED;

        // §F2 — two-mode dispatch. If the guest was lifted WITH a
        // Callback canonical option, drive the callback loop.
        // Otherwise (no-callback lift), the guest ran to task.return
        // synchronously (or via its own scheduler-owned waitables) and
        // there is nothing to loop — just wait on returnPromise. The
        // pre-critique draft always invoked this.callbackFn(...) and
        // null-crashed on non-callback lifts.
        if (this.callbackFn !== null) {
            await this._runCallbackLoop(t, packed);
        } else if (packed !== 0) {
            // No-callback lift: guest shape is `func() -> future<T>` at
            // the wire and must not return a non-zero packed value.
            // Fail loud rather than silently drop callback state.
            throw new WebAssembly.RuntimeError(
                "async lift without Callback returned non-zero packed value " + packed);
        }
        return t.returnPromise;                         // resolved by task.return
    }

    // §F1 — CALLBACK_POLL added. §F10 — save/restore _currentTaskRef
    // around every callbackFn re-entry (each callback runs guest code
    // that invokes task.return, waitable-set.wait, etc., all of which
    // consult _currentTaskRef). §F25 — the memory-pointer thread for
    // wait/poll intrinsics lives on the per-intrinsic emit (see
    // §"Emitter changes" step 2), not on the callback re-entry itself:
    // by the time the loop hits `packed = callbackFn(...)`, the
    // preceding intrinsic call has already written the payload triple
    // to memory[ptr] and the callback carries only the flat (code, p1,
    // p2) triple to match reference-interpreter callback shape.
    async _runCallbackLoop(t, packed) {
        let [code, si] = _unpackCallback(packed);
        while (code !== CALLBACK_EXIT) {
            let event;
            switch (code) {
                case CALLBACK_YIELD:
                    await new Promise(r => queueMicrotask(r));
                    event = t.abort.signal.aborted
                        ? { code: EVENT_TASK_CANCELLED, p1: 0, p2: 0 }
                        : { code: EVENT_NONE, p1: 0, p2: 0 };
                    break;
                case CALLBACK_WAIT: {
                    const set = this._lookupWaitable(si, WK_WAITABLE_SET);
                    const e = await t.taskWait(set);
                    event = { code: e.event, p1: e.waitable?._handleIdx ?? 0, p2: e.code };
                    break;
                }
                case CALLBACK_POLL: {                     // §F1
                    const set = this._lookupWaitable(si, WK_WAITABLE_SET);
                    const e = t.taskPoll(set);
                    if (e.event === EVENT_NONE) {
                        // Non-blocking peek: empty set → yield a
                        // microtask so producers can run, then re-enter
                        // with EVENT_NONE (spec-compliant "peek").
                        await new Promise(r => queueMicrotask(r));
                    }
                    event = { code: e.event, p1: e.waitable?._handleIdx ?? 0, p2: e.code };
                    break;
                }
                default: throw new WebAssembly.RuntimeError("bad callback code " + code);
            }
            packed = this._withCurrentTask(t, () =>                       // §F10
                this.callbackFn(event.code, event.p1, event.p2));
            [code, si] = _unpackCallback(packed);
        }
        // EXIT: task.return has fired (or task.cancel); returnPromise already resolved.
    }

    // Host-import wrapper factory — invoked by the emitted per-import glue.
    // (Body semantics per critique folded elsewhere; the discipline that
    // matters here is: every re-entry into guest / user code that could
    // itself invoke a scheduler intrinsic goes through _withCurrentTask.
    // Nested host-import → sync export → host-import must see the
    // correct parent chain via the save/restore helper. See §"Sync
    // exports invoked while a task is in flight" below for the sync-side
    // counterpart.)
    liftHostImport(impl) {
        const self = this;
        return async function(...args) {
            const parent = self._currentTaskRef;
            const t = new Task(self, parent, "host-import");
            self.tasks.add(t);
            t.state = STATE_STARTED;
            try {
                const result = await impl(...args, { signal: t.abort.signal });
                t.taskReturn(result);
                return result;
            } catch (e) {
                t._rejectReturn(e);
                throw e;
            } finally {
                t.dropSelf();
            }
        };
    }
}
```

#### Sync exports invoked while a task is in flight (§critique F28)

Row 8 of §"The decision tree" ("sync export from JS = direct call") is
correct only when the emitted sync-export wrapper **saves and clears**
`_currentTaskRef` around the direct call. Without that, a sync export
invoked from JS while an async callback is parked
(`_currentTaskRef !== null`) transitively inherits the ambient task
through any host-import shim it calls, and creates a subtask under an
unrelated activation. Every emitted sync-export wrapper — including
the ones that themselves never touch the scheduler — must go through:

```js
_exports[name] = (...args) =>
    _scheduler._withCurrentTask(null, () => _instance.exports[name](...args));
```

The clear-and-restore is what preserves the invariant "a sync export
never adopts an ambient task". Symmetric wrapping applies to any
direct-call site under row 8 (JS → sync export from inside an async
JS caller path) that the emitter synthesises during Phase C rollout.

### Interop with AbortController for cancellation

Every `Task` owns two `AbortController`s (see §"Task class"):
`cancelController` for `subtask.cancel`, `dropController` for
`subtask.drop`. Together they distinguish four observable states
without polling (F18):

| Parent action | `cancelController` | `dropController` | Impl observes on `signal.reason` |
|---|---|---|---|
| Task completes normally | not fired | not fired | signal never aborts (F15) |
| `subtask.cancel` alone | fires | not fired (yet) | `AbortError("cancelled")` |
| `subtask.drop` of a completed task | not fired | fires | `AbortError("task dropped")` |
| `subtask.cancel` then `subtask.drop` | fires first | fires later | two distinct edges, in order |

Impls that only want "stop whatever you are doing" call
`task.combinedSignal()` to receive an `AbortSignal` that fires on either
controller. Impls that care about the distinction subscribe to the
individual `cancelController.signal` / `dropController.signal` or read
`signal.reason`.

Two guarantees the scheduler makes:

- **Cancellation is opt-in for `subtask.cancel`, mandatory for
  `subtask.drop`.** Cancel gives the child a chance to translate to a
  `result::err(cancelled)` and still call `task.return`; drop rejects
  the child's `returnPromise` immediately and jumps state to `DROPPED`.
- **Never silent, never spurious.** The scheduler never invents an
  `AbortError` on the user's behalf when a new call comes in (as some
  HTTP libraries do), and — crucially — the successful-completion path
  fires neither controller. The earlier draft's
  `finally { t.dropSelf() }` on the host-import wrapper was the bug
  called out by F15; the corrected `lowerHostImport` (§"Scheduler
  top-level") only fires `cancelController` on an unhandled throw and
  leaves clean teardown to the parent's `subtask.drop`.
- **Parent semantics decide.** The scheduler is the transport for the
  parent's intent; it neither invents cancellations nor collapses them.

#### `subtask.cancel` return codes (F17)

`Task.subtaskCancel(async_)` returns a spec-conformant discriminant so
the guest can distinguish cancel-arrived-before-start from cancel-into-
return from raced-return:

| Return | When |
|---|---|
| `SUBTASK_CANCELLED_BEFORE_STARTED`  | Prior state was `STARTING`. Guest hadn't run yet. |
| `SUBTASK_CANCELLED_BEFORE_RETURNED` | Prior state was `STARTED`. Guest may still call `task.return`. |
| `SUBTASK_RETURNED`                  | Prior state was `RETURNED` or `DROPPED`. Cancel raced a completed return. |
| `SUBTASK_STARTED`                   | `async_` form only: guest not yet acked. Caller polls via a subsequent `waitable-set.wait`. |

The sync form of `subtask.cancel` (the default) parks the caller
until a terminal code is available; the `async_` form (`SubtaskCancel {
async_: true }` in `CanonFunctionWiring`) returns `SUBTASK_STARTED`
immediately when the guest has not yet acked, and the caller re-observes
via a subsequent `waitable-set.wait` on the subtask's waitable.

#### Separation from `subtask.drop`

`subtask.cancel` and `subtask.drop` are distinct built-ins with distinct
effects; the earlier draft's "cancel then drop" collapse (single
`abort.abort()` in a `finally` clause) loses spec-required distinctions
and forecloses on the `async_ = true` form of `subtask.cancel`. The
correct protocol for a parent that wants to cancel and release a child
is:

1. Call `subtask.cancel` (sync or async_).
2. Wait via `waitable-set.wait` on a set containing the subtask's
   waitable, so the terminal `EVENT_SUBTASK` is consumed (this sets
   `eventConsumed = true` on the child task — see F27 in §"`subtask.drop`
   plumbing").
3. Call `subtask.drop` on the same handle. This fires `dropController`
   (distinct from the earlier `cancelController` fire), rejects the
   `returnPromise` if not already resolved, and releases the handle slot.

### `task.return` semantics

Precise sequence when the guest calls `task.return(vals...)` (mirrors
`canonical-abi/definitions.py::Task.return_`, plus wasmtime's traps at
`concurrent.rs::Trap::TaskCancelOrReturnTwice`):

1. Validate state: `STARTED` or `CANCEL_PENDING`, else trap
   (`TaskReturnInvalid`).
2. Trap if any borrowed handles remain (`num_borrows > 0`) — same rule
   as the reference interpreter.
3. Lift return values through the same lift helpers the sync path uses
   (`_liftString`, `_liftRecord…`), using the return-type descriptor
   captured at export-entry **and** the `TaskReturn` intrinsic's own
   per-call `CanonicalOptions` — memory, realloc, string encoding.
   These may legally differ from the enclosing lift's options; see
   §"Emitter changes" step 2 for why `AsyncIntrinsicKind::TaskReturn`
   carries its own `CanonOptions` and why hoisting them into the outer
   wiring would silently miscompile (e.g. UTF-16 → UTF-8).
4. Resolve the caller's Promise via `task._resolveReturn(values)`.
5. Transition to `RETURNED`.
6. **Invoke `post_return` if the canon-lift declared one.** Per
   `CanonicalABI.md` `canon_lift`, after values are lifted the host
   must call `instance.exports[post_return_name](...flatReturnValues)`
   so the guest can free its return area — async lift is *not* exempt.
   The pointer lives on the scheduler as `_scheduler.postReturnFn`,
   populated at scheduler-bind time from
   `CanonOptions.post_return_core_index` (see §"Emitter changes"
   step 1). Rules:
   - If `postReturnFn == null`, skip (the option was absent — spec-legal).
   - The call runs **synchronously inside `taskReturn`**, after step 5
     and before the `onReturned` fan-out, so the guest observes
     free-return-area before any subscriber runs.
   - The flat return values passed in are the ones the guest wrote
     into the return area (before lifting), not the JS-lifted values.
   - If it throws, propagate as a wasm trap — the guest declared the
     callback and owns the failure.
   Without this step guests leak their return area on every async
   call (F19).
7. Fire `onReturned` subscribers (each queued via `queueMicrotask` to
   avoid reentrancy — see §"Microtask ordering").
8. **Do not** drop pending waitables. The task keeps running.
9. The wasm builtin returns nothing; the guest continues.

If lift throws (short read on a stream, invalid discriminant), the
scheduler rejects `returnPromise` with the marshaller's error and
transitions straight to `DROPPED` — a partially-lifted return is not
observable, and `post_return` is **not** invoked (there is no lifted
return area to free, and calling the guest's cleanup on partial state
would compound the corruption).

### `subtask.drop` plumbing

`subtask.drop(subtask-handle)` from a parent:

1. Look up the child via the parent's handle table.
2. **Verify terminal state AND terminal-event consumption (F27).** The
   child's state must be one of `RETURNED`,
   `CANCELLED_BEFORE_STARTED`, or `CANCELLED_BEFORE_RETURNED`, **and**
   the child task's `eventConsumed` bit must be set. Otherwise trap with
   `WebAssembly.RuntimeError("subtask.drop before resolved")`. This
   matches wasmtime's `Trap::SubtaskDropNotResolved`
   (`crates/wasmtime/src/runtime/component/concurrent.rs:3523`); silent
   tolerance (jco's current shape) leaks and diverges from spec.
3. Remove the subtask from any waitable-sets (`set.remove(subtask)` per
   set).
4. Recursively drop the child's children.
5. Fire the child's `dropController` (`AbortError("task dropped")`).
   `cancelController` is **not** touched — a task dropped after a clean
   return should not spuriously observe a cancellation edge, and a task
   whose cancellation was already accepted should not re-fire
   `cancelController` on the drop transition (F15/F18).
6. Reject the child's `returnPromise` if not already resolved (i.e.
   dropped in a cancelled-before-returned state).
7. Transition to `DROPPED`; release the handle-table slot.

#### The `eventConsumed` bit (F27)

Wasmtime traps if a subtask is dropped before its terminal event has
been *delivered* to core wasm. The earlier draft claimed parity by
"tracking `state` and the consumption of the terminal event" but did
not track the second half — `taskReturn` fires `onReturned` subscribers
via `queueMicrotask`, so consumption is asynchronous; a guest that
calls `subtask.drop` immediately after observing the callback event but
before the microtask fan-out completes would find `state === RETURNED`
yet no event consumption tracked.

Phase C closes this by carrying an `eventConsumed: bool` on each
subtask waitable (via its owning `Task` — see §"Task class"), set true
inside `WaitableSet._pop()` when the popped waitable is a subtask and
the delivered event code is one of the terminal discriminants:

```js
_pop() {
    const w = this.readyQueue.shift();
    const evt = { waitable: w, event: w.kind, code: w.eventCode };
    if (w.kind === WK_SUBTASK && _isSubtaskTerminal(w.eventCode)) {
        // The parent has now observed this subtask's terminal event
        // through waitable-set.wait/poll. subtask.drop's trap check
        // (step 2 above) becomes safe.
        w.task.eventConsumed = true;
    }
    w.consume();
    return evt;
}
```

Without this bit, a guest that calls `subtask.drop` immediately after
the callback loop observes a terminal `EVENT_SUBTASK` but before the
fan-out microtask completes would race the trap check. The bit closes
the race: `subtask.drop` sees the same "did the guest consume this
event" fact that wasmtime tracks in its native subtask table. Layer-2
fixture coverage: `tests/fixtures/wat/p3/subtask-drop-before-consumed.wat`
must trap; `subtask-drop-after-consumed.wat` must succeed.

#### Orthogonality with `subtask.cancel` (F17)

`subtask.drop` is orthogonal to `subtask.cancel`. A parent calling
`subtask.cancel` receives one of the four discriminants described in
§"Interop with AbortController for cancellation"; it must then `wait`
on the subtask waitable to consume the terminal event (which sets
`eventConsumed = true`), and *only then* call `subtask.drop`.
Collapsing cancel-and-drop into a single builtin (as the earlier draft
implied via `dropSelf` doing both) loses spec-required distinctions and
forecloses on the `async_ = true` form of `subtask.cancel`.

### `backpressure.inc` / `backpressure.dec`

**Counter (`u32`), not boolean.** Overflow / underflow traps. Width
is a Phase C implementation choice, **not a spec rule** — neither
`Explainer.md` §Concurrency built-ins nor `CanonicalABI.md` mandates
a width, and wasmtime uses an effectively unbounded counter
(`crates/wasmtime/src/runtime/component/concurrent.rs`). Phase C
picks u32 so a guest that legally runs > 2¹⁶ concurrent scheduled
awaits remains portable between wit-js-bindgen and wasmtime; an
earlier draft said "16-bit counter" and would trap a portable guest
for no gain. u32 overflow still traps (matches wasmtime's behaviour
in the pathological > 2³²−1 case).

**Guest-facing shim.** Emitted at
`_wasmImports["$root"]["[backpressure-inc]"] = () =>
_scheduler.backpressureInc()`; mirror for dec.

**Gate on new host-driven imports is a lock, not a peek.** A naive
`if (_scheduler.backpressure > 0) await
_scheduler._awaitBackpressureRelease()` races on two axes:

- Two callers can both observe `backpressure === 0` in the same
  microtask and both slip past the gate — the peek is non-atomic
  under any concurrent-caller schedule.
- A caller released by `backpressureDec()` can interleave with a
  concurrent `backpressureInc()` so the released caller commits a
  new task while the counter has already re-armed above threshold.

Phase C therefore funnels every admission attempt through
`_scheduler._gateAdmission()` (defined in §"Scheduler top-level") —
a Promise-chained serialising lock that re-checks the counter under
the tail of the chain, `while`-loop style, so callers never act on a
stale snapshot. Callers `await _scheduler._gateAdmission()` before
creating the task; nobody else touches `_bpQueue` or the counter.

**Release policy: one waiter per dec that reaches zero.** The
earlier draft blast-drained `_bpQueue` in a single microtask on
counter → 0. Wasmtime does not — its `backpressure_modify` releases
one waiter, lets it either advance to `STARTED` or re-park behind a
new increment, and only *then* considers the next. Blast-draining
violates the spec's one-at-a-time admission and can hand N tasks
past a counter that only had budget for one before a concurrent
`backpressureInc()` re-arms. Phase C releases the head of `_bpQueue`
exactly once per `backpressureDec()` call that lands on zero (see
`backpressureDec` in §"Scheduler top-level"). The released caller
re-enters `_gateAdmission()` on a microtask boundary and either
commits or re-parks; the next dec releases the next waiter.

**Do not reject** blocked callers (spec is explicit: backpressure is
flow control, not error). **Do bound the queue** — default 1024,
`SchedulerOptions.backpressureQueueMax`; exceeding it throws
synchronously at the caller before it enters the wait.

Non-async exports ignore backpressure entirely (spec: "Non-async
functions ignore backpressure entirely"), matching wasmtime.

### Microtask ordering across engines

Node 22+, browsers ≥2023, Bun, JSC on iOS 17+ all agree on the HTML
microtask spec. Rules the scheduler follows:

- `queueMicrotask(cb)` inside every signaller — never call `resolve(x)`
  synchronously from inside a producer's write path (introduces
  reentrancy where the consumer runs before the producer's bookkeeping
  is complete).
- A producer that pushes N items publishes one waitable signal, not N
  (the `Waitable.signal` idempotence-while-armed rule).
- Never `setImmediate`, `setTimeout(..., 0)`, or `Promise.resolve().then(cb)`
  for internal enqueueing — engine variance historically exists.
- A producer's push loop yields via `await new Promise(r =>
  queueMicrotask(r))` every N ticks to prevent starving consumers on
  JSC in synchronous CLI contexts.

## `future<T>` and `stream<T>`

### Current shape (broken under P3)

`src/marshal.rs:116-156`: `_futureTable = _makeHandleTable()` stores
Promise instances; `_liftFuture(handle)` returns the stored Promise;
`_lowerFuture(p)` inserts the Promise and returns the slot i32. Symmetric
for streams with `AsyncIterable`.

Call sites in `src/emit/js.rs`:

- Flat lower (arg lowering into flat slots): L1322–L1323, L1598–L1599,
  L1691–L1692.
- Flat lift (arg/return reads from flat slots): L1967–L1968, L2114–L2115,
  L2251–L2252.
- Memory-indirect lift/lower (aggregate embedded): L2286–L2290 and
  L2324–L2328 read/write a u32 handle through `_readU32`/`_writeU32`.

Under P3 this shape has three failures (walked in Report 4 §2 against
`tests/expected/40-future-scalar/w.mjs:344-366`):

1. Neither wrapper participates in a task. The wrapper synchronously
   invokes the JS impl (Promise) and hands the *Promise handle*, not
   a wire-level future handle, to the guest.
2. `_liftFuture(_instance.exports["do-work"]())` reads the export's
   direct return as if it were a future handle. P3's async lift
   returns a *subtask* handle; the future handle is materialised by
   `future.new` inside the guest.
3. The tables store Promise / AsyncIterable — no readable/writable end
   distinction, no `future.read` / `future.write` semantics, no
   backpressure.

### Phase C shape

**The wire representation is unchanged**: future/stream/error-context
handles remain i32 slot indices, still allocated by the JS side. **What
changes is what each slot stores.**

- A future slot stores a **future endpoint record**: `{ side:
  "readable"|"writable", state: "open"|"closing"|"closed", pending,
  elemLift, elemLower, resolveOnClose }`. Both ends live in the same
  i32 index space (allocated by the JS-side handle table);
  `future.read` on a writable-end handle traps, and vice versa.
- A stream slot stores a **channel record with no wire-level buffer**.
  P3 `stream.read` / `stream.write` are rendezvous copies: each
  `stream.write` parks the writer until a matching `stream.read` is
  posted (and symmetrically), the completion event carries the number
  of elements transferred in this call, and the source/destination
  buffer sizes on both sides are chosen by *the caller of each
  operation*. That is what "caller-negotiated backpressure" means in
  P3 — the writer chooses when to block by choosing whether to reissue
  a `stream.write`, and the reader chooses when to unblock by choosing
  whether to reissue a `stream.read`. Any host-side ring buffer (a
  fixed slot count in front of the guest's rendezvous, as an earlier
  draft of this plan proposed with a default 16) would impose a fixed
  policy on that negotiation, hide backpressure from the writer until
  slot N+1, and break byte-for-byte round-trip parity with wasmtime
  and the reference interpreter. The channel record therefore stores
  only per-side pending state:
  ```
  {
    side: "readable" | "writable",
    state: "open" | "closing" | "closed",
    pendingRead:  { ptr, cap, resolve } | null,   // one at a time
    pendingWrite: { ptr, cap, resolve } | null,   // one at a time
    elemLift, elemLower,
    closedCode: null | i32,                       // set at close time
  }
  ```
  Any host-side prefetch (for example, draining an `AsyncIterable`
  eagerly into a JS array before the guest reader is ready) is an
  **explicit opt-in** via `SchedulerOptions.streamPrefetch`, defaulting
  to `0` ("no prefetch"). Non-zero values cap the number of chunks the
  JS wrapper holds ahead of the guest reader; they are JS-side
  buffering only and never surface to the guest as extra `stream.write`
  slots. The wire ABI is invariant under this option — the option
  changes only how eagerly the JS side pulls from the source
  `AsyncIterable`, not how the guest sees flow control.
- Error-context tables gain a **refcount** column so
  `error-context.drop` frees exactly at the last reference — today's
  `_lowerErrorContext` at `src/marshal.rs:130` inserts unconditionally,
  losing identity for repeats.

### Recommendation: keep tables, replace stored values, gate emission

Move `_futureTable` / `_streamTable` / `_errCtxTable` out of the
unconditional `JS_RUNTIME` constant (they are dead code for sync-only
worlds today) into a gated `JS_P3_WAITABLES` prelude that is only
emitted when `ctx.async_surface_seen`. Recommended tag: **C1** (see
§"Sequencing"). This is a defensible cleanup independent of Phase C's
scheduler; landing it first keeps the size numbers honest for sync-only
users through the transition.

### Worked example — writable-future lower (host → guest)

WIT:
```wit
package local:demo;
world w {
  import produce: async func() -> future<u32>;
}
```

Today's emit (`tests/expected/40-future-scalar/w.mjs:350-352`):
```js
_wasmImports["$root"]["produce"] = async (...args) => {
    return _lowerFuture(((imports["produce"]) ?? (() => { throw new Error("missing import: produce"); }))());
};
```

Phase C emit:
```js
_wasmImports["$root"]["produce"] = (...args) => {
    // Async-lowered import: canon-lower reserved a result-buffer ptr as
    // the trailing param and expects an i32 = state | (subtaskHandle<<4).
    const [subtaskHandle, task] = _scheduler.beginHostImportSubtask("produce");
    const impl = imports["produce"] ?? (() => { throw new Error("missing import: produce"); });
    // Materialise the future pair up-front so the guest gets a readable
    // end even before the JS Promise resolves.
    const [readHandle, writeHandle] = _scheduler.futureNew("u32");
    (async () => {
        try {
            const p = impl(...args, { signal: task.abort.signal });
            const value = await p;
            _scheduler.futureWrite(writeHandle, value, /*elemLower*/ (m, ptr, v) => _writeU32(m, ptr, v));
        } catch (e) {
            _scheduler.futureAbort(writeHandle, e);
        } finally {
            _scheduler.futureDropWritable(writeHandle);
            task.taskReturn([readHandle]);
        }
    })();
    return _packSubtaskResult(SUBTASK_STARTING, subtaskHandle);
};
```

### Worked example — writable-stream lift (guest → host consumer)

WIT:
```wit
interface log { get-lines: async func() -> stream<string>; }
```

JS consumer sees:
```js
const stream = await inst.log.getLines();       // AsyncIterable<string>
for await (const line of stream) {
    await handleSlowly(line);
}
```

Scheduler timeline — **rendezvous model, no wire-level ring buffer**
(see F20 fix in §"Phase C shape"; the event directions below match
Concurrency.md §"stream events" and the reference interpreter's
`Stream.close_{reader,writer}`):

1. `getLines()` enters through `_exports["get-lines"]` →
   `_scheduler.callAsyncExport(core, [], liftReturn)`. A `Task` is
   created; `returnPromise` is handed to the caller.
2. The guest allocates a stream pair (`stream.new`), the runtime
   registers both ends in `_scheduler.streamEndpoints`, and the guest
   hands the read-end handle to `task.return`.
3. The consumer's `await` resolves with the read-end AsyncIterable
   (a JS wrapper over `StreamEnd`).
4. The guest calls `stream.write(ptr, n)`. No reader is currently
   posted, so the writable end parks with a `pendingWrite` record and
   the guest gets a `BLOCKED` return from `stream.write`. **No**
   `EVENT_STREAM_WRITE` fires yet — the write is still in flight.
5. Consumer calls `iterator.next()`; the AsyncIterable wrapper posts a
   `pendingRead` on the readable end. The scheduler matches the parked
   `pendingWrite` against the new `pendingRead`: `elemLift` copies each
   element from the writer's memory into a JS array, the consumer's
   promise resolves with that chunk, and `EVENT_STREAM_WRITE` fires on
   the guest's waitable set with `code = elementsCopied` and **no**
   `CLOSED` bit. Both sides then re-park until the next call.
6. If the consumer stalls (no `iterator.next()`), the writer stays
   parked; the guest cannot make progress on that stream end. That is
   the P3 caller-negotiated backpressure — implemented by the
   rendezvous, not by any host-owned buffer and not by
   `backpressure.inc`.
7. Consumer `break`s. AsyncIterable's `return()` calls
   `readEnd.close()`. **The writer side is what gets notified.** The
   guest here holds the writer end, so it wakes on
   `EVENT_STREAM_WRITE` with `n = 0` elements transferred and the
   `CLOSED` bit set on the `code` word. (An earlier draft said
   `EVENT_STREAM_READ` — that would only be correct if the guest held
   the *reader* end, which is not this example. See the event-code
   direction table below.) The guest cleans up its writer-side buffer,
   calls `stream.drop-writable`, and the parent's `subtask.drop`
   completes teardown.

Event-code direction — the invariant to check when reading these
traces (mirrors `Concurrency.md` §"stream events", verified against
`wasmparser-0.254.0` canonicals + the reference interpreter):

| Who closes | Event delivered | Delivered *to* which end | `code` bits |
|---|---|---|---|
| Reader closes | `EVENT_STREAM_WRITE` | writer end (the surviving peer) | `n=0`, `CLOSED` |
| Writer closes | `EVENT_STREAM_READ`  | reader end (the surviving peer) | `n=0`, `CLOSED` |
| Read completes normally | `EVENT_STREAM_READ`  | reader end | `n=elems`, no `CLOSED` |
| Write completes normally | `EVENT_STREAM_WRITE` | writer end | `n=elems`, no `CLOSED` |

The event name always identifies **which operation just completed on
the surviving end**, not which end initiated the close. This is the
canonical trap the earlier draft fell into and worth calling out in
the compat tests.

## Emitter changes

### 1. `read_canon_options` — `src/emit/transpile.rs:2392-2400,857-861`

Current implementation collapses eight variants to two knobs; every
other `CanonicalOption` is silently discarded by `_ => {}`. Extend both
`CanonOptions` and `read_canon_options`:

```rust
#[derive(Debug, Clone, Default)]
struct CanonOptions {
    memory_core_index:      Option<u32>,
    realloc_core_index:     Option<u32>,
    // Phase C — canonical async ABI wiring.
    post_return_core_index: Option<u32>,
    is_async:               bool,
    callback_core_index:    Option<u32>,
    // Phase C — record string encoding (today the emitter silently
    // assumes UTF-8; recording the discipline keeps a future UTF-16
    // lane possible without another sweep).
    string_encoding:        StringEncoding, // { Utf8, Utf16, CompactUtf16 }
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(i)     => co.memory_core_index      = Some(*i),
            CanonicalOption::Realloc(i)    => co.realloc_core_index     = Some(*i),
            CanonicalOption::PostReturn(i) => co.post_return_core_index = Some(*i),
            CanonicalOption::Async         => co.is_async               = true,
            CanonicalOption::Callback(i)   => co.callback_core_index    = Some(*i),
            CanonicalOption::UTF8          => co.string_encoding = StringEncoding::Utf8,
            CanonicalOption::UTF16         => co.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUTF16  => co.string_encoding = StringEncoding::CompactUtf16,
            CanonicalOption::CoreType(_) | CanonicalOption::Gc => {}
        }
    }
    co
}
```

Downstream consumers:

- `is_async` on a Lift: replace the direct-call `_instance.exports[name]`
  trampoline (currently `src/emit/transpile.rs:3462-3467`) with a
  scheduler task launcher.
- `is_async` on a Lower: replace the `WebAssembly.Suspending` path (or
  today's Promise-in-table path) with a scheduler subtask driver.
- `callback_core_index`: resolve the core-func at instantiate time
  through the same `_instances[global_ci].exports[...]` shape the
  wiring extractor uses today; store on the per-instance scheduler
  binding.
- `post_return_core_index`: prerequisite for any compliant async lift;
  invoke after lifting the caller's return-area consumption.

### 2. `CanonFunctionWiring` extension — `src/emit/transpile.rs:844-855`

Extend the enum to carry the P3 built-ins:

```rust
enum CanonFunctionWiring {
    Lift { core_func_index: u32, options: CanonOptions },
    Lower { options: CanonOptions },
    // Phase C — any of the wide P3 intrinsic set.
    AsyncIntrinsic {
        kind: AsyncIntrinsicKind,
        core_func_index: u32,
        options: CanonOptions,
    },
    Other,
}
```

`AsyncIntrinsicKind` enumerates:

- `TaskReturn`, `TaskCancel`, `SubtaskDrop`, `SubtaskCancel { async_: bool }`.
- `BackpressureInc`, `BackpressureDec`.
- `ContextGet { ty, slot }`, `ContextSet { ty, slot }` — routed through
  `_currentTaskRef.contextGet(slot)` / `.contextSet(slot, val)` on the
  backing `Task.context` array added in §"Task class" (§critique F23).
- **`ThreadYield { cancellable }` (§critique F24)** — wasmparser 0.254
  canonicals.rs:431-433 (`0x0c => CanonicalFunction::ThreadYield {
  cancellable }`) exposes `thread.yield` as a distinct guest-callable
  intrinsic separate from the `CALLBACK_YIELD` return code. The
  pre-critique draft listed only the callback code and would leave a
  non-callback-mode guest calling `thread.yield` synchronously with no
  handler. The emitted body:
  ```js
  async () => {
      await new Promise(r => queueMicrotask(r));
      // Only cancellable variant reports abort; the non-cancellable
      // variant is a pure yield and returns 0 unconditionally.
      if (/*cancellable*/ && _scheduler._currentTaskRef?.abort.signal.aborted)
          return EVENT_TASK_CANCELLED;
      return 0;
  }
  ```
- `WaitableSetNew`, `WaitableSetDrop`, `WaitableJoin`.
- **`WaitableSetWait { cancellable, memory }`** and
  **`WaitableSetPoll { cancellable, memory }`** — the pre-critique
  draft carried both fields on the enum arm but the runtime handlers
  ignored them (§critique F25). See "Memory + cancellable on
  wait/poll" below.
- `FutureNew`, `FutureRead`, `FutureWrite`,
  `FutureCancelRead { async_ }`, `FutureCancelWrite { async_ }`,
  `FutureDropReadable`, `FutureDropWritable`.
- **`StreamNew` (§critique F26)** — wasmparser 0.254 canonicals.rs:139-142
  exposes it as a distinct intrinsic. Earlier phrasing ("and the parallel
  `Stream*` set") was ambiguous; `StreamNew` is *not* one of the four
  Read / Write / DropReadable / DropWritable parallels and needs its
  own enum arm. Emitted body: `() => _scheduler.streamNew(elemDesc)`
  → returns a packed `(readableHandle, writableHandle)` pair in the
  wire's two i32-return shape.
- `StreamRead`, `StreamWrite`, `StreamCancelRead { async_ }`,
  `StreamCancelWrite { async_ }`, `StreamDropReadable`, `StreamDropWritable`.
- `ErrorContextNew`, `ErrorContextDebugMessage`, `ErrorContextDrop`.

The `extract_wiring` loop at `src/emit/transpile.rs:866-2388` grows the
match arms; the emitter synthesises the JS body per intrinsic rather
than routing through `_wasmImports`.

**Memory + cancellable on wait / poll (§critique F25).** The
`WaitableSetWait` and `WaitableSetPoll` variants carry `memory` and
`cancellable` fields that the runtime *must* honor. Per spec, the guest
passes a payload pointer as the final flat arg; the scheduler writes
the observed event triple `[eventCode:i32, p1:i32, p2:i32]` to
`memory[ptr..ptr+12]` before returning to the guest. Without this,
guests that read the payload from that address get uninitialised bytes.
The emitter synthesises per-intrinsic bodies of this shape:

```js
// waitable-set.wait, cancellable=false, memory=$mem
async ($setHandle, $payloadPtr) => {
    const set = _scheduler._lookupWaitable($setHandle, WK_WAITABLE_SET);
    const e = await _scheduler._currentTaskRef.taskWait(set);
    const view = new DataView($mem.buffer);
    view.setInt32($payloadPtr + 0, e.event, true);
    view.setInt32($payloadPtr + 4, e.waitable?._handleIdx ?? 0, true);
    view.setInt32($payloadPtr + 8, e.code, true);
    return 0;  // success sentinel
}

// waitable-set.poll, cancellable=false, memory=$mem
($setHandle, $payloadPtr) => {
    const set = _scheduler._lookupWaitable($setHandle, WK_WAITABLE_SET);
    const e = _scheduler._currentTaskRef.taskPoll(set);
    const view = new DataView($mem.buffer);
    view.setInt32($payloadPtr + 0, e.event, true);
    view.setInt32($payloadPtr + 4, e.waitable?._handleIdx ?? 0, true);
    view.setInt32($payloadPtr + 8, e.code, true);
    return 0;
}
```

When `cancellable` is set, the emitted body races the wait against
`_currentTaskRef.abort.signal`; if the abort fires first, the body
writes an `EVENT_TASK_CANCELLED` triple to `memory[ptr]` and returns a
non-zero sentinel per spec. Non-cancellable variants still deliver an
abort to the guest via the normal callback path but do not
synchronously unwind the wait.

### 3. Consumer role — `src/emit/js.rs::emit_instantiate` (L577–L720)

Three surgeries after `WebAssembly.instantiate` returns at L643:

1. **Scheduler binding** — right after `_instance = _instance_` (L644)
   and before the resource-class emit at L651:
   ```js
   const _scheduler = _makeScheduler(_instance, {
       memory:     _memory,
       realloc:    _realloc,
       callback:   _instance.exports.<callback_name>,
       postReturn: _instance.exports.<post_return_name>,
   });
   ```
2. **Async-export prologue** — the export loop at L662–L667 grows an
   early branch. `emit_export_body` at L1331–L1405 gets:
   ```rust
   if f.kind.is_async() { return emit_async_export_body(ctx, core_name, f, indent, out); }
   ```
   The async body speaks to `_scheduler` for launch, callback loop,
   and lift.
3. **Async-import prologue** — symmetric change to the import loops at
   L590–L602 and L604–L620. `emit_import_body` at L1407–L1465 grows
   the same early branch and emits the `future.new` / forward-Promise
   shape from §"future<T> and stream<T>".

The `is_async() || jspi` conjunction at L593, L609, L786, L811 stays
for the async-arrow prefix; the *body* branches on the WIT kind. JSPI
wrapping remains for sync-declared imports whose JS impl is a Promise
(`--async-imports`), which is unrelated to Phase C.

### 4. Implementer role — `src/emit/js.rs::emit_create_import_bag` (L748+)

Mirror surgery. The impls side has no `_instance`; the scheduler binding
comes from the memory-provider seam (L762). `createImportBag` grows a
second contract on `memoryProvider`: expose a `scheduler` method or
accept `null` and construct a fresh scheduler bound to the current
call-site's task context.

```js
const _scheduler = _mp.scheduler ?? _makeScheduler(null, {
    memory: _mp.memory,
    realloc: _mp.realloc,
    callback: null,
});
```

### 5. Transpile role — `src/emit/transpile.rs::emit_transpile_instantiate` (L3271–L3554)

Per-instance scheduler map replaces the single `_scheduler` line.
Modeled on Phase B's driver map (`design-async-phase-b.md` §"Instance
binding — driver map", L511–L565): after the `emit_one_core_instance`
loop at L3371–L3376 completes and after `emit_scope_primary_registry`
runs at L3382, emit:

```js
const _schedulers = new Array(_instances.length);
for (let i = 0; i < _instances.length; i++) {
    const inst = _instances[i];
    if (!inst) continue;
    const primary = _scopeMem[_scopeForInstance[i]];   // memory + realloc
    _schedulers[i] = _makeScheduler(inst, {
        memory:     primary.memory,
        realloc:    primary.realloc,
        callback:   /* per-lift, resolved from CanonOptions.callback_core_index */ null,
        postReturn: /* per-lift, similarly */ null,
    });
}
```

Wrap sites (imports at L3288–L3321, top-level exports at L3453–L3491,
per-scope-export bags synthesized by `emit_one_core_instance`) name the
scheduler by the same global core-instance index Phase B's `_drivers[i]`
uses. The `driver_ci` datum the Phase B design (L544–L550) documents as
"not yet computed by the wiring extractor" is the *same* datum Phase C
needs — one implementation of the WIT-import-to-core-instance resolution
unblocks both phases.

**Cross-scope trampoline for future/stream handles**
(`emit_cross_scope_trampoline_body`, `src/emit/transpile.rs:5606+`) is
unchanged for its sync path. Phase C adds `WitPrimType::Future { elem }`
and `WitPrimType::Stream { elem }`, and here a bare index remap in the
style of `_translateHandle` (`src/marshal.rs:288-330`) is **not
sufficient**. Resource handles are safe to remap because a resource
carries only identity — the JS-side object *is* the truth, both
scopes agree on it. A future/stream endpoint is a *live waitable*
whose signal edges are owned by the scheduler that originally
allocated the endpoint: if scheduler A signals its writable end that
a write has completed, the guest on scheduler B waiting on the peer
readable end has no way to observe that edge — its own waitable-set
is never notified, its `_runCallbackLoop` never re-enters, the
lifted-import call deadlocks silently. A bare handle remap solves
nothing; it only papers over the type check.

Design — **bridge waitable**. On every cross-scope transfer of a
future/stream handle, the trampoline installs a bridge waitable on
the destination scheduler that forwards signal edges from the source.
Bridges live in the destination's `futureEndpoints` /
`streamEndpoints` under a normal slot: the guest on scheduler B sees
an ordinary readable/writable endpoint, the fact that it is
source-shadowed is invisible to the guest ABI.

```js
// _schedulers[srcSch] holds the original endpoint at srcHandle.
// Called from the cross-scope trampoline for each future/stream i32
// argument or return value crossing srcSch → dstSch. Returns the
// dstSch-local i32 handle that the destination guest receives.
function _bridgeEndpoint(srcSch, srcHandle, dstSch, side, elemTy) {
    const src = _schedulers[srcSch].endpointFor(srcHandle);
    src.refcount += 1;                        // pin source while bridge lives
    const dstHandle = _schedulers[dstSch].newEndpointSlot({
        side,
        state: src.state,
        elemLift:  _liftFor(elemTy),
        elemLower: _lowerFor(elemTy),
        srcSch, srcHandle,
        // Payload copies still resolve against the source endpoint's
        // memory; the bridge is a CONTROL-plane forwarder, not a
        // data-plane copy. Inter-memory element copy reuses the
        // trampoline's existing per-call bounce, sized to the
        // operation's element count — no persistent buffer.
        forwardRead:  (ptr, cap, resolve) => src.postRead(ptr, cap, resolve),
        forwardWrite: (ptr, cap, resolve) => src.postWrite(ptr, cap, resolve),
        detached: false,
    });
    const bridge = _schedulers[dstSch].endpointFor(dstHandle);
    // Signal edges MUST cross scheduler boundaries via a queueMicrotask
    // on the DESTINATION scheduler. A synchronous re-entry from srcSch
    // into dstSch would violate the "exactly one callback in flight
    // per scheduler" invariant that F8's fix (ready-queue race) relies
    // on — see §"Waitable and WaitableSet".
    const unsubscribe = src.onSignal((code, count) => {
        if (bridge.detached) return;          // dst gone — drop the edge
        queueMicrotask(() => {
            if (bridge.detached) return;      // detached mid-flight
            _schedulers[dstSch].deliverSignal(dstHandle, code, count);
        });
    });
    bridge.unsubscribeSrc = unsubscribe;
    return dstHandle;
}
```

Lifecycle — the three cases an implementer must handle. Each is a
distinct race that the naïve remap collapses:

1. **Destination drops first.** Guest on `dstSch` invokes
   `future.drop-{readable,writable}` or `stream.drop-{readable,writable}`
   on the bridge handle. `_schedulers[dstSch].dropEndpoint(dstHandle)`
   (a) sets `bridge.detached = true` synchronously, (b) calls
   `bridge.unsubscribeSrc()` to remove the forwarder from the source
   endpoint, (c) decrements `src.refcount`, (d) releases the dst slot.
   If the decrement takes the source to `refcount === 0` *and* the
   peer end on `srcSch` has already been dropped, the source endpoint
   transitions `open → closed` and the source scheduler emits its
   normal `CLOSED` edge to any guest still waiting on the peer end.
   The bridge itself does not need to inject a `CLOSED` on the source
   side — the refcount-driven close path already does.
2. **Source drops first.** The source's own close path fires an edge
   (e.g. the writer end of a stream on `srcSch` closes → the
   reader-side endpoint on `srcSch` emits
   `EVENT_STREAM_READ | CLOSED`). The bridge's subscriber sees that
   edge, queues a microtask on `dstSch`, and `deliverSignal` posts
   `CLOSED` (with `n=0`) to the destination guest's waitable-set. The
   bridge then transitions to `state: "closed"` locally so that any
   subsequent guest-initiated `read`/`write` on the destination
   returns `CLOSED` synchronously without a further round-trip to the
   source. The `refcount` pin the bridge holds on the source is
   released *only* when the destination guest itself calls the
   matching `drop-*` on the bridge handle — otherwise a source that
   closes first would prematurely free the endpoint record the bridge
   is still reading its `state` from. In effect: the destination guest
   still owes a drop even after seeing `CLOSED`, exactly as in the
   local (non-bridged) case.
3. **Concurrent drop / signal race.** A signal on `srcSch` fires the
   subscriber and enqueues a microtask; before that microtask drains,
   the destination guest calls `drop-*`. `dropEndpoint` sets
   `bridge.detached = true` synchronously; when the queued microtask
   finally runs, the `if (bridge.detached) return;` guard swallows
   the edge without touching `dstSch`'s tables. The symmetric race —
   `drop-*` running to completion, then a synchronous `onSignal` fires
   from `srcSch` before the unsubscribe callback returns control — is
   caught by the *first* `detached` check inside the subscriber
   callback: the subscriber runs to completion on `srcSch`'s stack,
   observes `detached`, and drops the edge without queuing. Both
   guards are load-bearing; either alone leaves a window.

**Bridging a bridge.** If handle transfers happen A → B and then
B → C, `_bridgeEndpoint` is called a second time with `srcSch=B,
srcHandle=<B's bridge>`. Because B's bridge is itself an
`endpointFor` result (it exposes `onSignal`, `postRead`, `postWrite`,
`refcount`), the second call composes: C's bridge subscribes to B's
bridge, which is already subscribed to A. Refcounts stack transitively
(each hop pins the previous hop's endpoint); detach on any hop
unsubscribes only its immediate upstream. Signals from A pay one
microtask hop per scheduler crossed, matching the reference
interpreter's per-instance event-pump model. This composition
property is what makes the bridge a first-class endpoint rather than
a trampoline-internal shim.

**Error-context handles** get the same bridge treatment for refcount
fan-out: the destination scheduler's `ErrorContext` slot holds a
reference-only shim that forwards `error-context.debug-message` calls
to the source (returning a locally-copied string) and decrements the
source's refcount on `error-context.drop`. The source scheduler owns
the canonical debug string; the bridge owns only the refcount edge.

Emitter mechanics: `emit_cross_scope_trampoline_body` grows two new
arms in its per-primitive `match` — `WitPrimType::Future { elem }` and
`WitPrimType::Stream { elem }` — each of which emits a
`_bridgeEndpoint(srcCiIdx, argHandle, dstCiIdx, side, <elemTy>)` call
in place of the sync path's `_translateHandle(...)`. `side` is
inferred from the WIT declaration (parameter vs. return, in vs. out).
The bridge helper itself lives in the `JS_P3_WAITABLES` prelude next
to `_makeScheduler` so it is emitted only when
`ctx.async_surface_seen`.

**Deferred starts** (`emit_deferred_starts`, referenced at L3437 in
transpile). Under Phase B, the start-shim goes through the driver.
Under Phase C, a deferred start that invokes an async lift (`_initialize`
declared as `async func`) launches through the scheduler instead of a
direct call. Layers compose: `_driver.invoke(_startFn)` remains for
sync-lowering acceleration; `_scheduler.callAsyncExport(_startFn, ...)`
for WIT-async starts. Both may appear in the same emit for the same
core instance if it has both shapes.

### 6. RuntimeGuest role — `src/emit/runtime_guest.rs:701-708`

The byte-frame codec's current `bail!` on `TypeDefKind::Future | Stream`
stands in Phase C's initial scope. Add a doc-comment explaining that
under Phase C the byte-frame codec would need a future/stream sub-frame
encoding — deferred to a follow-on cadence.

### 7. Where reports disagree

- **Report 3 §7 and Report 5 §1 diverge on "async caller → sync
  callee"**. Report 3 treats it as trivial (direct call, no task
  wrap). Report 5 agrees. Both correct; **the transpile-side
  emitter still creates a `Task` for the async lift, but the body of
  the lift makes a direct call for any sync callees it invokes.**
  No wrapping needed on the sync-callee side.
- **Report 2 §"Reference-set recommendations" and Report 3 §11
  disagree on Task-Promise identity**. Report 2 (borrowing from
  wit-bindgen-rt) treats a task's completion as the task itself;
  Report 3 explicitly separates `returnPromise` from teardown. **We
  follow Report 3.** The distinction is load-bearing: a task may
  return values and keep running to pump outbound streams; conflating
  the two would break `stream<T>` semantics for the very first
  worked example above.
- **Report 4 §7 and Report 5 §4 disagree on CLI activation.** Report
  4 recommends WIT-driven auto-activation without a flag; Report 5
  recommends both (auto plus `--async-abi={auto|p3|none}`). **We
  follow Report 5**: auto default preserves the "no footgun" property
  Report 4 argues for, and the `none` value gives users an escape
  hatch during rollout and a way to lock sync-only emit for size
  audits.

## Interaction with Phase A + B

Under Phase C, Phase A and Phase B live entirely on the "WIT-sync,
JS-async" cell of the decision tree (rows 2, 3). Nothing in Phase C's
paths invokes JSPI's `WebAssembly.Suspending` or Asyncify's unwind
descriptors. The three layers coexist without stepping on each other.

**Recommended narrative rename (Phase B docs, not code).** Rename
`_SUSPENSION_BACKENDS` → `_SYNC_LOWER_BACKENDS` and reframe
`--async-fallback` documentation as "fallback for the sync-import
async-impl case." Purely a wording fix at the Phase B design level; if
Phase B has not yet chosen the identifier when Phase C reviewers read
this, adopt `_SYNC_LOWER_BACKENDS` from day one.

Artifact-by-artifact fate (all three phases co-existing):

| Artifact | Location | Under Phase C |
|---|---|---|
| `emit_jspi_guard` / loud-fail guard | `src/emit/js.rs:67-79` | **Keep** — fires only for `--async-imports`-matched sync imports on non-JSPI hosts without Asyncify. Never fires for `async func`. |
| `suspending_wrap()` | `src/emit/js.rs:1480-1486` | **Keep**. Sync-declared imports whose JS impl is a Promise. Consider rename to `sync_lowering_wrap` for clarity. |
| `_SUSPENSION_BACKENDS` registry (Phase B) | Phase B `JS_SUSPENSION_REGISTRY` | **Keep** for sync-async-impl path only. Emitted only when `--async-imports` matches something. Never emitted for a pure-P3 world. |
| `_drivers[i]` driver map (Phase B) | Phase B | **Keep**, same scope. Independent of `_schedulers[i]`. |
| `JS_ASYNCIFY_DRIVER` inline runtime (Phase B) | Phase B `src/marshal.rs` addition | **Keep** for sync-async-impl / non-JSPI. Dead in a pure-P3 world with no `--async-imports`. |
| `asyncify` cargo feature + `wasm-opt` integration | Phase B `src/emit/asyncify.rs` | **Keep**, unchanged. Only runs when the emitter needs to transform. Pure-P3 emit never triggers it. |
| `AsyncFallback` enum | Phase B `src/emit/mod.rs` | **Keep**. Semantics unchanged. New `--async-abi` flag (§"CLI surface") is orthogonal. |
| `--async-imports` CLI flag | `src/main.rs:71-72,150-151` | **Keep** but reframe in docs (§"CLI surface"). |
| `--async-fallback` CLI flag | Phase B `src/main.rs` addition | **Keep**. Only meaningful together with `--async-imports`. Docstring must say so. |
| `_driver.invoke(_startFn)` in `emit_deferred_starts` | Phase B `transpile.rs:5199-5268` | **Keep** for sync-lowering only. Under Phase C, reactor init that awaits `async func` start goes through `_scheduler.callAsyncExport` instead. |
| `_futureTable` / `_streamTable` / `_errCtxTable` | `src/marshal.rs:116-155` | **Keep in unconditional `JS_RUNTIME`** — accessor bodies branch on scheduler presence at runtime. The *new* P3 endpoint accessors (`_makeReadableFuture`, `_makeWritableFuture`, `_makeReadableStream`, `_makeWritableStream`) and the scheduler binding live in gated `JS_P3_WAITABLES` / `JS_P3_SCHEDULER`. This preserves the sync-only-no-diff invariant; see §"Migration & compat — Sync-only worlds". |
| Doc block in `docs/design.md` §"Async surface" | `design.md:230-286` | **Rewrite** — current text conflates `async func` with `--async-imports`. Under Phase C they are disjoint. |

**Does JSPI still buy us anything under P3?** Yes — but only as an
optimisation on the sync-lowering path *inside* an async task. If a P3
async guest internally calls a sync-declared import whose JS impl is
async, that inner call is a Phase A/B situation on the seam beneath
the P3 abstraction. Two options:

- Route the sync-import boundary through the scheduler by turning the
  Promise into a subtask-like waitable and rescheduling the guest —
  works only if the guest's sync call is happening on top of an async
  task the scheduler already owns.
- JSPI (if present) accelerates: lets that inner sync frame suspend
  without leaving the guest's call stack, avoiding a full trampoline
  through JS scheduler code on every inner call.

Verdict: **JSPI stays as an optimisation on the impedance-mismatch
layer beneath Phase C.** It is not the abstraction; it is a fast-path
inside it for the specific case of sync-imports-with-async-impls.

### Compat matrix if only Phase C ships

The table above assumes Phase A, Phase B, and Phase C coexist. Phase C
ships independently and Phase A already sits on `main`; Phase B has not
started and may never start. Restate the "Under Phase C" column for the
Phase-C-only world (Phase A on `main` + Phase C landed + Phase B
abandoned or indefinitely deferred):

| Artifact | If Phase B never lands |
|---|---|
| `emit_jspi_guard` / loud-fail guard | **Keep** — still fires on non-JSPI hosts with `--async-imports`. The Asyncify fallback branch documented in the "all three ship" table is unreachable. |
| `suspending_wrap()` | **Keep**, unchanged. Rename to `sync_lowering_wrap` is a nice-to-have but not required. |
| `_SUSPENSION_BACKENDS` registry | **Does not exist.** Phase B artifact. Phase C never emits it and never depends on it. All references in this doc to `_SYNC_LOWER_BACKENDS` are aspirational until Phase B ships. |
| `_drivers[i]` driver map | **Does not exist.** Phase B artifact. |
| `JS_ASYNCIFY_DRIVER` inline runtime | **Does not exist.** Phase B artifact. |
| `asyncify` cargo feature + `wasm-opt` integration | **Does not exist.** |
| `AsyncFallback` enum | **Does not exist.** `EmitOptions` gains only the `async_abi: AsyncAbi` field (Phase C). The C7 coordination point (§"Sequencing") becomes trivial. |
| `--async-imports` CLI flag | **Keep**. Still hits the JSPI wrap path. Non-JSPI hosts hit the loud-fail guard as today; without Asyncify fallback, they have no recovery. |
| `--async-fallback` CLI flag | **Does not exist.** |
| `_driver.invoke(_startFn)` in `emit_deferred_starts` | **Does not exist.** Reactor init with `async func` start goes through `_scheduler.callAsyncExport` directly. |
| `_futureTable` / `_streamTable` / `_errCtxTable` | Same behaviour as in the "all three ship" column — the Option A split (primitives stay in `JS_RUNTIME`, new P3 accessors in gated `JS_P3_WAITABLES`) does not depend on Phase B. |
| `driver_ci` reverse-lookup | **Not needed as coordination point.** The "do it once" note in §"Sequencing" collapses to "do it in C6". |

Concrete user impact of a Phase-C-only world:

- A user with a pure-P3 WIT on Node / Bun / Deno / Chrome / Firefox /
  Safari / Workers runs the scheduler cleanly. Zero JSPI requirement.
  This is the shipping-value case for Phase C.
- A user with a mixed WIT (P3 async surface **and** sync-declared
  imports that need async JS impls) on a **JSPI-capable host** runs
  cleanly: scheduler handles the async surface; `--async-imports`
  JSPI wrap handles the sync-declared-async-impl seam.
- A user with the same mixed WIT on a **non-JSPI host** hits the
  loud-fail guard on the sync-declared-async-impl seam. Without
  Phase B they have no fallback. Documented as a known limitation in
  the CHANGELOG and users are routed to Phase B if / when it lands.

## CLI surface

Four-value flag, WIT-driven auto-activation as default:

```
--async-abi=auto    # detect from WIT (default)
--async-abi=p3      # force scheduler on; error at emit if WIT has no async surface
--async-abi=none    # force scheduler off on the P3-required surface;
                    # waitable-only surface still compiles with today's shape
                    # (see split below)
--async-abi=legacy  # rollout escape hatch — keep the pre-Phase-C _lowerFuture /
                    # _liftFuture Promise-in-handle-table shape for every
                    # future/stream site, including P3-required ones. Emits a
                    # deprecation warning to stderr on every invocation.
                    # Removed in `0.2.0` (see §"Migration & compat — Release / semver").
```

Justification (per Report 4 §7 and Report 5 §4):

- **Auto default** — the WIT is definitive about whether async surface
  exists (`FunctionKind::Async*`, `TypeDefKind::{Future, Stream}`,
  `CanonicalOption::Async` on canon-lift/lower). Falling back to the
  broken pre-Phase-C shape when a user forgets a flag would silently
  ship miscompiled code. Same reasoning as `auto_alias_wasi` today.
- **`p3` explicit** — for the case where a user wants CI to fail loud
  if a WIT that was expected to be async somehow lost its `async`
  markers.
- **`none` explicit** — hard-reject the P3-required surface (§split
  below). Not the same as `legacy`: `none` fails the build for
  P3-required WITs, `legacy` emits with the old shape.
- **`legacy` explicit** — one-cycle escape hatch for downstream
  consumers who need shape stability while diagnosing a Phase C emit
  change or bisecting a broken downstream integration. Removed after
  one release cycle (see §"Migration & compat — Release / semver"); on
  removal, `none` becomes the only off-switch and P3-required WITs
  error at emit under `none`.

### What `--async-abi=none` does and does not reject

Split "async surface" into two disjoint conditions and reject only the
first:

| Surface kind | Detected by | Rejected by `none`? | Under `legacy` |
|---|---|---|---|
| **P3-required** — `async func` at the boundary or `CanonicalOption::Async` on canon-lift/lower | `FunctionKind::Async*`, `CanonOptions::is_async` | **Yes** — hard error at emit | Emit the sync path with an `async` arrow prefix (today's behaviour). Still miscompiled per the spec, but bytes-stable. |
| **Waitable-only** — `future<T>` / `stream<T>` in a record field, list element, or sync-declared function signature | `TypeDefKind::{Future, Stream}` walked from any signature or aggregate | **No** — emitted with today's `_lowerFuture` / `_liftFuture` shape | Same as today. |

Rationale: fixtures 40, 44 and downstream WITs that use `future<T>` /
`stream<T>` under sync signatures compile today under the broken-but-
shape-stable path. `--async-abi=none` must let those continue to compile,
otherwise Phase C removes a working (if under-spec) build path with no
migration route — and breaks git-bisect on downstream repos that ship
such WITs.

### Flag interaction table

`--async-imports` and `--async-abi` are orthogonal. All combinations
resolve as follows:

| `--async-abi` | `--async-imports` present | WIT has `async func` / `CanonOptions::Async` | WIT has `future<T>` / `stream<T>` outside async surface | `--async-imports` name matches an `async func` | Behaviour |
|---|---|---|---|---|---|
| `auto` (default) | — | yes | any | no | P3 scheduler + JSPI wrap on the named sync imports (if any); `p3` header emitted. |
| `auto` | — | no | any | — | Sync-only emit; today's shape for waitable primitives. |
| `p3` | — | yes | any | no | Same as `auto` with async. Header still emitted. |
| `p3` | — | no | any | — | **Error at emit**: `--async-abi=p3 requires an async surface; WIT has none`. Applies even if `--async-imports` is set — the flag is orthogonal and does not imply a P3-required surface. |
| `none` | — | yes | any | — | **Error at emit** on the P3-required surface. Waitable-only surface unaffected (falls through to `legacy` shape). |
| `none` | — | no | any | — | Sync-only emit; identical to `auto`-no-async. |
| `legacy` | — | any | any | — | Pre-Phase-C shape for every future/stream site. `async func` returns emit the broken passthrough. Deprecation warning to stderr. |
| any | yes, name matches an `async func` | yes | — | **yes** | **Error at emit**: `--async-imports \`foo\` collides with \`async func foo\`; drop the flag for this import.` |
| any | yes, name matches a sync-declared import with async JS impl | — | any | no | JSPI wrap on that import per Phase A/B; if `--async-abi=p3`, wrap coexists with scheduler on other imports. |

Do **not** overload `--async-imports`. That flag names a distinct
problem (sync-declared WIT, async JS impl) and its mechanism (JSPI or
Asyncify) is orthogonal to the P3 scheduler.

### Help text change (code-touching, ships in C7)

The `--async-imports` docstring reframe is reclassified from "docs
only" to **code change**: `src/main.rs:142-151` carries the doc-comment
surfaced via `--help`. Concrete before → after:

```
- Before (src/main.rs:142-151, today):
    /// Wrap the named imports in `WebAssembly.Suspending` so they can be
    /// called from sync-declared WIT boundaries when the JS impl returns
    /// a Promise. Requires JSPI in the host, or Phase B Asyncify fallback.

- After (C7):
    /// Names sync-declared imports whose JS implementation returns a
    /// Promise. The emitter lowers them via JSPI (when available) or the
    /// Asyncify fallback declared by --async-fallback. Orthogonal to
    /// --async-abi, which governs `async func` (P3) emission.
```

CI scripts that grep `--help` output for "JSPI" continue to hit; scripts
that grep for the exact old phrasing must update. Called out in the C7
PR description.

### Emitter header comment

Parallel to today's `// jspi: --async-imports supplied` at
`src/emit/js.rs:36-38`, C5a emits a new header when the scheduler is
present:

```
// p3: async surface detected (--async-abi={auto|p3})
```

Header lands only when `ctx.async_surface_seen` flipped (P3-required
surface). Detection knob for downstream tooling and users diffing `.mjs`
outputs across `wit-js-bindgen` versions without grepping for
`_scheduler`. Zero-cost.

### Library-API surface (`EmitOptions`) impact

`--async-abi` maps to a new `async_abi: AsyncAbi` field on `EmitOptions`
(`src/emit/mod.rs:29-42`), default `AsyncAbi::Auto`. Because callers
currently construct `EmitOptions` via struct-literal +
`..Default::default()`, additive fields are compatible for that pattern
only. Callers doing exhaustive struct-pattern matches break on every
field addition.

Preparatory step (C0, one small PR before the C-series): mark
`EmitOptions` `#[non_exhaustive]` so future additions cannot break
exhaustive-pattern consumers. Should have been done in earlier phases;
landing it now is the last chance before the C-series adds `async_abi`.

The *runtime behaviour* of `EmitOptions::default()` changes at each
C-series milestone even though the type signature is stable. Enumerated
table in §"Migration & compat — Release / semver". Struct-literal +
`..Default::default()` callers see no compile-time break; their emit
output changes shape at C4 / C5a / C5b. Documented in the CHANGELOG
for each release.

## Migration & compat

This section is longer than a typical migration note because Phase C
combines a snapshot mass re-bless (bounded to async fixtures), a
public-behaviour change on async exports, and a set of library-surface
additions. Each subsection below is testable and gets a matching
CHANGELOG entry.

### Sync-only worlds — the "no output change" claim, reconciled

The earlier draft claimed sync-only fixtures (`tests/expected/03-string-in/`
through `39-*`, `50-*`, `72-*`, `80+`) would snapshot-match byte-for-byte
after Phase C lands. As originally worded, C1 contradicted that: moving
`_futureTable` / `_streamTable` / `_errCtxTable` and their helpers out of
the unconditional `JS_RUNTIME` string (`src/marshal.rs:116-156`, inlined
at `src/emit/js.rs:40` and `src/emit/transpile.rs:203`) into a gated
`JS_P3_WAITABLES` constant removes ~40 lines from every sync fixture
(~1.6 KB uncompressed per fixture, 30+ sync fixtures affected). The
snapshot promise and the C1 sketch are inconsistent.

Two options considered:

- **Option A (chosen)**: keep the top-level runtime primitives
  (`_futureTable` / `_streamTable` / `_errCtxTable` + their `_lift*` /
  `_lower*` accessors) in the unconditional `JS_RUNTIME` string. Extract
  only the *new* P3 endpoint accessors (`_makeReadableFuture`,
  `_makeWritableFuture`, `_makeReadableStream`, `_makeWritableStream`)
  and the scheduler binding into `JS_P3_WAITABLES` /
  `JS_P3_SCHEDULER`, emitted only when `ctx.async_surface_seen`. The
  values stored under the old accessors change shape when the emitter
  walks a P3 site (the wrapper code references the new accessors
  instead), but the constant definitions inlined into `JS_RUNTIME` do
  not change.
- **Option B (rejected)**: gate the entire cluster. Cleaner code, but
  requires a mass re-bless of 30+ sync-only fixtures with a size-
  reduction rationale.

Phase C ships **Option A** in C1. The invariant "run the whole
`snapshots.rs` suite without `BLESS` on the Phase C branch and confirm
only the async fixtures differ" is now literally testable at every step
of the C-series.

### Public-behaviour break on `async func` exports — Promise resolves at `task.return`

Today `tests/expected/40-future-scalar/w.mjs:361-363` shows:

```js
_exports["do-work"] = async (...args) => { return _liftFuture(_instance.exports["do-work"]()); };
```

The returned Promise resolves when the wasm call returns, i.e. when the
guest's outer entry frame unwinds. Under Phase C the same signature
resolves at `task.return` — the guest may continue running to pump
outbound streams after the Promise has settled. This is a real observable
change for the same `.d.ts` signature. Today's `40-future-scalar` emit
is broken (Report 4 §2), so a behaviour delta for this specific fixture
is inevitable; downstream users whose current WITs merely tolerate the
broken shape (e.g. Promise-passthrough) see the timing shift too.

Documented as a **deliberate break**:

- **Change 1 — Promise settlement moment.** `Promise` settles at
  `task.return`, not at task teardown. A guest that `task.return`s
  early and then continues writing to an outbound stream will resolve
  its export Promise before the stream is drained.
- **Change 2 — post-return execution.** Downstream that calls
  `await inst.doWork()` and then `inst.dispose()` may observe
  scheduler activity between the `await` and the `dispose()`.
- **Change 3 — microtask ordering.** Any consumer relying on "the
  Promise resolves in the same microtask tick as the wasm call
  returns" observes a scheduler-driven delay of at least one microtask
  (`taskReturn` → `queueMicrotask` → Promise resolution chain).

Migration API for consumers that need full quiescence:

- `await inst.$scheduler.drain()` — new observation method exposed on
  the instance object when `ctx.async_surface_seen` is set. Resolves
  when every task the scheduler owns has completed (task-returned AND
  every waitable the task subscribed to has drained). Not part of the
  P3-mandated surface; wit-js-bindgen extension. Optional for
  well-behaved consumers; required for consumers whose disposal path
  assumes quiescence.

Compat guarantee wording updates:

- **Before**: "public API unchanged".
- **After**: "public *types* unchanged; observable timing of Promise
  settlement changes for async exports as documented above".

### `instantiate()` signature — `SchedulerOptions` rides on `imports.$scheduler`

Today's actual signature at `tests/expected/40-future-scalar/w.mjs:344`
is `instantiate(module, imports = {}, extraImports = {})` — three
positional params — while the emitted `.d.ts` (`w.d.ts:12`) declares
only two. Phase C introduces `SchedulerOptions` (`backpressureQueueMax`,
`streamBufferSize`, `callback`, `postReturn`, `memory`, `realloc`).
Silently repurposing a positional slot would break Phase A/B callers
that pass `extraImports` positionally.

**Decision**: `SchedulerOptions` is passed as a **property on
`imports`**, not as a new positional parameter. Concretely:

```js
await instantiate(module, {
  ...user_imports,
  $scheduler: { backpressureQueueMax: 16, streamBufferSize: 4096 },
}, extraImports /* unchanged */);
```

Rationale: (i) leaves `extraImports` in slot 3 untouched — Phase A/B
callers passing `extraImports` positionally do not break; (ii) does
not require a new positional param that would shift any current or
planned positional arg; (iii) `$scheduler` is namespaced under `$` so
it cannot collide with any WIT-declared interface name. The emitted
`.d.ts` is updated in C5a to declare
`imports?: Imports & { $scheduler?: SchedulerOptions }` and to declare
the third param `extraImports?: WebAssembly.Imports` (fixing a long-
standing `.d.ts` omission at the same time).

### `createImportBag` — `memoryProvider.scheduler` is mandatory on P3 surfaces

`emit_create_import_bag` (`src/emit/js.rs:748-762`) currently requires
`memoryProvider.memory()` and `memoryProvider.realloc()`. Phase C adds a
third required method **only when `ctx.async_surface_seen` is set**:
`memoryProvider.scheduler()`, returning the shared `Scheduler` instance
bound to the enclosing task context.

The two-option split floated in an earlier draft (require `.scheduler`
vs construct-a-fresh-scheduler-per-callsite) resolves to **require it**.
Constructing a fresh scheduler per call silently splits waitable-
endpoint tables across call-sites and corrupts any `future<T>` handed
back from call A to be resolved by a write on call B — same failure
mode as splitting `.memory` across call-sites, which would never be
acceptable either. Fail loudly instead — same throw shape as the
existing `.memory` / `.realloc` throw at L755-L759:

```
Error: createImportBag: this WIT requires memoryProvider.scheduler()
       for P3 async surface. See docs/design-async-phase-c.md
       §"createImportBag — memoryProvider.scheduler is mandatory on
       P3 surfaces".
```

Implementers upgrading a `memoryProvider` for Phase C add one method;
implementers who never opted into a P3 WIT (`--async-abi=auto` with no
async surface, `--async-abi=none` outside the P3-required subset, or
`--async-abi=legacy`) are unaffected.

### Release / semver

The crate ships `version = "0.0.1"` (`Cargo.toml:3`) — no formal SemVer
contract — but downstream consumers pin git refs and expect wire-shape
stability across pins. Phase C's combined blast radius (shape change on
async fixtures, library-API additions, `.mjs` reach-in break, trap-vs-
leak divergence from jco per §"Interop with wasmtime") justifies a
coordinated version bump and a pre-release track.

Release plan:

- **`0.1.0-p3.1`** cut off the tip of the C-series **`C4`** merge (once
  waitable-table shape has changed but scheduler wiring is not yet
  complete). Pre-release track for downstream to opt-in early.
- **`0.1.0-p3.2`** cut off **`C5b`** (async-lift/lower emit complete).
  Feature-parity with wasmtime `--component-model-async`.
- **`0.1.0`** cut when Layer-3 fixtures (C8) round-trip green against
  wasmtime 46 for at least two weeks in CI.
- **`0.2.0`** removes `--async-abi=legacy` and the runtime primitive
  reach-in aliases (see below). No sooner than 90 days after `0.1.0`.

Downstream consumers pinning `wit-js-bindgen = "0.0.X"` continue to
receive the pre-Phase-C shape until they bump. The pre-release track
lets consumers exercise Phase C without committing to `0.1.0`.

**`EmitOptions::default()` runtime behaviour across the C-series.** Type
signature stable; emit output changes shape:

| After merge of | `EmitOptions::default()` emits (on an async WIT) |
|---|---|
| C0 (`#[non_exhaustive]`) | Today's broken `_lowerFuture` shape, unchanged. |
| C1 (Option A split) | Same shape as C0. New gated constants defined but not referenced. |
| C2 (canon-option reader) | Same shape. `PostReturn` now respected; no current fixture changes. |
| C3 (scheduler skeleton) | Same shape. New gated `JS_P3_SCHEDULER` defined but not referenced. |
| C4 (waitable table migration) | Endpoints stored in `_futureTable`; wrappers unchanged. Intermediate shape. |
| C5a (async-lift emit) | Final async export shape. Promise-timing break lands here. |
| C5b (async-lower emit) | Final async import shape. Full P3 behaviour under `default()`. |

Callers using `EmitOptions::default()` see a runtime-behaviour change at
C4 and again at C5a/C5b without any type-signature diff. Every C-series
release's CHANGELOG entry names which milestone it corresponds to.

### Docs enumeration — every doc/rustdoc reference to touch in C7

Superseded from the earlier draft, which named only `docs/design.md:230-286`.
C7 updates the following:

- `docs/design.md` §"Async surface" (L230-286) — rewrite to separate
  `async func` (Phase C) from `--async-imports` (Phase A/B).
- `docs/design.md` §"Error-context" (L286-288) — updates the
  `_errCtxTable` reference to note the new lifetime rules under
  Phase C.
- `docs/design-async-phase-b.md` introduction — one-paragraph pointer
  to Phase C so a reader who lands on Phase B knows async-boundary
  responsibilities have moved.
- `docs/wasmcm-interpreter-replacement-option-e-phase2k.md` — cross-
  referenced from `src/lib.rs:179`; add a "P3 async surface: see
  Phase C" line.
- `README.md` — check for any "async" mention; add a two-line pointer
  to `--async-abi` and Phase C.
- `CHANGELOG.md` — new entry per Migration-&-compat subsection here.
- `src/main.rs:71-72,142-151` — CLI arg doc comments per §"CLI surface"
  → Help text change subsection.
- `src/lib.rs` rustdoc on `pub fn generate_with_options` and
  `pub fn transpile_component_with_options` — every mention of async
  imports gets an `--async-abi` cross-reference.
- `src/emit/mod.rs` rustdoc on `pub struct EmitOptions` — document the
  new `async_abi` field, the `#[non_exhaustive]` attribute, and the
  behaviour-of-`default()` table above.
- `src/marshal.rs:1-6` module comment — describe the split between
  `JS_RUNTIME` (unconditional; primitives) and `JS_P3_WAITABLES` /
  `JS_P3_SCHEDULER` (gated; new accessors + scheduler).

Checked in by C7. No `docs/design*.md` diff lands earlier.

### `.d.ts` verification — the promise that types already match Phase C emit

Each async-fixture `.d.ts` verified against Phase C's emit contract:

| Fixture | `.d.ts` declaration (line) | Phase C emit path | Verdict |
|---|---|---|---|
| `40-future-scalar/w.d.ts:4` | `doWork: () => Promise<number>` | `callAsyncExport` unwraps single-return array to scalar | Match, provided the unwrap step below lands in C5a |
| `41-stream-bytes/w.d.ts:7` | `readFile: (path: string) => Promise<AsyncIterable<number>>` | outer `Promise` from `callAsyncExport`; inner `AsyncIterable` from `awaitReadableStream` | Match |
| `42-stream-record/w.d.ts:*` | `Promise<AsyncIterable<Record>>` | same as `41` with record lift on each element | Match |
| `43-async-cancel/w.d.ts:7` | `slowOp: (timeoutMs: number) => Promise<string>` | requires single-return unwrap (else would be `Promise<[string]>`) | Match with unwrap |
| `44-error-context/w.d.ts:*` | `Promise<T>` on each async export | same unwrap | Match with unwrap |

**Single-return unwrap (lands in C5a).** The scheduler's
`taskReturn(values)` handles `values: T[]`; `callAsyncExport` resolves
`t.returnPromise` with the array. For TypeScript compat with the
current `.d.ts`, C5a adds an unwrap step: if the WIT declares exactly
one return value, resolve with `values[0]`; otherwise resolve with
`values`. Consumers whose current `.d.ts` says `Promise<string>` (not
`Promise<[string]>`) keep working without touching their type imports.

### `.d.ts` and `future<T>` / `stream<T>` in aggregate positions

Not covered in the earlier draft: what happens when `future<T>` or
`stream<T>` appears as a **field of a record**, **element of a list**,
or **case of a variant**. Today `_lowerFuture` at `src/marshal.rs:141-144`
is callable from anywhere; the `.d.ts` generator emits `Future<T>` /
`Stream<T>` type references that resolve to `Promise<T>` /
`AsyncIterable<T>`.

Phase C's `wrapWritableFuture` requires an `elemLower` closure and
access to the scheduler binding. Inside a record-lift helper the
scheduler is not in scope. Two options:

- **Chosen — defer to Phase D.** For the C-series,
  aggregate-embedded future / stream is **not supported**. Emit a
  `bail!` from the aggregate lift/lower helpers when a `Future` /
  `Stream` element is encountered under `--async-abi={auto,p3}`:
  `"future<T> / stream<T> inside aggregate positions (record fields,
  list elements, variant cases) is not yet supported by
  --async-abi=p3; use --async-abi=legacy or defer to Phase D."`
  Under `--async-abi=legacy` and `--async-abi=none` the pre-Phase-C
  shape continues to compile (broken at runtime for such
  aggregates, same as today).
- **Rejected — thread the scheduler through aggregate helpers.**
  Requires plumbing `_scheduler` through every lift/lower helper.
  Non-trivial; not Phase C's problem.

Worked example (illustrative — Phase C emits a `bail!`):

```wit
record log-entry {
    timestamp: u64,
    body-stream: stream<u8>,
}
resource logger {
    subscribe: func() -> future<log-entry>;
}
```

Emit under `--async-abi=p3`:

```
Error: future<T> / stream<T> inside aggregate positions is not yet
       supported by --async-abi=p3 (record field
       `log-entry.body-stream`). Use --async-abi=legacy for the
       pre-Phase-C shape, or defer this WIT to Phase D.
```

### Runtime primitive reach-in — deprecation window and version detection

Runtime primitives (`_futureTable`, `_streamTable`, `_errCtxTable`,
`_liftFuture`, `_lowerFuture`, `_liftStream`, `_lowerStream`) are
prefixed with `_` (a soft-private convention). Downstream reach-in is
out-of-contract, but the earlier draft's "add a CHANGELOG entry" was
the entire mitigation. Adds:

- **One-cycle alias.** During `0.1.0-p3.*` and `0.1.0`, emit no-op
  getter aliases on the module scope for each of the seven primitives.
  Each accessor emits one `console.warn(...)` on first read with a
  link to the CHANGELOG entry. Aliases removed in `0.2.0`.
- **Version detection.** Every emitted module gains two exported
  constants (unconditional; ~50 bytes total):

  ```js
  export const __wit_js_bindgen_version = "0.1.0";         // updated per release
  export const __wit_js_bindgen_async_abi = "p3";           // "p3" | "legacy" | "none"
  ```

  Downstream bundler plugins, test harnesses, and diff-checkers can
  branch on `__wit_js_bindgen_async_abi` without grepping for
  `_scheduler` or the header comment.

### Bundle-size numbers

With Option A (§"Sync-only worlds"), "no growth for sync-only users"
holds up to the ~50-byte version-constant additions. Concrete
estimates:

| Consumer | Change vs pre-Phase-C | Source |
|---|---|---|
| Sync-only WIT | **±0 bytes** in `.mjs` for primitives; **+~50 bytes** for `__wit_js_bindgen_*` constants | Option A retains all primitives in `JS_RUNTIME` |
| WIT with `future<T>` / `stream<T>` only, under `--async-abi=legacy` | **±0 bytes** vs pre-Phase-C; +~50 bytes constants | `legacy` reuses old shape |
| WIT with `async func` under `--async-abi={auto,p3}` | **+~500 lines / ~15 KB uncompressed** (scheduler) + **~2-3 KB** (P3 endpoint helpers) | `JS_P3_SCHEDULER` + `JS_P3_WAITABLES` |
| Same async WIT after gzip (representative) | **+~3.5 KB gzipped** | rough estimate; scheduler compresses well |

Downstream CI baselines (webpack-analyzer, esbuild size reports) should
pre-adjust before the `0.1.0-p3.1` pre-release ships. Called out in
CHANGELOG.

### `--async-imports` fate

Kept. Semantics do not change. Its `--help` docstring is reworded per
§"CLI surface — Help text change" (code change, ships in C7).

### Backward-compat summary

- **Public *types* unchanged.** `instantiate()` return shape and the
  generated `Imports` / `Exports` types are preserved. `.d.ts`
  declarations for async exports match Phase C emit thanks to the
  single-return unwrap.
- **Public *timing* changes on async exports.** Documented in
  §"Public-behaviour break on `async func` exports". Migration API:
  `await inst.$scheduler.drain()`.
- **`instantiate()` positional slots preserved.** `SchedulerOptions`
  rides on `imports.$scheduler`; slot 3 (`extraImports`) is untouched.
- **`memoryProvider` grows one required method** on P3 surfaces
  (`.scheduler`) — hard-fail at load with a clear error, no silent
  corruption.
- **Runtime primitive reach-in** gets a one-cycle deprecation with
  `console.warn` aliases; then removed in `0.2.0`. `__wit_js_bindgen_*`
  version constants ship for downstream detection.
- **Aggregate-embedded `future<T>` / `stream<T>`** emits a `bail!` at
  emit under `--async-abi={auto,p3}`; continues to compile (broken at
  runtime, same as today) under `legacy` / `none`. Deferred to Phase D.
- **CHANGELOG.md** gains an entry per subsection here.

## Test plan

Three fixture layers, drawing on Report 3 §10.

**Layer 1: unit tests against the scheduler API directly.** No wasm.
Instantiate `new Scheduler(fakeInstance)`; drive it with hand-authored
task/waitable interactions. Exercises `WaitableSet` completion order,
`backpressure.inc/dec` edge cases (counter overflow trap, underflow
trap, drop-to-zero repartition), abort propagation, `subtask.drop`
recursion, `task.return` state-machine traps, microtask ordering across
engines. Ships as a plain `.mjs` in `tests/p3/unit/` runnable under
`node --test`. Property-based tests using `fast-check` (~200 lines)
generate random `add`/`remove`/`signal`/`wait` sequences and assert
(a) no dropped events, (b) FIFO signal order per set, (c) `remove` after
`signal` before `consume` correctly cancels delivery.

**Layer 2: hand-authored `.wat` fixtures.** Minimal `.wat` under
`tests/fixtures/wat/p3/` that imports each P3 canonical intrinsic and
exercises it in scripted sequences. About 15 fixtures cover the ABI
opcodes plus 5 pathological cases (double-return, drop-during-wait,
backpressure-race, wrong-ended future.read, subtask.drop before
resolved). Assembled with `wasm-tools component new` /
`wasm-tools compose`. This is the load-bearing contract test until
Layer 3 is toolchain-ready; the exact `wasm-tools` version is therefore
load-bearing for the Phase C sign-off and pinned below.

**Layer 3: real wasm from a real toolchain.** Two paths in decreasing
preference:

- **Rust `wit-bindgen` P3 target.** Verified 2026-08-11 tip
  (`c36517b217b3`) supports async lift/lower via
  `crates/guest-rust/src/rt/async_support.rs`. Toolchain requirement —
  Rust nightly is not required.
- **`cargo-component`** lags wit-bindgen proper on async surface. Not
  recommended for Phase C fixtures until it catches up (defer).

### Toolchain pins (CI reproducibility)

The Phase C sign-off depends on exact versions, not "roughly the 0.4x-
era release". Pinned:

| Tool | Version / commit | Rationale |
|---|---|---|
| `wasm-tools` | `1.230.0` — commit `2c04a83f`, verified 2026-08-15 | First release whose `wasm-tools component new` accepts all P3 canonical intrinsics used by Layer-2 `.wat` fixtures. Bumping to this release is the only Layer-2 toolchain change required. |
| `wit-bindgen` | tag `v0.44.0` — commit `c36517b217b3` | Matches the `wasmparser = "0.254"` vintage pinned in `Cargo.toml:18`; emits P3 async lift/lower for the Rust guest target. |
| `wasmtime` | `46.0.1` (round-trip host for C8) | First release whose `--component-model-async` matches the spec state Phase C targets (`main` at 2026-06-11). |
| `wit-parser` | `0.254` (pinned in `Cargo.toml:18`) | See "wit-parser Future/Stream coverage audit" below. |
| `wasmparser` | `0.254` (pinned in `Cargo.toml:19`) | Exposes all 26 async built-ins plus `Async` and `Callback(u32)` canonical options (§"Risks / open questions"). |

Recorded in `rust-toolchain.toml` (Rust channel) and a new
`.tool-versions` file (asdf/mise-compatible) at the repo root, added in
C0 before any C-series PR merges. Any bump to any of these five requires
a note in `docs/design-async-phase-c.md` §"Toolchain pins" and a passing
CI run under the new pin.

### wit-parser Future/Stream coverage audit

The plan defends `wasmparser 0.254` explicitly. `wit-parser 0.254` needs
the same audit. Verified 2026-08-17:

- `FunctionKind::{AsyncFreestanding, AsyncMethod, AsyncStatic}` at
  `wit-parser-0.254.0/src/lib.rs:972-1029` — present.
- `TypeDefKind::Future(Option<Type>)` and
  `TypeDefKind::Stream(Option<Type>)` — present at boundaries and in
  aggregate types (record fields, list elements, variant cases). No
  `bail!` in `resolve.rs` for Future/Stream in aggregate positions.
- The `TypeDefKind::{Future, Stream}` walk in `walk_type_defs.rs`
  reaches into aggregate types the same as any other `TypeDefKind`.

Preparatory step in C0: sweep the `bail!` sites in
`src/emit/runtime_guest.rs:701-708` (already noted) and the aggregate
lift/lower helpers to confirm no path silently accepts a Future/Stream
type it cannot emit. Where Phase C defers a case (§"Migration & compat
— .d.ts and future<T> / stream<T> in aggregate positions"), emit a
`bail!` at emit time rather than shipping broken bytes.

### Runtime harness

Mirror `tests/jspi.rs` — a `tests/p3.rs` file that loads P3-async wat,
transpiles through `transpile_component_with_options`, writes the
`.mjs` to a scratch dir, and runs Node against a small `run.mjs` that
exercises the async surface (call an async export, resolve the returned
Promise, assert the value; write to a stream, iterate, assert element
sequence; drop a subtask mid-flight, assert cleanup observed).

### Cargo `component-model-p3-extended` feature — CI matrix and fixture storage

The plan gates 0.3.x additive behaviour behind a Cargo feature so
downstream users pin to 0.3.0 semantics deterministically. That
bifurcates the test surface. Explicit strategy:

- **CI matrix**. Two entries per platform: `phase-c-default` runs
  `cargo test` with the feature **off** (default); `phase-c-p3-extended`
  runs `cargo test --features component-model-p3-extended` with the
  feature **on**. Both must pass for a Phase C PR to merge.
- **Fixture storage.** Behaviour-changing tests under the feature live
  in `tests/expected/<fixture>/feature-p3-extended/w.mjs`. Absent for
  fixtures whose feature-on emit is byte-identical to feature-off (the
  common case). The snapshot harness auto-picks the `feature-p3-
  extended/` sibling when the crate is compiled with the feature.
- **Which fixture goes where** is documented by a sibling `README.md`
  in each `feature-p3-extended/` directory naming the 0.3.x construct
  it exercises (e.g. `map<K,V>`, `implements`, `external-id`).
- **When to enable the feature** is documented as a `# When to enable`
  comment on the `[features]` block in `Cargo.toml` and cross-
  referenced from `docs/design-async-phase-c.md` §"Risks / open
  questions".

### Cross-engine matrix

Same Layer-1 and Layer-2 suites run in Node 22, Deno, Bun, browsers
(Playwright headless: Chromium + Firefox + WebKit), and Cloudflare
Workers via miniflare. Any divergence in microtask ordering shows up
here immediately. Env-gated in CI (`P3_BROWSER=1`, `P3_WORKERS=1`) to
mirror Phase B's cross-browser gate.

### Fuzzing the ring buffer

Random push/pop schedules with random consumer/producer speeds; assert
conservation (`pushed - popped == remaining`) and no deadlock. Runs on
every PR touching `src/marshal.rs`'s stream ring implementation.

### Round-trip test against wasmtime

For each Layer-3 fixture: compile the component, transpile with
wit-js-bindgen, run under Node with our scheduler; separately run the
same component under `wasmtime run --component-model-async` (`wasmtime
46.0.1` per §"Toolchain pins") and compare observed I/O sequences.
Confirms byte-compatibility of our lowering with the reference host.

## Interop with wasmtime

The P3 async ABI is a canonical-ABI-level contract — subtask handles,
waitable sets, event codes, callback codes. A component compiled to
target P3 is byte-identical on the wire regardless of host. Wasmtime 46
runs it via its native fiber scheduler (`crates/wasmtime/src/runtime/component/concurrent.rs`);
wit-js-bindgen runs it via the JS scheduler documented here.

Two constraints Phase C must respect to preserve portability:

1. **Emit only canonical-ABI imports.** The scheduler talks to the guest
   only through P3 canonical intrinsics: `[task-return]`, `[subtask-drop]`,
   `[waitable-set-*]`, `[future-*]`, `[stream-*]`, `[backpressure-*]`,
   etc. If the scheduler ever wants to reach into the guest via a
   non-canonical import, the component is no longer portable to
   wasmtime.
2. **Never mutate the core module.** Phase B's Asyncify transform is
   the exception (opt-in, only affects `--async-imports` sites, never
   emitted for a pure-P3 world). Phase C does no byte-mutation — the
   ABI is complete without any binaryen work.

**Compatibility matrix** (from Report 2, condensed to the parts that
matter for Phase C consumers):

| Aspect | Under wasmtime host | Under jco host | Under wit-js-bindgen (Phase C) |
|---|---|---|---|
| Guest exports (async lift) | Standard | Standard | Standard |
| Guest imports (async lower) | Standard | Standard | Standard |
| `waitable-set.wait/poll` | Direct match | Direct match | Direct match |
| `subtask.drop` before resolved | Traps (spec-correct) | Silently leaks (jco bug) | **Traps** — matches wasmtime |
| `backpressure.inc/dec` overflow | Traps | Wraps silently (jco bug) | **Traps** — matches wasmtime |
| `subtask.cancel` terminal distinction (`CANCELLED_BEFORE_RETURNED` vs `RETURNED`) | Preserved | Preserved | **Preserved** |
| Non-JSPI browser | N/A (host) | Runs in Node without JSPI | **Runs** in Safari, no JSPI required |

The one *correctness* incompatibility Phase C could accidentally emit
is a guest that expects `subtask.cancel` to distinguish
`CANCELLED_BEFORE_RETURNED` from `RETURNED`. Phase C's scheduler preserves the
distinction, matching wasmtime; jsco (browser polyfill) collapses them.
This means components generated by Phase C are portable to wasmtime and
to jco, and are strictly stricter than jsco. Refuse to emit code that
depends on jsco-specific relaxation.

## Risks / open questions

**Spec instability — biggest risk.** WASI 0.3.0 is ratified, but the
Component Model spec repo has no matching tag. The state we target
is "`main` at 2026-06-11". 0.3.1 additions (`map<K,V>`, `implements`,
`external-id`) are non-async. 0.3.x async additions likely
(cancellation integration, stream optimization, zero-copy buffers per
[wasi.dev/roadmap](https://wasi.dev/roadmap)) will land as new
canonical built-ins — pinning to wasmparser 0.254 defers the churn
until we choose to bump. Mitigation: cite the commit hash of
`design/mvp/CanonicalABI.md` and `Concurrency.md` at ratification time
in this doc, and gate any 0.3.x behaviour additions behind a
`component-model-p3-extended` Cargo feature.

**Wasmparser dependency.** No bump required for Phase C. All 26 async
built-ins plus `Async` and `Callback(u32)` canonical options are already
in the pinned 0.254 (`wasmparser-0.254.0/src/readers/component/canonicals.rs`,
verified). Bump only when the spec adds a built-in we need. Report 1's
open tracking issues to watch:
[component-model#571](https://github.com/WebAssembly/component-model/issues/571)
(async test suite upstreaming — adopt when landed) and
[component-model#460](https://github.com/WebAssembly/component-model/issues/460)
(background tasks — if resolved via a new state, the task model needs a
knob).

**Non-JSPI browser story is the JS ecosystem's gap, not just ours.**
jsco requires JSPI; jco's P3 path is JSPI-independent but tested
primarily on Node. Phase C's scheduler is pure JS (`Promise`,
`queueMicrotask`, `AbortController`) and works on Safari today; **Phase C
is the browser-first P3 story nobody else has shipped.** Corollary:
Playwright + WebKit tests in the cross-engine matrix are load-bearing —
they are our proof that this claim holds.

**Fairness across many concurrent stream readers.** No known
implementation gets this right: jco's `WaitableSet.getPendingEvent`
returns first pending in insertion order; jsco's returns whichever
fires first with no fairness. Phase C's `WaitableSet.readyQueue` uses
FIFO by signal time and inherits Set-iteration-order for
same-microtask signals — good enough for the intended concurrent-task
counts but not a hard fairness guarantee. If a workload exposes
starvation, add explicit round-robin at that time. Track as a follow-up.

**Cross-instance cancellation with reentrancy.** Wasmtime has tests
(`cancel_host_future`, `cancel_host_task_does_not_leak`); jco and jsco
have TODOs. Phase C's `subtask.cancel` propagates via `AbortController`;
cross-scope trampolines (§"Emitter changes") propagate through the
same signal by design. Not proven under stress; add to the Layer-3
fixture set.

**`error-context` refcount semantics.** Spec says `error-context.drop`
frees at the last reference. Current `_lowerErrorContext` at
`src/marshal.rs:130` inserts unconditionally. Phase C fixes this;
guaranteed by the round-trip test against wasmtime.

**Startup ordering for `_initialize` when the shim is async.** Phase B's
`_driver.invoke(_startFn)` shape is the vehicle for sync-lowering
acceleration during reactor init. Phase C wraps this in
`_scheduler.callAsyncExport(_startFn, ...)` when the init function is
declared `async`. Both may coexist in one emit for one core instance.
Deferred-start ordering across multiple instances (Option E Gap C)
already tested in current tree; Phase C's addition is one more wrap
layer, snapshot-testable.

## Sequencing

Phase C splits into a PR series with the same tempo as Phase B. Each PR
is snapshot-testable in isolation.

**C1 — waitables split (Option A per §"Migration & compat").** Keep
`_futureTable` / `_streamTable` / `_errCtxTable` and their `_lift*` /
`_lower*` accessors in the unconditional `JS_RUNTIME` string
(`src/marshal.rs:116-156`) — the sync-only snapshot invariant depends
on this. Introduce the new P3 endpoint accessors (`_makeReadableFuture`,
`_makeWritableFuture`, `_makeReadableStream`, `_makeWritableStream`)
in a new gated `JS_P3_WAITABLES` constant, emitted only when
`ctx.async_surface_seen`. Independent of Phase A/B.
- **Expected fixture delta**: 0 sync fixtures re-blessed. 0 async
  fixtures re-blessed (waitable primitives unchanged at this step; new
  accessors emitted but not yet referenced from wrapper code).

**C2 — canonical-option reader.** Extend `read_canon_options`
(`src/emit/transpile.rs:2392-2400`) and `CanonOptions`
(`src/emit/transpile.rs:857-861`) per §"Emitter changes" step 1. Extend
`CanonFunctionWiring` (`src/emit/transpile.rs:844-855`) per step 2. No
downstream consumer yet — proves the wasmparser surface is reachable,
unblocks further work. Adds snapshot-inspect coverage that a P3 wat
surfaces `Async` / `Callback` / `PostReturn` correctly.
- **Expected fixture delta**: 0 fixtures re-blessed. Verified 2026-08-17
  by grep audit — no current fixture (including reactor / start-shim
  fixtures 60-72) uses `PostReturn` at a canon-lift/lower site the
  reader currently drops. If the audit surfaces a false negative during
  implementation, add that fixture's re-bless to C2's PR description.

**C3 — scheduler skeleton.** New `JS_P3_SCHEDULER` constant in
`src/marshal.rs` after L156. Static JS only; no emit-side wiring yet.
The constant is appended to `out` only when `ctx.async_surface_seen`.
Layer-1 unit tests only. Independent of Phase A/B.
- **Expected fixture delta**: 0 sync fixtures. 0 async fixtures
  (constant not yet referenced from wrapper code). Snapshot delta
  appears only when C5a wires the scheduler in.

**C4 — waitable table migration.** Switch `_futureTable` /
`_streamTable` semantics from opaque Promise / AsyncIterable to
scheduler-owned endpoints per §"future<T> and stream<T>". Re-bless
40-44 in an intermediate state that swaps table contents but keeps the
wrapper shape — one shape-diff per fixture, easy to review.
- **Expected fixture delta**: 5 async fixtures re-blessed (`40-future-
  scalar`, `41-stream-bytes`, `42-stream-record`, `43-async-cancel`,
  `44-error-context`). ~15-30 lines of `.mjs` diff per fixture — table-
  store change visible in the emitted body; wrapper shape unchanged.
  `.d.ts` byte-content unchanged for all five (verified against current
  `w.d.ts` files).
- **Pre-release cut**: `0.1.0-p3.1` off the tip of C4.

**C5a — async-lift emit (consumer/implementer).** Wire the async
branch at `src/emit/js.rs:577-826`. Emit the `// p3: async surface
detected` header per §"CLI surface — Emitter header comment". Add the
single-return-array unwrap step for TS-compat per §"Migration & compat
— .d.ts verification". Add `$scheduler.drain()` observation method
emission per §"Migration & compat — Public-behaviour break".
- **Expected fixture delta**: same 5 async fixtures re-blessed. ~40-80
  lines of `.mjs` diff per fixture — final async export shape. `.d.ts`
  unchanged for scalar returns thanks to the unwrap; verified against
  `40-future-scalar/w.d.ts:4` and `43-async-cancel/w.d.ts:7`.

**C5b — async-lower emit (consumer/implementer).** Symmetric to C5a
for import wrappers. Re-bless 40-44 (final async import shape).
- **Expected fixture delta**: same 5 async fixtures re-blessed.
  ~30-60 lines of `.mjs` diff per fixture (import wrappers are smaller
  than exports). `.d.ts` unchanged.
- **Pre-release cut**: `0.1.0-p3.2` off the tip of C5b.

**Cumulative across C1-C5b**: the same 5 async fixtures re-blessed
3 times (C4, C5a, C5b). **0** sync-only fixtures re-blessed at any
point in the C-series. This is the "sync-only worlds: no output
change" invariant, testable at every step by running the whole
`snapshots.rs` suite without `BLESS`.

**C6 — transpile-role scheduler map.** Per-instance `_schedulers[i]`
map at `src/emit/transpile.rs:3271-3554` per §"Emitter changes" step 5.
Cross-scope trampoline extension for `Future` / `Stream` prim types.
Requires driver_ci from the shared work with Phase B — if Phase B has
not yet computed it, land the extraction here.

**C7 — CLI + doc rewrite.** `--async-abi={auto|p3|none}` flag. Rewrite
`docs/design.md` §"Async surface" to separate `async func` (Phase C)
from `--async-imports` (Phase A/B). Rename artifacts in Phase B docs
per §"Interaction with Phase A + B".

**C8 — Layer-3 fixtures + round-trip.** Rust wit-bindgen P3 target
fixtures. `tests/p3.rs` harness. Round-trip tests against wasmtime 46.

**Dependencies:**

- C1 independent (can land any time).
- C2 independent (can land any time).
- C3 depends on C1 (uses the `_make{Readable,Writable}{Future,Stream}` accessors from `JS_P3_WAITABLES`).
- C4 depends on C1 + C3.
- C5a, C5b depend on C2 + C3 + C4.
- C6 depends on C5a + C5b.
- C7 can land alongside C6 or after.
- C8 depends on the whole stack.

**Phase C ships without Phase B.** Confirmed. C's paths never invoke
Asyncify. A user with a P3-only WIT on a non-JSPI host runs the
scheduler cleanly. Phase B is only needed if the same user *also* has
`--async-imports`-matched sync-declared imports and wants to fall back
off JSPI. Phase C ships independently and Phase B remains an optional
add-on for the impedance-mismatch users.

**Phase C ships without Phase A.** Also confirmed. A pure-P3 user with
no sync-declared/async-impl imports doesn't need JSPI at all. Phase A
stays for the impedance-mismatch case.

**Coordination points if all three phases land in overlap:**

- The `driver_ci` reverse-lookup extension to `Wiring` (Phase B design
  L544-L550) is the *same* datum C6 needs. Do it once.
- The `AsyncFallback` enum on `EmitOptions` (Phase B) and the
  `--async-abi` flag (C7) both live on the same options struct.
  Coordinate PR merge order to avoid struct-literal churn — land C7
  behind the same series that adds `AsyncFallback`.
- The `_SUSPENSION_BACKENDS` → `_SYNC_LOWER_BACKENDS` narrative rename
  (docs only) lands in whichever PR the Phase B docs are next touched.
