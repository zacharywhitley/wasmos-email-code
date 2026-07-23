# Integrating wasm-cm into wasmos

**Status:** Design proposal. No code changes yet.

Replacing the current JS pipeline (`adapter-js` + `wasmos-host-js` + `jco`)
with the wasm-cm pipeline (`wasmcm-transpile` + `wasmcm-host-shim` +
`wasmjs`) is a coordinated rework across four repos. This document
proposes the target state and a phased execution plan.

## Current JS pipeline (what's being replaced)

```
control-plane.wasm  (component targeting wasmos:runtime, imports it)
    │
    │  wac plug
    ▼
adapter-js.wasm  (component implementing wasmos:runtime,
                  imports host:js — thick JS-shaped interface)
    │
    │  wac plug
    ▼
composed.wasm  (control-plane + adapter-js linked)
    │
    │  jco transpile
    ▼
core.wasm + JS glue  (jco's canonical-ABI JS lowering, per-op emission)
    │
    │  loaded by wasmbrowsers / wasmworkers
    ▼
wasmos-host-js  (jco-shape-coupled host:js implementation:
                 resource classes, ComponentVal marshalling,
                 nested-component byte-hash registry, cap gating,
                 WASI plumbing via wasi-polyfill)
    │
    ▼
V8 in browser / workerd  (target JS host)
```

Concerns with this pipeline that motivate replacement:

1. **jco dependency at every deploy target.** wasmbrowsers and
   wasmworkers each call `jco transpile` at build time. jco is
   opinionated, emits a large JS runtime, and is the wire
   compatibility target of wasmos-host-js — which explicitly
   comments "matches jco's transpiled sync instantiate" throughout.

2. **`host:js` is a JS-shaped interface.** The WIT enumerates
   JS-idiomatic operations (resource classes, per-instance ClosureBag,
   ComponentLinker, base64-embedded nested bytes, jcoCompat: true).
   This ties the wasmos JS backend structurally to jco's output shape,
   which is JS-side canonical ABI implementation.

3. **Canonical ABI in JavaScript.** jco emits ~200 LOC of DataView
   reads/writes, TextEncoder, list marshaling, variant discriminants,
   per component. All wasm's job — not JS's.

4. **No path to a browser-embeddable Component Model runtime.** Every
   wasmos JS deployment redoes CM canonical ABI in JS. wasm-cm's
   runtime-guest exists specifically to move all of that in-wasm.

## Target JS pipeline (with wasm-cm)

```
control-plane.wasm  (component targeting wasmos:runtime, imports it)
    │
    │  wac plug
    ▼
adapter-{stub-or-shim}.wasm  (see design decision below)
    │
    │  wac plug
    ▼
composed.wasm  (control-plane linked with wasmos:runtime satisfier)
    │
    │  wasmcm-transpile
    ▼
transpiled.wasm  (single self-contained wasm — CM runtime + component
                  bytes embedded — imports only wasmcm:host/core-engine)
    │
    │  loaded by wasmbrowsers / wasmworkers via wasmjs
    ▼
wasmcm-host-shim  (46 host_* JS impls of wasmcm:host/core-engine)
    │
    ▼
V8 in browser / workerd  (target JS host)
```

Wins:

- **No jco.** Removed from the entire JS deploy chain.
- **All CM plumbing in wasm.** JS side ships only wasmcm-host-shim
  (~500 LOC vs ~2000+ in wasmos-host-js).
- **JS at the edges.** Only WebAssembly.instantiate + the ~46-op
  host-shim run in JS. Canonical ABI, resource tables, variant
  encoding all wasm-side.
- **Bug-fix multiplier.** A canonical-ABI fix in wasm-cm benefits
  every wasmos JS deployment automatically.
- **wasmjs as one API.** External callers use the same wasmos:runtime-
  mirror API across every backend.

## The key design decision: how does the wasm-cm path satisfy `wasmos:runtime`?

Today `adapter-js.wasm` IS the wasmos:runtime implementation for the
JS backend. In the wasm-cm path, we need something that satisfies
the wasmos:runtime imports of a control-plane component. Three options:

### Option A — Rewrite `adapter-js` to target `wasmcm:host/core-engine` instead of `host:js`

`adapter-js.wasm` stops importing `host:js` (~50 JS-idiomatic ops)
and instead imports `wasmcm:host/core-engine` (~67 wasm-engine ops).
Same Rust source layout, different lower boundary.

**Pros:** small diff shape — one adapter crate change. `wac plug`
composition stays.

**Cons:** the wasm-cm bottom boundary is *lower* than host:js. Where
host:js exposes "instantiate this component and give me typed
exports," core-engine exposes "compile this core module." adapter-js
would have to reimplement significant CM semantics *on top of* core-
engine — which is exactly what runtime-guest does. Duplicated work.

**Verdict:** rejected. This route reimplements runtime-guest inside
adapter-js.

### Option B — Delete `adapter-js`; `wasmjs` provides `wasmos:runtime` in JavaScript

The wasmos:runtime-mirror API wasmjs already exposes (Runtime,
Component, Instance, capability grants) IS a wasmos:runtime
implementation, in JavaScript. Control-plane components that need
wasmos:runtime are hosted by wasmjs directly.

**Pros:** simplest wire. wasmjs owns the wasmos:runtime surface for
JS deployments end-to-end. No adapter Rust code to write. Matches
the design principle — JS at the edges, wasm-cm inside.

**Cons:** hybrid model. Rust deployments still use adapter-wasmtime /
adapter-wamr (Rust host embedders). JS deployments use wasmjs (JS
host that mirrors wasmos:runtime). Two shape families.

**Verdict:** RECOMMENDED. The hybrid is honest — Rust hosts want a
Rust API, JS hosts want a JS API. Both target the same WIT.

### Option C — New `adapter-wasm-cm.wasm` that satisfies `wasmos:runtime` by driving `wasmcm:host/core-engine` internally

A new wasm adapter component that internally embeds wasm-cm's
runtime-guest logic, exposes wasmos:runtime.

**Pros:** preserves the "one adapter component per backend" model.

**Cons:** the adapter has to implement wasmos:runtime semantics AND
call into runtime-guest — again duplicating logic that runtime-guest
already knows.

**Verdict:** rejected for the same reason as A.

## Chosen shape: Option B

For JS deployments:

```
control-plane.wasm  ──► wasmcm-transpile ──► transpiled.wasm ──► wasmjs
                                                                    │
                                                        (satisfies wasmos:runtime for
                                                         the control plane in JavaScript,
                                                         backed by wasmcm-host-shim + the
                                                         embedded runtime-guest inside the
                                                         transpiled wasm)
```

For Rust deployments (unchanged):

```
control-plane.wasm ──► adapter-wasmtime.wasm ──► wac plug ──► composed.wasm
                                                                    │
                                                                    ▼
                                                          wasmos-runtime Rust
                                                          library (wasmtime host)
```

For WAMR deployments (unchanged):

```
control-plane.wasm ──► adapter-wamr.wasm ──► ... ──► crates/host-wamr
```

The three backend adapters (wasmtime / wamr / wasm-cm-js) share the
`wasmos:runtime` WIT contract; they differ in host implementation
language and CM strategy.

## Repo-by-repo delta

### wasmos (this repo)

- **Delete `crates/adapter-js/`.** No longer needed — JS deployments
  don't use a wasm adapter component; wasmjs IS the JS adapter.
- **Update `wit/deps/host-js/` to deprecated status** — do NOT delete,
  since jco-shape consumers may still exist. Add a deprecation notice
  in each file pointing to wasmjs.
- **README** — architecture diagram updated. Adapter table gains a
  "wasmjs (via wasm-cm)" row replacing "adapter-js (via host:js)".
- **Update `docs/overview.md`** to describe the two JS backend eras
  (jco-era vs wasm-cm-era) and mark jco-era as deprecated.

### wasmos-host-js

- **Mark deprecated in README.** Point at wasmjs for new consumers.
- **Do NOT delete.** Existing wasmbrowsers/wasmworkers deployments
  still depend on it during the transition window.
- **Freeze API.** No new features; security-only patches.

### wasmbrowsers

- **Add wasmjs as an alternative loader path** alongside the current
  wasmos-host-js path. Both work; users pick per project.
- **Playwright tests get an additional matrix column** for the wasmjs
  path — proves cross-browser parity.
- **New docs section** explaining when to pick which loader.

### wasmworkers

- Same as wasmbrowsers. Add wasmjs alongside; workerd tests get the
  extra matrix column.

### wasmjs

- **No structural changes required** from this integration itself.
  Refactor to mirror wasmos:runtime just landed (`cffe772`).
- Later: wire the WASI-consuming path (`{name: "wasi:filesystem"}`
  actually working end-to-end) — separate work item.

## Sequenced execution plan

### Phase 1 — wasmos side

1. Delete `crates/adapter-js/` (or move to `deprecated/`).
2. Update `wit/deps/host-js/` files with deprecation notices.
3. Update wasmos README architecture diagram.
4. Update `docs/overview.md`.
5. Add `docs/wasm-cm-integration.md` (this doc) to the docs index.

Acceptance: `cargo build --workspace` passes without adapter-js.

### Phase 2 — wasmos-host-js deprecation

6. Mark README as deprecated with pointer to wasmjs.
7. Add a bold deprecation warning in the top-level index of the docs.
8. No code changes; API stays stable.

Acceptance: no test regressions; docs read as "here's what's happening."

### Phase 3 — wasmbrowsers dual-path

9. Add wasmjs as a devDep alongside wasmos-host-js.
10. New loader entry point (`src/wasm-cm-loader.mjs` or similar) that
    uses wasmjs.
11. Playwright test suite gains a matrix column that runs both loaders
    against every fixture.
12. README documents the two loader paths.

Acceptance: existing wasmos-host-js tests pass unchanged; new wasmjs
tests pass on chromium/firefox/webkit.

### Phase 4 — wasmworkers dual-path

13. Mirror phase 3 for workerd.

Acceptance: existing tests pass; new wasmjs tests pass in workerd.

### Phase 5 (deferred) — remove wasmos-host-js

Only when:
- All in-tree consumers have migrated to wasmjs.
- A deprecation window (probably 6 months) has elapsed.
- No external consumer feedback objects.

## Risks and mitigations

- **wasmjs is MVP-quality.** The full end-to-end call (parse +
  instantiate + invoke with real args + return values) is not yet
  proven for a non-trivial component. Mitigation: phase 3+ requires
  wasmjs to hit parity on the wasmos smoke fixtures before it becomes
  the default.
- **wasm-cm's runtime-guest is Rust wasm.** The transpiled output is
  ~1.1MB before optimization. Mitigation: dead-code-eliminate against
  the runtime-guest's unused paths post-transpile. Deferred; not
  blocking.
- **WASI is not wired end-to-end today.** Capabilities like
  `{name: "wasi:filesystem"}` are accepted by wasmjs but not honored
  yet. Mitigation: the wasi-p2-rs `-cm` crate wiring closes this.
  Separate work item.
- **jco shape divergence.** Consumers depending on jco's exact
  emitted glue (via wasmos-host-js's tight coupling to it) may find
  wasmjs output subtly different. Mitigation: wasmjs is not a
  drop-in for wasmos-host-js — it's a different API surface
  (wasmos:runtime-shaped, not host:js-shaped).

## What this doc explicitly does NOT do

- **Move any code.** Design only.
- **Deprecate wit/deps/host-js immediately.** Phase 2 does that in a
  coordinated commit.
- **Speak to WASI.** Separate design surface.
- **Speak to how a Rust deploy target might use wasm-cm.** Rust
  hosts keep using adapter-wasmtime / adapter-wamr.

## Signal to start execution

All of:
- Signoff on Option B as the chosen shape.
- Signoff on the phase order.
- Willingness to accept the coordinated 4-repo touch.
