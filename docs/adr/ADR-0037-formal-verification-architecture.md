# ADR 0037 — Formal verification architecture for wasm-cm

- **Status:** Accepted (2026-10-08)
- **Date:** 2026-10-08
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0022-cm-linker-sharing.md` — the Component Model linker
  surface this verification work consumes but does not reshape,
  `docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md` — the
  runtime-adapter boundary; the differential oracle for FV-WP08 runs
  through the existing `runtime/differential` seam rather than opening a
  new wasmtime path,
  `docs/adr/ADR-0030-sys-compose-emit.md` — the sys-compose IR this ADR
  does **not** collapse into "component-ir" naming,
  `docs/design/component-opt-roadmap.md` — the optimization pass manager
  the FV-WP10/12 verification contracts eventually hang off of,
  `verification/component-model/README.md` — the operational home for
  the TLA+ sources, manifests, fixtures, and reports this ADR authorizes
  (this ADR is the decision; the design detail lives alongside the
  artifacts).

## Context

`wasm-cm` carries the semantic weight of the Component Model inside
WasmOS: resource tables with generational handles and lend-counter
scope enforcement (`wasm-cm/crates/wasmcm-resources`), the canonical ABI
(`wasmcm-canonical`), instantiation and linking (`wasmcm-linker`,
`wasmcm-runtime`), and the Component IR that `component-opt` rewrites
in `crates/component-opt`. Four non-trivial classes of correctness
property run through these crates:

1. **Resource lifecycle** — ownership, transfer, borrow scope,
   destructor dispatch, stale-handle protection. Local to
   `wasmcm-resources` today, but exercised across the runtime boundary
   whenever a borrow outlives its owning call frame.
2. **Linking and instantiation** — dependency readiness, import-type
   compatibility, failure cleanup, deterministic resolution.
3. **Canonical ABI** — lift/lower value correctness, memory lifetime,
   post-return cleanup, resource-handle translation.
4. **Capability authority** — the invariant that composition and
   instantiation cannot amplify authority beyond what the host grants
   (ADR-0021, ADR-0026).

The current test strategy covers each of these as Rust unit tests and,
for the differential path, as cross-adapter runs through
`runtime/differential`. That caught real bugs (the TPM2_Sign one-hex-digit
dispatch typo; the F2 version-skew wrapper-import drop) but it has two
structural limits:

- Negative traces are hand-written. Every test is a point sample. The
  bug that lives one step away from any existing test is invisible to
  the test suite until a human writes a trace that reaches it.
- Optimizer rewrites in `component-opt` carry semantic obligations that
  are not currently expressed in code. The passes assert their legality
  by convention and reviewer judgment. When a pass claims
  `lift(lower(x)) ≡ x`, nothing fails CI if the "equivalence" ignores
  an observable allocation, a resource transfer, or a trap.

The pasted v1.0 design doc proposes a formal verification framework
addressing both of these. It is substantial (8–13 engineering weeks
total scope) and introduces TLA+, TLC, Z3, and a new Rust orchestrator
crate. Before building any of it, this ADR records the architectural
decisions that must hold whatever the eventual scale.

## Decision

Introduce a formal verification subsystem as a **development-time**
capability of WasmOS. It specifies critical `wasm-cm` state machines in
TLA+, verifies them with TLC (and optionally Apalache), reasons about
transformation preconditions with Z3, and connects every model result
to the Rust implementation through canonical trace replay and
differential testing.

### Architectural invariants

The design doc records twelve architectural decisions (FV-001 through
FV-012). This ADR adopts them as binding invariants on the subsystem:

| ID     | Invariant                                                                                               |
| ------ | ------------------------------------------------------------------------------------------------------- |
| FV-001 | TLA+ is the authoritative specification language for selected operational state machines.               |
| FV-002 | Rust remains the authoritative production implementation.                                               |
| FV-003 | Formal models are small, compositional, and explicitly scoped.                                          |
| FV-004 | TLC is the initial explicit-state model checker.                                                        |
| FV-005 | Apalache is an optional symbolic checker, introduced only where it provides measurable value.           |
| FV-006 | Z3 handles symbolic predicates, optimization preconditions, and bounded equivalence problems.           |
| FV-007 | Counterexample traces are convertible into executable Rust tests.                                       |
| FV-008 | Verification artifacts are deterministic and reproducible.                                              |
| FV-009 | No TLA+, JVM, Apalache, or Z3 dependency is introduced into deployed WasmOS components.                 |
| FV-010 | Verification is integrated with the existing Component IR pass manager and testing infrastructure.     |
| FV-011 | All model assumptions, abstractions, and verification bounds are recorded.                              |
| FV-012 | Model conformance and implementation conformance are reported separately.                               |

FV-009 is the hardest constraint. The verification subsystem is a
cargo workspace member like any other, but no production crate in the
workspace may depend on it, and the crate itself must not pull a JVM
or Z3 process onto any runtime path. The dependency direction is:

```text
cm-verification
    ├── wasm-cm (crates/wasmcm-*)
    ├── component-ir
    └── component-opt

wasm-cm              ──X──> cm-verification
component-ir         ──X──> cm-verification
component-opt        ──X──> cm-verification
```

Where instrumentation on a production crate is needed, it lives behind
a non-production `verification-hooks` feature that MUST NOT alter
execution semantics. `cargo check -p <prod-crate>` with the default
feature set must build without `cm-verification` installed.

### Verification status is a four-way distinction

The design doc defines a `VerificationStatus` enum with explicit
variants. This ADR adopts that discipline: a bounded TLC pass is
**not** a proof over the Rust implementation, a `Proven` SMT result is
**not** valid if the encoding omits observable behavior, and a tool
timeout is **not** a pass. The four distinct terminal states a
verification run can report are:

- `PassedBounded` — no violation found inside the stated bounds.
- `ProvenWithinFormalModel` — proof obligation discharged under the
  stated assumptions.
- `CounterexampleFound` — a concrete trace exposes a model violation.
- `ImplementationMismatch` — the Rust implementation diverges from the
  model on a replayed trace.

`Inconclusive`, `Unsupported`, and `InfrastructureFailure` are explicit
non-terminal states. CI treats them as "block or waiver" per §16.4 of
the design; verification MUST NOT silently pass because a tool failed.

### Semantic contracts as first-class artifacts

Every formal model has a YAML manifest at
`verification/component-model/manifests/<id>.yaml` naming:

- The TLA+ specification and configuration.
- Declared safety and liveness properties (resolved against operator
  names in the module).
- Explicit assumptions and bounds.
- The implementation crate and adapter the manifest replays against.
- Verification policy (TLC required, Apalache optional, trace replay
  required).

The orchestrator rejects manifests with unresolved property names,
missing configurations, or unknown schema versions. The manifest is
the authoritative input for every verification tier (fast / standard /
deep / release).

### Observable-behavior envelope

Behavioral equivalence is defined over an **observation alphabet**,
not raw execution. The observable categories (§4.2 of the design) are
calls, returns, traps, resources, memory effects, capabilities,
concurrency ordering, host effects. Execution time, memory
consumption, and allocation count are **not** semantic observations
unless an explicit contract makes them so. Every optimizer pass that
claims equivalence must do so against this envelope — SMT encodings
that drop traps, resource operations, or host effects are
`Unsupported`, never `Proven`.

### Scope: build now vs. build later

Three staging bands:

**Build now (this arc):**
- Semantic inventory of `wasmcm-resources` and the observable-behavior
  envelope.
- Pinned TLA+/TLC toolchain and `verification/component-model/`
  directory structure.
- Initial TLA+ `ResourceLifecycle.tla` covering ownership, transfer,
  borrow lease/release, destruction.
- Canonical trace schema and Rust replay adapter against the real
  `wasmcm-resources` crate.
- `cm-verification` crate scaffold with manifest validation, trace
  replay, and the `wasmos verify cm` CLI surface.
- CI workflow with PR-tier verification (Rust tests + manifest
  validation; TLC run gated behind opt-in toolchain install).

**Build next (follow-on arcs, decision deferred):**
- Instantiation and linking model (FV-WP07) with the differential
  oracle wiring through `runtime/differential` rather than a new path.
- Canonical ABI value/memory/lifecycle contracts (FV-WP09).
- Component IR verification contracts attached to `component-opt`
  passes (FV-WP10/12) with Z3 equivalence backend (FV-WP11).

**Build when justified:**
- Async lifecycle model (FV-WP14).
- Capability authority model (FV-WP13) — only when a concrete
  authority-amplification question in `wasmos-authority-model` /
  `wasmos-capability-authority` cannot be answered by existing tests.
- Apalache integration.

The build-when-justified band exists because the design doc warns
against verification-framework sprawl (§20.7). Each extension past the
first FV-1 slice must identify the specific invariant it protects, the
decision it supports, or the defect class it eliminates.

## Consequences

### Positive

- `wasmcm-resources` acquires an executable semantic specification
  separate from its Rust implementation. The pair catches bugs that
  neither alone could.
- Counterexample traces become permanent regression fixtures; the
  "bug one step away from any existing test" class shrinks over time.
- Future optimization passes in `component-opt` get a mechanical
  framework for declaring their semantic obligations. The pass author
  states what they preserve; the harness enforces it.
- The verification manifest schema makes the gap between "the model
  passed" and "the Rust implementation passed" visible per run. §17.2
  reporting rules apply.

### Negative

- A new tool surface (TLC, Z3) that developers may need installed to
  run deep verification locally. Mitigated by FV-009 (no runtime
  dependency) and by the toolchain pin in
  `verification/component-model/tools/toolchain.json`.
- Cross-workspace path dependencies: `cm-verification` lives in the
  top-level workspace but reaches into `wasm-cm/crates/wasmcm-*` via
  path dependencies that cross the nested-workspace boundary. The
  existing `runtime/differential` → `wasm-cm` pattern already does
  this; `cm-verification` follows the same convention.
- Review cost for new `component-opt` passes rises slightly: a pass
  touching resource or ABI semantics is expected to declare its
  verification contract (strategy, preconditions, preserved
  properties) in metadata, even if the automated check is not yet
  wired. This is a style change, not a hard gate until FV-WP10 lands.

### Non-goals

- **Not** a proof that `wasm-cm` is bug-free. Bounded model checking
  is bounded. §17.2 reporting rules make this distinction
  unmistakable in every evidence bundle.
- **Not** a competing Component Model implementation. The TLA+ models
  specify contracts for the production `wasmcm-*` code; test adapters
  invoke the production implementation rather than reproducing it.
- **Not** a replacement for the existing differential tests.
  `tests/differential` in `wasm-cm` and `runtime/differential` at the
  top level remain the oracle paths for cross-adapter conformance.
  Formal verification complements them; the design doc's Rule 9 (§21)
  explicitly forbids duplicate infrastructure.
- **Not** a runtime subsystem. FV-009 is non-negotiable: no production
  crate depends on `cm-verification`, and `cm-verification` has no
  path into any binary that ships.

### Repository layout

```text
wasmos/
├── crates/
│   └── cm-verification/           # Rust orchestrator (dev-time only)
├── verification/
│   └── component-model/
│       ├── README.md
│       ├── contracts/             # Observation + per-domain contracts
│       ├── tla/                   # TLA+ sources + .cfg
│       ├── smt/                   # Z3 problems (added when FV-WP11 lands)
│       ├── manifests/             # Per-contract YAML manifests
│       ├── fixtures/              # Hand-authored + generated traces
│       ├── tools/                 # Toolchain pin + install.sh
│       └── reports/               # Gitignored evidence bundles
└── .github/
    └── workflows/
        └── component-verification.yml
```

The nested-workspace crates under `wasm-cm/crates/wasmcm-*` are
consumed as path dependencies from `cm-verification`; the resource
replay adapter imports `wasmcm-resources` directly rather than copying
its semantics.

### Rollout

Phase 0 (semantic inventory + toolchain + crate scaffold) and Phase 1
(FV-1 Resource Semantics vertical slice) land together in this arc.
Phases 2–5 are deferred: each requires its own ADR follow-on or an
explicit decision in this ADR's status block.

The arc is complete when the FV-1 exit criteria in §22 of the design
are met:

- `ResourceLifecycle.tla` runs under TLC without invariant violations
  on documented bounds.
- A deliberately defective transfer or stale-handle variant produces
  a counterexample.
- Counterexample traces replay against `wasmcm-resources` and
  reproduce the implementation defect, when one is injected.
- CI fails on required invariant violations and on implementation
  mismatches, and never silently passes a tool failure.
- The reports clearly separate verified properties, replayed
  behaviors, and unverified assumptions.
