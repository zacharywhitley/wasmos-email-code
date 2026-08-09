# wasmos browser runtime — elena-wasm consumer plan

**Status:** planning, 2026-08-09 (rewritten after discovering the shipped Tegmentum runtime stack)
**Blocks:** retiring `@bytecodealliance/jco` from every elena-wasm-side consumer; retiring `@tegmentum/wasi-polyfill` entirely.
**Depends on:** [D-002](./decisions.md#d-002), [D-013](./decisions.md#d-013), [D-015](./decisions.md#d-015), [D-019](./decisions.md#d-019)

## What we're NOT building

**The wasmos browser runtime already exists.** The Tegmentum stack ships:

- **`~/git/wasmos`** — the runtime layer. `wasmos:runtime@0.1.0` WIT contract, `adapter-js.wasm` for the browser/V8/workerd backend, plus `adapter-wasmtime` for native + `adapter-wamr` for WAMR.
- **`~/git/wasmos-host-js`** = `@tegmentum/wasmos-host-js` — the JS-side implementation of `host:js@0.1.0`. Ships `Engine` / `Store` / `Component` / `ComponentLinker` / `ComponentInstance` / `ComponentFunc` resource classes, `configureHostJs`, `makeHostJsImports`, cap gating (`ACCEPTED_CAPS`, `CapGrant`, `buildImportsFromCaps`), component-val arena marshalling (`unwrapArgs`, `wrapResults`), **WASI plumbing** (`DEFAULT_WASI_INTERFACES` — 10-entry baseline, `buildDefaultPolyfill` — 13-plugin default, `buildFreshWasi` — per-consumer version-strip + camelCase pipeline). Subpath exports include `./browser`, `./browser/continuity-only`, `./node`.
- **`@tegmentum/wasmos-browser`** (in `~/git/wit-js-bindgen/examples/wasmos-browser/`) — the boot scaffold. Fetches `wasmcm_runtime_guest.wasm`, wires host-side WIT interfaces (`wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`) via wit-js-bindgen's runtime-guest pattern, returns a driver that speaks the runtime-guest's raw C-ABI (`wasmcm_parse_v2`, `wasmcm_register_host_provider`, `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`).

**Component unbundling, WASI provisioning, capability gating, marshalling — every job the previous version of this plan proposed to build IS already shipped by that stack.** The prior draft's proposed `wasmos-component-unbundler` + `wasmos-runtime-browser` packages were duplicating what already exists.

## What this landing actually is

**Wire elena-wasm's browser-side consumers to consume `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js` instead of `@bytecodealliance/jco` + `@tegmentum/wasi-polyfill`.**

Concretely: replace elena-wasm's ad-hoc jco+polyfill boot paths with the Tegmentum-shipped scaffold + host protocol. When done, `git grep '@bytecodealliance/jco'` and `git grep '@tegmentum/wasi-polyfill'` in elena-wasm both return zero hits.

## The consumers that need rewiring

| Consumer | Current shape | New shape |
|---|---|---|
| `@wasmos/dataset-ducklink` | Loads `ducklink_core.wasm` via `@tegmentum/wasi-polyfill`'s `RuntimeBindgen` (which transitively uses jco's `js-component-bindgen`). | Loads via `@tegmentum/wasmos-browser` boot scaffold + `@tegmentum/wasmos-host-js` host protocol. Bindings via `wit-js-bindgen` (unchanged from prior landing). |
| `@wasmos/host-component` (Phase-3 portable-wasm mode) | Loads componentize-js output via `@bytecodealliance/componentize-js` (build-time) + jco (runtime instantiation). | Runtime instantiation goes through `wasmos-browser` + `wasmos-host-js`. componentize-js stays as the build-time authoring tool (that's not what we're retiring — it's the JS → wasm compiler; jco was doing the browser-side instantiation, which is what shifts). |
| `@wasmos/sdk` | Boots the wasm-cm runtime-guest via internal machinery. | Boots via `@tegmentum/wasmos-browser` (which IS the wasm-cm runtime-guest boot scaffold — same layer, just extracted into a shared package). |
| Vela component demos (`counter*`, `form-workspace`, `terminal`, etc) | Route through `@wasmos/sdk`. | Unchanged surface; benefit inherited from `@wasmos/sdk` rewire. |

## Landing sequence

Ordered by dependency. Each row is a focused landing.

| # | Landing | Depends on | Rough size |
|---|---|---|---|
| W1 | `@wasmos/dataset-ducklink` rewire — swap `@tegmentum/wasi-polyfill` boot for `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js`. Dashboard demo verifies end-to-end. | shipped Tegmentum stack | medium — a package rewire + demo probe |
| W2 | `@wasmos/host-component` portable-wasm mode rewire — runtime instantiation shifts from jco to `wasmos-host-js`. componentize-js stays for build-time. | shipped Tegmentum stack | medium |
| W3 | `@wasmos/sdk` rewire — internal machinery consolidates onto `@tegmentum/wasmos-browser`. All Vela component demos inherit the change. | W1 for interface consistency | medium-large |
| W4 | Retire `@tegmentum/wasi-polyfill` from elena-wasm (drop the dep from any lingering package.json). | W1 + W2 + W3 | small |
| W5 | Retire `@bytecodealliance/jco` from elena-wasm (drop from any lingering package.json — including transitive holdouts). | W4 | small |
| W6 | Update DuckLink's `wasmos-wjs-bindgen` branch (in the sibling repo) to also use the Tegmentum runtime stack instead of wasi-polyfill. Cross-repo. | W1 shape learned | small |

Cadence: W1 first as the proof-of-concept + shape-finder. W2 + W3 parallel after W1's rewire pattern is established. W4 + W5 are cleanup passes. W6 is a cross-repo commit in `~/git/ducklink/`.

Roughly 4-7 focused agent runs to full retirement — significantly less than the previous 12-18 estimate, because the runtime already exists.

## Success criteria

1. `@wasmos/dataset-ducklink` boots ducklink_core.wasm in the browser via `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js`. Dashboard demo runs end-to-end.
2. `@wasmos/host-component` portable-wasm mode instantiates componentize-js output through the same stack.
3. `git grep '@tegmentum/wasi-polyfill'` in elena-wasm returns zero hits.
4. `git grep '@bytecodealliance/jco'` in elena-wasm returns zero hits (including transitive checks; if wasmos-host-js has jco as a transitive dep for its component-model unbundling, that's THEIR concern, not ours — we don't use jco directly and don't force our consumers to).
5. DuckLink's `wasmos-wjs-bindgen` branch gets a follow-up commit (W6) using the same rewire pattern.

## Explicit non-goals

- **Not building a wasmos runtime.** It exists (`~/git/wasmos` + `~/git/wasmos-host-js`). We consume it.
- **Not extracting a `packages/wasmos-runtime-browser/`.** The shipped `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js` are the packages. Consuming them from elena-wasm doesn't require re-wrapping them.
- **Not building a component unbundler.** `wasmos-host-js` handles component-model instantiation via its `Component` / `ComponentInstance` resource classes; unbundling is under-the-hood.
- **Not shipping our own WASI polyfill.** `wasmos-host-js`'s `buildDefaultPolyfill` + `DEFAULT_WASI_INTERFACES` cover it.
- **Not touching wit-js-bindgen for this landing.** wit-js-bindgen continues to emit typed JS bindings; those bindings get instantiated via wasmos-host-js instead of via wasi-polyfill.

## What still lives in elena-wasm

Even after retiring jco + wasi-polyfill, elena-wasm continues to own:

- **Application-shape packages** — `@vela/reactive`, `@vela/router`, `@vela/dashboard`, `@vela/rich-text`, `@wasmos/dataset`, `@wasmos/blob-store`, `@wasmos/notifications`, `@wasmos/rich-text-doc`, `@wasmos/host-component`, `@wasmos/dataset-ducklink`, `@wasmos/dataset-duckdb-wasm` — the Vela framework.
- **WIT interfaces** — `wasmos:dataset`, `wasmos:blob-store`, `wasmos:notifications`, `wasmos:rich-text-doc`, `wasmos:auth/*`, `wasmos:viz`, `wasmos:log`, `browser-ui`. These are elena-wasm's contribution.
- **Vela components** — `wasmos-ui-*`, `counter*` guests, `form-workspace-component`, `terminal-component`, `data-table-component`, `settings-pane-component`, `task-list-component`.
- **Rust runtime crates** — `wasmos-ui-runtime`, `wasmos-ui-runtime-core`, `wasmos-ui-provider`, `wasmos-ui-ssr` (native execution, wasmtime-backed; parallel to `adapter-wasmtime` in `~/git/wasmos`).
- **Decisions D-001..D-019 + plan docs** — architectural work.

**Only the browser-side wasm-execution machinery moves out.** That's the layer that wasmos ships; we were mistakenly reinventing it.

## Cross-links

- [D-019 JavaScript host components](./decisions.md#d-019) — the "WIT is the contract" thesis these rewires strengthen.
- [`~/git/wasmos`](../../wasmos/README.md) — the runtime layer + `adapter-js.wasm`.
- [`~/git/wasmos-host-js`](../../wasmos-host-js/README.md) — `@tegmentum/wasmos-host-js` shared host protocol.
- [`~/git/wit-js-bindgen/examples/wasmos-browser`](../../wit-js-bindgen/examples/wasmos-browser/README.md) — `@tegmentum/wasmos-browser` boot scaffold.
- [`PLAN.md §14.21`](../PLAN.md) — the ducklink landing that surfaced the retirement question.

## Historical note

An earlier draft of this doc (committed as `5807418` then rewritten to this version) proposed building `packages/wasmos-runtime-browser/` + `crates/wasmos-component-unbundler/` inside elena-wasm. That was wrong on both counts — the runtime and the unbundler both live in the Tegmentum stack already. The rewrite reflects the shipped reality: we consume, we don't reimplement.
