# ADR-010 — Transport-Layer Shape: WIT list<u8>, wasmtime API dependency, or core-only

- Status: **Accepted** (Option A, phased — Phase 1 landed
  `dad3c5b`; phasing collapsed 3→2 per §Phase-1 corrections)
- Date: 2026-07-24
- Depends on: [ADR-006](ADR-006-wasmos-embedder-wit-surface.md),
  [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md),
  [ADR-009](ADR-009-compiler-executor-split.md)
- Related: `wit/wasmos-host/transport.wit` (Task 37),
  `crates/wasmcm-runtime-guest/adapters/env_adapter.wat` (Task 45),
  `crates/wasmcm-runtime-guest/src/host_imports.rs`,
  `hosts/rust-cm/src/embedder.rs` §"Transport binding — semantic ceiling"

## Context

Task 37 (`6f8e7d0`) introduced `wit/wasmos-host/transport.wit` — 47
primitives declared 1:1 against `host_imports.rs`'s raw C-ABI extern
block. Task 45 (`a78e2dc`) wired `env_adapter.wat` to pass-through
`env::host_*` to `wasmos:host/transport@0.1.0::host-*`. Componentization
succeeds (`wasm-tools component new` accepts the adapter);
architectural correctness of the wire path is verified end-to-end
(`RuntimeInstanceImpl::instantiate → Runtime::instantiate_with_imports
→ HostEngineWasm::compile`).

**But the WIT-native lane cannot execute components.** Task 45's Rust
sandwich pins the receipt:

```
runtime-instance.instantiate host call: error while executing at
wasm backtrace:
    2:  0x2109a - wasmcm_runtime_guest.wasm!…HostEngineWasm…::compile
    …
    8:  0x3c776 - wasmos:host/embedder-api@0.1.0#[static]runtime-instance.instantiate:
       TASK45_TRANSPORT_STUB host-compile: wasmos:host/transport primitive
       not implementable via CM host trait…
```

The immediate cause is documented in `hosts/rust-cm/src/embedder.rs`
§"Transport binding — semantic ceiling": `transport.wit`'s primitives
take `u32` pointer args into the guest's linear memory (e.g.
`host-compile(bytes-ptr: u32, bytes-len: u32, ...)`), but
`wasmtime::component::LinkerInstance::func_wrap` hands the host
`StoreContextMut<'_, T>` — no `Caller`, no way to reach the calling
instance's memory. `wasmtime::component::Instance` doesn't expose the
inner core `Instance::get_memory` either. The Rust host cannot
implement any transport primitive that reads or writes guest memory
through those pointers.

The JVM WIT-native lane would hit the same ceiling: `wasmtime4j-provider`
mirrors wasmtime's API surface. The JVM raw-extern lane doesn't hit
it (Endive's `WasmModule.imports().define(...)` gives full memory
access) — that's exactly why ADR-008 chose the hybrid path.

This ADR is about how to unblock the WIT-native lane. The
architectural constraint is real: **wasmtime's Component API does
not expose caller-memory access to WIT-declared host imports.**
That's a deliberate design choice — the Component Model's Canonical
ABI is supposed to abstract memory access away, so bindings that
declare pointer-shaped parameters violate the abstraction.

## Decision

**Accept Option A (reshape `transport.wit` to Canonical-ABI-native
shape) — phased, starting with the "sneaky path": primitives whose
signatures don't require the host to reach into guest memory.**

Phase 1 (LANDED `dad3c5b`): reshape the memory-safe primitives.
The actual scan (see §Phase-1 corrections below) identified 7
engine-introspection primitives, not the lifecycle helpers this
section originally guessed. All 7 implemented for real in
`hosts/rust-cm/src/embedder.rs`; 8 new unit tests pass.

Phase 2 (was originally two phases — collapsed after Phase 1's
findings): reshape the 40 memory-touching primitives to CM-native
shape (`list<u8>` / `string` in-args, resource-shaped returns),
retire `env_adapter.wat` entirely, and migrate `host_imports.rs`
from raw extern block to wit-bindgen-generated imports on the
runtime-guest side. The two-memory bridging problem the original
Phase 2/3 split was designed around **disappears** when env_adapter
is retired: CM's `cabi_realloc` handles memory copying for
`list<u8>` params natively into the runtime-guest's memory, no
intermediate module.

The JVM raw-extern lane migrates in the same Phase 2 landing —
its Endive integration currently binds the raw extern signatures;
after Phase 2 it binds the wit-bindgen imports. This is why the
original three-phase plan collapsed: there's no clean intermediate
state where env_adapter partly bridges the new shape while
host_imports.rs keeps the old shape. Both flip together or neither.

Options B, C, D are rejected for now. Option B stays as a fallback
if wasmtime upstream unblocks it independently. Option D is worth
revisiting after Phase 1 if the transport surface turns out to be
smaller than expected and startup-only in practice. Option C is
rejected because it explicitly breaks ADR-006's uniform WIT-native
promise for the Node/browser lane.

## Phase 1 corrections (learned from `dad3c5b`)

The initial Phase 1 sketch cited `host_alloc`, `host_free`,
`host_now_monotonic_ns`, and `host_read_random` as example
memory-safe primitives. **None of those exist in
`transport.wit`.** `now_monotonic_ns` and `read_random` live in
`embedder-callbacks` (already CM-native, orthogonal to this
migration). Author should have scanned `transport.wit` before
writing the fixture sketch.

The **actual scan** classified 48 primitives (47 `host_*` +
`wasmcm_host_call`):

- **Phase 1 (7):** `host-engine-capabilities`,
  `host-func-type-size`, `host-memory-size-pages`,
  `host-table-size`, `host-global-type-of`,
  `host-module-imports-count`, `host-module-exports-count`.
  All engine-introspection lookups. All already CM-native
  (scalar in, scalar out, no pointer args). No WIT reshape
  required — real host bodies wired.
- **Phase 2 (40):** every primitive with `bytes-ptr`,
  `name-ptr`, `imports-frame-ptr`, `out-err-ptr`, `out-val-ptr`,
  `dest-ptr`, `src-ptr`, or `out-ptr/out-cap` parameter. Marked
  `TODO(ADR-010 Phase 2)` in `transport.wit`.
- **Phase 3, now folded into Phase 2 (1):** `wasmcm-host-call`
  should be retired in favor of the CM-native
  `embedder-callbacks.host-call`.

**Phase 1's activation criterion did not fire as ADR originally
predicted.** The criterion — "Rust WIT-native lane can execute a
scoped test fixture that only exercises these primitives" — assumed
Phase 1 would move the sandwich's trap point. It did not. Reason:
6 of the 7 Phase 1 primitives are handle-lookups whose tables get
populated by Phase 2 primitives (`host_compile` mints module
handles, `host_instance_export_*` mints instance handles). Under
Phase 1 alone they honestly return 0 for unknown handles — but
no runtime-guest workload exercises them before hitting a Phase 2
primitive first.

The honest Phase 1 receipt is therefore **direct-dispatch unit
tests**, not a componentized-guest fixture. Landed as 8 new tests
in `hosts/rust-cm/src/embedder.rs::phase1_transport_tests`;
sandwich test's trap point unchanged (stays at `host_compile`)
but a strengthened assertion pins the fact that Phase 1 primitives
would trap first if still stubbed and don't.

**Wire-level receipt from Phase 1 (the real win):** memory-safe
primitives DO bind cleanly through
`wasmtime::component::LinkerInstance::func_wrap`. The semantic
ceiling identified in §Context applies only to primitives whose
signatures declare pointer-shaped memory access; Phase 1's 7
primitives prove the CM-native path works when signatures are
CM-native.

**Phasing implication:** what was originally three phases collapses
to two. Phase 2 lands the reshape AND retires env_adapter AND
migrates `host_imports.rs` in one round. §Decision above updated
accordingly.

Options B, C, D are rejected for now. Option B stays as a fallback
if wasmtime upstream unblocks it independently. Option D is worth
revisiting after Phase 1 if the transport surface turns out to be
smaller than expected and startup-only in practice. Option C is
rejected because it explicitly breaks ADR-006's uniform WIT-native
promise for the Node/browser lane.

## Rationale

**The pillars pick the answer, phasing manages the cost.** Under
pillar 1 (CM-defined everywhere), Option A is the only architecturally-
correct choice — a WIT primitive with `u32 ptr, u32 len` parameters
violates the abstraction the Component Model exists to provide.
That leaves managing the cost, which is what the phased rollout
addresses.

**The sneaky path is a real cost-reduction, not just an ordering
trick.** The reason: env_adapter's two-memory bridging problem
only exists for primitives that need to marshal bytes across the
boundary. Primitives that pass `(size, align) -> ptr` (e.g.
`host_alloc`) or return `list<u8>` (e.g. `host_read_random`) don't
touch the runtime-guest's memory from the host side at all — the
host constructs the list; WIT's Canonical ABI copies it into the
runtime-guest via that side's `cabi_realloc`. No env_adapter
bridging. No two-memory design piece. Phase 1 unblocks the entire
memory-safe subset with straight-line work.

**Phase 1 also produces a runnable reference for Phase 2's harder
work.** Once we have `hosts/rust-cm/src/embedder.rs` implementing
`wasmos:host/transport@0.1.0` for the memory-safe primitives, we
have (a) proof that the LinkerInstance wire works end-to-end,
(b) a template for the harder ones, and (c) a live test that
strengthens as more primitives migrate. Compare to Phase 1 being
the two-memory design piece cold — much harder to know if the
approach is right.

**Rejection of Option D is soft.** Rethinking transport as startup
plumbing is architecturally clean, but it's the largest refactor and
we don't have data yet to say the WIT-based approach can't handle
per-call transport primitives cleanly under Canonical ABI. Phase 1
generates that data. If Phase 2 turns out to be genuinely
intractable, D is a documented fallback.

**Rejection of Option C is hard.** Splitting the WIT-native lane
into "wasmtime-family embedders that can bind transport" vs
"jco-family embedders that can't" is exactly the drift ADR-006 was
designed to prevent. Even if Phase 2 is slow, the ADR-006 promise
holds.

## Consequences

**Positive:**

- Phase 1 (`dad3c5b`) established the wire is correct — memory-safe
  primitives DO bind cleanly through `wasmtime::component::LinkerInstance::func_wrap`.
  Phase 2 has a validated template.
- Phase 2 collapses the original Phase 2 + Phase 3 into one round.
  The two-memory bridging design piece disappears when env_adapter
  is retired. Estimated cost drops from multi-week to ~1 week.
- ADR-006's uniform WIT-native promise stays intact throughout —
  no lane gets special-cased.
- `transport.wit` becomes the reference for what a CM-native
  transport surface looks like, useful even outside this project
  (WASI 0.3, wasi:host, etc. may benefit from the same shape work).
- Task 45's honest failure receipt (`TASK45_TRANSPORT_STUB
  host-compile: wasmos:host/transport primitive not implementable
  via CM host trait`) becomes a shrinking marker as Phase 2 lands
  each of the 40 primitives.

**Negative:**

- Transport surface has two shapes coexisting between Phase 1 and
  Phase 2 landing (7 memory-safe primitives on CM-native shape;
  40 memory-touching primitives still on pointer-shape stubs
  returning `TRANSPORT_STUB_TAG` traps).
- The JVM raw-extern lane will need co-migration in Phase 2 — its
  Endive integration currently binds the raw extern signatures.
  The migration is straightforward (rebind against wit-bindgen-
  generated shapes) but must happen atomically with the
  runtime-guest change.
- The env_adapter.wat file exists in the tree today and will be
  deleted in Phase 2. Any tooling that references it explicitly
  (build scripts, doc examples) needs a follow-on grep.

**Neutral:**

- Total delivered work is the same as Option A monolithic (all 47
  primitives eventually reshaped). Phasing changes cost distribution
  and risk, not total cost.
- No changes to ADR-006/008/009 status. This ADR is a Phase-2-shaped
  execution of an Option-A path they all still endorse.
- Phase 1's real value was **shape validation**, not
  **workload unblock** — see §Phase-1 corrections. Future
  activation-criterion writing should scan the actual primitive
  inventory before claiming a sandwich workload would flow through
  the reshaped primitives.

## Deferred (post-Phase-1, blocking Phase-2)

- Reshape the 40 Phase 2 primitives in `transport.wit`:
  `list<u8>` / `string` in-args; resource-shaped handle returns
  where relevant (e.g. `module-handle` instead of `u32` for
  compiled modules); result-typed error returns.
- Migrate `crates/wasmcm-runtime-guest/src/host_imports.rs` from
  raw extern block to `wit_bindgen::generate!` imports on
  `wasmos:host/transport@0.1.0`.
- Delete `crates/wasmcm-runtime-guest/adapters/env_adapter.wat`
  and update the componentize script to stop invoking
  `wasm-tools component new --adapt env=`.
- Retire `wasmcm-host-call` in favor of routing through
  `embedder-callbacks.host-call` (Phase 3 folded in).
- Migrate `~/git/wasm-cm/adapters/endive/`'s Endive binding layer
  to rebind against the new signatures (JVM raw-extern lane
  co-migration).
- Implement real host bodies in `hosts/rust-cm/src/embedder.rs`
  for all 40 Phase 2 primitives (host_compile via
  `wasmtime::Module::new`, host_call_export via
  `Instance::get_func().call`, etc.).
- Verify sandwich tests strengthen — Rust lane's `elapsed > 0 &&
  clock_monotonic_calls >= 1` finally fires; JVM WIT-native lane
  activates; Node lane advances past its stub-receipt branch.
- Whether the WASI-preview1-adapter's implementation shape (which
  bridges core Wasm to Component-level WIT for the WASI 0.1→0.2
  migration) is still a reference even though env_adapter is going
  away — probably not, but worth a note.

Three options are on the table. Each has documented cost and
maintenance implications. The pillars ("CM everywhere",
"fold into guest", "tiny native surface") pull toward different
answers depending on which pillar you weight most.

### Option A — Reshape `transport.wit` to Canonical-ABI-native shape

Replace `u32` pointer parameters with `list<u8>`, `string`, and
resource-shaped types. E.g.:

```wit
// Before (transport.wit today)
host-compile: func(
  bytes-ptr: u32,
  bytes-len: u32,
  err-ptr: u32,
) -> u32

// After
host-compile: func(bytes: list<u8>) -> result<module-handle, error>
resource module-handle { ... }
```

WIT's Canonical ABI handles memory copying via `cabi_realloc` calls
at both boundaries — no host-side memory access required. This is
the "designed for CM" answer.

**Cost:**
- All 47 transport primitives need signature redesign. Some are
  mechanical (`list<u8>` in place of `ptr+len`); others are subtle
  (which primitives should return resource handles vs opaque u64s?).
- `env_adapter.wat` becomes more than a pass-through: it must
  bridge Canonical-ABI-marshalled `list<u8>` (which arrives in
  env_adapter's own linear memory) to `env.host_*` (which the
  runtime-guest expects to see as u32 pointers in the runtime-guest's
  linear memory). This is the two-memory boundary problem — env_adapter
  and the runtime-guest are separate core modules with separate memories
  after componentization. Bridging requires either shared memory (via
  multi-memory or memory re-export), or a copy step, or restructuring
  so env_adapter and the runtime-guest are one instance.
- `host_imports.rs` may need updating if its raw extern signatures
  should match transport.wit exactly for consistency — but doing so
  breaks the JVM raw-extern lane's Endive integration (Endive binds
  the current signatures).

**Pros:**
- Genuinely CM-native. Pillar 1 satisfied at every layer.
- No wasmtime API dependency.
- Bindings for other embedders (Node/jco, Java/wasmtime4j) work by
  construction — they never see u32 pointers.

**Cons:**
- Multi-week undertaking to redesign 47 primitives, especially the
  two-memory bridging.
- Existing raw-extern shape stays; two shapes coexist during
  migration (or one gets renamed).

### Option B — Wait for a wasmtime API extension

Propose `wasmtime::component::LinkerInstance::func_wrap_with_caller`
(or similar) upstream that gives host bindings access to the calling
Component instance's inner core memory. Precedent: wasmtime's own
core `Linker::func_wrap` provides `Caller`; extending this to the
component layer is a natural request.

**Cost:**
- Blocked on upstream discussion, design, review, release. Timeline
  entirely outside project control.
- May be refused as against Component Model design principles
  ("host bindings should not need caller memory; use Canonical ABI").

**Pros:**
- If accepted, closes the ceiling without redesigning transport.wit.
- Benefits other WIT-native embedders too.

**Cons:**
- Timeline uncertain.
- Doesn't address the design tension (WIT primitives with pointer
  params are semantically wrong).

### Option C — Accept the ceiling; keep transport at the core boundary

Undo Task 37's transport.wit at the *component* level. Runtime-guest
componentization declares zero WIT-transport imports. Transport
primitives stay as raw `env::host_*` core imports. The WIT-native
lane only works for embedder-callbacks-only workloads (which don't
touch transport). Transport-heavy workloads use the raw-extern lane.

Mechanically: `env_adapter.wat` disappears. Componentization uses a
different adapter shape that satisfies env internally (via imports
from a companion core module the executor loads alongside the
componentized runtime-guest).

**Cost:**
- Requires a different componentization scheme: the executor loads
  two artifacts (componentized runtime-guest + companion core env
  module), links env at the core level via `wasmtime::Linker::func_wrap`
  (which does give `Caller`).
- Not clear if wasmtime's Component API allows mixing core-level
  and component-level linking cleanly.
- Undermines ADR-008's "one WIT surface for every embedder"
  promise — Node/browser embedders that don't have a core-level
  linking equivalent are back to square one.

**Pros:**
- No architectural refactor of transport primitives.
- Preserves raw-extern lane semantics.
- Honest about what's fundamentally engine-internal.

**Cons:**
- Splits the ADR-006 embedder story: some embedders can bind
  transport (Rust/wasmtime, JVM/wasmtime4j via Caller-equivalent
  APIs), others can't (Node/jco). ADR-006's uniform promise breaks.
- Contradicts pillar 1 (CM-everywhere) for the transport layer.

### Option D — Rethink transport as startup-time engine plumbing

Transport primitives are not per-call boundaries — they're the engine
setup surface (`host_alloc`, `host_compile`, `host_call_export`).
Under ADR-006's tiny-native-surface directive, these ARE the
`wasmos_start` native shim expanded. Move them off the runtime-guest's
import boundary entirely: the executor pre-instantiates the
runtime-guest with a bound engine handle, and transport primitives
become methods on that handle inside the executor's implementation
of `embedder-callbacks::host-call` (or similar).

**Cost:**
- Substantial refactor of runtime-guest's core-Wasm layout — every
  place that today calls `env::host_alloc` needs to route through
  a different mechanism.
- Requires reifying "the engine" as a resource type accessible
  from inside the runtime-guest's WIT bindings, which is currently
  not how it works.

**Pros:**
- Honestly names transport as engine setup, not per-call CM
  primitives.
- Aligns with the tiny-native-surface directive: the executor's
  native code implements engine plumbing; the guest never sees it.
- Simplifies WIT — transport disappears from the WIT surface.

**Cons:**
- Largest refactor of all options. Multi-week.
- Design question: how does the guest allocate memory inside itself
  without env::host_alloc? Either bring its own allocator (dlmalloc,
  wee_alloc) — likely already the case since Rust guests use
  `#[global_allocator]`. `host_alloc` may be specifically for
  cross-module allocation, in which case it stays but as a
  runtime-guest-internal detail, not a WIT surface.

## Rationale (for whichever option is chosen)

*Filled in by the follow-on commit.*

## Consequences (for whichever option is chosen)

*Filled in by the follow-on commit.*

## Explicit rejected non-options

- **Fake success**: don't ship a "transport works" claim without
  actually implementing memory-access-requiring primitives. Task 45's
  honest failure receipt is the correct posture until this ADR
  resolves.
- **Silent divergence**: don't accept two WIT surfaces (one for
  wasmtime, one for jco) — that's the drift ADR-006 was designed to
  prevent.
- **Bindings hack** (host-side helper that stashes the last-called
  instance in TLS so `StoreContextMut` can look it up): breaks
  reentrancy, doesn't work in multi-threaded hosts, sets a
  precedent nobody wants.

## Deferred (independent of the option chosen)

- Whether other WIT interfaces in the tree (e.g. `wasmos:host/embedder-api`
  itself) inadvertently declare pointer-shaped parameters and would
  hit the same ceiling. Audit needed after this ADR resolves.
- Whether `host_imports.rs`'s raw extern signatures should be
  renamed/redesigned to match whichever WIT shape wins here. Cross-
  cuts with the ADR-008 hybrid transport commitment.
- Cost analysis for each option — LOC estimates, upstream-PR risk
  for Option B, wasmtime4j-provider parity implications.

## Recommendation (author's view — not the decision)

Under the pillars, **Option A** is the architecturally-correct answer
even though it's the most work. The transport-as-list<u8> shape is
what CM was designed for; every pointer-typed WIT primitive violates
the abstraction. Option D is elegant but the largest refactor. Option
C preserves the ADR-006 promise selectively at the cost of a real
regression on the Node/browser lane. Option B is the pragmatic
short-term win if we can afford to wait upstream.

Recommend: **Option A** with a phased migration. Land 5-10 primitives
per round, keep the raw-extern lane as the load-bearing fallback,
retire transport.wit's pointer signatures one primitive at a time.
Track as sibling ADR-010-implementation-plan doc when Option A is
accepted.
