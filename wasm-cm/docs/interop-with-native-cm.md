# Interop with native-CM engines

Position paper on how WasmCM coexists with WebAssembly runtimes that
already implement the Component Model natively (Wasmtime today; parts
of WAMR and WasmEdge in progress). Argues that WasmCM is worth
running on those engines too — and sketches four ways to combine
WasmCM with a native CM stack when maximum speed matters.

- Referenced by:
  [ADR-001 — Portable Component Runtime](decisions/ADR-001-portable-component-runtime.md),
  [ADR-002 — Core Engine Boundary](decisions/ADR-002-core-engine-boundary.md).
- Status: **Draft**. Positions the project; does not commit to an interop
  implementation. Any concrete accelerator ABI would land in its own ADR.

## The question

ADR-001 accepts WasmCM's central bet: the Component Model runs as
portable guest Wasm above a small core-engine ABI. That story is
straightforwardly compelling on engines that lack native CM support
(Endive, V8 in browsers and Workers, older WAMR builds).

It is less obviously compelling on engines that already speak CM
natively. Wasmtime users can `wasmtime run --component foo.wasm`
today. WAMR is heading the same direction. Ask a wasmtime user why
they would deliberately run a guest-Wasm-based CM implementation
on top of a runtime that already has one, and the answer needs to
be sharper than "portability".

The answer this document argues: **security containment stands on
its own, even where native CM already exists, and even if WasmCM
is measurably slower**. Performance-sensitive callers can then choose
from a range of interop patterns that recover most of the native speed
without giving up the containment win.

## The security case for WasmCM on wasmtime

Native CM in wasmtime is Rust code with `unsafe` blocks running in
the host process. The canonical ABI needs pointer arithmetic, memory
copies between guest linear memory and host structures, and resource
table manipulation. That code is trusted: a bug there is a host
memory corruption bug, not a guest trap.

The historical bug distribution of wasm runtimes is heavily biased
toward input-facing code — parsers, validators, and canonicalization
paths — precisely the code that WasmCM moves out of the trust
boundary. WasmCM's parser, validator, canonical ABI lift and lower,
resource table, and linker all execute inside the Wasm sandbox. A
bug in any of them manifests as a Wasm trap. The whole class of
memory-corruption CVEs is eliminated from the CM surface.

The tradeoff is not "safer but portability first". The tradeoff is:

- **Native CM**: `engine + CM parser + CM validator + canonical ABI +
  resource table + linker + import matching` are all inside the trust
  boundary. Any bug in any one of them potentially compromises the
  host.
- **WasmCM**: only `engine + a small core-engine host ABI` is inside
  the trust boundary. Every line of CM logic sits outside it. Bugs
  in CM logic degrade to correctness bugs, not memory-corruption
  bugs.

The industry parallel is browsers moving from same-process helpers
to sandboxed renderer processes — Chrome's process-per-tab, PDF and
GPU sandboxes. Same-process is faster and more dangerous;
cross-boundary is slower and containable. The direction of travel
across the industry has been strongly toward containment even at
meaningful performance cost. Wasmtime's "native CM in the host
process" is the same architectural bet browsers walked away from.

Consequences that stand up on their own:

- **Blast radius shrinks from "process RCE" to "Wasm trap"** for the
  entire CM surface. Adversarial-input scenarios (a malicious
  component trying to exploit a parser bug) contain to the guest
  they came from.
- **The JIT surface stays flat.** Native CM adds Rust code that
  Cranelift must handle correctly. WasmCM adds no such surface —
  it is Wasm the JIT already knows how to compile.
- **CVE response speed improves.** A WasmCM bug ships as a library
  update. A native CM bug requires coordinated engine releases
  across every embedding.
- **Multi-tenancy simplifies.** Edge platforms hosting untrusted
  third-party components don't have to reason about whether a rogue
  guest can find a CM bug that damages neighbors.

For untrusted-code workloads, this alone justifies WasmCM even at a
30–50% performance cost. When performance is not that lopsided, the
security case makes it uncontroversial.

## The performance question

WasmCM's overhead relative to native CM is not yet measured — the
implementation is at Phase 0. The plausible band from an
architectural read:

- **Function-call boundaries** between WasmCM and the guest add
  Wasm-to-Wasm call overhead, typically tens of nanoseconds per call
  on a good JIT. On CM-machinery-dominated workloads this compounds.
- **Canonical ABI lift and lower** for complex types (records, variants,
  strings, lists) involves per-element work whose shape is essentially
  the same in native Rust and in JIT-compiled Wasm. Cranelift can
  specialize the native path more aggressively than the Wasm path.
- **I/O-bound or guest-compute-bound workloads** see essentially no
  overhead from either path — the CM machinery isn't on the hot path.

Realistic initial estimate: **5–20% overhead** for CM-machinery-heavy
workloads on wasmtime, closing to under 5% as WasmCM's Wasm is
tuned for JIT output quality. That is not free, but it puts most
consumers in the range where the security case dominates.

## Interop design space

Four ways to combine WasmCM with a native CM engine, from "worst
security" to "best security":

### Design 1 — Full passthrough

WasmCM detects wasmtime and delegates every CM operation to the
native implementation.

- **Speed**: native.
- **Security**: no better than native — WasmCM becomes a thin
  wrapper over the same trusted code. The value proposition of
  running WasmCM at all evaporates.
- **When it's the right pick**: only as a "same source deploys
  everywhere" convenience with an opt-out for security-sensitive
  callers. Probably not a mainline design.

### Design 2 — WasmCM as paranoid input handler, native CM as executor ⭐

WasmCM (in-sandbox) parses, validates, and produces a canonical IR
from untrusted component bytes. The IR — well-typed, memory-safe
by construction, no invariants left to check — is handed to
wasmtime for compilation and execution.

- **Speed**: near-native for the execution phase. Wasmtime's
  Cranelift is at its fastest on well-formed core-Wasm modules,
  which is exactly what WasmCM produces at this handoff.
- **Security**: the entire input-attack surface (the class where
  most wasm runtime CVEs have historically lived) stays contained.
  The executor operates only on data WasmCM has vetted.
- **What's still trusted**: wasmtime's core-Wasm executor and JIT
  (unchanged), plus a small, well-defined IR handoff surface.
  Everything upstream of the IR handoff is in-sandbox.
- **What this maps to**: the same pattern browsers use for
  process-per-tab. Untrusted input handling in a containment
  boundary; validated data flows to the fast path.

### Design 3 — Optional accelerator ABI

Wasmtime exposes an additional interface — call it
`wasmcm:host/canonical-abi-accelerator` — that WasmCM optionally
uses when present. WasmCM ships slow-path Wasm implementations for
every canonical ABI operation and fast-path calls to the accelerator
where available.

- **Speed**: incremental. Each function moved to the accelerator
  closes some of the gap.
- **Security**: every function exposed on the accelerator ABI is
  new trusted code. Discipline matters — only expose operations
  that are pure and cannot be tricked into unsafe behavior via
  input crafted before validation.
- **Complexity**: real. Every added accelerator method is a spec-
  and CVE-scale commitment. This is the pattern browsers use for
  WebGPU / WebGL fast paths and it works, but the interface has to
  be curated tightly.
- **When it's the right pick**: after Design 2 lands and specific
  bottleneck operations profile as costly enough to justify the
  added trusted surface.

### Design 4 — JIT-friendly WasmCM implementation

Not delegation at all: write WasmCM's Wasm in a style Cranelift
specializes well. Monomorphic call sites; tight loops without
polymorphism; structure-of-arrays layouts where they help; avoid
patterns that force generic dispatch.

- **Speed**: probably closes 80% of the gap versus native for the
  common cases. The canonical ABI is simple enough at the leaf that
  a well-written Wasm implementation JITs to code within a small
  factor of hand-tuned Rust.
- **Security**: unchanged from base WasmCM. No new trusted surface.
- **When it's the right pick**: always. This is a discipline concern
  in WasmCM's own implementation, not an interop design.

## Recommended combination

**Design 2 + Design 4.**

- Design 4 is orthogonal to everything else and should be part of
  WasmCM's base implementation quality bar. It gives back most of
  the performance without introducing any new trust.
- Design 2 is the recommended interop pattern on wasmtime (and any
  future engine that grows a JIT). It preserves the entire security
  case for the CVE-heavy input-facing operations and lets wasmtime
  do what it is best at — compile validated core Wasm fast and
  execute it faster.

Design 3 is a follow-on that WasmCM can adopt selectively if
profiling on Design 2 identifies specific canonical ABI operations
that warrant a trusted fast path. It should not be mainlined until
there is measured demand.

Design 1 is not recommended even as a convenience mode. It defeats
the value proposition of choosing WasmCM in the first place.

## Consequences for wasmtime over time

If the security case takes hold across CM consumers, the natural
trajectory for wasmtime is not "drop native CM" as a discrete
decision but a gradual internal refactor:

1. **Extract the parser and validator.** These are the historically
   CVE-heavy pieces. Replace with a shim that calls a WasmCM
   parser-validator running in-sandbox and receives back canonical
   IR.
2. **Restructure canonical ABI paths to accept only validated IR.**
   Native canonical ABI stays for a while for performance, but its
   input-crafting attack surface disappears because it never sees
   raw component bytes.
3. **Collapse.** When Design 4 closes the perf gap sufficiently, the
   native canonical ABI code is no longer earning its maintenance
   cost and folds into WasmCM entirely.
4. **wasmtime becomes** "fast core-Wasm engine + small CM handoff
   ABI". Everything else lives in a vendored WasmCM.

Estimated timeline: 3–5 years, assuming WasmCM Milestone 1 ships and
performs as expected. The trajectory matches TLS's history in web
browsers — from every-application-implementing-crypto to
shared-library-that-everyone-trusts. Same architectural shape, same
motivation.

## What this document does not decide

- **The concrete IR handoff format** for Design 2. That is a
  first-class design problem when the Milestone-1 IR
  ([ADR-003 — Component IR](decisions/ADR-003-component-ir.md))
  stabilizes. This document only says the handoff is where the
  interop boundary sits.
- **The accelerator ABI shape** for Design 3. Left for a future ADR
  triggered by measured demand.
- **Whether wasmtime maintainers agree with this trajectory.** This
  document argues the case; upstream engagement is a separate
  effort.
- **Endive interop.** Endive is core-Wasm-only by definition — the
  interop question does not arise there. WasmCM runs against
  `wasmcm:host/core-engine` unchanged.

## References

- [ADR-001 — Portable Component Runtime](decisions/ADR-001-portable-component-runtime.md)
- [ADR-002 — Core Engine Boundary](decisions/ADR-002-core-engine-boundary.md)
- [ADR-003 — Component IR](decisions/ADR-003-component-ir.md)
- [Phase 0 feasibility verdict](phase-0/06-feasibility-verdict.md)
- Historical parallel: [Chromium multi-process architecture](https://www.chromium.org/developers/design-documents/multi-process-architecture/) — process-per-tab moved input-handling into containment for the same containment-over-speed reasons.
