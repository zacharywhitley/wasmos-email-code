# @tegmentum/wasmos-shim

Phase D1 (adopt side) of the WasmOS delivery layer. Accepted in
[ADR-0017](../../docs/adr/0017-wasmos-delivery.md). Full design in
[docs/design/wasmos-delivery.md](../../docs/design/wasmos-delivery.md).

## What this is

A small JavaScript entry point loaded by the top-level page. It:

1. Feature-detects the host (WebAssembly, streaming compile, Cache
   API, Service Worker, `crossOriginIsolated`).
2. Fetches the runtime manifest (and, when configured, its detached
   signature envelope).
3. Fetches the `wasmos-init` core WebAssembly module by digest.
4. Instantiates `wasmos-init` with the host-supplied `bootstrap-host`
   imports (`artifact-source`, `environment`, `diagnostics`).
5. Invokes `wasmos-init.init(config_ptr, config_len)` and surfaces
   any `init-error` diagnostically.

Everything past step 5 — capability resolution, Component Model
provider selection, admission, control-plane handoff — happens
inside `wasmos-init` per ADR-0006. The shim has no operating-system
logic.

## What this is not

- Not a component runtime. It brings up `wasmos-init` and stops.
- Not a bundler. It is delivered as one content-addressed file
  (`wasmos-shim-<digest>.js`) that the page loads via
  `<script src=… integrity=…>`.
- Not a package manager. On repeat visits the Service Worker
  (Phase D3) serves cached artifacts; the shim's fetch calls hit
  the cache before the network.

## Package layout

```
src/
  index.ts             — entry: fetch manifest → boot wasmos-init
  digest.ts            — parse "<algo>:<hex>", verify via SubtleCrypto
  artifact-source.ts   — CacheStorage + fetch() implementation of
                         wasmos:bootstrap-host/artifact-source
  feature-detect.ts    — WebAssembly / streaming / SW / COI detect
  errors.ts            — error taxonomy mirroring bootstrap.wit
```

## Tests

```sh
npm install
npm run typecheck   # tsc --noEmit
npm test            # vitest run
```

`src/signature.test.ts` verifies the D2 envelope codec against
`tests/conformance/manifest-signing.json` — the same fixture the Rust
side's `wasmos-manifest-codec::signature::tests` iterates, so drift
between the two implementations is caught in CI (`shim-conformance`
job in `.github/workflows/ci.yml`). See `tests/conformance/README.md`
for the case shape and regeneration recipe.

## Scope for D1

Scaffolds the module shape with real digest verification and a
Cache-API-backed `ArtifactSource`. Signed manifest envelopes (D2),
the Service Worker (D3), and the CDN topology (D5) land in later
phases.

## Home

Scaffolded in-repo at `packages/wasmos-shim/` alongside the WIT and
Rust artefacts it delivers. Long-term this package graduates to its
own repo (`tegmentum/wasmos-shim-js`) alongside `wasmos-host-js` and
`wit-js-bindgen`. Until then it is convenient to iterate here.
