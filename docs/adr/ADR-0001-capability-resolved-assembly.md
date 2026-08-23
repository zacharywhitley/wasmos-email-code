# ADR 0001 — WasmOS is a capability-resolved assembly

- **Status:** Accepted
- **Date:** 2026-07-23
- **Accepted:** 2026-08-23 — `crates/resolver/` landed with matching Cargo description (algorithm + `wasmos-resolve` binary), `strict_*` and `non_strict_accepts_software` tests present (10 hits) per §Decided-question-7, 878 LOC of integration tests across `tests/algorithm.rs` + `tests/system.rs`.
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/overview.md`,
  `docs/design-space.md`,
  `docs/wasm-cm-integration.md` (rev 2),
  `docs/wit-alignment.md`,
  `docs/workers-caps-phase-b.md`,
  `docs/wasip3-plan.md`

## Context

When `wasmos:runtime` began, "WasmOS" was a manageable label: a
WIT-typed control plane over a WebAssembly runtime. The actual surface
`tegmentum/wasmos` and its siblings (`wasmos-host-js`, `wasmbrowsers`,
`wasmworkers`, `wasi-polyfill`) now have to cover has grown into a
compatibility and composition layer across independently-complicated
systems:

- engine feature discovery and capability negotiation
- core Wasm execution
- Component Model — native passthrough vs portable wasm-cm
- WASI implementations and polyfills
- host↔guest capability boundaries
- artifact / module loading
- browser, Cloudflare Workers, Durable Object, Wasmtime, Endive
  portability
- persistent storage (ZeroFS)
- networking
- WasmMachine hosting
- eventually Girder-style distributed execution

The design record on this repo already names four adjacent slices of
this problem, each in a different doc:

- `docs/overview.md` — the **four-repo architecture** (`wasmos`,
  `wasmos-host-js`, `wasmbrowsers`, `wasmworkers`, sibling
  `wasi-polyfill`) with per-repo roles and a mermaid diagram.
- `docs/design-space.md` — positions the project between "docker for
  wasm" and "an OS-shaped WasmOS," and records the historical note
  that the daemon/client stack was extracted from this workspace.
- `docs/wasm-cm-integration.md` (rev 2, 2026-07-23) — proposes
  splitting `wasmos:runtime/control` into `core` (mandatory) +
  `component-model` (optional), letting `component-model` be
  satisfied *either* natively by wasmtime *or* portably by
  `adapter-wasm-cm` layered over any `core` provider.
- `docs/wit-alignment.md` — organises the WIT surface into three
  tiers (`wasmcm:host` machine / `wasip2:host` platform /
  `wasmos:runtime` product) and proposes a shared
  `tegmentum:common@0.1.0` for cross-family naming/error alignment.
- `docs/workers-caps-phase-b.md` — treats real KV/R2/D1 access in
  workerd as a JSPI build-flag composition choice rather than a WIT
  version bump.

Each doc solves a specific problem in a specific place. What is
missing is a single frame that names the layers, states which layer
may depend on which, and rules out the "every subsystem knows a
little too much about every other subsystem" pattern the continued
growth would otherwise produce.

The failure mode this ADR forecloses:

> `if capabilities.simd { … } else { … }`, `if backend.is_wasmtime() { … }`,
> and `#[cfg(feature = "…")]` gates scattered across ZeroFS, WasmCM,
> the workers loader, and services that shouldn't be peeking at any
> of that vocabulary at all.

## Decision

**WasmOS is a capability-resolved assembly of components. There is no
single WasmOS runtime configuration.**

Every deployment resolves to a distinct provider set drawn from a
shared library, driven by a **CapabilitySet** computed at bootstrap
against the actual engine, environment, and target. No subsystem
inspects the CapabilitySet directly. Subsystems depend on *provided
interfaces*; a **resolver** binds one implementation of each
interface using the CapabilitySet as input.

This is not a new proposal — it is the frame the existing docs
already imply. `docs/wasm-cm-integration.md` splits
`wasmos:runtime/component-model` into a *contract* provided by
either `adapter-wasmtime` (native) or `adapter-wasm-cm` (portable);
that is one instance of one interface having multiple providers.
`docs/workers-caps-phase-b.md`'s "JSPI vs `@0.2.0` bump" is another,
scoped to `host:js`. `docs/overview.md`'s four-repo table is the
physical distribution of the layers below. This ADR names the frame
and states the rules that keep those instances aligned.

## Layers

Six layers. Every layer may only depend on strictly lower layers.
Same-layer dependencies within the runtime substrate are permitted
only through declared interfaces.

```
              Layer 6 — Workloads
             (examples/guest-demo-*)
                     │
              Layer 5 — Services (future)
              (ZeroFS · Girder ·
               WasmMachine · networking)
                     │
              Layer 4 — Runtime substrate
              (crates/adapter-wasmtime,
               crates/adapter-wamr,
               crates/adapter-js,
               crates/adapter-wasm-cm,
               crates/host-wamr;
               tegmentum/wasmos-host-js,
               tegmentum/wasi-polyfill)
                     │
              Layer 3 — Resolver
              (does not exist yet;
               new crates/resolver/)
                     │
              Layer 2 — Feature/Capability Model
              (single vocabulary: info.wit's
               standard-names table +
               tegmentum:common@0.1.0)
                     │
              Layer 1 — Bootstrap
              (wit/deps/bootstrap/bootstrap.wit;
               tegmentum/wasmbrowsers loader;
               tegmentum/wasmworkers loader;
               native embedders)
                     │
              Layer 0 — Engine
              (wasmtime · WAMR · V8 ·
               JavaScriptCore · Endive)
```

### Layer 1 — Bootstrap

Native-embedder handoff. Three responsibilities:

1. Detect the engine and its raw features.
2. Establish a validate/probe primitive (in-process or externally
   supplied).
3. Publish the initial CapabilitySet as inert data.

Today's surfaces:
- `wit/deps/bootstrap/bootstrap.wit` — the tiny, stable
  native-to-control-plane handoff (`list-artifacts`, `get-artifact`,
  `args`). Its docstring already warns that "growth is a smell"
  (bootstrap.wit:3-13) — precisely the discipline this ADR
  formalises for the whole stack.
- `wit/deps/host-js/*.wit`, `wit/deps/host-wamr/`,
  `crates/host-wamr` — engine-specific bootstrap material.
- `tegmentum/wasmbrowsers` and `tegmentum/wasmworkers` (per
  `docs/overview.md`) — Layer 1 in a browser / Workers context.
- External capability probes (`tegmentum/feature-creature`) are
  Layer 1 satisfiers — they produce the `wasm:*` portion of a
  CapabilitySet. See appendix.

Bootstrap does not know what any capability is *for*.

### Layer 2 — Feature/Capability Model

The single vocabulary. Today distributed across:

- `wit/deps/wasmos-runtime/info.wit`'s standard-names docstring
  (`wasm:*`, `wasi:*`, `component-model[:*]`, `resource-limits:*`,
  and vendor prefixes `wasmtime:*`, `wamr:*`) — this is the
  authoritative name list this ADR ratifies.
- `wit/deps/wasmos-runtime/types.wit`'s `capability { name, scope }`
  record — the runtime-side capability grant type.
- `docs/wit-alignment.md` §Proposal 8's `tegmentum:common@0.1.0`
  proposal — the cross-family shared package where the registry
  should live once it needs to span `wasmcm:host`, `wasip2:host`,
  and `wasmos:runtime`.

Rules:
- Prefixes are exhaustive: `wasm:*`, `wasi:*`,
  `component-model[:*]`, `wasmos:*`, `resource-limits:*`, and
  `<vendor>:*`. New prefixes require an ADR.
- Three orthogonal accessors — capabilities are asked about at three
  levels:
  - **native** — the underlying engine natively supports it.
  - **available** — a resolver-bound provider can supply it
    (possibly polyfilled — `component-model` may be available via
    `adapter-wasm-cm` even when native is false).
  - **provider** — which specific chunk was bound to satisfy it.
- These become `wasmos:runtime/info` accessors:
  `native`, `available`, `provider(name)`. Backwards compatible:
  `get-info().features` stays as shorthand for `available`.

### Layer 3 — Resolver

**Does not exist yet.** Consumes a CapabilitySet and a request
"interface I → provider"; returns one provider. Each candidate
declares three sets plus an explicit priority in a manifest:

| declaration    | meaning                                                                          |
|----------------|----------------------------------------------------------------------------------|
| `requires`     | capabilities that MUST be true for this provider to exist at all                 |
| `enhanced-by`  | capabilities that, when true, make this provider preferable                      |
| `provides`     | interfaces this provider exports                                                 |
| `priority`     | tiebreaker when `enhanced-by` counts are equal                                   |

Selection:
1. Filter candidates by `requires ⊆ CapabilitySet.available`.
2. Rank by count of matched `enhanced-by`.
3. Break ties by explicit priority.
4. If no candidate survives, resolution FAILS at assembly/boot time
   — never at request time.

The resolver is the *only* code that reads the CapabilitySet. If
another layer needs a fact about capabilities, it asks the resolver
a scoped question, or (better) depends on an interface whose
provider was already selected.

**Two entry points, one resolver crate, one static input format.**
Both modes parse the same `wasmos-provider-manifest` bytes from
whichever carrier the adapter ships them in (see Layer 4 below).
Neither mode needs a Wasm engine to read a manifest — the data was
frozen when the adapter was authored/compiled:

- **Build-time (preferred where the target is known)** — a build
  tool reads each candidate provider's manifest bytes and produces
  a pre-composed artefact. `tegmentum/wasmworkers` (vite/wrangler),
  `tegmentum/wasmbrowsers` (tsc/playwright), and a Rust binary
  built against a known wasmtime version all use the same parser.
  No wasmtime dep in the resolver at build time.
- **Boot-time (fallback where the target is not known statically)**
  — the resolver runs at process start, reads the same manifest
  bytes from the same carriers, and binds interfaces. The adapter
  gets instantiated *after* the resolver has selected it, not
  during discovery. Used by native embedders that link
  `wasmos-runtime` as a library.

Same resolver crate, same static input format, two entry points.
Suggested home: `crates/resolver/` in this repo. See
[Decided questions](#decided-questions).

### Layer 4 — Runtime substrate

Capability-scoped providers of `wasmos:runtime/{core, component-model,
info, run}` and sibling `host:*` / `wasi:*` interfaces. Today:

| provider                              | provides                                           | requires (proposed)          |
|---------------------------------------|----------------------------------------------------|------------------------------|
| `crates/adapter-wasmtime`             | `wasmos:runtime/core`, `wasmos:runtime/component-model`, `wasmos:runtime/info`, `wasmos:runtime/run` | `wasm:mvp` |
| `crates/adapter-wamr`                 | `wasmos:runtime/core`                              | `wasm:mvp`                   |
| `crates/adapter-js`                   | `wasmos:runtime/core` (JS-backed)                  | host provides `host:js`      |
| `crates/adapter-wasm-cm`              | `wasmos:runtime/component-model` above any `core`  | provider of `wasmos:runtime/core`; runtime-guest artefact |
| `crates/host-wamr`                    | WAMR host bindings (`host:wamr`)                   | native WAMR toolchain        |
| `tegmentum/wasmos-host-js`            | `host:js@0.1.0` impl (TS)                          | JS runtime                   |
| `tegmentum/wasi-polyfill`             | `wasi:preview2` in JS                              | `host:js`                    |

`adapter-wasmtime` + `adapter-wasm-cm` providing the same interface
(`wasmos:runtime/component-model`) is the frame `docs/wasm-cm-
integration.md` rev 2 rests on. Under this ADR it generalises:
`adapter-wasm-cm` also composes over `adapter-wamr`, `adapter-js`, or
any future `core` provider — the resolver picks.

Cargo `[features]` continue to exist for **backend selection** (the
`wamr` feature in the workspace `Cargo.toml:26-30` composes
`host-wamr` into `wasmos-runtime`). They MUST NOT be used to gate
individual Wasm proposal support — that's the resolver's job.

### Layer 5 — Services (future)

ZeroFS, Girder, WasmMachine, networking. They import interface
packages (`wasmos:*`, `wasi:*`); they never import adapter crates,
never inspect the CapabilitySet, never touch resolver internals.
Not in `tegmentum/wasmos` today; per `docs/overview.md`'s four-repo
model they will live in dedicated repos.

### Layer 6 — Workloads

Deployments — the components in `examples/guest-demo-*` today, and
any downstream target components. Workloads depend on service
interfaces. Resolution happens before the workload starts.

## Physical distribution across repos

`docs/overview.md`'s four-repo table maps to the layers as follows:

| Repo | Layers hosted |
|---|---|
| `tegmentum/wasmos` | L2 (WIT contracts under `wit/deps/`), L3 (future `crates/resolver/`), L4 (`crates/adapter-*`, `crates/host-wamr`, `src/lib.rs` — `wasmos-runtime` as composition point), L6 (`examples/guest-demo-*`) |
| `tegmentum/wasmos-host-js` | L4 (`host:js@0.1.0` implementation in TS) |
| `tegmentum/wasmbrowsers` | L1 (bootstrap in browser context) |
| `tegmentum/wasmworkers` | L1 (bootstrap in Cloudflare Workers context) |
| `tegmentum/wasi-polyfill` | L4 (`wasi:*` provider, consumed by wasmos-host-js) |

Layer numbers and their physical placement are independent. Layer 4
is spread across four repos; Layer 1 across three (native + two JS
loaders). The dependency DAG below cares only about the layer
number, not the repo.

## Dependency DAG

Only edges shown are allowed. Any edge not on this list is a rule
violation and rejected in review.

```
Workloads (6)      → Services (5)  via wasmos:<service>/*
Services (5)       → Runtime substrate interfaces (4)
Runtime substrate  → Runtime substrate (only via declared
                     provides/requires interfaces)
Runtime substrate  → Resolver (3)    [to request interface providers]
Resolver (3)       → Capability model (2)
Capability model   → Bootstrap output (1)
Bootstrap (1)      → Engine (0)      [engine feature probes]
```

Explicitly forbidden:

- Services → Runtime substrate crates or Cargo `[features]`
- Services → CapabilitySet
- Services → adapter crates (`use adapter_wasmtime::…` in a service
  crate is a rule-5 violation of a different flavour: the service
  now knows which backend is running)
- Runtime substrate → Services
- Any layer → Bootstrap other than via the CapabilitySet
- Any layer → another layer's private types

## Hard rules

Enforceable in review. A PR that violates any of them is rejected
before behaviour is discussed.

1. **No `if capabilities.has(X)` in services or workloads.** The
   question does not exist at those layers.
2. **No `#[cfg(feature = "wasm-simd")]`** or equivalent Cargo-feature
   gates on Wasm proposal support. Backend selection (`wamr` vs
   default wasmtime — `Cargo.toml:26-30`) is fine; proposal-level
   branching is not.
3. **Every runtime chunk ships a manifest.** `requires`,
   `enhanced-by`, `provides` are declared, not implied. The resolver
   reads only manifests — never code, never comments, never crate
   names.
4. **One vocabulary.** Feature/capability names are the union of
   `wasm:*`, `wasi:*`, `component-model[:*]`, `wasmos:*`,
   `resource-limits:*`, `<vendor>:*` — no new prefixes without an
   ADR. New names go into `wit/deps/wasmos-runtime/info.wit`'s
   standard-names table in the same PR that introduces them.
5. **Services import interface packages, never adapter crates.**
6. **Layer isolation.** WasmCM never imports runtime internals. The
   runtime substrate never knows service semantics. Services never
   inspect the resolver's decisions after they've been made.
7. **Bootstrap emits data; nothing else emits the CapabilitySet.**
   The resolver reads it. Nothing else. If a subsystem thinks it
   needs to reconstruct capabilities from its own probing, that is a
   design bug — it should depend on an interface instead.
8. **Resolution fails at build or boot, never at request time.** A
   missing provider is a fatal error surfaced during assembly.

## Worked resolutions

### Cloudflare Workers (routed through `tegmentum/wasmworkers`)

Sample CapabilitySet computed at bootstrap from a `wasmos-host-js`
probe of a workerd isolate (compat_date current):

```
native (wasm:*)      wasm:mvp wasm:simd wasm:bulk-memory
                     wasm:multi-value wasm:reference-types
                     wasm:mutable-globals wasm:sign-extension
                     wasm:saturating-float-to-int
                     wasm:exception-handling wasm:function-references
                     wasm:extended-const
native (other)       jspi
available (env)      cf:kv cf:r2 cf:durable cf:d1 cf:queues
absent               wasm:threads wasm:memory64 wasm:gc
                     wasm:tail-call wasm:relaxed-simd
                     wasm:custom-page-sizes wasm:wide-arithmetic
                     wasm:stack-switching
                     component-model (native) wasi:preview2 (native)
```

Resolver selects:

```
wasmos:runtime/core              ← adapter-js
wasmos:runtime/component-model   ← adapter-wasm-cm     (native absent —
                                                       wasm-cm-integration.md's
                                                       "Portable" path)
wasmos:runtime/info              ← adapter-js
host:js                          ← wasmos-host-js
wasi:preview2                    ← wasi-polyfill
host:js/workers.kv-namespace     ← wasmos-host-js JSPI variant
                                   (docs/workers-caps-phase-b.md)
```

`adapter-wasmtime`, `crates/host-wamr`, native-CM machinery, thread-
based providers — all absent from the resulting artefact.

### Wasmtime CLI (native Rust embedder)

Sample CapabilitySet under wasmtime 47:

```
native (wasm:*)      all 17 proposals except wasm:stack-switching
                     (Cranelift refuses to build the engine with it)
native (other)       component-model wasi:preview2 wasi:http
                     resource-limits:memory
                     resource-limits:cycle-budget
                     wasmtime:fuel wasmtime:cranelift
```

Resolver selects:

```
wasmos:runtime/core              ← adapter-wasmtime
wasmos:runtime/component-model   ← adapter-wasmtime     (native
                                                        passthrough)
wasmos:runtime/info              ← adapter-wasmtime
host:wasmtime                    ← wasmos-runtime lib (src/lib.rs)
wasi:preview2                    ← wasmtime-wasi
```

`adapter-wasm-cm` is *not* bound (adapter-wasmtime already provides
`component-model` at higher priority). Same workload binary; different
provider set; no code change in the workload or the services.

## Consequences

### Concrete edits this ADR justifies against the current tree

- **Ratify `wit/deps/wasmos-runtime/info.wit`'s standard-names
  docstring as the taxonomy.** Delete duplicate name lists anywhere
  else. Feature-name additions require an accompanying update to
  this table in the same PR.
- **Continue Phase 2-4 of `docs/wasm-cm-integration.md`.** That
  document is not just a WIT refactor — it is the ADR's Layer 4
  pattern in its first concrete instance. The `core` +
  `component-model` split (already present in
  `wit/deps/wasmos-runtime/core.wit` and
  `wit/deps/wasmos-runtime/component-model.wit`) is the frame.
- **New crate `crates/resolver/`.** Inputs: provider manifests
  (per adapter) + a CapabilitySet. Output: a resolved graph. Only
  code that reads the CapabilitySet.
- **Provider-manifest is static metadata carried by the artefact.**
  It is not a runtime accessor. The four core fields (`requires`,
  `enhanced-by`, `provides`, `priority`) are authorship-time
  constants — computing them at runtime would spin up an engine to
  ask a question whose answer was baked in when the adapter was
  compiled. An optional fifth field, `security-level`, is the
  fail-closed guardrail described under Decided #7. Ground truth is
  a canonical JSON schema:

  ```json
  {
    "$schema":        "wasmos-provider-manifest/v1",
    "requires":       ["wasm:mvp", "crypto:pkcs11"],
    "enhanced-by":    [],
    "provides":       ["wasmos:crypto/signer"],
    "priority":       100,
    "security-level": "hardware"
  }
  ```

  Carriers per artefact type — the same bytes, delivered in
  whichever form the artefact naturally supports:

  | provider kind                     | carrier                                                    |
  |-----------------------------------|------------------------------------------------------------|
  | `.wasm` adapter (adapter-*)       | `wasmos-provider-manifest` custom section on the module    |
  | TS/npm provider (`wasmos-host-js`, `wasi-polyfill`) | `wasmos-provider-manifest` field in `package.json`         |
  | Rust source crate                 | `provider-manifest.json` sidecar next to `Cargo.toml`, or a `[package.metadata.wasmos-provider-manifest]` block |

  A WIT **record** type in `wit/deps/wasmos-runtime/` shadows the
  JSON schema for in-process callers who prefer a typed API — same
  documented-isomorphism rule as the CapabilitySet type. Nothing
  requires the WIT form; it's a convenience layer, not the ground
  truth.

  This dissolves the "how does the build-time resolver read
  manifests without a live engine" question: build-time and
  boot-time both parse the same static bytes with the same parser.
- **`wasmos:runtime/info.get-info` grows `native / available /
  provider` accessors.** Backwards compatible: `features` stays as
  shorthand for `available`.
- **Ratify `tegmentum:common@0.1.0` from `docs/wit-alignment.md`
  §Proposal 8 as the cross-family capability-name registry.** Once
  a second consumer beyond `wasmos:runtime` needs the vocabulary
  (which will happen the moment `wasmos-host-js` and
  `wasi-polyfill` need to negotiate `host:js:*` capabilities), the
  registry moves there.
- **`crates/adapter-*` each publish a `provider-manifest`.** Today
  they advertise via `info.supports` — this is coarser than the
  resolver needs.

### What stays unchanged

- The `core` + `component-model` split (already the direction).
- `adapter-wasmtime` / `adapter-wamr` / `adapter-js` / `adapter-wasm-cm` /
  `host-wamr` names and roles.
- The `wasmos-runtime` library's rlib+dylib crate model
  (`Cargo.toml:19`).
- `host:bootstrap`, `host:caps`, `host:grants`, `host:control-plane`
  contracts.
- The four-repo topology.

### What this makes possible

- Cloudflare Workers deployment (`tegmentum/wasmworkers`) stops
  shipping any provider that requires an absent capability. Bundle
  size shrinks proportionally.
- `adapter-js`'s Option A vs Option B decision
  (`docs/wasm-cm-integration.md:263`) becomes a resolver output
  driven by whether the runtime detects native CM in the JS engine
  — not a per-deployment code decision.
- New Wasm proposals become one PR each: add a probe, add the name
  to `info.wit`'s standard-names table, add or update a provider
  manifest. No scattered `if` statements across the four repos.
- The Workers-JSPI story from
  `docs/workers-caps-phase-b.md` becomes a provider decision at
  Layer 4 — `wasmos-host-js` publishes two provider manifests for
  `host:js/workers.kv-namespace` (JSPI and non-JSPI), and the
  resolver picks based on `available.jspi`.

## Non-goals (explicitly deferred)

- **Runtime capability negotiation between components at request
  time.** All resolution at assembly / boot time. If a workload
  needs to negotiate at request time, that's a service protocol,
  not a capability question.
- **Cross-node capability discovery.** Girder scope. This ADR is
  intra-node.
- **Provider hot-swap.** A resolved assembly is immutable for the
  lifetime of the deployment. Redeploy to change providers.
- **Publishing capability manifests to a registry.** Local / in-tree
  today.
- **A registry of provider manifests.** Providers are files in the
  tree until otherwise decided.
- **Reconciling `wasmos:runtime`'s `value` with
  `wasmcm:host`'s `value`.** Kept as an explicit non-goal in
  `docs/wit-alignment.md` §8; unchanged here.

## Decided questions

These were open at the time this ADR was drafted; the entries below
record the decisions. Substantive reversals of any of them would
supersede the ADR.

1. **Where does the resolver run?** **Both — build-time preferred,
   boot-time fallback.** Deployments that know their target
   (`tegmentum/wasmworkers` for a specific workerd,
   `tegmentum/wasmbrowsers` bundling for known browsers, a Rust
   binary for a known wasmtime version) resolve at build time and
   ship only selected providers. Deployments where the engine
   isn't known until process start (a distributed native embedder,
   dev tooling) resolve at boot. One resolver crate, two entry
   points, one static input format. See Layer 3 above.

2. **CapabilitySet wire shape.** **WIT record is primary; canonical
   JSON is a documented projection.** Bootstrap → resolver is
   in-process (WIT record directly); external producers
   (`feature-creature`, `wasmosctl`, cross-language build tools)
   emit and consume the JSON projection. The projection rule is
   pinned in this ADR's appendix and enforced by a round-trip test
   in `crates/resolver/`.

3. **Shape of `provider-manifest`.** **Static metadata carried by
   the artefact — not a WIT resource with runtime accessors.** The
   four fields (`requires`, `enhanced-by`, `provides`, `priority`)
   are authorship-time constants; canonical JSON is the ground
   truth; carriers vary by artefact type (`.wasm` custom section,
   `package.json` field, `Cargo.toml` metadata block, or sidecar
   file). A WIT record type shadows the JSON schema as an optional
   typed convenience. See the Consequences section for the format
   + carrier table.

   *Note the deliberate asymmetry with Q1: CapabilitySet is
   produced in-process by bootstrap and consumed in-process by the
   resolver, so WIT-primary fits; provider-manifest is authored
   once and travels with an artefact across build systems (Rust →
   vite/wrangler, cargo → tsc), so bytes-primary fits. Both
   surfaces expose typed WIT records for callers who want them.*

4. **Priority tie-break.** **Alphabetic on provider name, with an
   optional deployment-level `preferred: Map<interface,
   provider-name>` override.** Override wins if the named provider
   is in the surviving set; otherwise alphabetic breaks the tie
   deterministically. Requires no configuration for the common
   case; gives deployments a config-level escape hatch without
   forcing them to modify a provider's `priority` upstream.

5. **Vendor prefix ownership.** **Central registry in
   `tegmentum:common@0.1.0`, activated when a second consumer
   needs the vocabulary.** Until then, prefixes stay in
   `wit/deps/wasmos-runtime/info.wit`'s standard-names docstring.
   On second consumer (`wasmos-host-js` binding `host:js:*`,
   `wasi-polyfill` negotiating `wasi:*`, `wasmworkers` claiming
   `cf:*` and `cf-workers:*`), the registry migrates into
   `tegmentum:common@0.1.0` per `docs/wit-alignment.md`
   §Proposal 8. Adding a prefix is a PR to that package;
   collisions caught in review, plus a per-repo CI check that
   scans WIT + code for undeclared prefixes.

6. **Resolver crate home.** **`crates/resolver/` in
   `tegmentum/wasmos`.** Colocated with adapters and the WIT
   surface it reads. Package layout: `src/lib.rs` for the
   algorithm (linked by `wasmos-runtime` for boot-time); `src/bin/
   resolve.rs` for the build-time CLI (reads adapter manifest
   bytes + a CapabilitySet, writes a resolved graph). One crate;
   both modes. A dedicated repo per `docs/overview.md`'s
   "narrow, versioned artifacts" philosophy is deferred until the
   crate outgrows this home.

7. **Fail-closed hardware-strict resolution.** Providers may
   optionally classify themselves via `security-level: "hardware"`
   or `"software"` in their provider-manifest. Deployments name the
   interfaces they refuse to satisfy with a software fallback via
   `ResolveConfig.strict` (`--strict <interface>` on
   `wasmos-resolve`). For any interface in that set, the resolver
   drops every candidate whose `security-level` is not `hardware`
   — unclassified providers are treated as non-hardware, forcing
   intentional annotation. If nothing survives, resolution fails
   at assembly with a distinct `NoHardwareProvider` error listing
   the software candidates that were rejected. Per hard rule #8
   this fires at build/boot, never at request time; the deployment
   never quietly downgrades to `signer.file` when the operator
   asked for `signer.pkcs11`. Consumers that would rather boot
   with a software fallback than fail closed simply omit the
   interface from `strict` — the resolver's behaviour is unchanged
   for those interfaces (backwards compatible). See the WIT record
   docstring in `wit/deps/wasmos-runtime/provider-manifest.wit`
   and the tests in `crates/resolver/tests/algorithm.rs`
   (`strict_*` and `non_strict_accepts_software`).

## Open questions

None left from the initial ADR draft. Questions surfaced during
resolver implementation (e.g. exact custom-section byte layout,
Cargo-metadata field name, `preferred`-override config file
format, how the CI prefix-scan is implemented across four repos)
belong in follow-up ADRs and per-crate design notes — not this
document.

## Appendix — `feature-creature` as a Layer 1 satisfier

`tegmentum/feature-creature` (separate repo; previously
`wasm-feature-detect`) is a portable Wasm feature detector that
emits a stable JSON capability manifest with schema
`feature-creature/capability-manifest/v1` (bumped from the pre-
rename `wasm-feature-detect/capability-manifest/v1` as part of
the coordinated project rename — same shape, same fields, new
URI). That JSON is a serialised subset of the `wasm:*` namespace
of a Layer 1 CapabilitySet — the namespacing (bare names like
`simd`, `gc`, `memory64`) needs a small ingest-side rewrite to
`wasm:*` before it feeds Layer 2.

Concrete integration options (deferred to a follow-up ADR):

- `tegmentum/wasmbrowsers` and `tegmentum/wasmworkers` produce it
  at bootstrap, either by embedding `detector.wasm` and calling it
  through the JS `WebAssembly.validate` primitive, or by baking a
  build-time manifest into the bundle. Either way it feeds Layer 2.
- A native Rust embedder that instantiates `wasmos-runtime` can
  either shell out to `host-wasmtime -- --json` (produces the same
  manifest) or embed the detector and instantiate it in-process.

No wasmos code today consumes this manifest — the format is stable
and available; the wiring is a Layer-1 responsibility of each of
the three loaders and a native embedder respectively.

## Appendix — What this ADR is NOT

- **Not a refactor plan.** It is a constraint set. Concrete
  migration work — where the resolver lives, how provider manifests
  are shaped, when the tegmentum:common package materialises — is
  the subject of ADR-002+ and per-crate migration PRs.
- **Not a WIT proposal.** New WIT interfaces (`provider-manifest`,
  `wasmos:runtime/info` extensions, `tegmentum:common`) are
  downstream design work.
- **Not a lock-in on any specific Layer 1 satisfier.** Any bootstrap
  that produces a CapabilitySet satisfies the rules — external
  probes, embedded probes, hard-coded manifests all conform.
