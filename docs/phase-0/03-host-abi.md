# 03 — Proposed Minimal Host ABI

Draft interface: [`wit/core-engine.wit`](../../wit/core-engine.wit) —
`wasmcm:host/core-engine@0.1.0`.

This document explains **why** the ABI has the shape it does. Every
primitive is justified by one or more operations from
[01-operation-inventory.md](01-operation-inventory.md), and no operation
that could stay in the guest was added to the host side.

## Design constraints (from the plan)

- The host has no knowledge of the Component Model. No WIT, no canon,
  no resources, no ownership, no CM type identity, no composition.
- Every host reference is an opaque, generation-checked handle. No raw
  pointers cross the boundary.
- The set of primitives must be small enough to implement on any
  embedding-capable core-Wasm engine.
- Correctness before performance. Hot paths are expected to be replaced
  by guest-generated adapter modules in Milestone 10.
- The ABI must not accidentally bake in features that Preview 3 might
  need to express differently (async, streams, shared-everything).

## Structure

Six resource kinds — `module`, `instance`, `func`, `memory`, `table`,
`global` — and the operations that produce, consume, or observe them.

| Group | Primitives | What justifies them |
|---|---|---|
| Modules | `compile`, `module-imports`, `module-exports` | `compile-core-module` (A.5). Introspection is optional but useful for cross-check. |
| Instances | `instantiate`, `instance-export-func / memory / table / global` | `instantiate-core-module` (A.5) + export lookups needed by canon opts (memory / realloc / post-return). Separate accessors per kind keep the return types precise. |
| Functions | `func-type-of`, `call` | `call-lifted-export`, `call-lowered-import`, `invoke-realloc`, `invoke-post-return`, `invoke-resource-dtor` (A.8). |
| Memory | `memory-*` bulk + typed helpers, `memory-grow`, `memory-size-pages`, `memory-type-of` | Canonical ABI `load` / `store` (B.3); string encoding; list marshalling. Typed helpers are optimizations for common scalar lifts / lowers. |
| Tables | `table-*` | Present for completeness. Sync MVP rarely requires host table access. |
| Globals | `global-*` | Present for symmetry. Canon opts do not currently reference globals. |
| Introspection | `engine-capabilities` | `unsupported-feature` diagnostics; reject components requiring absent core features cleanly. |

## The dispatcher pattern (function imports)

The most load-bearing primitive is **installing an import whose body
lives in the guest.** WasmCM's guest CM runtime must be able to define
imports for a core module it is about to instantiate — and the body of
each import is CM logic (canonical lower + call into another component's
lifted export, or a call into a host capability provider that also lives
in the guest).

The naive design would let the guest pass a function reference into the
host. That is fine on engines with `funcref`, but WasmCM must work with
minimal engine surface. It also invites capability leakage.

Instead, WasmCM uses a **numeric dispatch pattern**:

1. The guest exports exactly one function — call it `dispatch` — with
   a fixed core signature: `(callback-id: u64, arg-ptr: u32, arg-len: u32) -> u32`.
2. On adapter setup, the guest constructs a `guest-dispatch` resource
   pointing at that export. This is done once per adapter session.
3. Each function-import binding names a `callback-id: u64` that the
   guest assigns.
4. When the core module invokes an import, the host looks up the
   binding, marshals arguments into the guest's memory (using WasmCM's
   canonical byte layout for a core-value list), and calls
   `dispatch(callback-id, arg-ptr, arg-len)`.
5. The guest returns a pointer to its result buffer; the host reads
   results back out and returns them as core values.

Properties:

- The host never runs guest-supplied code with host-level trust. It
  runs another guest export whose body the guest itself controls.
- No `funcref` requirement on the engine.
- No per-import Java lambda registration (though the adapter may
  instantiate one internal lambda per unique signature — that is an
  adapter implementation detail).
- Cyclic import setup (import A calls back into instance A itself)
  works: the callback-id is metadata; the guest assigns ids before
  instantiation and closes the loop when instantiation returns.
- Engine trap on `dispatch` surfaces as `error::trap(...)` at the
  original call site.

Cost: each host → guest → host round trip goes through one indirect
call plus a small marshalling buffer. On the hot path this is exactly
what Milestone 10 generated adapters replace.

## Traps

Endive surfaces trap kinds only as Java exception messages
(see [05-endive-gaps.md](05-endive-gaps.md) §1). To keep the ABI
independent of any one engine, WasmCM defines a **canonical trap
enum** (`trap-code`) with an `other(string)` escape hatch. Adapters
that cannot classify a trap emit `other` and preserve the underlying
message.

The enum matches the WebAssembly spec's named trap conditions plus
`interrupted` (needed for host cancellation) and `other` (for
adapter-specific messages).

## Engine capabilities

Rather than assume every underlying engine supports every core-Wasm
proposal, the ABI exposes `engine-capabilities()`. The guest is
responsible for rejecting a component when a required core feature is
absent (`error::unsupported-feature`), which surfaces a precise
diagnostic instead of a runtime trap:

```
component requires core feature: memory64
engine does not provide: memory64
```

## Deliberately excluded

The following were considered and rejected for v0.1:

| Rejected primitive | Reason |
|---|---|
| A generic `Value` variant that also carries CM types | Would leak CM semantics into the host. Kept `value` strictly to core-Wasm value kinds. |
| Direct exposure of raw `ByteBuffer` slices for zero-copy memory access | Not portable across engines; not required for correctness. Revisit as an optional adapter fast path. |
| Post-instantiation import rebinding | Not required. WasmCM always assembles imports before calling `instantiate`. For cyclic component graphs, ids-first-then-close pattern of the dispatcher suffices. |
| Per-instance feature toggles | Some engines support this, some do not. Query-only (`engine-capabilities`) is the portable minimum. |
| CM-specific primitives (`resource-table.*`, `canon-lift`, `canon-lower`) | The whole thesis is that these live in the guest. |
| Direct `funcref` install | Would raise the engine requirement (reference-types) unnecessarily. Dispatcher pattern is more portable. |
| Streaming compile / instantiate | Real primitive for large components, but adds two more primitives per operation. Defer to a `core-engine-async` extension when Preview 3 lands. |
| Stack traces / backtraces on trap | Nice to have, not present on every engine. Trap `other(string)` preserves the message when available. |

## Sizing

- 6 resource kinds
- ~24 non-trivial functions (compile, instantiate, exports x4, call,
  memory bulk + typed helpers, table 5, global 3, engine-capabilities,
  guest-dispatch constructor, module introspection)
- 1 dispatcher pattern
- 1 capability record
- 1 error variant with 9 arms, 1 trap enum with 12 arms

By comparison, a naive port of the Wasmtime `Component` API would
export tens of CM-typed operations. This ABI is roughly an order of
magnitude smaller because everything CM-shaped stays in the guest.

## Versioning

The interface is packaged as `wasmcm:host@0.1.0`. Breaking changes
before v1.0 are allowed as Milestones 1–3 exercise the ABI against
real components. Preview-3-related additions (streams / futures /
shared memory / thread scheduling primitives) will land in a sibling
interface (`wasmcm:host/core-engine-async`) rather than mutating this
one, so v0.1 adapters remain functional against later WasmCM releases.

## What the guest must never ask the host for

To keep the boundary honest, the following are explicitly the guest's
job and the host must not implement any of them:

- Understand what a component is.
- Understand WIT.
- Compare CM types for equality or subtyping.
- Track resource ownership, borrows, or `num_lends`.
- Understand canonical ABI options (memory / realloc / post-return /
  string-encoding).
- Understand `own<T>` vs `borrow<T>`.
- Understand which core function is a lift, a lower, or a dtor.
- Understand nested-component composition.
- Perform component-level linking.
- Track resource type identity across instances.

If any of these ever ends up in the host, the ABI is wrong and we are
back to Wasmtime's design. See
[06-feasibility-verdict.md](06-feasibility-verdict.md) §Failure
conditions.
