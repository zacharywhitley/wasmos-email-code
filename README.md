# wit-js-bindgen

WIT → JavaScript / TypeScript bindings generator, aligned with
[`@tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm)'s
canonical ABI implementation.

**Status:** scaffolded (no implementation yet). Design lives in
[`docs/design.md`](docs/design.md); release-cadence coordination
with wasm-cm in [`docs/release-cadence.md`](docs/release-cadence.md).

## What this owns

Takes a [WIT](https://component-model.bytecodealliance.org/design/wit.html)
world (or the WIT recovered from a component) and emits:

- TypeScript type definitions for the world's exports and imports.
- JavaScript marshaling code that lifts and lowers values across the
  component-model canonical ABI.

This is the isolated **Operation B** of the jco split described in
[`docs/design.md`](docs/design.md#the-jco-split): jco historically bundled
"understand the Component Model" (Operation A) with "emit JS bindings"
(Operation B). wasm-cm owns A; wit-js-bindgen owns B. Sharing the
canonical ABI truth (via a `wasmcm-canonical` crate dependency)
guarantees divergence-free lift/lower between the wasm side and the
generated JS side.

## The tegmentum wasm ecosystem

Eight repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | **This repo** — WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0. See [`LICENSE`](LICENSE).
