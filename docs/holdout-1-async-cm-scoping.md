# Holdout 1 — Async / Stream / Future / Error-Context / Waitables / Threads

**Status:** **Resolved** 2026-08-04. The M12a-e arc this doc scoped
landed in full (see §7); the four async-family bits it targeted
(`Feature::ErrorContext`, `Feature::Future`, `Feature::Stream`,
`Feature::Async`) are retired from the eager refuse-set at
[`crates/wasmcm-runtime/src/lib.rs:2419-2429`](../crates/wasmcm-runtime/src/lib.rs).
The remaining `Feature::Threads` / `Feature::SharedThreads` bits are
deferred to `docs/m12f-m12g-threads-scoping.md`; the residual
`Feature::Values` / `Feature::MapType` / `Feature::FixedLengthList`
bits are IR-shape gaps outside this arc. All five §6 open questions
have accepted answers — see §7.
**Scope:** describes the sub-milestone arc that turns the blanket
`Feature::Async|Stream|Future|ErrorContext|Threads|SharedThreads` refusal
in `wasmcm-runtime` into per-family executable coverage.
**Cross-refs:** ADR-008 (runtime-guest WIT canonical export),
ADR-011 (native-CM pass-through embedders), ADR-015 (reentrancy
invariants — the cross-instance-nesting guard the async surface
composes with), M6-resources (the handle-table pattern this arc
extends), `hosts/js-cm-decoder` (0086503 — wire-format decode of every
canon in this arc already lands there),
`docs/m12e-scheduler-design.md` (the scheduler landing that closed
M12e), `docs/m12c-call-export-async-lift.md` §15.7 (task-ID space
resolution), `docs/m12f-m12g-threads-scoping.md` (the "why the last
two bits stay refused" record).

---

## 1. Current state

### 1.1 The bail-point

`crates/wasmcm-runtime/src/lib.rs:1002-1016` iterates a fixed list of
[`wasmcm_ir::Feature`] discriminants and returns
`RuntimeError::Unsupported(feature_label)` on the first bit the parsed
[`FeatureSet`] has set:

```
Feature::Async | Stream | Future | ErrorContext |
Threads | SharedThreads | Values | MapType | FixedLengthList
```

That check is a `component`-scope refusal — it never inspects whether
the deferred canons are actually reached by any call the caller makes.
`wit-bindgen 0.36+` sets `Feature::Async` on the whole component the
moment the WIT declares one `async func` or one `stream<T>` /
`future<T>` type, so the refusal fires on components whose immediate
export never touches async machinery. That is the "blanket refusal"
this holdout is about.

A second, narrower refusal lives at `lib.rs:2740-2754` inside
`resolve_canon_opts`, guarding the `opts.async_ / opts.callback /
opts.always_task_return` bits on each individual `Canon::Lift` /
`Canon::Lower`. That check must relax in lockstep with the family-
level check for the equivalent sub-milestone.

### 1.2 What the diagnostic path already knows

`synthesize_canon_lower_func` at `lib.rs:2272` now returns a per-canon-
kind detail message (2e30728) — including a dedicated
`Canon::Deferred(kind, feature)` arm at `lib.rs:2313-2319`. So when a
guest's core module *does* name a deferred canon as a core-func import
(the wit-bindgen 0.36 trampoline pattern), the runtime already surfaces
the ordinal + kind + feature. The refusal is diagnosed cleanly, just
not dispatched.

### 1.3 What decoded but is not executable

Per `crates/wasmcm-ir/src/canon.rs:112-212`, `DeferredCanonKind`
enumerates 34 opcodes across six families (Async / Stream / Future /
Error-Context / Waitables / Threads / SharedThreads). The parser
(`crates/wasmcm-parser/src/canon.rs`) sets both the per-canon `feature`
tag and the component-level `FeatureSet` bit for every one. The JS
decoder (`hosts/js-cm-decoder/src/decoder.mjs:460-720`) covers every
same-numbered discriminant with the same feature label. The **wire is
understood; the execution wiring is missing**.

### 1.4 What M4-carryover did land (recap for framing)

The five gaps closed in the M4-carryover pass all sat *inside* the
five executable canons (`Lift`, `Lower`, `Resource*`) — synthesising
`HostCallback`-backed trampolines for canon-lower targets, wiring
`resolve_component_arg_source` to accept `Origin::Canon` args, etc.
None of them touched the deferred families. `HostCallback` /
`HostFuncCallback` is the trampoline shape that async canons will
have to extend, not reuse verbatim — see §3.

---

## 2. Per-family enumeration

Each row is a landable slice; the "Where it lives" column names the
existing crate or the new one to add.

| Family | Canon ops (from `DeferredCanonKind`) | Runtime machinery required | Where it lives | Composes with existing trampoline? |
|---|---|---|---|---|
| **Error-Context** (📝) | `error-context.new`, `error-context.debug-message`, `error-context.drop` | One host-side handle table `HandleTable<Arc<str>>` keyed per RuntimeInstance. `new` lifts a `string` (existing marshal path) into a fresh handle; `debug-message` lowers `Arc<str>` back into guest memory (existing marshal path in reverse); `drop` frees the slot. **No scheduler, no fibers, no waitables.** Shape is exactly M6's `ResourceTable` with a `String` payload. | New `wasmcm-error-context` crate mirroring `wasmcm-resources`, plus three new canon arms in `synthesize_canon_lower_func`. | **Yes** — same trampoline as `Canon::ResourceNew/Drop/Rep`, no new async ABI needed. |
| **Futures** (🔀 - subset) | `future.new`, `future.read`, `future.write`, `future.drop-readable`, `future.drop-writable`, `future.cancel-read`, `future.cancel-write` | Handle table of `Future<T>` slots; each slot is a state machine `{ Pending, Ready(ComponentValue), Cancelled }`. `read` on a Ready slot returns immediately; `read` on Pending must either **(a)** trap in single-task mode or **(b)** yield to a scheduler. **Sub-milestone tier A** (single-task): only the resolve-then-read pattern works, which is exactly what a synchronous guest's task-return-via-future looks like. Cancel is a state transition, not a scheduler primitive. | New `wasmcm-futures` crate; a `future` value-type arm in `wasmcm-canonical` (already IR-representable via `ValType::Future` — check the parser but no new IR shape needed). | **Yes for tier A** — the read is a synchronous host call that returns the buffered value. Tier B needs a scheduler (see Waitables). |
| **Streams** (🔀 - subset) | `stream.new`, `stream.read`, `stream.write`, `stream.drop-readable`, `stream.drop-writable`, `stream.cancel-read`, `stream.cancel-write` | Handle table of `Stream<T>` slots each holding a bounded `VecDeque<T>` + writable-side-open bit. `write` appends, `read` drains up to caller's buffer length. **Sub-milestone tier A** (bounded, no-block): reads return whatever's buffered (may be 0); writes fail when the ring is full. This covers the "prewritten sync stream" pattern but not real async streams. | New `wasmcm-streams` crate; per-element marshal reuses `plan.rs` list-copy machinery. | **Partial** — read/write return-shape (`{ count, status }` bit-packed per Canon.md §Streams) is not a bare scalar, so `mint_host_callback_handle` needs to grow a status-word arm. Not a full new trampoline; a widening. |
| **Async task / backpressure / context / subtask** (🔀) | `task.return`, `task.cancel`, `backpressure.inc`, `backpressure.dec`, `backpressure.set` (legacy), `context.get`, `context.set`, `subtask.cancel`, `subtask.drop` | Per-instance `TaskState { backpressure: u32, context: [u32; N], current_task: Option<TaskId> }`. `task.return` is a stateful callback that stashes the return value where the outer `call_export` fetches it (replaces the ordinary flat-result path when the lift has `always_task_return`). `backpressure.{inc,dec}` mutate a counter the host consults before enqueuing new work. `context.{get,set}` are per-slot `u32` TLS-shaped reads/writes. **Subtask machinery only becomes real** once Waitables land — until then `subtask.drop` on a nonexistent id is a bind-time refusal. | New `wasmcm-async-task` crate; `RuntimeInstance` grows a `task_state: TaskState` field. `resolve_canon_opts` grows an `if opts.async_ { ...install task-return channel }` arm. | **Partial** — `task.return` needs a *distinct* trampoline shape (no return value on the wasm side, callback captures the value into `RuntimeInstance`). Others reuse the scalar trampoline. |
| **Waitables** (🔀 - full async) | `waitable-set.new`, `waitable-set.wait`, `waitable-set.poll`, `waitable-set.drop`, `waitable.join` | Full **polling scheduler**: `WaitableSet` = `Vec<WaitableId>`, each `WaitableId` refs a stream/future/subtask. `wait` blocks until any child is Ready; `poll` returns Ready-or-None without blocking. Requires **fibers or CPS-style re-entry** so a guest can call `wait` mid-execution — the host-callback returns, letting the runtime resume a different task, then re-enters the original task when its wait wakes. | New `wasmcm-scheduler` crate; needs a fiber engine (`corosensei` or a hand-rolled trampoline over the core engine's `call`) — the *first* place the runtime needs cooperative re-entry into a guest core module. | **No** — this is the new async trampoline. Existing `HostFuncCallback` returns to the caller; a wait-emitting callback needs to un-wind the guest fiber and re-enter later. |
| **Threads** (🧵) | `thread.index`, `thread.new-indirect`, `thread.resume-later`, `thread.suspend[-then-resume/promote]`, `thread.yield[-then-resume/promote]` | Cooperative-thread scheduler + per-thread stack. Composes with Waitables (same fiber engine) but adds preemption points. `thread.new-indirect` needs a core-table-driven func-ref call. | New `wasmcm-threads` crate atop `wasmcm-scheduler`. | **No** — needs the scheduler + one preemption point per yield-flavoured op. |
| **SharedThreads** (🧵②) | `thread.spawn-ref`, `thread.spawn-indirect`, `thread.available-parallelism` | Real OS threads (or worker-per-thread on Workers). Distinct memory model; needs shared-nothing→shared-linear-memory core-module opt-in check. | Separate future milestone; not part of this arc. | **No** — orthogonal engine work. |

**Async canon-opts (`opts.async_ / opts.callback / opts.always_task_return`)** at `lib.rs:2740-2754` are not a separate family — they gate whether *this lift/lower* runs on the async ABI. The unlock ordering:

1. `opts.async_ = true` requires the M12c async-task tier (task.return dispatch).
2. `opts.callback = Some(_)` requires the M12e scheduler (the callback is where the wake-up re-enters).
3. `opts.always_task_return = true` requires M12c (return channels through TaskState).

Each is a targeted `if` relaxation once the corresponding sub-milestone lands.

---

## 3. Sub-milestone plan

Each `M12<letter>` is independently landable — earlier letters do not
require later ones. They unlock progressively more of the async-CM
surface, and each one either narrows or fully retires one of the
bits in the eager check at `lib.rs:1013`.

### M12a — Error-Context only

- **Unlocks:** components that use `error-context` but nothing else deferred (`error_ctx = true, async_ = false, stream = false, future = false, threads = false`).
- **What lands:** `wasmcm-error-context` crate; three new arms in `synthesize_canon_lower_func`; retire `Feature::ErrorContext` from the eager check; string-based debug-message lift/lower reuses M4 marshal.
- **What stays refused:** every other feature bit; `opts.async_` / `opts.callback`.
- **Estimated LOC:** 300–500 (mostly a copy-shape of `wasmcm-resources` M6 with a string payload). One design ADR + one milestone doc.
- **Test surface:** two fixture components — one round-trips `error-context.new(msg) → debug-message → assert` in-guest; one crosses a component boundary.

### M12b — Futures (tier A, resolve-then-read)

- **Unlocks:** `future<T>` in signatures where the writer is a host-side callback that fills the slot *before* returning to the guest, and the guest then reads. This is the async-ABI shape a sync guest uses to model "an async return value" — the whole `wit-bindgen 0.60 stream-returns` recipe from `wasi-rs/docs/wit-bindgen-stream-returns.md` collapses into this pattern for `future`-returning imports.
- **What lands:** `wasmcm-futures` crate; `future.new/read/write/drop-*/cancel-*` canon arms; a `Future` value arm in `wasmcm-canonical` (or reuse `Own(FutureHandle)`); refuse `read` on `Pending` at runtime (trap, not tier-A scope).
- **What stays refused:** stream / async-task / waitables; `read` on a pending future.
- **Estimated LOC:** 600–900. One ADR ("futures without a scheduler — the resolve-then-read invariant").
- **Test surface:** `future.new → host writes → guest reads → drop` in-instance; cross-component transfer of a resolved future; a negative test that `read` on Pending traps clean.

### M12c — Async-task minimal (task.return, backpressure, context)

- **Unlocks:** the `opts.always_task_return = true` lift shape without needing streams or waitables — this is what `wit-bindgen` emits for `async func () -> T` when the return channels through `task.return` even if the body itself is synchronous host-side. Backpressure counters and context slots come for free (they are pure state).
- **What lands:** `wasmcm-async-task` crate; `TaskState` field on `RuntimeInstance`; a distinct trampoline flavour for `task.return` (captures the arg into `TaskState.pending_return`); `context.{get,set}` scalar bridges; `backpressure.{inc,dec}` counter bumps; relax `resolve_canon_opts` for `always_task_return` **and** `opts.async_` when the lift is otherwise same-task synchronous.
- **What stays refused:** subtasks, waitables, streams, callback opt.
- **Estimated LOC:** 700–1100. One ADR ("single-task async lifts — no scheduler, task.return channels through instance state").
- **Test surface:** an `async func` guest export whose body runs synchronously and calls `task.return` before returning; a `context.{get,set}` round-trip; backpressure counter reflected in a host-visible getter.

### M12d — Streams (tier A, bounded buffered)

- **Unlocks:** `stream<T>` in signatures where the producer writes and drops-writable before the consumer reads, or vice versa. Real interleaved reader/writer requires the scheduler; buffered-then-drained does not.
- **What lands:** `wasmcm-streams` crate; per-element marshal loop reuses `wasmcm-adapter-gen` R4.2 `list<T>` bulk-copy plan; a `{count, status}` bit-packed status word in the trampoline result (widens `mint_host_callback_handle`).
- **What stays refused:** waitables (so `stream.read` on empty-not-closed still traps in tier A).
- **Estimated LOC:** 700–1100.
- **Test surface:** producer-then-consumer round-trip for `u32`, `u8` (bytes), and `string`; drop-writable-then-read-to-empty.

### M12e — Waitables + polling scheduler

- **Unlocks:** the full async surface — `waitable-set.{new,wait,poll,drop}`, `waitable.join`, real subtask concurrency, `opts.callback = Some(_)` on lifts, interleaved stream reads/writes, futures resolved by concurrent subtasks. Retires the last `Feature::Async` / `Feature::Stream` / `Feature::Future` bit in the eager check.
- **What lands:** `wasmcm-scheduler` crate; fiber engine (`corosensei` on native, a CPS-shaped trampoline on wasm32 targets — the runtime-guest can't have fibers, so the scheduler needs a wasm32-friendly fallback that trades throughput for portability); a new async trampoline flavour that can un-wind a guest fiber and re-enter later; subtask handle table.
- **Estimated LOC:** 1500–2500. Two ADRs — one for the fiber engine choice, one for the wait/poll re-entry protocol.
- **Test surface:** two subtasks + `waitable-set.wait` on both; a stream where reader and writer are separate subtasks; a callback-flavoured lift.

### M12f — Threads (deferred, notional)

- Out-of-scope for this arc's initial landing. Requires the M12e scheduler + preemption points. `Feature::Threads` stays refused until M13.

### M12g — SharedThreads (deferred, notional)

- Separate engine milestone. Not in this arc.

---

## 4. Recommended order + why

**Recommended first: M12a (Error-Context).** Smallest crate, smallest
review surface, retires a real feature-bit in the eager check, and
proves the "widen the deferred-canon dispatch table" mechanic without
any scheduler prereq. It also documents the pattern the other five
follow (new crate, new canon arms, new eager-check row retired). Any
component that only tripped on `error-context` (a growing share as
`wasi:http` and `wasi:sockets` P3 emitters use it) instantly runs.

**Second: M12b (Futures, tier A).** Cheapest of the async-family
proper. The resolve-then-read invariant is a big scope cut that most
sync guests hit — this is where the win-per-LOC is highest. Landing it
also proves the value-arm-plus-handle-table extension of the M4 canonical
crate that streams (M12d) will reuse.

**Third: M12c (Async-task minimal).** Unlocks `async func` signatures
that are actually synchronous under the hood — a large share of what
wit-bindgen 0.36+ emits. Also lets us relax `opts.async_ /
opts.always_task_return` for the same-task case without any scheduler.

**Fourth: M12d (Streams, tier A).** Reuses M12b's handle-table shape
and M4's list-copy machinery; the new work is the `{count, status}`
result-word widening.

**Fifth: M12e (Waitables + scheduler).** The big one — a fiber engine
plus the async trampoline. Deliberately last because everything
before it lands *incrementally useful* subsets without the fiber
dependency.

M12f / M12g stay notional. Threads are the natural M13 arc.

Rough total for M12a-e: **~4000–6100 LOC** across five landings, one
ADR each (with M12e getting two).

---

## 5. Rejected shortcuts

- **"Just keep the blanket refusal — async is somebody else's problem."** This is what today does, and it degrades over time — every wit-bindgen release lights up `Feature::Async` on more components regardless of whether their immediate calls need async. The refusal already covers most WASI P3 tools output; leaving it in place makes M11's portable runtime unusable for the very components ADR-008 was scoped to run.
- **"Strip deferred canons at load time."** Corrupts the wire — the component's core modules import trampolines for the canons that were stripped; validation fails. Also loses information: a downstream tool that wants to re-encode can't.
- **"Route async components through the wasmtime component API instead."** That's ADR-011's native-CM pass-through — legitimate on hosts that have wasmtime available, but wasmcm-runtime's whole point (per ADR-001) is to run on hosts that don't (browsers, Workers, WAMR, MCU). The portable path *must* implement async natively.
- **"Polyfill async via JS Suspending / JSPI."** Works on browsers only. `wasmcm-runtime` compiles `no_std` on wasm32 (M11 blob-shrink pass confirms), so a JS-side polyfill can be a host-specific edge (`hosts/js-cm-decoder` companion), not the portable runtime's answer.
- **"One big M12 landing that does the whole family at once."** Would gate every async-adjacent component on the fiber engine + scheduler landing; the M12a-e split lets error-context, futures, sync-async-lifts, and buffered streams all ship before the scheduler debate is settled.
- **"Skip futures, jump straight to streams."** Streams' result-word shape is a superset of what futures need — but the future handle table is smaller and independently useful (task-return-as-future). Landing futures first is strictly cheaper.

---

## 6. Open questions (resolved in each sub-milestone's own ADR / doc)

Original wording preserved; each question now carries its landed
resolution + code / doc pointer. Full arc closure recorded in §7.

- **Handle-table scope for error-context / future / stream.** Per-instance (like M6 resources) or per-runtime? M6's per-instance decision handled cross-component transfer via re-mint; we should mirror.
  - **Resolved:** per-instance, mirroring M6. The four handle tables
    ([`ErrorContextTable`], [`FutureTable`], [`StreamTable`],
    [`WaitableSetTable`]) live on `CanonResourceRegistry` alongside
    the resource tables and are constructed fresh per
    `RuntimeInstance` at
    [`lib.rs:2535-2538`](../crates/wasmcm-runtime/src/lib.rs).
    Nested "pure projection" shim-instances share the outer's
    registry via the same M6 parent-share mechanism at
    [`lib.rs:2509-2530`](../crates/wasmcm-runtime/src/lib.rs)
    (commit `55ac6fc`, pinned by `wall12_nested_shim_registry_sharing`),
    so a wit-bindgen 0.60 outer/nested split observes one shared
    table set — exactly the M6 re-mint story generalised. Task
    state is the deliberate exception (§Task ID space below).
- **Fiber engine choice for M12e.** `corosensei` on native; unclear whether a CPS-transform in the runtime itself, a nested-instance re-entry, or an engine-side coroutine primitive is the right wasm32-target answer. Punt to M12e's own ADR.
  - **Resolved:** [`corosensei` 0.2](../crates/wasmcm-runtime/Cargo.toml)
    behind the `scheduler-fiber` cargo feature, on for native /
    default-off for the `wasmcm-runtime-guest` wasm32 blob. Options
    B (CPS transform), C (host-side `.await`), and D (nested-instance
    re-entry) were rejected in
    [`docs/m12e-scheduler-design.md`](m12e-scheduler-design.md) §3.
    Landing: M12e-beta.1 (`00cc194`) built the scheduler; M12e-beta.2
    (`dc4b340`) added the `unwind` feature so drop-with-parked-fiber
    force-unwinds cleanly. Runtime-guest wasm32 keeps M12e-alpha's
    trapping `waitable-set.wait` (see next question).
- **`stream<T>` element-type coverage.** M12d tier A covers scalar `T` and `string` via list-copy plan reuse. Aggregate `T` may need to wait for M12d's own follow-up.
  - **Resolved:** payload type is fully general — `StreamSlot::buffer`
    is a `VecDeque<ComponentValue>` at
    [`lib.rs:11748-11758`](../crates/wasmcm-runtime/src/lib.rs), and
    aggregate marshalling into / out of that buffer rides the same
    `Canon::Stream*` memory-mode path as scalars (see
    `feat(runtime): stream<T> memory-mode lift + JS-side stream.read`
    `b198e35`, follow-up `2bb895d`). No aggregate-only follow-up
    landed separately — the tier-A `ComponentValue` slot subsumed
    it.
- **Task ID space.** Global `u64` counter vs per-instance recycled — likely per-instance recycled to match M6 resource-table shape, but this is a task-state ADR.
  - **Resolved:** monotonic `u32` **per-runtime** (not per-instance —
    the doc's presumption was wrong), Arc-shared into every
    `RuntimeInstance` the runtime produces via
    [`SharedAsyncTaskTable`](../crates/wasmcm-runtime/src/lib.rs)
    at `lib.rs:351,2147,12458-12465`. Rationale is
    [`docs/m12c-call-export-async-lift.md`](m12c-call-export-async-lift.md) §15.7 —
    Option A picked over B (registry-share detection) and C
    (`Weak<Mutex<..>>` back-pointer) because a wit-bindgen 0.60
    composed guest lets an outer-owned `task.return` trampoline
    write into an async table the nested-projection `call_export`
    caller then reads from; a per-instance recycled counter can't
    see across that split. Single-task-per-runtime is the M12c
    invariant so contention is a non-issue. `IMPLICIT_TASK_ID = 0`
    is reserved for direct host `context_get/set` traffic that
    never brackets a task.
- **Interaction with the wasmcm-runtime-guest wasm32 build.** M12e's fiber engine cannot ship in the guest blob (no stack switching on wasm32-unknown-unknown); tier A + M12c cover the guest-in-host path. This bounds what `wasmcm_runtime_guest.wasm` can execute vs what a native embedder can.
  - **Resolved:** `scheduler-fiber` is `default-features = false` at
    the workspace level so the `wasmcm-runtime-guest` wasm32 build
    does not pull corosensei (which throws `Unsupported target` on
    `wasm32-unknown-unknown`). The four fiber-only trampolines
    (`waitable-set.wait`, `task.cancel`, `subtask.cancel`,
    `subtask.drop`) fall back to the M12e-alpha trap at invocation
    time with the scheduler-pointer diagnostic when no scheduler is
    on the stack — see
    [`docs/m12e-scheduler-design.md`](m12e-scheduler-design.md) §7
    ("Feature::Async gating unchanged from M12c retirement") and the
    matching comment at
    [`lib.rs:2430-2443`](../crates/wasmcm-runtime/src/lib.rs).
    Endive drives the wasm32 blob and therefore keeps the same trap
    behaviour (recorded in
    [`docs/m12e-scheduler-design.md`](m12e-scheduler-design.md) §8.a
    "Endive verification"). Elena-wasm's
    `packages/sdk/src/instantiate.ts` `LiveInstance.serialize`
    queues concurrent `callExport`s behind a single promise chain
    so the guard doesn't fire under React StrictMode's double-invoke
    (see the class doc-comment at lines 63-71); no wasm-cm change
    required for that consumer.

---

## 7. Resolution — landed arc

M12a-e landed in the recommended order (§4) with the following
commits. Every four-bit refusal this doc targeted
(`Feature::ErrorContext`, `Feature::Future`, `Feature::Stream`,
`Feature::Async`) is now retired from the eager refuse-set; the
narrow per-op traps at trampoline invoke absorb the deferred cases.

| Sub-milestone | Commit | Landed shape |
|---|---|---|
| M12a — Error-Context | `6269c76` | Executable `Canon::ErrorContext{New,DebugMessage,Drop}` arms; per-instance `ErrorContextTable` on `CanonResourceRegistry`. Retired `Feature::ErrorContext`. |
| M12b — Futures tier A | `e0e99b4` | Executable `Canon::Future*` arms; per-instance `FutureTable`; `read` on `Pending` traps clean. Retired `Feature::Future`. |
| M12c — Async-task minimal | `71c15d9` + `77806a4` + `436ef14` + `a421e30` + `cf5080a` + `ab74c1d` | `AsyncTaskTable` (backpressure + tier-B task-id-keyed context + `task.return` capture + memory-mode via `HostCallbackMemory`); `call_export_async_core` top-level driver; per-runtime `SharedAsyncTaskTable` (§15.7 option A). Retired `Feature::Async`. |
| M12d — Streams tier A | `2530612` + `436ef14` + `b198e35` + `2bb895d` | Executable `Canon::Stream*` arms; per-instance `StreamTable` with bounded ring buffer + `{count, status}` result-word widening; general `ComponentValue` payload (any element type). Retired `Feature::Stream`. |
| M12e-alpha — Waitables state-only | `0d4a9eb` | `WaitableSetTable`; executable `waitable-set.{new,poll,drop}` + `waitable.join`; trapping `waitable-set.wait` + `task.cancel` + `subtask.{cancel,drop}` with the "needs M12e-beta scheduler" diagnostic. |
| M12e-alpha — callback decode + wake queue | `06dffb4` | Per-instance wake queue + `EXIT/YIELD/WAIT/POLL` callback-return decode in `call_export_async_core`. |
| M12e-beta.1 — Fiber engine + suspending wait | `00cc194` | `corosensei` behind `scheduler-fiber`; `AsyncScheduler` with per-task `DefaultStack`; `sched::` free functions; `waitable-set.wait` suspends in-fiber; `spawn_with_callback`. |
| M12e-beta.2 — Wake-side subscription + cancellation | `dc4b340` | `WaitableSetTable::joined_index` auto-wakes on future/stream state changes; `AsyncScheduler::cancel` + `sched::cancel_task/cancel_current` + `TaskResume::Cancelled` + executable in-fiber `task.cancel`/`subtask.cancel`; `AsyncScheduler::new_pooled`; TLS `CURRENT_YIELDER` correctness fix. |
| M12e-beta.3 — Auto callback on canon lower | `8c811a1` | `HostFuncCallbackAsync` + `HostEngine::create_host_func_async`; `Canon::Lower` with `opts.callback = Some(_)` fires the resolved callback via `engine.call` before returning the async import's result. |

Retired feature bits (§1.1 blanket-refusal list, listed here in
retirement order): `ErrorContext → Future → Async → Stream`. The
current refuse-set at
[`crates/wasmcm-runtime/src/lib.rs:2419-2429`](../crates/wasmcm-runtime/src/lib.rs)
is exactly `{Threads, SharedThreads, Values, MapType, FixedLengthList}` —
the first two split off into
[`docs/m12f-m12g-threads-scoping.md`](m12f-m12g-threads-scoping.md)
(recommend keep refused indefinitely); the last three are IR-shape
gaps outside this arc.

### 7.1 Non-scope carryovers

Two follow-ups noted in the M12e-beta docs are deferred to future
milestones and are **not** open questions of this scoping doc:

- **`task.yield` canon** — wasmparser 0.254 doesn't surface the
  opcode as a distinct variant (only `ThreadYield`, which belongs
  to the threads feature); `sched::yield_now` is reachable from
  Rust host code. Beta.3 / a wasmparser uplift plumbs it in. Doc:
  [`docs/m12e-scheduler-design.md`](m12e-scheduler-design.md) §8.a.
- **Full subtask handle table** — beta.2's `subtask.cancel` maps 1:1
  to the scheduler `TaskId`. A kind-tagged subtask table (survives
  scheduler shutdown / restart) is a wasip3 uplift. Doc:
  [`docs/m12e-scheduler-design.md`](m12e-scheduler-design.md) §8.a.

Neither blocks the arc's closure; both are recorded there rather
than here so a reader chasing "what does M12e still owe" finds
one authoritative list.

### 7.2 Integration receipts

- `wit-js-bindgen` — the browser scaffold (`examples/wasmos-browser`)
  drives M12c async lifts (`async func mount(...)`) end-to-end
  through the runtime-guest wasm32 build; the trace ring
  (`wasmcm_trace_dump`) landed alongside the M12c/M12e-alpha
  callback-decode work to diagnose JSPI-driven suspend/resume
  behaviour. §15.9 of
  [`docs/m12c-call-export-async-lift.md`](m12c-call-export-async-lift.md)
  records the outstanding browser-only investigation; the runtime
  side is complete.
- `elena-wasm` — `packages/sdk/src/instantiate.ts::LiveInstance`
  serialises concurrent `callExport` calls behind a single promise
  chain (see class doc-comment lines 63-71) so ADR-015's
  cross-instance-nesting guard doesn't fire under React
  StrictMode's double-invoke. No wasm-cm-side change required —
  the guard behaves as documented; the SDK adapts.
