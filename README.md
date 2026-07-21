# @tegmentum/wasmos-host-js

Shared JS implementation of the `host:js@0.1.0` WIT package used by
[`@tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers)
and
[`@tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers).

## What lives here

- `host-js.ts` — resource classes (`Engine`, `Store`, `Component`,
  `ComponentLinker`, `ComponentInstance`, `ComponentFunc`) plus
  `configureHostJs` and `makeHostJsImports`.
- `caps.ts` — cap-name gating (`ACCEPTED_CAPS`, `isAcceptedCap`).
- `marshal.ts` — `component-val` arena marshaling (`unwrapArgs`,
  `wrapResults`).
- `wasi-plumbing.ts` — shared WASI plumbing:
  - `DEFAULT_WASI_INTERFACES` — the 10-entry baseline every loader
    requests (`wasi:cli/*`, `wasi:io/*`, `wasi:filesystem/*`,
    `wasi:random/random`).
  - `buildDefaultPolyfill(mode)` — registers the 13 baseline
    wasi-polyfill plugins.
  - `buildFreshWasi(interfaces, polyfillOrMode?)` — builds one
    isolated WASI import bundle per consumer with `jcoCompat: true`,
    version stripping, and unconditional camelCase key rewrite.

## Consuming

`@tegmentum/wasmos-host-js` is intentionally not published to npm.
Consumers use a `github:` dependency:

```jsonc
{
  "dependencies": {
    "@tegmentum/wasmos-host-js": "github:tegmentum/wasmos-host-js#main"
  }
}
```

`npm install` clones the repo and runs the `prepare` script, which
rebuilds `dist/`. A `dist/` snapshot is also committed as a fallback
for consumers whose install skips lifecycle scripts.
