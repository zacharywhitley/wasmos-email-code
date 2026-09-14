# @wasmos/host-component

D-019 Phase-1 JavaScript host-component runtime. Lets a JS extension
author implement a WIT world as a plain ES module and register it
against the polymorphic component registry — no `componentize-js`
compile step, no bundled JS engine, no wasm binary.

See [D-019 in decisions.md](../../docs/decisions.md#d-019) for the
five binding properties, the sandbox framing, and the delivery
scope. See [PLAN §14.7](../../PLAN.md) for the Phase-1 / Phase-2 /
Phase-3 split.

## Phase-1 surface

| Module | Export | Purpose |
| --- | --- | --- |
| `./manifest` | `parseManifest` | Validate a `wasmos-extension.json` blob. |
| `./manifest` | `ManifestError` | Structured failure (carries `.field`). |
| `./manifest` | `WASMOS_EXTENSION_MANIFEST_SCHEMA` | Draft-2020-12 schema for tooling. |
| `./adapter` | `createHostAdapter` | Wrap a JS module in a WIT-shape-validated adapter. |
| `./adapter` | `AdapterError` | Structured failure (matches canonical-ABI trap shape). |
| `./adapter` | `registerWorldDescriptor` | Teach the adapter about additional worlds. |
| `./loader` | `loadHostComponent` | Fetch manifest, dynamic-import entrypoint, adapt. |
| `./loader` | `UnsupportedIsolationError` | Fires for `worker` (Phase-2) + `portable-wasm` (Phase-3). |
| `./registry` | `HostComponentRegistry` | Polymorphic `ComponentImplementation` registry. |
| `./registry` | `DuplicateRegistrationError` | Fires on collision. |

## Twenty-line worked example

```js
import { pathToFileURL } from "node:url";
import {
  loadHostComponent,
  HostComponentRegistry,
} from "@wasmos/host-component";

const manifestUrl = pathToFileURL("./wasmos-extension.json").href;
const entrypointBase = pathToFileURL("./").href;

const component = await loadHostComponent(manifestUrl, entrypointBase);
const registry = new HostComponentRegistry();
registry.register(component.implementation, component.adapter.interfaceId);

component.adapter.invoke("write", ["info", "hello from a JS host component"]);
```

The end-to-end example lives under
[`examples/js-host-log/`](../../examples/js-host-log/) — a
30-line JS module implementing `wasmos:log/log-implementer@0.1.0`,
a manifest describing its shape, a consumer that invokes it, and a
vitest fixture that runs the full pipeline hermetically under Node.

## What's out of Phase-1

- **Worker isolation.** `isolation: "worker"` in a manifest throws
  `UnsupportedIsolationError`. Ships in Phase-2 with the
  worker-dispatcher harness.
- **`componentize-js` fallback.** `isolation: "portable-wasm"`
  now has two lanes (W2, 2026-08-10):
  - **Runtime-guest lane.** When the manifest is packed
    (`portable.artifact` + `portable.bindings` both populated by
    `scripts/pack-portable.mjs`), the loader instantiates the wasm
    via `@tegmentum/wasmos-browser`'s runtime-guest driver — no jco,
    no wasi-polyfill on the boot surface (the bridge wraps it
    internally). See `docs/vela-wasmos-browser-runtime.md` for the
    plan and `packages/dataset-ducklink/src/ducklink-store.ts` for
    the reference implementation.
  - **Browser-fallback lane.** When the manifest is unpacked, the
    loader dynamic-imports the JS entrypoint through
    `manifest.portable.browserFallback` (`trusted-realm` or
    `worker`). Backwards-compatible with the pre-W2 behaviour.

  End-to-end boot of a real componentize-js output is currently
  BLOCKED by a wasm-cm cross-scope Ref walker bug (`lib.rs:11573`
  `type_needs_memory_ref` — separate landing). The rewire itself is
  proven by the vitest suite driving the full runtime-guest pipeline
  against a stub driver + fake bindings module. `scripts/smoke-boot.mjs`
  reproduces the wasm-cm trap and fingerprints it on stderr.
- **JSPI adapter.** All Phase-1 example WIT surfaces are
  synchronous. Async surfaces + JSPI plumbing are Phase-4+ per
  PLAN §14.7.
- **Rust-side registry polymorphism.** D-019 §Consequences: the
  abstraction lives on the JS side only in Phase-1; the Rust
  registry gains `ComponentImplementation::{Wasm, Host, Remote}`
  when Phase-2 or Phase-3 lands.
