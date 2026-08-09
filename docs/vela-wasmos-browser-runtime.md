# wasmos browser runtime — architectural plan

**Status:** planning, 2026-08-09
**Blocks:** retiring `@bytecodealliance/jco` from every Tegmentum-side consumer; retiring `@tegmentum/wasi-polyfill` entirely.
**Depends on:** [D-002](./decisions.md#d-002), [D-013](./decisions.md#d-013), [D-015](./decisions.md#d-015), [D-019](./decisions.md#d-019)

## Preamble

Today, elena-wasm's browser-side story loads WIT-typed components through a two-tool chain:

1. **`wit-js-bindgen`** emits the typed JS binding surface for a component's world.
2. **`@bytecodealliance/jco`** (transitively via `@tegmentum/wasi-polyfill`) does the actual component-model **unbundling** — extracting core modules from the wasip2-component wrapper, wiring canonical-ABI adapters, wrapping resource handles.
3. **`@tegmentum/wasi-polyfill`** provides implementations of `wasi:cli` / `wasi:filesystem` / `wasi:io` etc that browser-executed components import.

That's three tools where one runtime should be. Two of them (jco + wasi-polyfill) exist because there was no wasmos runtime in the browser. **This plan puts one there.**

The end state: `packages/wasmos-runtime-browser/` (working name — final name land at first commit) provides a browser-side wasmos runtime that:

- Loads any wasip2 component from a URL or `Uint8Array` and hosts it.
- Provides implementations of the standard WASI 0.2 interfaces from its own capability offering — no separate polyfill.
- Provides implementations of wasmos-native interfaces (`wasmos:auth`, `wasmos:dataset`, `wasmos:blob-store`, `wasmos:notifications`, etc) by routing through the shipped elena-wasm JS packages.
- Composes with D-013 mount-time capabilities, D-015 auth, D-017 policy DSL — the browser runtime enforces the same capability boundary the Rust `wasmos-ui-runtime` does natively.

Once shipped, every browser-side WIT-typed component in the Tegmentum stack (ducklink_core, future portable-wasm JS host components from D-019 Phase-3, componentized wasm plugins) loads through this one runtime. jco + wasi-polyfill retire.

## Non-goals of this plan

- **Not a rewrite of `wasmtime`.** wasmtime is the native runtime; this is the browser runtime. Both host wasip2 components; they satisfy the same WIT contracts; their internals are entirely different because their execution substrates are entirely different.
- **Not a general-purpose wasm host beyond the component model.** We host wasip2 components (`.wasm` files produced by `wit-component new`); raw core wasm modules aren't the audience.
- **Not a compatibility promise with jco's transpile output.** The wasmos runtime unbundles components at load time; it doesn't consume jco-transpiled JS output. Consumers migrate to loading raw components.
- **Not an animation** — no "kernel scheduler," no "process model," no fantasy microkernel semantics. It's a runtime that instantiates + wires component-model bindings. WasmOS the platform is the composed capability set + policy layer; this runtime is just the browser-side executor.

## The three jobs the runtime does

### Job 1 — Component unbundling

A wasip2 component (`.wasm`) is a bundled artifact: a Component Model binary containing one or more core wasm modules, a component-type description, adapter modules, and canonical-ABI glue. To instantiate it, the runtime must:

1. Parse the component binary (parse component-model sections, extract each core module, extract type + import + export descriptions).
2. Resolve each imported interface (map "you asked for `wasi:cli/stdout`" to a concrete implementation).
3. Instantiate core modules in dependency order.
4. Wire the canonical-ABI adapter shims to lower/lift values across the core-module → JS boundary.
5. Return typed export handles the caller can invoke.

**Today, jco does this.** The wasmos runtime absorbs it.

Implementation paths:

- **(A) Rust unbundler compiled to wasm.** Use `wit-parser` + `wit-component` + `wasmparser` (Bytecode Alliance crates that already know component-model shape). Compile to a `wasmos_component_unbundler.wasm` module the runtime loads once at boot. Fastest path — leverages existing well-maintained tooling. Cost: the runtime itself carries a ~500KB wasm dependency for its unbundler.
- **(B) Hand-rolled TypeScript unbundler.** Implement the component-model spec directly in TS. Most work; smallest bundle; no wasm dep for the runtime itself.
- **(C) Fork jco's `js-component-bindgen`.** Vendor jco's Rust source; strip the parts we don't need (transpile-to-JS emission); use only the unbundling + instantiation path. Middle-ground effort; retains a fork we own.

**Recommendation: (A) initially, evaluate (B) once the runtime is stable.** Rust + `wit-parser` + `wit-component` is the shortest path to a working unbundler; the ~500KB payload is amortized across every component loaded (browser cache-friendly). The TS reimplementation is a follow-up landing that removes even the wasm cost.

### Job 2 — Capability provisioning

Every wasip2 component declares its imports. The runtime satisfies them from its capability offering. Interfaces the runtime provides out of the box:

**WASI 0.2 (replaces wasi-polyfill's role):**

- `wasi:cli/environment` — env vars from a caller-configurable map.
- `wasi:cli/stdout` / `stderr` — writes to console (or a caller-provided sink).
- `wasi:cli/stdin` — no-op EOF, or caller-provided stream.
- `wasi:filesystem/preopens` — an in-memory FS by default; caller can swap for `wasmos:blob-store`-backed FS.
- `wasi:io/streams` — pipe implementations backed by JS async iterables.
- `wasi:clocks/monotonic-clock` / `wall-clock` — `performance.now()` + `Date.now()`.
- `wasi:random/random` — `crypto.getRandomValues`.

**Native wasmos interfaces (routes to shipped elena-wasm JS packages):**

- `wasmos:log` — routes to `console.log`-style sink or a caller-provided logger.
- `wasmos:dataset` — routes to a caller-supplied `Dataset` provider.
- `wasmos:blob-store` — routes to a caller-supplied `BlobStore` provider.
- `wasmos:notifications` — routes to a caller-supplied `Notifications` provider.
- `wasmos:rich-text-doc` — routes to a caller-supplied `RichTextDocStore`.
- `wasmos:auth/identity` — routes to a caller-supplied `AuthRuntime`.
- `wasmos:crdt` — routes to a `wasmos-crdt`-shaped provider.

**Extensibility.** Consumers can register their own capability providers via `runtime.registerCapability(interfaceId, impl)`. This mirrors the Rust `wasmos-ui-runtime`'s `ProviderRegistry` pattern.

### Job 3 — Policy + auth + capability-graph enforcement

Same enforcement layer the Rust `wasmos-ui-runtime` provides natively:

- **D-013 mount-time capability check.** Every component load runs through a `CapabilityChecker` that inspects the component's imports vs the caller's grant set + policy. Denials fail-closed with a structured `MountRefused` event.
- **D-013 revocation channel.** A running component whose grant is revoked mid-execution tears down cleanly via the `RevocationChannel` broadcast.
- **D-017 policy DSL.** The `wasmos-policy` compiled Authority records are the source of truth for what a component's imports are allowed to satisfy against.
- **D-015 identity.** The current principal is injected into the runtime's dispatch context; `wasmos:auth/identity`-importing components see it.

This is the layer that makes wasmos more than "another wasm runtime" — it's the capability model, enforced at the ABI boundary.

## Component surface

### `packages/wasmos-runtime-browser/`

- `createWasmosRuntime(options?): WasmosRuntime` — factory.
- `runtime.loadComponent(source: URL | Uint8Array, options?): Promise<ComponentInstance>` — parse + validate + instantiate.
- `runtime.registerCapability(interfaceId: string, impl: object): void` — plug in a custom provider.
- `runtime.mountView(component, viewOptions): ViewHandle` — for UI components that export `wasmos:ui/reactive-view` (parity with the Rust `wasmos-ui-runtime`'s API).
- `runtime.callExport(component, exportPath: string, args: unknown[]): Promise<unknown>` — invoke a non-view export.
- `runtime.dispose(): void` — teardown all components + capability handles.

### Interop with existing packages

- **`@wasmos/host-component`** (JS host components) — becomes a wasmos-runtime consumer instead of its own boot path. `HostComponent.jspi` / `Worker` / portable-wasm modes route through `wasmos-runtime-browser` under the hood.
- **`@wasmos/dataset-ducklink`** — the ducklink core wasm loads through `runtime.loadComponent()`; the dataset adapter wires the typed bindings against `runtime.callExport(...)` (or a typed-export handle if wit-js-bindgen's bindings register with the runtime).
- **wit-js-bindgen** — the generated bindings register export/import contracts with the runtime instead of instantiating directly. The runtime does the actual wire-up.
- **Vela component demos** (`counter*`, `form-workspace`, `terminal`, etc) — the existing `@wasmos/sdk` boot layer that mounts them today gets rewritten as a thin shim on top of `wasmos-runtime-browser`.

## Landing sequence

Ordered by dependency. Each row is one focused landing.

| # | Landing | Depends on | Rough size |
|---|---|---|---|
| A1 | Rust unbundler crate `wasmos-component-unbundler` (`wit-parser` + `wit-component` + `wasmparser` composed into a wasm module) | shipped Rust workspace | large — Rust crate + wasm build |
| A2 | `packages/wasmos-runtime-browser/` skeleton — factory, `loadComponent` bootstrapping via A1's wasm, minimal WASI provider set (stdout/stderr/env/clock) | A1 | large — new package + tests + wasm-import layer |
| A3 | Capability providers for `wasi:filesystem`, `wasi:io/streams`, `wasi:random` | A2 | medium |
| A4 | Native-wasmos capability providers (`wasmos:log`, `wasmos:dataset`, `wasmos:blob-store`, `wasmos:notifications`, `wasmos:rich-text-doc`, `wasmos:auth`, `wasmos:crdt`) | A2 + shipped JS packages | medium — mostly plumbing |
| A5 | D-013 mount-time capability check + revocation channel wiring on the browser side | A2 + A4 + D-013 shipped | medium |
| A6 | `@wasmos/dataset-ducklink` rewire to use `wasmos-runtime-browser` instead of wasi-polyfill; DuckLink dashboard demo swap | A2 + A4 | medium |
| A7 | `@wasmos/host-component` rewire — three isolation modes route through `wasmos-runtime-browser` for portable-wasm | A2 + A4 | medium |
| A8 | `@wasmos/sdk` shim over `wasmos-runtime-browser` for the existing counter / form-workspace / terminal / data-table demos | A2 + A4 | medium |
| B1 | Retire `@tegmentum/wasi-polyfill` — nothing in the Tegmentum stack depends on it after A6-A8 | A6 + A7 + A8 | small |
| B2 | Retire `@bytecodealliance/jco` — no direct or transitive dep in the Tegmentum stack after B1 | B1 | small |
| C1 | Hand-rolled TypeScript unbundler replacing A1's Rust-compiled-to-wasm approach (optional; A1's wasm dep is not blocking) | A2 | large — pure-TS component-model spec impl |

Cadence: A1 → A2 → A3+A4 in parallel → A5 → A6+A7+A8 in parallel → B1 → B2. Estimated 12-18 focused agent runs. C1 is a follow-up quality landing that removes wasmos-runtime-browser's own wasm dep; not on the critical path for jco/polyfill retirement.

## Success criteria

**Runtime is done when:**

1. `createWasmosRuntime()` boots in a browser tab in under 500ms cold (with A1's Rust unbundler wasm cached).
2. `runtime.loadComponent(ducklink_core_wasm_bytes)` succeeds; the returned instance's `execute` call returns rows for `SELECT 42`.
3. `runtime.loadComponent(any_wasip2_component)` — anything jco can transpile, wasmos can load. Verify by round-tripping the existing test components (`wasmos-ui-test-components`, DuckLink core, portable-wasm output from D-019 Phase-3).
4. Bundle size for the runtime + unbundler wasm + capability providers: ≤ 200 KB gzipped for the JS shell + ≤ 600 KB gzipped for the unbundler wasm (streamed + cached separately).
5. Every Phase-3 demo continues to run end-to-end after the A8 rewire — no behavioral regression.

**Retirement is done when:**

6. `git grep '@bytecodealliance/jco'` in the elena-wasm workspace returns zero hits.
7. `git grep '@tegmentum/wasi-polyfill'` in the elena-wasm workspace returns zero hits.
8. DuckLink's `wasmos-wjs-bindgen` branch (in the sibling repo, shipped 2026-08-09) gets a follow-up that removes its jco devDep + drops `@tegmentum/wasi-polyfill` — the browser boot goes through `wasmos-runtime-browser` directly.

## Explicit non-goals for the first landing

- **Wasm engine tuning / streaming compilation optimization.** Baseline WebAssembly.instantiate is fine; optimization is a Phase-D pass.
- **Ahead-of-time compilation.** Runtime does no AOT; consumers who need it use wasmtime natively.
- **Multi-threading via SharedArrayBuffer.** Later landing when a specific consumer needs it.
- **WASI 0.3 / preview3.** WASI 0.2 is what today's ecosystem produces; 0.3 support lands when the ecosystem does.
- **A visual devtools inspector for the runtime.** Text `runtime.dump()` for now; the browser-devtools panel is Phase-E.

## Cross-links

- [D-002 Vela component on-disk shape](./decisions.md#d-002) — the WIT wire this runtime hosts.
- [D-013 Mount-time capability check](./decisions.md#d-013) — the enforcement contract.
- [D-015 Auth](./decisions.md#d-015) — identity injection.
- [D-017 Policy DSL](./decisions.md#d-017) — capability policy source.
- [D-019 JavaScript host components](./decisions.md#d-019) — the three-mode deployment story `wasmos-runtime-browser` unifies.
- [`~/git/wit-js-bindgen`](../../wit-js-bindgen/README.md) — the JS binding emitter this runtime composes with.
- [`~/git/ducklink`](../../ducklink/README.md) — the first non-elena-wasm component this runtime hosts end-to-end.
- [`PLAN.md §14.21`](../PLAN.md) — the ducklink landing that surfaced the wasi-polyfill / jco retirement question.
