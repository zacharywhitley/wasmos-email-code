# examples/js-host-log — D-019 Phase-1 + Phase-2 + Phase-3 worked example

A JavaScript module implementing `wasmos:log/log-implementer@0.1.0`,
loaded + registered + invoked through `@wasmos/host-component`.
Runs under Node; the same code path works in the browser when the
manifest + entrypoint are served over `http(s)://`.

Three isolation modes side by side:

| Isolation        | Manifest                            | Consumer                     | What runs where                                            |
| ---------------- | ----------------------------------- | ---------------------------- | ---------------------------------------------------------- |
| `trusted-realm`  | `wasmos-extension.json`             | `consumer.mjs`               | Extension loads in the parent realm; direct invocation.    |
| `worker`         | `wasmos-extension.worker.json`      | `consumer-worker.mjs`        | Extension loads inside a Worker; every call crosses `postMessage`. |
| `portable-wasm`  | `wasmos-extension.portable.json`    | `consumer-portable.mjs`      | Browser fallback: JS runs in-realm; the `.wasm` sidecar (produced by `pack:portable`) is what non-browser hosts load. |

## What each file is

### Shared

- **[`extension.mjs`](./extension.mjs)** — a ~30-line JS module
  implementing the log world. Exports a `write(level, message)`
  function the `HostAdapter` picks up, a `writeLog` direct-invoke
  helper for tests, a `createExtension(context)` factory the
  Phase-2+ loader can call, and an in-memory `ringBuffer` a caller
  reads to see what was logged (only reachable in trusted-realm
  mode — in worker mode the ring buffer lives inside the worker).

### Trusted-realm mode (Phase-1)

- **[`wasmos-extension.json`](./wasmos-extension.json)** —
  `isolation: "trusted-realm"`. The Phase-1 default: extension runs
  in the parent realm; `HostComponent.implementation` is the
  `execution: "trusted-realm"` variant, carrying the module
  reference directly.
- **[`consumer.mjs`](./consumer.mjs)** — loads the trusted-realm
  manifest, registers the implementation, invokes `write` at each
  severity level synchronously through the adapter, prints the ring
  buffer.
- **[`test/consumer.test.mjs`](./test/consumer.test.mjs)** —
  imports `main` and asserts on the ring-buffer contents.

### Worker mode (Phase-2)

- **[`wasmos-extension.worker.json`](./wasmos-extension.worker.json)** —
  same extension shape, but `isolation: "worker"`. Loader routes to
  the worker path and returns an `execution: "worker"` variant.
- **[`consumer-worker.mjs`](./consumer-worker.mjs)** — loads the
  worker manifest, wraps `node:worker_threads`'s `Worker` in a
  `WorkerLike` adapter via `workerFactory`, awaits each `invoke`
  (worker-mode calls are always `Promise<unknown>`), disposes the
  proxy at shutdown so the process exits cleanly.
- **[`worker-bootstrap.node.mjs`](./worker-bootstrap.node.mjs)** —
  Node-side bootstrap wrapper. The browser deployment uses
  `@wasmos/host-component`'s shipped `dist/worker/bootstrap.js`
  directly (`new Worker(bootstrapUrl, { type: 'module' })`); Node's
  `worker_threads` uses `parentPort` instead of the DOM `self`, so
  this file adapts parentPort into the shape `installBootstrap`
  expects.
- **[`test/consumer-worker.test.mjs`](./test/consumer-worker.test.mjs)** —
  e2e test proving the four invokes round-trip through a real Node
  worker thread.

### Portable-wasm mode (Phase-3)

- **[`wasmos-extension.portable.json`](./wasmos-extension.portable.json)** —
  same extension shape, but `isolation: "portable-wasm"` and with a
  `portable` block declaring `wit`, `output`, and `browserFallback`.
  The loader falls back to the trusted-realm import path when
  running in a browser realm (JavaScript runs directly, no embedded
  engine cost); the `.wasm` sidecar the pack step produces is what
  non-browser hosts (Wasmtime / WAMR / Nanos / a native WasmOS
  instance) load.
- **[`consumer-portable.mjs`](./consumer-portable.mjs)** — picks up
  either `wasmos-extension.portable.built.json` (when `pack:portable`
  has been run — `wasmArtifact` populated) or the source manifest
  (otherwise — `wasmArtifact` undefined). Either way the four
  invokes round-trip through the browser fallback.
- **[`test/consumer-portable.test.mjs`](./test/consumer-portable.test.mjs)** —
  e2e test proving (a) the portable manifest loads without throwing
  `UnsupportedIsolationError`, (b) the browser fallback round-trips
  through the adapter, and (c) `wasmArtifact` is populated when the
  pack step has been run (gated on the built manifest's presence).
- **`pack:portable` script** — invokes
  `@bytecodealliance/componentize-js` via
  `packages/host-component/scripts/pack-portable.mjs`. The
  componentize-js dependency is OPTIONAL; the runtime library does
  not depend on it and the browser fallback works without it.
  Install with `pnpm add -D @bytecodealliance/componentize-js` if
  you want to produce the `.wasm` sidecar. See
  [Producing the wasm sidecar](#producing-the-wasm-sidecar) below.

## Developer workflow

**1. Author the extension.** Write a plain ES module. Export the
functions the WIT world declares. For the log world that means one
function: `write(level, message)`.

**2. Declare its shape.** Author a `wasmos-extension.json` next to
the module. The manifest carries `world` (which WIT world the
module implements), `entrypoint` (relative path), `target`
(`browser-js`), `isolation` (`trusted-realm` or `worker`), and the
capabilities the extension needs granted.

**3. Load + register.** Consumer code imports `loadHostComponent`
from `@wasmos/host-component`, fetches the manifest, gets back a
`HostComponent` with a validated adapter and a polymorphic
`ComponentImplementation`. Register the implementation against a
`HostComponentRegistry` keyed on the WIT interface identifier.

**4. Invoke.** The adapter enforces the WIT-declared shape on every
call — the log world's `level` enum + `string` message get the
same validation a Wasm caller's canonical-ABI trap would surface.
In worker mode the same validation runs inside the worker's
dispatcher, and the failure is proxied back to the parent as a
`WorkerAdapterError`.

No wasm compilation. No embedded JS runtime. No bundler. Just a
WIT-typed adapter around a plain ES module, running either in the
parent realm or inside a `Worker`.

## Run it

```sh
# From this directory — trusted-realm mode
node consumer.mjs

# From this directory — worker mode (uses node:worker_threads)
node consumer-worker.mjs

# From this directory — portable-wasm mode (browser-fallback path)
node consumer-portable.mjs

# Or run the three hermetic vitest fixtures from the workspace root
pnpm -F @wasmos/example-js-host-log test
```

## Producing the wasm sidecar

Portable-wasm mode ships a `.wasm` component alongside the JS
source so a non-browser host (Wasmtime / WAMR / Nanos / a native
WasmOS instance) can load the extension without an ambient JS
engine. `pack:portable` produces that sidecar via
`@bytecodealliance/componentize-js`.

componentize-js is an OPTIONAL peer dependency — the runtime
library does not depend on it, and the browser fallback works
without it. Install it locally when you need to produce the
sidecar:

```sh
# From this directory
pnpm add -D @bytecodealliance/componentize-js
pnpm pack:portable
```

The script writes:

- `dist/extension.component.wasm` — the componentize-js output.
- `wasmos-extension.portable.built.json` — a copy of the source
  manifest with `portable.artifact` populated so downstream loaders
  find the sidecar without re-running the build.

If componentize-js is not installed, `pnpm pack:portable` exits
with code 1 and prints the exact `pnpm add -D` command to run —
no silent skip.

componentize-js version compatibility: this example was authored
against `@bytecodealliance/componentize-js@^0.22.0`. The package
bundles a SpiderMonkey embedding (~42 MB unpacked); shipping it
as an optional dependency keeps the default install lean for the
common browser-only case.

## Isolation modes compared

The trusted-realm consumer reaches into `impl.module.ringBuffer` to
inspect the extension's state directly — that's the point of the
"trusted realm" trade-off. The worker consumer CANNOT do that;
`ComponentImplementation`'s `execution: "worker"` variant has no
`module` field, because the parent MUST NOT reach a JS reference
into the worker's realm. Every interaction crosses `postMessage`;
the isolation boundary IS the wire (D-019 §"The sandbox framing").

## What this example does NOT cover

- **Capability injection through the worker boundary.** Phase-2
  ships the harness; a JS extension in a worker cannot yet be
  handed a logger it calls BACK to the parent through. That is a
  Phase-2+ follow-up wave — worker-mode extensions in this landing
  are pure "extension provides, host consumes" flows.
- **Running the wasm sidecar under a non-browser host.** Phase-3
  produces the artifact via `pnpm pack:portable`, but the
  instantiation-under-Wasmtime story lives in `wasmos-ui-runtime`
  (browser) and in the sibling non-browser host loaders
  (Wasmtime / WAMR / Nanos crates). This example only verifies the
  browser-fallback path + the artifact URL surface.
- **Async WIT surfaces (Phase-4+).** The log world's `write` is
  synchronous on both sides — worker mode adds a promise wrapper
  because message-passing is inherently async, but the WIT
  contract itself is still sync.
