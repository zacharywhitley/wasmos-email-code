# ADR-009 — WasmCM as a Component Model Compiler / Executor Pair

- Status: **Accepted** (architectural framing)
- Date: 2026-07-24
- Depends on: [ADR-001](ADR-001-portable-component-runtime.md),
  [ADR-004](ADR-004-adapter-emission-strategy.md),
  [ADR-006](ADR-006-wasmos-embedder-wit-surface.md),
  [ADR-007](ADR-007-r3-call-in-shape.md),
  [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md)
- Related: `crates/wasmcm-parser/`, `wasmcm-validator/`,
  `wasmcm-ir/`, `wasmcm-canonical/`, `wasmcm-adapter-gen/`,
  `wasmcm-runtime/`, `wasmcm_runtime_guest.wasm`,
  ADR-004's R3/R4 bench numbers.

## Context

Four ADRs (004, 006, 007, 008) plus the two architectural pillars
have been converging on a shape the codebase hasn't named. The
project has been describing itself as "a portable Component Model
runtime" — which is accurate but leaks the wrong mental model.
Under the runtime framing, the ongoing work reads as:

- Runtime that parses components.
- Runtime that walks the Canonical ABI per call (interpreter path in
  `marshal.rs`).
- Runtime that optionally generates + caches specialized adapters
  (M10 R1-R3, per ADR-004).
- Runtime that has a "hot path" and a "cold path" that must agree.

The pattern that keeps appearing under that framing:

- M10 R3's honest bench outcome ("closes R2 regression, matches
  interpreter, does not beat it"). The interpreter's per-call
  type-walk is dominated by `engine.call` because the walk is being
  redone per invocation.
- Task 36's runtime-guest ships both raw C-ABI externs AND a WIT
  export surface (ADR-008 hybrid) — two representations of the same
  wiring, one for transport, one canonical.
- Task 27's `wasmcm-tools.component.wasm` pattern: a *guest*
  component that runs the same parse/inspect/validate/subtype code
  that used to live only in the native CLI.
- The parallel-agent scaffolds for Rust, JVM, and Node embedders
  each re-derive the same thing: "how does my embedder consume the
  wiring the runtime-guest expresses?"

Every one of these makes more sense under a compiler/executor lens
than under a runtime lens.

Independently, `jco transpile` and `wasmtime::Engine::precompile_component`
demonstrate the same underlying operation from different vantages:

- `jco transpile`: partial-evaluates a component against generic CM
  semantics + a specific WIT surface, emits specialized JavaScript
  + core-Wasm modules. Runtime path is a thin loader.
- `wasmtime` AOT: partial-evaluates a component against Wasmtime's
  own compiler; emits engine-config-pinned native-code artifact.
  Deliberately non-portable, unsafe to deserialize from untrusted
  sources.

Both are Component Model compilers. Their difference is *what they
compile to*.

## Decision

**WasmCM is a Component Model compiler / executor pair, not a
runtime. Its compilation target is portable core WebAssembly.**

Formal contract:

- **WasmCM Compiler:** `Component → executable plan (plan.wasm) +
  slot manifest`
- **WasmCM Executor:** `plan.wasm + [slot bindings] → instance`

The two operations are one abstraction split by lifecycle. There
is no separate "runtime mode" vs "AOT mode" implementation:

- **Dynamic loading** = `Executor(Compiler(component_bytes))` with
  cache lookup by content-hash. AOT is a cache miss's *inverse*.
- **AOT deployment** = `Compiler` runs at build time, `plan.wasm`
  is persisted / distributed / cached, `Executor` runs at
  deployment.
- Same compiler code. Same executor code. Same optimization
  pipeline. Cache placement is the only degree of freedom.

Compilation pipeline (the pieces already exist as separate crates
today — this ADR names them as a pipeline, not new work):

```
parse (wasmcm-parser)
  → validate (wasmcm-validator)
    → resolve component graph (wasmcm-ir)
      → canonical ABI lowering (wasmcm-canonical marshal + flatten)
        → adapter emission (wasmcm-adapter-gen; ADR-004/007)
          → adapter fusion (ADR-004 R4 fused lift-then-lower)
            → memory layout / direct-wiring analysis
              → resource identity resolution
                → emit plan.wasm
```

`plan.wasm` is:

- A **core Wasm module** (or a small collection thereof, with a
  module-index manifest). Runnable on any core-Wasm engine that
  can host the executor.
- **Resolved structure with explicit deployment slots.** Static
  component structure baked in; capability / environment binding
  stays late.
- **Content-addressable.** Compiler output is deterministic in
  `(component_bytes, compiler_version, options)`.
- **Portable.** Distinguishes WasmCM's AOT artifact from
  Wasmtime's `.cwasm` (engine-config-pinned native code).

Executor contract:

```
executor.instantiate(plan_wasm, [
    (slot_name, slot_impl),
    ...
]) -> Instance
```

Slots correspond to unresolved component imports at compile time:
concrete WASI-family interfaces, host provider handles, capability
bindings. The executor is small: load `plan.wasm` into the
underlying engine, wire slot implementations into its declared
imports, hand back an `Instance`.

## Rationale

**One implementation, one optimization pipeline.** The alternative
(a dynamic loader and an AOT compiler) is two implementations of
CM semantics with correctness drift at every optimization.

**M10's R3 numbers are the diagnosis this framing predicts.** The
"generated adapter matches interpreter but doesn't beat it"
outcome on tiny shapes happens because the compiler is running
per-call, not once at plan-emit. Under compile-once/execute-many,
marshalling specialization compounds; the interpreter's per-call
type-walk cost goes away because the walk happened at compile.
`engine.call` becomes the only cost paid at execution — as it
should. R3's bench numbers become baseline data for what compiler
warm-cache dispatch *should* look like once the pipeline is
factored around plan emission.

**Adopts the jco insight without paying its cost.** jco moves CM
resolution + linking + specialization from runtime to build time —
the win. jco's artifact is bespoke JavaScript — the cost (JS lock-in,
one engine target). WasmCM's artifact stays core Wasm — same win,
different cost profile.

**Matches Wasmtime's AOT design point without adopting its
constraints.** `Engine::precompile_component` proves the "move
compilation before deployment" pattern is well-founded. It's
deliberately non-portable because native code has to be. `plan.wasm`
sits in the same design point except its output is portable
WebAssembly.

**Clarifies what `wasmcm_runtime_guest.wasm` *is*.** Today the blob
is `compiler.wasm ∪ executor.wasm` fused for packaging convenience.
Under this ADR that's not accidental — it's a legitimate build
target for embedders that want both roles in one artifact.
Splitting them is an optimization (executor-only deployments get
much smaller code), not a redesign.

**Reframes the intro sentence.** *"WasmCM is a portable Component
Model runtime"* becomes *"WasmCM is a Component Model
compiler / runtime whose target is core WebAssembly."* Materially
stronger — distinguishes cleanly from jco (JS + core Wasm target)
and Wasmtime AOT (native code, engine-pinned target).

## Consequences

**Positive:**

- The M10 work (R3/R4) recasts as "compiler pipeline optimization,"
  not "hot-path runtime trick." R3.1's plan-side variant coverage
  and R4.1's fused emission are compiler passes that produce a
  more-optimized `plan.wasm`. The bench harness gains a new axis:
  compile-time cost vs execution-time cost.
- `wasmcm_tools.component.wasm` (Task 27) is a canonical example:
  the compiler-side introspection + validation code shipped as a
  guest component consumed via generated bindings. Any embedder
  gets it for free.
- ADR-008's WIT-canonical export gains a companion. Executor
  surface = `wasmos:host/embedder`. Compiler surface = a companion
  `wasmos:host/compiler` (or `wasmos:tools/compiler`, TBD) — same
  ADR-006 shape, same bindgen pipeline, same per-embedder
  ergonomics.
- Content-addressable `plan.wasm` enables a package-manager-style
  distribution model. A build pipeline populates a shared cache;
  runtimes load plans from cache by hash. WasmOS's artifact store
  becomes a natural fit.
- Deployments that forbid runtime compilation (some Cloudflare
  Workers configurations, some embedded targets, some sandboxed
  hosts) get a legitimate deployment shape: ship pre-compiled
  `plan.wasm` + executor, skip the compiler entirely.

**Negative:**

- Terminology work: docs, ADRs, milestones that say "runtime"
  should stop meaning "the whole thing" and start meaning
  "executor." Follow-on doc-editing pass.
- The compiler needs to distinguish statically-knowable structure
  from deployment-bound capability, which is design work
  ADR-006/008 partly did but didn't formalize. Slot manifest
  schema is a follow-on.
- Precise `plan.wasm` format needs pinning. Options: (a) a plain
  core Wasm module with a custom section holding the slot
  manifest; (b) a component wrapping the modules; (c) a
  content-addressable directory of core modules + a manifest
  file. Follow-on ADR (ADR-010?) will decide.
- Compiler and executor being separately-versioned artifacts
  raises version-negotiation questions. `plan.wasm` should carry a
  compiler-version marker; the executor loading it should refuse
  incompatible versions. Follow-on.

**Neutral:**

- Existing crates keep their names and functions. This ADR names
  the pipeline; it doesn't rename any code.
- `wasmcm-adapter-gen` is a compiler pass. `wasmcm-runtime` today
  is executor + inline compiler frontend. Splitting is a
  follow-on optimization, not a prerequisite.

## Rejected alternatives

- **Keep the "runtime" framing.** Accurate but misleading; every
  ADR-004/006/007/008 discussion has been the compiler/executor
  distinction under different words. Not adopting it just means we
  keep having the same conversation.
- **Target native code (Wasmtime-style AOT).** Loses portability,
  duplicates Wasmtime's mature work, defeats the whole reason
  WasmCM exists.
- **Target JavaScript (jco-style).** Loses portability the other
  direction. Also duplicates existing work.
- **Two implementations, "dynamic runtime" and "AOT compiler."**
  Correctness drift at every optimization. Non-starter under the
  pillars.

## Deferred (explicitly not decided here)

- Exact `plan.wasm` container format. Plain module vs component
  vs directory. Own ADR when the compiler pipeline is refactored
  around plan emission.
- Compiler/executor split inside `wasmcm_runtime_guest.wasm`. The
  fused blob keeps working; splitting is optimization, not
  correctness.
- Slot manifest schema. Should describe: unresolved imports by
  interface name + kind, resolved-type identity, expected capability
  shape. Interacts with WASI 0.2's capability model.
- Compiler-version compatibility policy. Same-major = compatible
  vs strict-version-pin vs semantic-version-with-capability-set.
- Cache invalidation / storage design. Content-addressable is the
  primitive; concrete policy (local FS cache, distributed cache,
  shared read-only cache) is deployment concern.
- Whether the compiler itself needs to be a guest component
  (`wasmos-compiler.component.wasm`) or stays as a Rust library
  called via native FFI. Under [[wasmos-fold-work-into-guest]] the
  answer is probably yes — same pattern as `wasmcm-tools.component.wasm`.
