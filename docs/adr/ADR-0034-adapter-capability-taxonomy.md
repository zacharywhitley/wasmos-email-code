# ADR 0034 — Adapter capability-taxonomy: `CapabilityUnavailable` at construction vs `MissingImport` at call site

- **Status:** Accepted (2026-09-26)
- **Date:** 2026-09-26
- **Related:** [ADR-0029](ADR-0029-runtime-abstraction-wasmtime-versioning.md)
  §7.1 (the abstraction serves non-wasmtime runtimes); second-adapter
  arc (`docs/design/runtime-abstraction/second-adapter-arc.md`);
  friction-ledger entry #5

## Context

The second-adapter arc's Slice 4 differential test surfaced a
concrete semantic divergence between wasmtime v48 and wamr-cm.
Both adapters correctly handled the operation "call
`wasi:cli/run.run` on a component with no WASI import declared,"
but they surfaced the failure through different `RuntimeError`
variants:

- **wasmtime v48**: returned `RuntimeError::MissingImport { interface:
  "wasi:cli/run@0.2.0", method: "run" }` — a per-call error, at the
  moment the call is attempted, naming the specific import the guest
  is missing.
- **wamr-cm**: returned `RuntimeError::CapabilityUnavailable {
  required: CapabilityId("wasi:p2") }` — a construction-time /
  capability-negotiation error, from the adapter's own
  `RuntimeMetadata` capability declaration.

Both behaviours are architecturally honest. wasmtime has WASI wired
and can genuinely report which specific import the guest expected;
wamr-cm has no WASI wiring at all and honestly declares
`wasi:p2` unavailable at construction time. Neither is "wrong."

But consumers pattern-match on the `RuntimeError` variant. A
consumer that specifically catches `MissingImport` to fall back
to a different world silently fails on wamr-cm; a consumer that
guards on `CapabilityUnavailable` before instantiation silently
misses wasmtime's per-call surface.

The immediate fix was pragmatic: the conformance check
(`invocation.call_wasi_command_on_empty_guest_missing_import`)
now accepts both variants (`1ac676714`). But that's a
one-check fix, and future divergences of the same shape will
recur across every consumer pattern-matching on runtime errors.

## Decision

**Adapters SHOULD prefer `CapabilityUnavailable` at construction
time over `MissingImport` at call time for capabilities they do
not wire at all.** The rationale:

1. **Honesty about the abstraction.** `CapabilityUnavailable`
   says "this adapter doesn't ship the capability you're asking
   for"; `MissingImport` says "this specific guest doesn't have
   an import that would satisfy this call." When the adapter
   ships nothing that COULD satisfy the call, the first is
   truer.

2. **Early rejection.** Construction-time capability negotiation
   lets consumers refuse an unusable adapter BEFORE they spend
   resources compiling components and instantiating them. That
   matches the ADR-0029 §7.1 stance that consumers should
   accept adapters based on declared capabilities, not discover
   them by trial and error.

3. **Cross-adapter uniformity.** A future browser adapter that
   doesn't ship a threads runtime, a WAMR adapter that doesn't
   ship async, etc. all face the same question. A single
   convention lets consumers write one guard.

**Corollary:** consumers SHOULD accept BOTH variants when
their catch is "adapter can't do the thing" (whichever specific
reason applies). The conformance suite adopted this pattern for
divergence #5; other suites and consumer catches SHOULD do the
same.

**Corollary 2:** `MissingImport` is still the right variant when
the adapter DOES wire the capability but the specific guest
doesn't declare the import. E.g., wasmtime v48 shipping WASI +
being handed a non-WASI component — `MissingImport { wasi:cli/run.run
}` is a factually correct diagnostic about the specific guest.

## Non-goals

- **Retroactive migration.** Existing adapters (wasmtime v48,
  wasmtime-edge) that ship WASI and legitimately produce
  `MissingImport` should keep doing so. The new convention only
  applies where the adapter genuinely has NOTHING wired.
- **Enforcing at compile time.** Cargo's feature system can't
  see runtime-error variant choice; enforcement is convention +
  differential-test observation. If a future adapter drifts,
  the conformance suite's dual-accept pattern surfaces it.

## Consequences

- The conformance suite's `MissingImport`-expecting checks
  should be audited + updated to accept both variants where the
  operation could legitimately be answered by either.
- Future adapters get a clear convention: declare capabilities
  you don't ship as absent in `RuntimeMetadata.capabilities`;
  return `CapabilityUnavailable` from methods that require
  those capabilities.
- The friction-ledger entry #5 (`docs/design/database-api/
  friction-ledger.md`) closes with this ADR as the resolution
  reference.

## Precedent

The `runtime/wamr/` adapter (core-Wasm only, LANDED 2026-08-30)
already followed this convention: `WamrRuntime` declares only
the capabilities it wires (initially just `wasmos:async`), and
every gated method returns `CapabilityUnavailable`. The
second-adapter arc's wamr-cm inherited this discipline. This
ADR ratifies the pre-existing practice + extends it to a
project-wide guideline.
