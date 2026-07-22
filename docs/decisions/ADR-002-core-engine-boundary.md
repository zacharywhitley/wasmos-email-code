# ADR-002 — Core Engine Boundary

- Status: **Accepted** (Phase 0)
- Date: 2026-07-21
- Depends on: [ADR-001](ADR-001-portable-component-runtime.md)
- Related: [`wit/core-engine.wit`](../../wit/core-engine.wit),
  [`../phase-0/03-host-abi.md`](../phase-0/03-host-abi.md),
  [`../dispatcher-frame.md`](../dispatcher-frame.md)

## Context

[ADR-001](ADR-001-portable-component-runtime.md) commits WasmCM to
running the Component Model in guest Wasm above a small core-engine
interface. That leaves the specific question: **what exactly does the
interface expose, and what does it deliberately not expose?**

Get this wrong in either direction and the architecture collapses:

- Too narrow: the guest cannot execute components at all.
- Too wide: the host has to understand Component Model concepts, which
  defeats ADR-001 and re-couples WasmCM to per-engine work.

## Decision

The core-engine boundary is captured by the WIT interface
[`wasmcm:host/core-engine@0.1.0`](../../wit/core-engine.wit). It:

1. Exposes **six resource kinds**: `module`, `instance`, `func`,
   `memory`, `table`, `global`. All are opaque, generation-checked
   handles. Raw host pointers never cross the boundary.
2. Exposes **~24 operations**: compile / module-imports / module-exports;
   instantiate + four typed export accessors; func-type-of + call; a
   memory family with bulk read/write, size, grow, and typed
   load/store helpers; a minimal table and global family;
   engine-capabilities.
3. Uses a **numeric callback-dispatch pattern** for host → guest calls
   into function imports rather than passing function references.
   See [`../dispatcher-frame.md`](../dispatcher-frame.md).
4. Enumerates trap kinds as a **canonical `trap-code` variant** with an
   `other(string)` escape hatch, so adapter-specific trap taxonomies do
   not leak into the portable runtime.
5. Exposes a **flat `engine-capabilities` record** for guest-side
   feature negotiation; the guest — not the host — is responsible for
   rejecting components that require absent features.

The following are **explicitly not** in the interface, and adding them
would violate this ADR:

- Any Component Model concept (WIT, canon, resources, own / borrow,
  post-return, type identity, package identity, worlds).
- Component-level linking or composition operations.
- Raw memory pointers or unmanaged references to host objects.
- Post-instantiation import rebinding (cyclic imports use the
  dispatcher pattern instead).
- Per-instance feature toggles (query-only is the portable minimum).
- Direct `funcref` install (would raise the engine floor
  unnecessarily; the dispatcher pattern is more portable).
- Streaming compile / instantiate (deferred to a possible future
  `core-engine-async` extension).

## Rationale

Each primitive is justified by an operation in
[`../phase-0/01-operation-inventory.md`](../phase-0/01-operation-inventory.md);
mapping tables are in
[`../phase-0/03-host-abi.md`](../phase-0/03-host-abi.md)
and [`../phase-0/04-endive-mapping.md`](../phase-0/04-endive-mapping.md).

Boundary-hardening rules:

- **Nothing about a component reaches the host.** The host may compile
  and instantiate core modules that the guest extracted from a
  component binary, but it never sees the component wrapper.
- **The guest owns all naming.** Import / export names, callback ids,
  resource-type ids, and adapter identifiers are guest concerns.
- **The host owns only object lifetime.** Handles are host-side; the
  guest calls a host destructor (per the WIT resource `drop`) to
  release them.
- **Trap surface is opaque + enumerated.** The guest handles the
  categorized trap, not the underlying exception object.

## Consequences

- New target runtimes are onboarded by implementing exactly this
  interface. See ADR-006 (Engine Independence, TBD).
- Adapter authors have a small, testable contract to satisfy. The
  Wasmtime-core adapter and the mock adapter (plan §22, §21) can both
  be validated against a shared conformance harness.
- Any future proposal to widen the interface must be justified by an
  operation from
  [`../phase-0/01-operation-inventory.md`](../phase-0/01-operation-inventory.md)
  and its ability to migrate an operation *out* of the host if it turns
  out to belong in the guest.

## Version discipline

- The interface is versioned as `wasmcm:host@0.1.0`. Breaking changes
  before v1.0 are allowed but must be justified in an amendment ADR.
- Preview-3-related additions (streams / futures / shared memory /
  thread scheduling primitives) will land in a sibling interface
  (`wasmcm:host/core-engine-async`), not by mutating this one, so
  v0.1 adapters remain functional against later WasmCM releases.

## Enforcement

Reviews of the host-facing side of any change must confirm:

1. No new host operation implies Component Model semantics.
2. No new host type embeds CM-specific concepts (WIT types, resource
   ownership, canon options).
3. Adapter code contains zero Component Model logic. Any adapter with
   more than trivial CM-aware code has drifted; fix the design, not the
   adapter.

If those checks fail during Milestones 1–8 despite Phase 0's Yes verdict,
this ADR must be reopened — the boundary is in the wrong place.
