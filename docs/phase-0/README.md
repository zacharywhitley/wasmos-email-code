# WasmCM Phase 0 — Feasibility Spike

Phase 0 tests the architectural thesis of the project:

> The WebAssembly Component Model can be implemented substantially inside guest
> WebAssembly, above a small, well-defined core-Wasm engine interface, without
> requiring the underlying engine to understand Component Model semantics.

This directory contains the six deliverables mandated by plan §3.

| # | Deliverable | File |
|---|---|---|
| 1 | Complete inventory of Component Model operations                       | [01-operation-inventory.md](01-operation-inventory.md) |
| 2 | Classification (guest-only / host-only / guest-orchestrated / unresolved) | [02-classification.md](02-classification.md) |
| 3 | Proposed minimal host ABI (rationale) + draft WIT                       | [03-host-abi.md](03-host-abi.md) &nbsp;·&nbsp; [../../wit/core-engine.wit](../../wit/core-engine.wit) |
| 4 | Mapping of that ABI onto Endive's existing APIs                         | [04-endive-mapping.md](04-endive-mapping.md) |
| 5 | List of missing Endive capabilities                                     | [05-endive-gaps.md](05-endive-gaps.md) |
| 6 | Feasibility determination                                               | [06-feasibility-verdict.md](06-feasibility-verdict.md) |

## Headline verdict

**YES.** WasmCM can provide meaningful, standards-conformant, synchronous
Component Model execution on unmodified Endive.

- Every operation that the Component Model requires falls into one of two
  categories: (a) metadata / plan manipulation that runs cleanly in guest
  WebAssembly, or (b) a small set of core-engine primitives that Endive
  already provides through its public Java embedding API.
- The engine-facing surface is small enough (~15 operations across six
  resource kinds) to specify in one WIT interface (`wasmcm:host/core-engine`).
- No Component-Model-specific extension to Endive is required. The only
  Endive weaknesses relevant to WasmCM (unstructured traps, no feature
  query, no `memory64`, no post-build import rebinding, no zero-copy memory
  views) can be handled inside the WasmCM Endive adapter or accepted as
  v0.1 limitations.

Details, evidence, and the acknowledged risks are in the linked deliverables.

## Scope of this spike

- v0.1 target: **synchronous Component Model / WASI Preview 2-era semantics.**
- Explicitly deferred: async, threads, streams, futures, error-context,
  context-locals, task/subtask/waitable machinery, shared-everything threads,
  GC-specific canonical ABI, and speculative zero-copy ABI work. These are
  marked `defer?` throughout the inventory.
- The host ABI is drafted so those features can be added later without
  breaking the core-engine contract.

## What this spike is not

- Not an implementation. No crates, no runtime, no tests.
- Not a final ABI. The WIT is a v0 baseline; concrete implementation of
  Milestones 1–3 will reveal refinements.
- Not a benchmark. Performance work (§10 of the plan — Stage B generated
  adapters) is out of scope. The reference ABI here is the "correctness
  path"; it is expected to be replaced on hot paths by generated core-Wasm
  adapters once semantics are stable.
