# ADR-010 — Transport-Layer Shape: WIT list<u8>, wasmtime API dependency, or core-only

- Status: **Proposed** (blocking WIT-native lane execution)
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

**TBD — this ADR frames the choice; a follow-on commit records the
selection.**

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
