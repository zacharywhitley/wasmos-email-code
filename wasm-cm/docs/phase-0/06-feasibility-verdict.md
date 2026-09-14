# 06 — Feasibility Verdict

The Phase 0 gate asks:

> Can WasmCM provide meaningful, standards-conformant Component Model
> execution on unmodified Endive?

## Verdict

**Yes.** No architectural blocker has been identified.

## Evidence

Drawn from the preceding five deliverables:

1. **The Component Model factors cleanly along the thesis line.** Of
   the ~90 operations in the v0.1 scope (see
   [01-operation-inventory.md](01-operation-inventory.md) §Summary
   counts), only **14 touch a core-Wasm engine primitive**. The other
   **~76 are pure metadata / plan / bookkeeping** and are candidates to
   execute inside guest Wasm. See
   [02-classification.md](02-classification.md).

2. **The host bucket collapses to a small primitive set.** The proposed
   `wasmcm:host/core-engine@0.1.0` interface has 6 resource kinds and
   ~24 operations, with no CM-shaped concepts in it. See
   [`wit/core-engine.wit`](../../wit/core-engine.wit) and
   [03-host-abi.md](03-host-abi.md). By comparison a naive port of
   Wasmtime's Component API would export tens of CM-typed operations.

3. **Endive already provides every primitive the host ABI needs.** All
   24 primitives map to concrete public Endive Java API calls with
   file:line citations. **Zero primitives are `red`**; 10 are `yellow`
   (adapter must add trap-message parsing, funcref/externref
   dispatch, dispatcher marshalling); the remaining 24 are `green`
   direct fits. See [04-endive-mapping.md](04-endive-mapping.md).

4. **The two load-bearing Endive primitives are demonstrably green.**
   - Dynamic function imports that re-enter guest logic:
     `WasmFunctionHandle` is a `@FunctionalInterface` receiving the
     calling `Instance` (`WasmFunctionHandle.java:8`);
     `ImportFunction.exportAsImport(...)` at
     `ImportFunction.java:113` already implements the exact
     "import body invokes another instance's export" pattern.
   - `realloc` + memory write before a call: `Memory.write` /
     `Memory.grow` / `ExportFunction.apply` combined —
     `WasiPreview1Test.java:117-127` demonstrates the *exact* WasmCM
     pattern live (Javy component's `canonical_abi_realloc` called
     from Java, buffer written, then module invoked).

5. **The eight Endive gaps are workarounds, not blockers.** All eight
   have adapter-side or v0.1-scope workarounds; five would be
   nice-to-have upstream contributions; none is required for
   correctness. See [05-endive-gaps.md](05-endive-gaps.md).

## What this verdict does not claim

- It does not claim WasmCM will be fast. Reference-path performance
  through the generic `call(list<value>)` primitive will be
  disappointing on hot paths. Milestone 10 (generated core-Wasm
  adapters) is the plan's answer, and the WIT is drafted so that
  optimization does not require changing the boundary.
- It does not claim WasmCM will match every current Component Model
  feature. v0.1 targets synchronous / Preview 2. Async, threads,
  streams, futures, error-context, shared-everything, and GC-specific
  ABI extensions are explicitly out of v0.1 (marked 🔀 / 🧵 / 🧵② / GC
  throughout the inventory) and will land in a sibling
  `core-engine-async` interface later.
- It does not claim the Endive adapter is trivial. The
  guest-dispatcher marshalling, the trap-message categorizer, the
  ref-typed call handling, and the cyclic-import closure logic are
  all real adapter code — but all of them are engine adapter code, not
  Endive modifications and not portable-runtime code.
- It does not claim the WIT is final. The `v0.1.0` version signals
  intent to iterate; Milestones 1–3 will exercise the ABI against
  real components and refinements are expected.

## Failure conditions

The plan (§46) enumerates conditions under which the current architecture
would need to be re-evaluated. Phase 0 finds none of them present:

| Failure condition (§46) | Present? | Notes |
|---|---|---|
| Host interface must effectively reproduce the entire Component Model | **No** | Host ABI has zero CM-shaped operations. |
| Canonical adapter execution requires pervasive engine-specific host logic | **No** | Adapter is pure Endive plumbing. All CM logic (lift / lower / resource ops) is guest. |
| Endive cannot expose necessary core operations even through its embedding API | **No** | 100% of primitives map (24 G, 10 Y, 0 R). |
| Guest/host transitions make the design intrinsically unusable and generated adapters cannot eliminate them | **Not established either way** | v0.1 reference path is slow by design. Milestone 10 exists precisely to answer this via generated adapters; Wasmtime's own use of generated core-Wasm adapters is prior art that suggests the technique works. |
| Portable resource semantics cannot be maintained independently of host implementation | **No** | Resource tables are guest data structures; the only host touch is `call(dtor-func, [rep])` — the guest chooses when. |
| Host needs direct knowledge of WIT type structure for ordinary calls | **No** | Host never sees WIT. Calls carry core-Wasm values only. |

## Milestone 0 exit criterion

The plan's exit criterion for Milestone 0 reads:

> No architectural blocker has been identified that requires Endive
> itself to understand the Component Model.

**This criterion is satisfied.** Proceed to Milestone 1 (Component
Decoder).

## Follow-on work

The natural next step is to make the informal designs above concrete:

1. Author ADR-002 (Core Engine Boundary) formalizing the decisions in
   [03-host-abi.md](03-host-abi.md). Content is largely already there;
   ADR is the durable form.
2. Freeze the dispatcher-frame byte layout (this is the load-bearing
   informal spec left un-nailed in [03](03-host-abi.md) §The dispatcher
   pattern).
3. Scaffold the Cargo workspace per plan §6 and start Milestone 1 with
   `wasmparser` as the initial parser candidate.
4. Build the mock engine (plan §21) in parallel with the Endive
   adapter skeleton (plan §19), driven by the same
   `wasmcm:host/core-engine` interface, so WasmCM can be developed
   against the mock and only later validated against Endive.
