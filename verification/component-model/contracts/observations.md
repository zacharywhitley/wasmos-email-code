# Observable behavior envelope

**Scope.** Defines the observation alphabet shared by every
formally verified domain under `verification/component-model/`.
Optimizations and refinement proofs preserve equivalence *under this
envelope*, not over raw execution.

**Authority.** This file is the authoritative source for which effects
count as observable. Any new TLA+ model or SMT equivalence proof that
reasons about equivalence must either reference this envelope or
state its own, narrower envelope with explicit rationale.

## 1. The observation alphabet

An observable step belongs to one of these categories:

```text
Call           — an imported function was invoked (identity + args)
Return         — a call completed with a result value
Trap           — execution reached a trap, distinguished per contract
ResourceEffect — ownership/borrow/destruction visible across components
HostEffect     — filesystem, network, time, randomness, authority use
CapabilityEffect — authority granted, exercised, delegated, revoked
```

Define `Trace(P, I, E)` as the sequence of observable steps produced
by program `P` on input `I` in environment `E`. Behavioral equivalence
of two programs is equivalence of their trace sets under this
alphabet.

## 2. What is **not** observable

The following are explicitly non-observations unless a contract names
them:

- Wall-clock execution time, allocation count, peak memory.
- Internal data-structure choice (hash-vs-tree, slot layout, pool
  reuse). The `wasmcm-resources` 16+16 generation layout is an
  implementation detail; a hypothetical 32+32 layout is equivalent
  under this envelope so long as every `Call`/`Return`/`ResourceEffect`
  on an operation using the handle agrees.
- Intermediate representations and the IR pass pipeline order within
  `component-opt` — the IR is a tool, not an observable surface. The
  output component's trace is the observable.
- Compiler diagnostics text, warning categories, log lines.

## 3. Resource effects — the fine print

Resource operations deserve particular care because an apparently
internal table operation can have observable consequences:

- `new_own` emits a `ResourceEffect(Create, handle, owner)` observation
  **when the handle escapes the component**, i.e. is passed as a
  return value, argument, or stored in a reachable location. A table
  allocation that is immediately dropped before any lift is **not**
  observable.
- `drop_own` / `drop_own_by` emit a `ResourceEffect(Drop, handle,
  caller)` observation if, and only if, the drop invokes a user-defined
  destructor. A drop that only reclaims the slot is observable because
  it invalidates the handle for every subsequent call — i.e. the next
  `Call` using that handle traps.
- `begin_lend` / `end_lend` are **not individually observable**. A
  lend that is immediately released without any intervening use is
  equivalent to no lend. A lend whose scope outlives the owning
  handle's drop manifests as a `Trap(OutstandingBorrow)` observation.
- Generational slot reuse is **not** observable per se. The observable
  is that a stale handle must trap with `Trap(StaleHandle)` on next
  use — the fact that this is implemented via a generation bump is
  internal.

## 4. Trap observability

Traps are observable, but **trap identity** is observable at
contract-defined granularity:

- `Trap(WrongOwner)`, `Trap(StaleHandle)`, `Trap(OutstandingBorrow)`,
  `Trap(SlotOutOfBounds)`, `Trap(BorrowUnderflow)` are distinct trap
  observations. A rewrite that converts one into another changes the
  trace.
- The exact error message text, source line, and backtrace are **not**
  observable.

The host-side `ResourceError` enum in
`wasm-cm/crates/wasmcm-resources/src/lib.rs` is the canonical set of
distinguishable trap observations for the resource domain.

## 5. Host effects — the deferred-contract rule

Host-effect observability is defined per imported interface. In this
arc the only host-effect model is the destructor callback: when a
component declares `(resource (rep i32) (dtor $f))`, the invocation
of `$f` is a `HostEffect(DestructorCall, handle, rep)` observation.

Other host effects (filesystem, network, time) will be modeled when
their contracts are added. Until then, verification models that touch
them MUST declare the omission in the manifest's `assumptions:` block
and MUST NOT claim equivalence over programs that exercise them.

## 6. Capability effects

Capability observability is defined by the authority model (ADR-0021).
This file does **not** redefine it; a future
`contracts/capabilities.md` will enumerate the authority-related
observations. Until then, every TLA+ model that reasons about
authority declares its capability-effect sub-alphabet in the manifest.

## 7. Equivalence relations

Two definitions in common use, intentionally distinct:

- **Safety refinement.** `Traces(C) ⊆ Traces(A)` — every concrete
  behavior is permitted by the abstract spec. Used when verifying
  that `wasmcm-resources` is a safe refinement of
  `ResourceLifecycle.tla`.
- **Behavioral equivalence.** `Traces(O(P)) ≡ Traces(P)` modulo
  explicitly permitted nondeterminism. Used when verifying optimizer
  passes.

A pass that erases all behavior would be a safety refinement of
anything; this is why optimizer passes require behavioral equivalence,
not just safety.

## 8. Progress preservation

Separate from the above. An optimization or refinement must not
introduce new divergence or deadlocks. Where a model has liveness
properties, progress preservation is checked as a liveness refinement.

## 9. Representation equivalence

Two values are observably equal if the Component Model's canonical
representation agrees. For UTF-8 strings, byte sequences are compared
after normalization matching the Canonical ABI's required encoding.
For resource handles, equality is a `(table, slot, generation)` tuple
match, not raw `u32` equality — this will matter when the Canonical
ABI contract lands and lift/lower rewrites claim handle preservation.
