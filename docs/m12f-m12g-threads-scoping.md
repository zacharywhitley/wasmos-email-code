# M12f / M12g — Threads and Shared-Everything Threads scoping

**Status:** design-only scoping doc; no runtime code changes.
**Scope:** what it would take to unlock `Feature::Threads` (M12f) and
`Feature::SharedThreads` (M12g) — the last two eager-refuse bits in
`crates/wasmcm-runtime/src/lib.rs:1060-1070` after M12a-e retired the
async / stream / future / error-context family. **Recommendation
(§4):** keep both refused indefinitely; direct guests that need
threading to language-native runtimes over a sync surface, and treat
this doc as the load-bearing "why we said no" record.
**Cross-refs:** `docs/holdout-1-async-cm-scoping.md` (M12f/g listed
notional there); `docs/m12e-scheduler-design.md` (the fiber engine
this arc would sit atop of); ADR-001 (portability), ADR-002 (core
engine SPI), ADR-008 (runtime-guest wasm32 constraints).

---

## 1. Current state

### 1.1 The bail-point

Post-M12e-alpha the eager refuse-set at
`crates/wasmcm-runtime/src/lib.rs:1060-1070` is down to five bits:

```
Feature::Threads | SharedThreads | Values | MapType | FixedLengthList
```

Threads / SharedThreads are the only two of those five that gate on
*runtime machinery* rather than IR-shape work — the other three are
representation gaps in `wasmcm-ir` / marshaling. This doc is scoped
only to the runtime side of Threads.

The refusal is the same shape as every other family: `feature_label`
at `lib.rs:10279-10295` produces a diagnostic string; the check at
`lib.rs:1067` returns `RuntimeError::Unsupported` on the first bit
the parsed `FeatureSet` has set. The wire is decoded — see the 12
executable arms in
`crates/wasmcm-parser/src/canon.rs:471-512` — but no trampoline is
synthesised, so any component whose core module *imports* a thread
canon as a core-func still surfaces the generic
`Canon::Deferred(kind=ThreadXxx, feature=Threads)` message from
`synthesize_canon_lower_func`'s Deferred arm at `lib.rs:2566-2572`.

### 1.2 What is already decoded but not executable

`DeferredCanonKind` at `crates/wasmcm-ir/src/canon.rs:478-504`
enumerates twelve canon opcodes across the two families:

**Threads (`Feature::Threads`) — 9 ops:** `thread.index`,
`thread.new-indirect`, `thread.resume-later`, `thread.suspend`,
`thread.yield`, `thread.suspend-then-resume`,
`thread.suspend-then-promote`, `thread.yield-then-resume`,
`thread.yield-then-promote`.

**Shared-everything threads (`Feature::SharedThreads`) — 3 ops:**
`thread.spawn-ref`, `thread.spawn-indirect`,
`thread.available-parallelism`.

The parser (`crates/wasmcm-parser/src/canon.rs:471-512`) tags the
per-canon feature bit; the JS decoder (per the scoping doc) covers
each discriminant. `wasmparser` gates several of the newer
`-then-resume` / `-then-promote` arms behind the `wp-le-252`
bisection flag — so on the pre-0.253 wasmparser the deferred set
shrinks, but the eager refusal covers both cases identically.

### 1.3 Who would actually import these?

**Threads family.** Cooperative-thread canons emitted only when the
guest toolchain both (a) targets the component-model threads
proposal and (b) chooses to expose scheduling knobs at the CM
boundary rather than internalise them in a language runtime. As of
2026-07-26 the only production emitter of `thread.*` canons is a
subset of the Rust / C++ path that opts into
`wasip3-threads` in `wit-bindgen 0.6x`, which is behind an
unstable flag. Neither `wit-bindgen`'s default Rust codepath nor
JCO nor Python's componentize-py emits thread canons for
async-shaped WIT — they route through `Feature::Async` (which
M12a-e now handles).

**SharedThreads family.** The `thread.spawn-*` variants presuppose a
component that also uses the core `threads` proposal
(`shared` memory + atomics + `memory.atomic.*`). Emitters: none
in the wild today. The core `threads` proposal itself is stage-3
in W3C but shipping only in wasmtime / V8 with a shared-memory
core module opt-in; the *component-model* wrapper canons are
even less established. This is a "spec exists, ecosystem does not"
family.

### 1.4 Substrate constraints that shape this arc

Three constraints from earlier ADRs bound what an M12f/g landing
could look like:

1. **ADR-001 portability pillar.** `wasmcm-runtime` compiles
   `no_std` on `wasm32-unknown-unknown` for the runtime-guest blob
   (M11 blob-shrink). No OS-thread primitive available on that
   target — not even `std::thread`.
2. **ADR-002 core engine SPI.** `HostEngine::call` is synchronous
   (see the same discussion in `docs/m12e-scheduler-design.md`
   §3-C). Any thread canon whose semantics require the *caller*
   to be suspendable inherits the same fiber-engine constraint
   M12e-beta already carries.
3. **Shared linear memory.** The M12g `thread.spawn-*` canons only
   make sense when the target core module declares `(memory ...
   shared)` — a wire-format bit `wasmcm-parser` does not currently
   propagate through to the runtime. Adding that plumbing is a
   parser + IR change that pays no dividend until the SPI can also
   host a shared memory (which no current `HostEngine` impl does —
   see §3.2).

---

## 2. M12f — Threads (cooperative)

### 2.1 What the ops actually mean

Nine canons split into three shapes:

| Shape | Canons | Semantics |
|---|---|---|
| **Query** | `thread.index` | Return the calling thread's ordinal in its parent set (`[] -> [i32]`). Pure read. |
| **Spawn (indirect)** | `thread.new-indirect` | Given a core-table entry + arg, start a *cooperative* thread that will run the pointed-to func. Non-shared memory — the new thread inherits (or aliases) the caller's linear memory in a cooperative-only sense (no parallel writes). |
| **Yield / suspend / resume** | `thread.yield`, `thread.suspend`, `thread.resume-later`, plus the four `-then-{resume,promote}` combinators | Explicit yield / suspend points, with optional `resume-later` continuation shape and `-then-promote` semantics that lift a cooperative thread onto shared-memory scheduling. |

The `-then-promote` variants are the seam between M12f and M12g:
they take a cooperative thread and hand it to a shared-memory
scheduler. Without M12g, `-then-promote` has no legal execution.

### 2.2 Runtime machinery required

Under a "we actually implement this" reading:

1. **Fiber engine.** Same corosensei-behind-`scheduler-fiber` bet
   M12e-beta made. Every cooperative thread is a fiber on the
   native side; on wasm32 targets (runtime-guest) M12f stays
   refused for the same reason M12e's `waitable-set.wait` traps
   there — no stack switching.
2. **Scheduler surface.** M12e-beta's ready queue extended with
   thread-priority buckets (`resume-later` is a distinct enqueue
   point vs an eager `wait` wake). Not a wholesale new scheduler.
3. **Per-thread ordinal table.** `thread.index` needs a
   `ThreadTable` on `RuntimeInstance` parallel to
   `WaitableSetTable`. Small.
4. **Core-table dispatch for `thread.new-indirect`.** Given a
   funcref out of a core table, invoke it in a fresh fiber. This is
   the first canon that reaches into *core tables* from the trampoline
   layer — every other canon reaches core memory or core funcs. New
   IR-side plumbing to route a `CoreTableIdx` through
   `CanonOpts`-shaped bind time.
5. **Preemption points.** Cooperative — the guest yields at
   `thread.yield` / `-then-resume` / any op the spec lists as a
   suspend point. No timer interrupt. This is *easier* than
   preemptive threading but still means the fiber can only be
   scheduled off at documented ops.

### 2.3 Interaction with the M12e scheduler

M12f is a superset of M12e's scheduler needs, not orthogonal:

- Every M12f fiber is an M12e-flavoured suspendable task. The
  scheduler ready queue is the same.
- `thread.yield` maps to the same fiber-switch primitive as
  `waitable-set.wait` with an empty set (yield unconditionally).
- `thread.new-indirect` **cannot compose with `subtask` bookkeeping
  unless the spawned thread is registered as a subtask** — otherwise
  a parent that reaches `waitable-set.wait` won't observe the
  child's completion. So M12f likely needs a "subtask-wrapper for
  spawned thread" adaptation in `SubtaskTable`.
- Each spawned thread gets its **own fiber** (own native stack),
  not its own OS thread — the "thread" in the CM proposal is a
  scheduling unit, not a preemption unit. Only M12g (shared) needs
  OS threads.

### 2.4 Memory model

- Each cooperative thread shares the caller's linear memory
  (there is no `spawn` that gets a fresh memory in the M12f family).
- No atomics required — cooperative means the compiler / runtime
  guarantees no two threads are executing simultaneously.
- The M12g `-shared-` bit is *not* required for M12f, but the
  `-then-promote` combinators presuppose that a shared memory
  exists to promote *into*. So a component that mixes
  `-then-promote` and non-shared memory is malformed.

### 2.5 Sub-milestone shape if we landed it

- **M12f-alpha (state-only).** Wire `thread.index` executable
  against a `ThreadTable` (returns 0 for the sole "main" thread
  ordinal); all other thread canons promoted out of `Canon::Deferred`
  into diagnostic-only trapping trampolines with an M12f-beta
  pointer. Retires the `Feature::Threads` refusal at `lib.rs:1061`
  and moves it to the per-canon diagnostic layer. **~500 LOC.**
- **M12f-beta (scheduler-driven).** Requires M12e-beta shipped
  first. Adds fiber-per-thread + subtask wrapper. **~1500 LOC.**
- **Runtime-guest wasm32.** Stays refused. Same story as M12e.

---

## 3. M12g — Shared-everything threads

### 3.1 What the ops mean

Three canons:

- `thread.spawn-ref` — spawn onto a **real** thread (OS or
  worker), given a funcref. Requires shared memory.
- `thread.spawn-indirect` — same, but table-indexed.
- `thread.available-parallelism` — `[] -> [i32]`, best-effort hw
  concurrency hint.

The last one is a pure read that could ship in isolation (host
returns `1` on single-threaded targets, `num_cpus::get()`
elsewhere). The first two are the load-bearing ones and they are
where the design collapses.

### 3.2 Why this is the wrong fight

**Shared linear memory has no SPI.** `HostEngine` (ADR-002)
does not expose a `SharedMemory` handle. Adding one is a breaking
SPI change that touches every host: wasmtime (has shared memory,
maps easily), wasmer (has shared memory), WAMR (partial), JS
(WebAssembly.Memory `{shared: true}` works but requires
cross-origin-isolated context; forbidden in some Workers configs),
runtime-guest (impossible on wasm32-unknown-unknown). Every host
would land a shared-memory codepath before the first trampoline
existed.

**Ecosystem demand is zero.** The
`docs/component-runtime-interface.md` audit of what
`adapter-wasm-cm` translates lists no CM-threads consumer. `wasi:*`
Preview 3 pushes async through `Feature::Async` / waitables — not
`spawn`. No `wasmos` distro pattern (Workers / Deno / Node / Bun /
Chrome / …) is gated on shared-threads landing.

**Portability collapses.** ADR-001's whole premise is that the same
component runs across native + browsers + Workers + WAMR + MCU. A
shared-threads-gated component fails that premise on at least three
of those five. Every host we care about either doesn't do shared
memory (MCU, most Workers configs, runtime-guest) or does it with
strong caveats (browsers need COI headers).

**Guests that need real parallelism have better options.** A guest
that wants OS-thread parallelism can:

- Use the *core* threads proposal directly — declare
  `(memory shared)`, use `memory.atomic.*`, run the core module on
  a host that supports it (wasmtime, wasmer, browsers with COI).
  The component wrapper adds nothing that a plain host binding
  can't.
- Split the workload into multiple component *instances* driven by
  a host-side executor. This is what wasmtime's `wasi-http`
  handler-per-request pattern already does and what Cloudflare
  Workers does implicitly via isolate-per-request.
- Move the parallel work to a language-native runtime (Rust /
  Go / C++) linked into the host, driven by a sync CM interface.

### 3.3 Recommendation: permanent refusal

Keep `Feature::SharedThreads` on the eager refuse-set at
`lib.rs:1062` indefinitely. Land a **one-page ADR** ("ADR-012 —
we do not implement shared-everything threads") that anchors the
reasoning:

- SPI cost (shared memory across every `HostEngine`).
- Portability cost (breaks ADR-001 across half of target hosts).
- Ecosystem cost (no consumers today; the two nearest neighbours —
  wasi p3 async and core threads — subsume the use cases).
- Cheap escape hatch: components that actually need OS-thread
  parallelism should target ADR-011's native-CM pass-through
  embedder and run through wasmtime directly.

The one narrow exception: `thread.available-parallelism` could
land as a **standalone stub** (returns `1`) if a real consumer
appears, without needing the spawn machinery. Cost is
~50 LOC. Defer until asked.

---

## 4. Prioritisation — should we land any of this?

**Recommendation: no, for both. Keep the refusal indefinitely.**

Reasoning:

1. **No consumers.** M12a (error-context) had `wasi:http` /
   `wasi:sockets` P3 emitters pulling. M12b-e had the
   `wit-bindgen 0.36+` async lightup pulling. Nothing pulls M12f/g.
2. **Cost is high.** M12f-beta requires the M12e-beta fiber
   scheduler (not yet landed) *plus* subtask-wrapper plumbing plus
   core-table dispatch. M12g requires a new SPI shape across every
   `HostEngine`. Combined budget: ~4000 LOC + one SPI break + one
   permanent portability regression.
3. **The refusal is legitimate.** "Threads via CM canons" is one
   choice a component-runtime can make; "threads via language-native
   runtimes over a sync CM surface" is another equally-legitimate
   choice, and it's the one that fits ADR-001's portability
   premise. Every host we target (browsers, Workers, WAMR, MCU,
   native) can run language-native threading through its own SPI
   — the runtime doesn't need to be involved.
4. **The escape hatch works.** ADR-011's native-CM pass-through
   already routes threads-using components through wasmtime for
   hosts that have it. That's the right place — not the portable
   runtime.

**If we ever must land something,** the ordering is:

1. `thread.available-parallelism` stub (M12g slice, ~50 LOC, no
   SPI change) — trivially defensible.
2. `thread.index` state-only (M12f-alpha slice, ~100 LOC) — same
   shape as M12e-alpha's diagnostic-only trampolines.
3. Full M12f-beta (fiber + subtask wrapper, ~1500 LOC) — only
   after a real consumer materialises.
4. M12g proper — do not land. Point the consumer at ADR-011.

## 5. Rollout plan (if landing)

If a consumer materialises, the arc mirrors M12a-e:

1. **ADR-012** — "M12f-M12g decision" — captures the refusal (or
   the pivot).
2. **M12f-alpha** — promote `Feature::Threads` off the eager
   refuse-set; wire `thread.index` executable; every other thread
   canon becomes a diagnostic-only trap with an M12f-beta pointer
   (same pattern as `TaskCancel` / `SubtaskDrop` at
   `lib.rs:4098-4120`).
3. **M12f-beta** — depends on M12e-beta shipped. Fiber-per-thread
   + `SubtaskTable` wrapper + `thread.new-indirect` core-table
   dispatch. Relax `Feature::Threads` for real.
4. **M12g** — leave refused. Optionally land
   `thread.available-parallelism` as a standalone stub.

Test surface (M12f-beta): a two-thread fixture that spawns via
`thread.new-indirect`, both threads `thread.yield`, main thread
`waitable-set.wait`s on child completion, child returns via
subtask completion. Reuses M12e-beta's fixture harness.

## 6. Rejected alternatives

- **CPS transform for wasm32-portable threading.** Same reasons
  M12e rejected it (`m12e-scheduler-design.md` §3-B). The
  transformation surface for `thread.*` is worse than for
  `waitable-set.wait` because `thread.yield` can appear at any
  call depth, not just at documented async suspend points.
- **Thread-per-request instance model.** Spin a fresh component
  instance per "thread" and route through the host executor. Two
  problems: (a) instance startup dominates cost — a guest that
  yields 1000 times a second cannot afford 1000 instantiations;
  (b) instances have distinct linear memories, so any threading
  model that assumes shared state (which is most of them) breaks.
- **Shared memory via `SharedArrayBuffer` polyfill on JS.** Works
  on browsers with COI headers, fails on Workers, fails on
  runtime-guest, fails on WAMR. Portability collapse.
- **Native OS threads via `std::thread`.** Doesn't compile on
  runtime-guest (`no_std` on wasm32-unknown-unknown). Would fork
  the runtime into "native-only" and "portable" builds — exactly
  what M11 was designed to avoid.
- **Wait for the WASI `wasi:threads` shim to stabilise.** That's
  a WASI-level surface, not a CM canon surface. When it lands,
  the guest imports `wasi:threads/threads.spawn` as a normal
  `Canon::Lower` on an aliased import — no `thread.*` canon
  machinery on our side. That path is *already* unblocked and is
  the recommended one for guests that need threading.
- **Half-land M12f-alpha for optics.** Would move the diagnostic
  from "feature refused" to "op refused" — an aesthetic
  improvement with no functional gain. The current refusal is
  already clean at the feature level; downgrading to per-op
  diagnostics only helps if we intend to progressively enable
  arms, which §4 says we don't.

## 7. Open questions (only relevant if we reverse §4)

- **Should `thread.index` count from 0 or 1 for the "main" caller?**
  Spec says 0-indexed; check when a real fixture exists.
- **Does `thread.new-indirect` inherit the parent's `TaskState`
  (backpressure, context, task-return channel)?** Spec is thin;
  wasmtime's answer would be authoritative.
- **How does a spawned thread interact with M6 resource ownership?**
  Handle-table transfer semantics across threads are undefined in
  the CM spec as of 2026-07-26; would need a bind-time refusal.
- **Fairness / starvation.** Same open question as M12e §6.3 —
  probably same answer (no deadline at v1).
