# ADR 0001 — WasmOS is a capability-resolved assembly

- **Status:** Proposed
- **Date:** 2026-07-23
- **Supersedes:** —
- **Superseded by:** —

## Context

When this repo started, WasmOS was straightforward to describe: a
WebAssembly runtime with an OS-shaped control plane. The
`deployment-manifest` names three components — control-plane,
admission controller, target — and `manifest-runner` wires them
together and hands off. That mental model still holds, but the actual
surface WasmOS has to cover has grown into something wider than a
runtime:

- engine feature discovery and capability negotiation
- core Wasm execution
- Component Model / WasmCM (composition, dynamic linking, RPC)
- WASI implementations and polyfills
- host↔guest capability boundaries
- artifact / module loading
- runtime configuration driven by engine capabilities
- portability across browser, Cloudflare Workers, Durable Objects,
  Wasmtime, Endive, and beyond
- persistent storage (ZeroFS)
- networking
- WasmMachine hosting
- eventually Girder-style distributed execution

Some of that already lives in this tree. The vocabulary is starting
to fragment. Today there are three overlapping "what does this
runtime do" lists:

1. `wasmos:runtime/info.wit` documents ~30 standard feature names
   (`wit/deps/wasmos-runtime/info.wit:20-58`) — the authoritative
   taxonomy.
2. `manifest-runner/src/lib.rs:39-44` `KNOWN_CAPS` lists 14
   capability *grants* the runner accepts on the outer edge.
3. `wasmos-daemon/src/session.rs:507-521` hard-codes a seven-item
   feature list the daemon advertises over the RPC codec.

`KNOWN_CAPS` and `info.features` share names (`gc`, `threads`, `wasi`)
but mean different things — one is "what may the workload do," the
other is "what does the backend support." The daemon's list is a
static third opinion.

Every new proposal we care about (SIMD, threads, GC, exceptions,
tail-call, memory64, wide-arithmetic, JSPI, custom-page-sizes,
component-model:async) risks scattering `if capability { ... }`
across ZeroFS, WasmCM, the RPC layer, and services that shouldn't be
peeking at that vocabulary at all.

The failure mode we are trying to avoid is the one the user named
explicitly:

> WasmOS risks turning into the exact thing we're trying to avoid: a
> giant pile of clever WebAssembly machinery where every subsystem
> knows a little too much about every other subsystem.

## Decision

**WasmOS is a capability-resolved assembly of components. There is no
single WasmOS runtime configuration.**

Every deployment resolves to a distinct component set drawn from a
shared library, driven by a **CapabilitySet** computed at bootstrap
against the actual engine, environment, and target. No subsystem
inspects the CapabilitySet directly. Subsystems depend on *provided
interfaces*; a **resolver** binds an implementation of each interface
using the CapabilitySet as input.

Two consequences:

1. `if simd { … } else { … }` does not exist inside a subsystem.
   `vector-ops` is an interface with multiple providers
   (`vector-ops.simd`, `vector-ops.relaxed-simd`,
   `vector-ops.scalar`); the resolver picks one.
2. There is no `wasmos-runtime.wasm`. There is a resolved *set* of
   runtime chunks — `runtime.core + runtime.simd + runtime.threads`
   — one such set per deployment target.

This turns feature detection from a knob into a substrate. It is
what makes the Cloudflare Worker deployment small (unwanted machinery
is literally absent from the artifact), the browser deployment
honest (`wasm:jspi` false → no JSPI-dependent providers bound), and
the Wasmtime deployment maximal (every proposal on → richest
providers selected).

## The decomposition

Six layers. Every layer may only depend on strictly lower layers.
Same-layer dependencies within the runtime substrate are permitted
only through declared interfaces.

```
                   Layer 6 — Workloads
                            │
                   Layer 5 — Services
                     (ZeroFS, Girder,
                      WasmMachine, ...)
                            │
                Layer 4 — Runtime substrate
                  (capability-scoped providers:
                   runtime.core, runtime.simd,
                   runtime.threads, wasmcm.native,
                   wasmcm.polyfill, wasi.p2,
                   wasi.cloudflare, ...)
                            │
                     Layer 3 — Resolver
                    (interface → provider
                     given a CapabilitySet)
                            │
              Layer 2 — Feature/Capability Model
                 (single vocabulary; single
                  serialised shape; wasm:*,
                  wasi:*, component-model[:*],
                  wasmos:*, resource-limits:*,
                  vendor <name>:*)
                            │
                    Layer 1 — Bootstrap
                 (JS shim / native shim /
                  WIT host; produces the
                  CapabilitySet)
                            │
                     Layer 0 — Engine
                     (V8, Wasmtime, WAMR,
                      JavaScriptCore, ...)
```

### Layer 1 — Bootstrap

Three responsibilities and nothing else:

1. Detect whether an engine is present at all.
2. Expose a `validate(bytes) → bool` primitive to the layer above.
3. Publish the initial CapabilitySet.

Bootstrap does not know what any capability is *for*. It calls the
detector (see appendix A), performs any environment probes it must
perform in-process (SharedArrayBuffer transferability, JSPI, JS
string builtins, streaming compilation), stamps the result, and
hands it off.

### Layer 2 — Feature/Capability Model

The single vocabulary. Names live in
`wit/deps/wasmos-runtime/info.wit` today; that file becomes the
canonical spec. Namespacing:

| prefix                  | meaning                                                          |
|-------------------------|------------------------------------------------------------------|
| `wasm:<proposal>`       | Wasm binary-format proposal (SIMD, GC, tail-call, ...)           |
| `wasi:<world>`          | WASI world availability (`preview1`, `preview2`, `http`)         |
| `component-model[:*]`   | Component Model surface (`resources`, `async`)                   |
| `wasmos:<service>`      | WasmOS-provided capability (`zerofs`, `wasmmachine`, `girder`)   |
| `resource-limits:<k>`   | Backend actually enforces this limit                             |
| `<vendor>:<feature>`    | Vendor extension (`wasmtime:fuel`, `wamr:aot`, `cf:durable`)     |

There are **no other taxonomies**. `KNOWN_CAPS` and the daemon's
hardcoded list both collapse into this one.

The model has three flavours of capability (kept explicit — they are
not the same question):

- **native** — the underlying engine natively supports the feature.
- **available** — a resolver-bound provider can supply the feature,
  possibly via polyfill (`component-model` may be available via a
  WasmCM software layer even when native is false).
- **provider** — which specific chunk was bound.

`wasmos.features.native / .available / .provider(name)` — these are
the only questions ever asked outside the resolver.

### Layer 3 — Resolver

Consumes a CapabilitySet and a request `interface I → provider`;
returns one provider. Each candidate provider declares three sets:

| declaration    | meaning                                                                          |
|----------------|----------------------------------------------------------------------------------|
| `requires`     | capabilities that MUST be true for this provider to exist at all                 |
| `enhanced-by`  | capabilities that, when true, make this provider preferable                      |
| `provides`     | interfaces this provider exports                                                 |

Selection: filter candidates by `requires ⊆ CapabilitySet.available`;
rank by count of matched `enhanced-by`; break ties by explicit
priority. If no candidate survives, resolution fails and the whole
assembly fails at build/boot time — never at request time.

The resolver is the *only* code that reads the CapabilitySet. If any
other layer needs a fact about capabilities, it asks the resolver a
question, or (better) depends on an interface whose provider was
already selected.

### Layer 4 — Runtime substrate

Capability-scoped providers. Every runtime chunk is a component with
a manifest that declares its `requires` / `enhanced-by` / `provides`.
Examples:

```
runtime.core            provides: wasmos:runtime/core
                        requires: wasm:mvp

runtime.simd            provides: wasmos:runtime/vector
                        requires: wasm:simd

runtime.relaxed-simd    provides: wasmos:runtime/vector
                        requires: wasm:relaxed-simd
                        enhanced-by: wasm:relaxed-simd

wasmcm.native           provides: component-model
                        requires: component-model
                        (host natively supports CM)

wasmcm.polyfill         provides: component-model
                        requires: wasm:mvp
                        (WasmCM in software; heavier)

wasi.p2                 provides: wasi:p2
                        requires: wasi:preview2

wasi.cloudflare         provides: wasi:p2 (subset)
                        requires: cf:durable, cf:kv, wasm:mvp
```

`runtime.simd` and `runtime.relaxed-simd` provide the same
interface; the resolver picks the highest-scoring survivor.
`wasmcm.native` and `wasmcm.polyfill` provide the same interface;
where a host natively supports Component Model the native provider
wins, everywhere else the polyfill wins and the layers above never
notice.

Cargo `[features]` continue to exist for *backend* selection
(`wamr` vs `wasmtime` in `wasmtime-cli/Cargo.toml:12`) but never for
Wasm proposal gating. Proposal gating is the resolver's job.

### Layer 5 — Services

ZeroFS, Girder, WasmMachine, networking. They import interface
packages (`wasmos:*`), never adapter crates or runtime internals.
They do not inspect the CapabilitySet. If ZeroFS wants
concurrency-safe reads, it imports `wasmos:concurrency/*` — whether
that provider was bound to a threads implementation or a
single-loop implementation is invisible to ZeroFS.

### Layer 6 — Workloads

Deployments — the target components named in `deployment-manifest`.
Workloads depend on service interfaces. The complete resolution
happens before the workload starts.

## Dependency DAG

Only edges shown are allowed. Any edge not on this list is a rule
violation and rejected in review.

```
Workloads (6)      → Services (5) via wasmos:<service>/*
Services (5)       → Runtime substrate interfaces (4)
Runtime substrate  → Runtime substrate (only via declared
                     provides/requires interfaces)
Runtime substrate  → Resolver (3)    [to request interface providers]
Resolver (3)       → Capability model (2)
Capability model   → Bootstrap output (1)
Bootstrap (1)      → Engine (0)      [wasm-feature-detect + env probes]
```

Explicitly forbidden edges:

- Services → Runtime substrate crates or Cargo `[features]`
- Services → CapabilitySet
- Services → adapter crates (wasmtime, wamr, browser wrappers)
- Runtime substrate → Services
- Any layer → Bootstrap other than via the CapabilitySet
- Any layer → another layer's private types

## Hard rules

These are enforceable in review. A PR that violates any of them is
rejected before behaviour is discussed.

1. **No `if capabilities.has(X)` in services or workloads.** The
   question doesn't exist at those layers. Consume an interface;
   the resolver already made the decision.
2. **No `#[cfg(feature = "wasm-simd")]`** or equivalent Cargo-feature
   gates on Wasm proposal support. Backend selection (`wamr` vs
   `wasmtime`) is fine; proposal-level branching is not.
3. **Every runtime chunk ships a manifest.** `requires`,
   `enhanced-by`, `provides` are declared, not implied. The resolver
   reads only this — never code, never comments, never crate names.
4. **One vocabulary.** Feature/capability names are the union of
   `wasm:*`, `wasi:*`, `component-model[:*]`, `wasmos:*`,
   `resource-limits:*`, `<vendor>:*` — no new prefixes without an
   ADR. New names go into `wasmos:runtime/info.wit`'s standard-names
   table in the same PR that introduces them.
5. **Services import interface packages, never adapter crates.** A
   `use wasmtime::…` in a service crate is a rule-4 violation of a
   different flavour: the service now knows which backend it's
   running on.
6. **Layer isolation.** WasmCM never imports runtime internals. The
   runtime substrate never knows service semantics. Services never
   inspect the resolver's decisions after they've been made.
7. **Bootstrap emits data; nothing else emits the CapabilitySet.**
   The resolver reads it. Nothing else. If a subsystem thinks it
   needs to reconstruct capabilities from its own probing, that is a
   design bug — it should depend on an interface instead.
8. **Resolution fails at build or boot, never at request time.** A
   missing provider is a fatal error surfaced during assembly.
   No fallback lookups per request.

## Worked resolution — Cloudflare Workers

Bootstrap CapabilitySet on a Worker (representative — the JS
bootstrap probes the actual isolate):

```
native:     wasm:mvp wasm:simd wasm:bulk-memory wasm:multi-value
            wasm:reference-types wasm:mutable-globals
            wasm:sign-extension wasm:saturating-float-to-int
            wasm:exceptions
available:  cf:kv cf:r2 cf:durable cf:d1 cf:queues
absent:     wasm:threads wasm:gc wasm:memory64 wasm:tail-call
            wasm:relaxed-simd wasm:custom-page-sizes
            wasm:function-references component-model
            wasi:preview2 wasi:http
```

Resolver selects:

```
wasmos:runtime/core              ← runtime.core
wasmos:runtime/vector            ← runtime.simd
wasmos:runtime/component-model   ← wasmcm.polyfill      (native absent)
wasmos:runtime/wasi              ← wasi.cloudflare      (adapts to cf:*)
wasmos:storage/zerofs            ← zerofs.r2            (backed by cf:r2)
wasmos:concurrency/mailbox       ← concurrency.durable  (backed by cf:durable)
```

No thread-based provider bound anywhere. No GC-typed provider
bound. `runtime.tail-call`, `runtime.gc`, `runtime.threads`,
`runtime.memory64` are *literally absent from the resulting
artifact* — the resolver never emitted them.

## Worked resolution — Wasmtime CLI

Bootstrap CapabilitySet under Wasmtime 47 with all proposals on:

```
native:     wasm:mvp wasm:simd wasm:relaxed-simd wasm:bulk-memory
            wasm:multi-value wasm:reference-types wasm:threads
            wasm:tail-call wasm:exception-handling wasm:memory64
            wasm:multi-memory wasm:gc wasm:function-references
            wasm:extended-const wasm:custom-page-sizes
            wasm:wide-arithmetic component-model wasi:preview2
            wasi:http resource-limits:memory
absent:     wasm:stack-switching (compiler refuses today —
                                  see host-wasmtime/src/main.rs:71-83)
```

Resolver selects:

```
wasmos:runtime/core              ← runtime.core
wasmos:runtime/vector            ← runtime.relaxed-simd
                                   (enhanced-by:wasm:relaxed-simd
                                    outranks runtime.simd)
wasmos:runtime/component-model   ← wasmcm.native
wasmos:runtime/wasi              ← wasi.p2
wasmos:storage/zerofs            ← zerofs.threads       (uses wasm:threads)
wasmos:concurrency/mailbox       ← concurrency.threads
```

Same workload binary; different provider set; no code change in the
workload or the services.

## Consequences

### Changes required in today's tree

- **`manifest-runner/src/lib.rs:39-44`** — `KNOWN_CAPS` is
  redundant with `wasmos:runtime/info`'s standard-names table.
  Delete it. The runner validates capability grants against the
  single vocabulary.
- **`wasmos-daemon/src/session.rs:507-521`** — hardcoded feature
  list becomes computed from the resolved CapabilitySet + provider
  set at daemon start.
- **`manifest-runner/src/lib.rs:142-158`** — `required-features`
  enforcement stays, but the *source* of `info.features` moves.
  Today `get_info()` returns a hand-authored list per adapter;
  tomorrow the adapter provides the raw engine facts and the runner
  computes `native + available` via the resolver.
- **`wasmos:runtime/info.wit`** — grows `native` / `available` /
  `provider` accessors alongside the existing `features` list.
  Backwards compatible: `features` becomes shorthand for
  `available`.
- **A resolver crate must exist.** It does not today. Its inputs are
  a `provider-manifest` (per chunk) plus a CapabilitySet. Its
  output is a resolved graph consumable by `composer`
  (`composer/` already exists — it becomes the resolver's
  downstream).
- **`deployment-manifest.composition`** at
  `wit/deps/wasmos-manifest/types.wit:175-179` today is executed
  sequentially. Under this ADR, composition steps that specify a
  concrete `component-ref` remain sequential; new steps that name a
  desired *interface* are handed to the resolver.

### What stays

- The three-role structure (control-plane, controller, target).
- The `deployment-manifest` shape.
- The admission gate.
- The RPC codec and daemon.
- Every adapter (`wasmtime`, `wamr`, browser, Cloudflare) — each
  becomes one provider among several.

### What this makes possible

- Cloudflare Worker deployment stops shipping GC, thread, and
  memory64 machinery that can't run anyway.
- WasmCM without engine support: `wasmcm.polyfill` is a first-class
  provider, not a fallback bolted onto WasmCM native code.
- Honest browser threads: `wasm:threads` native → true means engine
  supports atomics; `wasm:threads-usable` available → true only when
  the environment probe confirms cross-origin isolation and SAB
  transferability. Providers pick the right variant.
- New Wasm proposals become one PR each: add the probe + name, add
  a `requires` clause on the affected chunk, done. No scattered
  `if` statements.

## Non-goals (explicitly deferred)

- **Runtime capability negotiation between components at request
  time.** All resolution happens at assembly time. If a workload
  needs to negotiate at request time, that's a service protocol,
  not a capability question.
- **Cross-node capability discovery.** Girder scope. This ADR is
  intra-node.
- **Provider hot-swap.** A resolved assembly is immutable for the
  lifetime of the deployment. Redeploy to change providers.
- **Publishing capability manifests to a registry.** Local file /
  in-tree today.
- **A registry of provider manifests.** Providers are files in the
  tree until otherwise decided.

## Open questions

1. **Where does the resolver run?** Build time (produces a
   pre-composed artifact), boot time (composes at process start),
   or both? Cloudflare wants build-time; Wasmtime CLI is fine with
   boot-time. Probably both, with build-time preferred.
2. **CapabilitySet on-the-wire shape.** WIT-serialised record vs.
   JSON blob vs. both. Bootstrap → resolver is in-process (WIT
   fine); build tool → resolver is out-of-process (JSON easier).
3. **Priority ties.** When two providers survive filtering with
   identical `enhanced-by` counts and identical explicit priority,
   what breaks the tie? Alphabetic on chunk name is defensible.
4. **Vendor prefix ownership.** `cf:*` for Cloudflare, `wt:*` for
   Wasmtime, `wamr:*` for WAMR — who owns the registry and how do
   we prevent collisions?
5. **Diagnostic output.** `wasmosctl features` should print
   native/available/provider for every known capability. Do we
   pin its output format now (v1 stable) or leave it fluid?

## Appendix A — Integration with `wasm-feature-detect`

`wasm-feature-detect` (separate repo at `~/git/wasm-feature-detect`)
is Layer 1 today for wasmos deployments that need it. Its
capability manifest — schema `wasm-feature-detect/capability-manifest/v1`
— is the on-disk serialised shape of the CapabilitySet's `wasm:*`
subset before the resolver enriches it with `wasi:*`, `wasmos:*`,
and vendor namespaces.

Concrete first integration (recommend as its own ADR-002 once this
one is agreed):

```
build time (per target)
  wasm-feature-detect emits capability-manifest.json
  wasmos build tool consumes it, adds wasi:*/wasmos:*/vendor:*,
    computes CapabilitySet
  resolver produces resolved graph
  composer assembles the artifact

boot time (per invocation)
  manifest-runner reads the pre-computed CapabilitySet baked in
  no discovery in the hot path
```

Alternate mode (dev / Wasmtime CLI):

```
boot time
  bootstrap runs detector.wasm in-process (bootstrap has
    engine.validate available for free)
  resolver runs; assembly happens once per process
```

The mode-3 hook the recon report recommended
(`manifest-runner/src/control_plane.rs:213-225` — merging the
manifest into `get_info()`) remains valid but is downstream of this
ADR: it is one wiring choice for Layer 1 → Layer 2, not the
architectural question.

## Appendix B — What this ADR is NOT

It is not a refactor plan. It is a constraint set. Concrete
migration work — where the resolver lives, how existing
`composition` steps are ported, whether the sibling `wasmos-runtime`
repo is folded in or stays separate — is the subject of
ADR-002+ and per-crate migration PRs.

It is not a WIT proposal. New WIT interfaces (a `resolver` package,
extensions to `wasmos:runtime/info`, a `provider-manifest`) are
downstream design work.

It is not a lock-in on wasm-feature-detect. Any Layer 1 that
produces a CapabilitySet satisfies this ADR; wasm-feature-detect is
the recommended implementation because it exists and is portable,
not because the architecture depends on it.
