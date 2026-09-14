# ADR-001 — Portable Component Runtime

- Status: **Accepted** (Phase 0)
- Date: 2026-07-21
- Supersedes: —
- Superseded by: —

## Context

The WebAssembly Component Model is currently supported by a small number
of native runtimes (Wasmtime, Jco, wasmedge with recent extensions, some
in-progress work in wamr and others). Component Model support in each of
those runtimes is implemented as a large body of engine-specific,
native-language code that sits below the core-Wasm execution layer and
consumes it directly.

Endive — WasmCM's first acceptance target — is a JVM-native core-Wasm
runtime with no Component Model implementation. Adding a native
Component Model implementation to Endive would be a significant, ongoing
engineering commitment and would only benefit Endive users.

The WebAssembly Component Model specification defines a **Canonical
ABI** that acts as a well-typed bridge between component-level values
and core-Wasm functions and memory. That is: the Component Model is
already, by design, an abstraction that sits above core Wasm. Wasmtime
itself takes advantage of this by generating core-Wasm adapter modules
for fused CM adapters.

If the Canonical ABI is fundamentally a program that translates values
across a core-Wasm boundary, and CM decoding / validation / linking /
type identity / resource tracking are all pure metadata operations, then
the Component Model runtime can — in principle — live in guest
WebAssembly, needing only a narrow set of core-engine primitives from
the host.

## Decision

**WasmCM implements the WebAssembly Component Model primarily as
portable guest WebAssembly, above a small, well-defined core-Wasm
engine interface.**

Specifically:

- All Component Model decoding, validation, type identity, alias
  resolution, import / export matching, canonical binding, canonical
  ABI marshalling logic, resource semantics, ownership tracking, and
  composition execute inside guest Wasm.
- The host implements only irreducible core-engine operations: compile
  a core module, instantiate one with imports, call an exported
  function, read / write linear memory, read / write tables and
  globals, and report traps.
- The host has no knowledge of Component Model semantics: no WIT, no
  canon, no resources, no ownership.

## Rationale

Phase 0 (see [`../phase-0/`](../phase-0/)) confirms the thesis:

- Of ~90 v0.1 CM operations, only 14 touch a core-engine primitive;
  the other ~76 are pure metadata / plan / bookkeeping.
- The proposed host ABI collapses to 6 resource kinds and ~24
  operations, with no CM-shaped concepts.
- Endive's public embedding API already implements every host
  primitive WasmCM needs (24 green / 10 yellow / 0 red).

Consequences:

- **Portability.** A new core-only engine can support the Component
  Model by implementing one small interface; it does not need to
  reproduce CM logic.
- **Correctness reuse.** One implementation of CM semantics is
  shared across every core engine, meaning correctness bugs are fixed
  in one place.
- **Independence from language-specific ecosystems.** Unlike Jco, the
  runtime does not require JavaScript to run components. The
  JavaScript environment becomes one of several possible core-engine
  substrates (via a JS adapter in Phase II).
- **Unmodified host requirement.** No target runtime needs
  Component-Model-specific changes to gain component support.

Costs:

- **Performance ceiling.** Every reference-path CM operation crosses
  the guest/host boundary at least once. Naïvely, a scalar call goes
  guest → host → core → host → guest. This is mitigated but not
  eliminated by generated core-Wasm adapters (ADR TBD, Milestone 10).
- **Guest-runtime overhead.** WasmCM itself must be compiled to Wasm,
  instantiated by the host, and loaded before any component runs.
  This is a one-time cost per host session.
- **Debuggability across the guest/host boundary.** Diagnostics
  require deliberate design (§27 of the plan) since the runtime lives
  in guest Wasm and the engine lives natively.

## Alternatives considered

**Alternative A — Native CM runtime per host.**

Implement Component Model support natively for each target
(Endive-in-Java, Wasmtime, etc.). Rejected: duplicates all CM
semantics; introduces per-host bugs; makes each new target a large
engineering investment; leaves Endive with a Java-native CM
implementation that Tegmentum would have to maintain forever.

**Alternative B — Port Jco to Rust/Wasm.**

Take Jco's transpilation-based architecture and translate it into a
Rust-authored, Wasm-compiled equivalent. Rejected: Jco's center of
gravity is JavaScript integration, and its architecture is shaped by
that. Reproducing Jco's shape into Wasm would inherit design decisions
we do not need and would obscure the novel contribution of this
project. See §35 of the implementation plan.

**Alternative C — Depend on native CM support in each engine.**

Wait for every target runtime to implement CM natively. Rejected: no
timeline exists for most targets; Endive's WASIp2 work is "ongoing";
this makes WasmCM's contribution zero.

## Status of the thesis

The thesis is **provisionally validated** by Phase 0 (design-level
analysis + Endive API mapping). It becomes **empirically validated**
when Milestone 8 executes a real component through WasmCM on unmodified
Endive.

Failure conditions that would invalidate the thesis are enumerated in
plan §46 and echoed in
[`../phase-0/06-feasibility-verdict.md`](../phase-0/06-feasibility-verdict.md)
§Failure conditions. If any of them materializes during Milestones 1–8,
this ADR must be revisited.
