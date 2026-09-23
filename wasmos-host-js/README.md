# @tegmentum/wasmos-host-js

Shared JS implementation of the `host:js@0.1.0` WIT package used by
[`@tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers)
and
[`@tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers).

This is the JS-side counterpart of `wasmos-runtime` (the Rust host in
[wasmos](https://github.com/tegmentum/wasmos)): it satisfies the
imports that `adapter-js.wasm` needs so a portable
`wasmos:runtime`-targeting control plane can run on V8 without
knowing anything about the browser vs. workerd deploy shape.

## What lives here

Everything genuinely shared between the browser and workerd loaders:

| Module | Exports | Purpose |
|---|---|---|
| `src/host-js.ts` | `Engine`, `Store`, `Component`, `ComponentLinker`, `ComponentInstance`, `ComponentFunc`, `configureHostJs`, `makeHostJsImports`, `PreRegisteredNestedComponent`, `HostJsOptions` | Resource classes and import-object assembly for the `host:js` WIT surface (component, engine, store, types, features). Bridges component-model shapes to V8 primitives. |
| `src/caps.ts` | `ACCEPTED_CAPS`, `isAcceptedCap`, `CapGrant`, `buildImportsFromCaps` | Cap-name gating. Mirrors the accepted subset from wasmos's `apply_named_cap` — only `wasi`, `wasi-p2`, `wasi-p2-pure` have JS analogues today. |
| `src/marshal.ts` | `unwrapArgs`, `wrapResults` | Component-val arena marshalling. `component-func.call` passes arguments as an arena of indices; container cases (record / variant / list / option / result / enum / flags) reference other arena entries. |
| `src/wasi-plumbing.ts` | `DEFAULT_WASI_INTERFACES`, `buildDefaultPolyfill`, `buildFreshWasi`, `camelCaseMembers`, `Polyfill` | Shared WASI plumbing. The 10-entry baseline interface list, the 13-plugin default polyfill, and the per-consumer `forInterfaces` → version-strip → camelCase rewrite pipeline. |
| `src/browser-fetch-async.ts` | `fetchAsyncSend`, `FetchRequest`, `FetchResult`, `FetchError`, ... | JS-side reference impl of [`browser:fetch-async@0.3.0`](https://github.com/tegmentum/browser-wit/blob/main/fetch-async.wit). Streaming-native HTTP via `globalThis.fetch` + `ReadableStream<Uint8Array>` on both directions. Uses duplex fetch (Chrome/workerd) when available, buffered fallback elsewhere. |
| `src/browser-websocket-async.ts` | `websocketConnect`, `WebsocketFrame`, `WebsocketConnection`, ... | JS-side reference impl of [`browser:websocket-async@0.3.0`](https://github.com/tegmentum/browser-wit/blob/main/websocket-async.wit). Wraps `globalThis.WebSocket` in a `ReadableStream<Frame>` / `WritableStream<Frame>` pair — matches the WIT `stream<frame>` shape without SAB ceremony. |
| `src/cm-stream-bridge.ts` | `StreamPump`, `StreamSink`, `asyncIterableToReadableStream`, `readableStreamToAsyncIterable` | Bridge between JS `ReadableStream` / `WritableStream` and the component-model `stream<u8>` handle protocol. Generator-independent — sits beside wit-js-bindgen's per-module scheduler and gives host code a place to convert between JS-native streaming primitives and Scheduler-managed handles. |
| `src/fetch-async-wire.ts` | `makeFetchAsyncWireImpl`, `WireInFlight` | Wire adapter — maps the resource shape wit-js-bindgen emits for `browser:fetch-async` (`send-open -> in-flight` with `outbound/inbound/head/error` methods) onto `fetchAsyncSend`. Feeds the generator's `createImportBag` for guests importing browser:fetch-async. |
| `src/websocket-async-wire.ts` | `makeWebsocketAsyncWireImpl`, `WireConnection` | Sibling wire adapter for `browser:websocket-async`. Handles the sync-shape compromise (WIT `connect` is sync-shaped but `websocketConnect` returns a Promise) with eager `{tag: 'ok', val: WireConnection}` and deferred handshake completion via `awaitCompletion()`. |
| `src/index.ts` | Re-exports the above | Single entrypoint for consumers. |

What deliberately does NOT live here:

- **The loaders themselves.** Browser vs. workerd have divergent
  bundling / transpilation stories (jco `--instantiation async` for
  browsers, `--instantiation sync` for workerd with wrangler
  `CompiledWasm` imports) — those loose ends belong in their own
  packages.
- **The `adapter-js.wasm` binary and its WIT.** Those live in
  [wasmos](https://github.com/tegmentum/wasmos) — this package
  *implements* the imports the adapter declares.

## Architecture

The end-to-end shape from a portable guest to the JS-hosted runtime,
including the composition step. Identical to the diagrams in
[wasmos](https://github.com/tegmentum/wasmos),
[wasmbrowsers](https://github.com/tegmentum/wasmbrowsers), and
[wasmworkers](https://github.com/tegmentum/wasmworkers).

```mermaid
flowchart TB
  subgraph GUEST["Guest side (WASM)"]
    LOADER["guest-demo-loader<br/>(portable control plane)"]
    ADAPTER["adapter-js.wasm<br/>imports host:js<br/>exports wasmos:runtime"]
    COMPOSED["portable_composed_js.wasm<br/>wac plug output"]
    LOADER -- "imports wasmos:runtime" --> ADAPTER
    ADAPTER -.->|"wac plug"| COMPOSED
  end

  subgraph HOST["JS host (browser or workerd)"]
    HOSTJS["@tegmentum/wasmos-host-js<br/>host:js impl + caps + marshal + wasi-plumbing"]
    LOADERS["@tegmentum/wasmbrowsers  ·  @tegmentum/wasmworkers"]
    POLYFILL["@wasmos/wasi-plugins<br/>WASI 0.2"]
    V8["V8 isolate<br/>(browser / workerd)"]
    LOADERS -- "consumes" --> HOSTJS
    HOSTJS -- "wasi:*" --> POLYFILL
    LOADERS -- "instantiates on" --> V8
  end

  COMPOSED -- "loaded by" --> LOADERS
```

## Consuming

`@tegmentum/wasmos-host-js` is intentionally NOT published to npm.
Consumers pull it via a `github:` dependency (git-cloned +
`prepare`-built on `npm install`):

```jsonc
{
  "dependencies": {
    "@tegmentum/wasmos-host-js": "github:tegmentum/wasmos-host-js#main"
  }
}
```

A `dist/` snapshot is also committed as a fallback for consumers
whose install skips lifecycle scripts (some CI images do).

## Usage

Typical loader flow (browser or workerd — differences noted inline):

```ts
import {
  makeHostJsImports,
  configureHostJs,
  buildFreshWasi,
  DEFAULT_WASI_INTERFACES,
  type PreRegisteredNestedComponent,
} from '@tegmentum/wasmos-host-js'

// 1. Register any nested components the control plane may instantiate
//    through wasmos:runtime, plus any features to advertise back to
//    the guest. Must happen BEFORE the composed component is
//    instantiated — the host:js resource classes look up nested
//    entries via module-level state.
configureHostJs({
  nestedComponents: [
    /* pre-built entries: bytes + jco-transpiled sync instantiate +
       compiled core modules + per-nested WASI imports */
  ] as PreRegisteredNestedComponent[],
  features: ['wasi:cli', 'wasi:io', 'wasi:filesystem', 'wasi:random'],
})

// 2. Build a FRESH WASI import bundle for the outer composed component.
//    Each call yields a new wasi-plugins Polyfill instance — that's the
//    isolation boundary between outer and each nested guest.
const outerWasi = await buildFreshWasi(DEFAULT_WASI_INTERFACES, 'dev')

// 3. Assemble the imports the jco-transpiled instantiate wants.
const imports = {
  ...outerWasi,
  ...makeHostJsImports(),
}

// 4. Feed the composed component into whatever V8 embedding you have.
//    - Browser: `instantiate(getCoreModule, imports)` where
//      getCoreModule fetches core wasm bytes over HTTP.
//    - Workerd: same call shape, but getCoreModule looks up
//      pre-bundled `WebAssembly.Module` values from wrangler's
//      `CompiledWasm` imports.
const exports = await composedInstantiate(getCoreModule, imports)
```

### Component-val marshalling

If you're implementing a host that directly calls a component-model
export (rather than letting jco generate the glue), the arena
marshalling helpers do the work:

```ts
import { unwrapArgs, wrapResults } from '@tegmentum/wasmos-host-js'

// arena is a component-val Vec — root arg indices [0..paramCount),
// container cases may reference other entries.
const jsArgs = unwrapArgs(arena, paramCount)
const jsResults = fn(...jsArgs)
const returnArena = wrapResults(jsResults, resultTypes)
```

The arena convention mirrors `host:wasmtime/component :: component-val`
in wasmos so the same policy code can move between backends with only
an adapter swap.

### `wasmos:host/http` — transport options

The wasm→JS import boundary is sync (jco emits sync bindings by
default), but every real HTTP stack in JS is async. Three transports
exist to bridge that gap; each is a separate subpath export so
consumers only pay for what they use.

| Transport | Subpath | Wasm-side prereq | Runtime prereq |
|---|---|---|---|
| **JSPI** | `./jspi` | Composed component driven by [`wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)-generated bindings, plus a caller-supplied scheduler that wraps the async fetch in `new WebAssembly.Suspending(...)` (see recipe below). | `WebAssembly.Suspending` + `WebAssembly.promising` (workerd, Node 22+, Chrome 128+) |
| **Node SAB** | `./node` | wit-js-bindgen `consumer` bindings (sync import shape — matches the default emission) | Wasm runs in a `node:worker_threads.Worker`; parent installs `runHttpNodeMainHandler` |
| **Browser SAB** | `./browser` | wit-js-bindgen `consumer` bindings (sync import shape) | Cross-origin isolation (COOP: `same-origin` + COEP: `require-corp`); wasm in dedicated Worker; second Worker runs `runHttpBrowserFetchWorker` |

Transport selection guide by target environment (identical for
`wasmos:host/websocket` — see the sibling section below; on Cloudflare
Workers the WebSocket path additionally offers a Workers-specialized
`./workers-ws` subpath with subrequest counting and a Durable Objects
sibling):

| Environment | Recommended | Fallback | Notes |
|---|---|---|---|
| Cloudflare Workers | **JSPI** | (none) | No SAB (Workers refuses to allocate one); no nested `Worker` — JSPI is the only viable path. See `wasmos/docs/http-on-cf-workers.md`. |
| Node 22+ | **JSPI** | Node SAB | JSPI is on-by-default from Node 22; simpler topology (no worker split). SAB stays as a second option for pre-22 rollouts. |
| Node 18–21 | Node SAB | — | JSPI is behind `--experimental-wasm-jspi` on Node 18–21 and off entirely on Node < 18. Prefer SAB. |
| Browser (modern, JSPI-enabled) | **JSPI** | Browser SAB | JSPI dodges the COOP/COEP requirement entirely. Chrome 128+ ships JSPI without a flag; Firefox / Safari are catching up ([state-wasm-2026]). |
| Browser (cross-origin isolated, JSPI unavailable) | Browser SAB | (none) | Two Web Workers + MessageChannel + SharedArrayBuffer. Requires the hosting page to set COOP/COEP headers. |
| Browser (not cross-origin isolated, no JSPI) | (unsupported) | — | Default stub throws with an `error-category::unsupported`-classifiable message. |
| Deno | Node SAB or JSPI | — | Deno has SharedArrayBuffer + JSPI (in recent releases). Node-flavored SAB works via Deno's `node:worker_threads` polyfill; not exercised in CI here. |
| Bun | Node SAB | — | Bun has SharedArrayBuffer and worker threads; not exercised in CI here. |

[state-wasm-2026]: https://platform.uno/blog/the-state-of-webassembly-2025-2026/

The default `wasmos:host/http` implementation (with no transport
opted-in) throws an "unsupported" error whose message adapter-wasm-cm
pattern-matches into `error-category::unsupported`, so guests that
call `info.supports("http")` (or otherwise probe the capability) can
detect the absence and fall back cleanly.

**JSPI** — recommended primary path. Bindings come from our own
[`wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) (NOT
jco); the caller supplies the JSPI scheduler (per wit-js-bindgen's
design — see [`docs/design.md`](https://github.com/tegmentum/wit-js-bindgen/blob/main/docs/design.md#js-emission-conventions)
"Async surface").

```bash
# 1. Generate consumer bindings for the world adapter-wasm-cm implements.
wit-js-bindgen /path/to/wasmos/crates/adapter-wasm-cm/wit \
    --world adapter --role consumer \
    --out ./bindings
# → ./bindings/adapter.mjs + ./bindings/adapter.d.ts
```

```ts
// 2. Wire it up at instantiate time.
import { instantiate } from './bindings/adapter.mjs'
import { enableHttpForJspi } from '@tegmentum/wasmos-host-js/jspi'

// wit-js-bindgen keys the `imports` bag by *versioned* interface id
// (`wasmos:host/http@0.1.0`); wasmos-host-js's bundles use the
// jco-legacy unversioned convention. Rename at the seam.
const httpJspi = enableHttpForJspi({ fetch: myFetch })

// wit-js-bindgen's default emission produces a *sync* dispatcher for
// the sync-declared `wasmos:host/http#fetch` — the async fn from
// enableHttpForJspi can't be plugged directly there. Wrap it in
// WebAssembly.Suspending yourself and expose the suspending function
// via the bag; that's the scheduler the design doc leaves to the
// caller. (When wit-js-bindgen grows an `--async-imports` flag this
// step goes away — tracked as an issue there.)
const asyncFetch = (httpJspi['wasmos:host/http'] as {
  fetch: (r: unknown) => Promise<unknown>
}).fetch
const suspendingFetch = new WebAssembly.Suspending(asyncFetch)

const imports = {
  ...outerWasi,
  'wasmos:host/http@0.1.0': { fetch: suspendingFetch },
  'wasmos:host/timers@0.1.0': httpJspi['wasmos:host/timers'],
  // ...and the remaining versioned-keyed interfaces the world declares.
}

// The wasm passed here is a *core* module. adapter-wasm-cm ships as
// a component (wasm version byte 0x0d); use wasm-cm to decode the
// component into a core-shaped instance before feeding it in.
const exports = await instantiate(coreModule, imports)
```

Options for `enableHttpForJspi` mirror the SAB transports — pass
`fetch` to inject a mock, `rejectRequest` for a JS-side allowlist,
`bufferBytes` for API symmetry (unused — JSPI has no shared buffer).

Integration coverage lives in
[`test/http-jspi-integration.test.ts`](test/http-jspi-integration.test.ts),
which pins the imports-object shape wit-js-bindgen expects and
documents the currently-outstanding integration gaps.

**Node SAB** (from a Node worker thread):

```ts
// Parent thread:
import { runHttpNodeMainHandler } from '@tegmentum/wasmos-host-js/node'
const worker = new Worker('./wasm-worker.mjs')
const stop = runHttpNodeMainHandler(worker)

// Wasm worker (worker_threads):
import { enableHttpForNodeWorker } from '@tegmentum/wasmos-host-js/node'
enableHttpForNodeWorker()  // now makeHttpImports().fetch does real fetches
```

**Browser SAB** — requires **cross-origin isolation**:

```
Cross-Origin-Opener-Policy:   same-origin
Cross-Origin-Embedder-Policy: require-corp
```

Without these headers `SharedArrayBuffer` is not constructable and
`enableHttpForBrowserWorker` throws with a diagnostic that names the
required headers. Additionally, the wasm side MUST live in a
dedicated Web Worker — `Atomics.wait` is spec-forbidden on the
browser main thread.

Topology: two Web Workers (wasm worker + fetch worker) connected by
a `MessageChannel`. Per-request traffic never touches the main
thread.

```ts
// Main page:
const wasm    = new Worker('./wasm-worker.js',  { type: 'module' })
const fetcher = new Worker('./fetch-worker.js', { type: 'module' })
const chan = new MessageChannel()
wasm.postMessage(   { __wasmosHttp: 'init', port: chan.port1 }, [chan.port1])
fetcher.postMessage({ __wasmosHttp: 'init', port: chan.port2 }, [chan.port2])

// wasm-worker.js:
import { enableHttpForBrowserWorker } from '@tegmentum/wasmos-host-js/browser'
self.addEventListener('message', (ev) => {
  if (ev.data?.__wasmosHttp === 'init') {
    enableHttpForBrowserWorker({ port: ev.data.port })
  }
})

// fetch-worker.js:
import { runHttpBrowserFetchWorker } from '@tegmentum/wasmos-host-js/browser'
self.addEventListener('message', (ev) => {
  if (ev.data?.__wasmosHttp === 'init') {
    runHttpBrowserFetchWorker({ port: ev.data.port })
  }
})
```

**Cloudflare Workers** — the SAB transports do not apply (no
SharedArrayBuffer, no nested workers). Use the **JSPI** transport
above: workerd ships `WebAssembly.Suspending` / `WebAssembly.promising`
without a compat flag on any reasonably-recent release, and the
`new WebAssembly.Suspending(asyncFetch)` wrap shown in the JSPI
recipe engages the stack switch on every wasm-side `fetch` call.
See `wasmos/docs/http-on-cf-workers.md` for the full end-to-end
recipe (upstream state, workerd version pins, failure modes). Prior
guidance to stay on the "unsupported" stub on Workers is superseded
by this transport.

### `wasmos:host/websocket` — transport options

Same three-transport shape as `wasmos:host/http`. The wasm→JS boundary
is sync but every real `WebSocket` on JS is push-driven and async,
so the same JSPI + SAB pattern applies. The extra wrinkle vs HTTP is
that WebSocket is bidirectional and long-lived — the async-side
driver keeps a per-connection frame queue so peer frames that arrive
before the wasm calls `recv` are buffered rather than dropped.

Every transport is opted-in per-runtime via the same subpaths as HTTP:

| Transport | Enable | Handler | Notes |
|---|---|---|---|
| **Node SAB** | `enableWebsocketForNodeWorker` on `@tegmentum/wasmos-host-js/node` | `runWebsocketNodeMainHandler(worker)` | Requires wasm-side in `worker_threads.Worker`; parent owns the `WebSocket`. Falls through to `globalThis.WebSocket` on Node 22+; older Node passes `options.WebSocket = require('ws')`. |
| **Browser SAB** | `enableWebsocketForBrowserWorker` on `@tegmentum/wasmos-host-js/browser` | `runWebsocketBrowserWorker({ port })` in a second dedicated Worker | COOP/COEP required, same as HTTP browser transport. |
| **JSPI** | `enableWebsocketForJspi` on `@tegmentum/wasmos-host-js/jspi` | (none — single-thread stack switch) | Recommended on Cloudflare Workers, Node 22+, and JSPI-enabled browsers. Async `open`/`send`/`recv`/`close` returning Promises the caller wraps in `WebAssembly.Suspending`. |
| **CF Workers** (JSPI) | `enableWebsocketForJspiWorkers` on `@tegmentum/wasmos-host-js/workers-ws` | (none — single-thread stack switch) | Workers-specialized wrapper over the JSPI transport. Adds an optional `onOutgoingSubrequest` observer (each WebSocket open counts as one subrequest; frames on the connection are free). Sibling `enableWebsocketForDurableObject(state, opts)` for DO contexts. Requires JSPI — present without a compat flag on any reasonably-recent workerd; see `wasmos/docs/http-on-cf-workers.md` §3 for the workerd version pins. |

Frame-buffered v1 per [ADR-0007][adr-0007]: `frame` is a whole
text-or-binary payload; there's no streaming variant yet. Server-side
(accepting incoming upgrades) is a non-goal — this is a client-only
capability.

[adr-0007]: https://github.com/tegmentum/wasmos/blob/main/docs/adr/0007-websocket-capability.md

**Node SAB usage:**

```ts
// Parent thread:
import { runWebsocketNodeMainHandler } from '@tegmentum/wasmos-host-js/node'
const worker = new Worker('./wasm-worker.mjs')
const stop = runWebsocketNodeMainHandler(worker)  // uses globalThis.WebSocket

// Wasm worker (worker_threads):
import { enableWebsocketForNodeWorker } from '@tegmentum/wasmos-host-js/node'
enableWebsocketForNodeWorker()
const { Connection } = makeHostJsImports()['wasmos:host/websocket']
const conn = Connection.open('wss://example.com/chat')
conn.send({ tag: 'text', val: 'hello' })
const reply = conn.recv()  // blocks until a frame arrives
conn.close(1000, 'goodbye')
```

**JSPI usage** — recommended on Cloudflare Workers:

```ts
import { enableWebsocketForJspi } from '@tegmentum/wasmos-host-js/jspi'
const bundle = enableWebsocketForJspi()
// bundle['wasmos:host/websocket'].open is an async function
// callers wrap in `new WebAssembly.Suspending(...)` before feeding
// into the imports bag their wit-js-bindgen consumer bindings expect.
```

**Cloudflare Workers usage** — the Workers-specialized wrapper adds
subrequest counting and a Durable Objects sibling on top of the JSPI
transport:

```ts
import {
  enableWebsocketForJspiWorkers,
  enableWebsocketForDurableObject,
} from '@tegmentum/wasmos-host-js/workers-ws'

// Plain fetch handler:
export default {
  async fetch(req: Request, env: unknown, ctx: ExecutionContext) {
    const bundle = enableWebsocketForJspiWorkers({
      onOutgoingSubrequest: (url) => {
        // Observe budget consumption. Each open counts as 1
        // subrequest (10k default / 10M paid — Feb 2026 lift);
        // frames on the established connection are free.
        console.log('ws open:', url)
      },
    })
    // ...instantiate the composed component with `bundle` merged
    // into your imports bag; wrap the async `open` in
    // `new WebAssembly.Suspending(...)` at wire-up time.
  },
}

// Durable Object handler:
export class MyChatRoom implements DurableObject {
  constructor(private state: DurableObjectState) {}
  async fetch(req: Request) {
    const bundle = enableWebsocketForDurableObject(this.state, {
      onOutgoingSubrequest: (url) => console.log('do ws open:', url),
    })
    // v1: `state` is stashed on the bundle for future hibernation-
    // aware paths; behavior today is identical to the plain Workers
    // variant. Outbound client WebSockets held on a wasm stack
    // under JSPI cannot survive isolate eviction, so hibernation of
    // OUTBOUND connections is deferred (see ADR-0007 §Consequences).
    // Server-side accept via `state.acceptWebSocket()` is a
    // Non-goal in v1 — this transport is client-only.
  }
}
```

Manual `wrangler dev` recipe (end-to-end validation against real
workerd JSPI): pin `compatibility_date` ≥ `2025-01-01`, wrangler ≥
`4.107.0`; the composed component must be transpiled with
`jco transpile --async-mode jspi --async-imports 'wasmos:host/websocket@0.1.0#open'`
and the export path wrapped with `--async-exports`. Symptoms of a
mis-transpiled build ("silent wasm-side hang", "TypeError:
WebAssembly.Suspending is not a constructor") are catalogued in
`wasmos/docs/http-on-cf-workers.md` §3.4 — the same failure table
applies to the WebSocket path.

**Bidirectional-buffer note.** WebSocket is push-driven — the peer
can send frames at any time — but the wasm side pulls one at a time.
All three transports maintain a per-connection frame queue in the
async-side driver: buffered frames satisfy the next `recv` immediately;
`recv` posted with an empty queue parks (SAB `Atomics.wait` for SAB
transports; unresolved Promise for JSPI) until the next 'message' or
terminal close/error event arrives. Under JSPI that unresolved Promise
keeps a wasm stack parked on the JS heap — long-lived idle sockets
are cheaper on hibernation-aware transports than pure JSPI.

### Cap gating

```ts
import { isAcceptedCap, ACCEPTED_CAPS } from '@tegmentum/wasmos-host-js'

if (!isAcceptedCap(name)) {
  throw new Error(`unknown cap ${name}. Accepted on JS: ${ACCEPTED_CAPS.join(', ')}`)
}
```

`adapter-js` performs the same check on the wasm side; the JS-side
check is a defense-in-depth safety net for direct JS callers.

### `browser:fetch-async` / `browser:websocket-async` — wit-js-bindgen wire adapters

For wasm guests importing [`browser:fetch-async@0.3.0`](https://github.com/tegmentum/browser-wit/blob/main/fetch-async.wit)
or [`browser:websocket-async@0.3.0`](https://github.com/tegmentum/browser-wit/blob/main/websocket-async.wit),
the WIT is shaped as a `send-open -> in-flight` (fetch) or
`connect -> connection` (websocket) resource, with `stream<u8>` /
`stream<frame>` on method returns rather than tuple positions —
matching what wit-js-bindgen 0.0.1's implementer role accepts today.

The wire adapters here (`makeFetchAsyncWireImpl` / `makeWebsocketAsyncWireImpl`)
produce the `Impls` bag the generated `createImportBag` expects.
Composition with [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser):

```ts
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
import {
  makeFetchAsyncWireImpl,
  makeWebsocketAsyncWireImpl,
} from '@tegmentum/wasmos-host-js'
// Generated by `wit-js-bindgen --world fetch-async-host --role implementer`.
import { createImportBag as createFetchImports } from './generated/fetch-async-host.impl.mjs'

const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl)

// Compose the wire adapter into the wit-js-bindgen import bag.
const fetchImports = createFetchImports(
  { 'browser:fetch-async/fetch-async@0.3.0': makeFetchAsyncWireImpl() },
  { memory: () => driver.memory(), realloc: driver.realloc },
)
// Hand `fetchImports` to WebAssembly.instantiate along with the
// runtime-guest imports.
```

The `WireInFlight` / `WireConnection` classes expose non-WIT extension
methods (`pushOutboundByte`, `closeOutbound`, `pushOutboundFrame`,
`closeOutbound`) that the generator's runtime uses to drive the
guest-side write half of `stream<u8>` / `stream<frame>`; consuming
JS code only needs the factory.

### End-to-end through the runtime-guest scaffold

For a component whose imports are the runtime-guest's own protocol
(as produced by `wasm-tools component new` on a wit-bindgen 0.60
guest), the scaffold's tagged-wire host-provider path is the wiring
target. Reusable router factories — `makeFetchAsyncTaggedWireRouter`
+ `makeWebsocketAsyncTaggedWireRouter` in `src/runtime-guest-router-{fetch,websocket}.ts`
— service all six funcIdx paths on both interfaces (send-open /
connect, error, head / close-info, inbound, outbound,
resource-drop), driving the JS-native `fetchAsyncSend` /
`websocketConnect` reference impls end-to-end.

Reference tests in this repo drive the full chain:

- [`test/fetch-async-runtime-guest-instantiate.test.ts`](test/fetch-async-runtime-guest-instantiate.test.ts) —
  baseline `probe()` returns `TAG_U32(42)` through the tagged wire.
- [`test/fetch-async-runtime-guest-head.test.ts`](test/fetch-async-runtime-guest-head.test.ts) —
  guest calls `.head()`, router returns `option::some(status=200)`,
  guest returns 200; option::none path returns 999.
- [`test/fetch-async-runtime-guest-wired.test.ts`](test/fetch-async-runtime-guest-wired.test.ts) —
  factory router driven by real `fetchAsyncSend` against stubbed
  `globalThis.fetch`; verifies decoded URL reaches the impl.
- [`test/fetch-async-runtime-guest-inbound-stream.test.ts`](test/fetch-async-runtime-guest-inbound-stream.test.ts) —
  driver-bridged inbound stream: response body bytes pumped onto a
  host-produced stream, drained via `driver.streamRead`. Also
  exercises outbound both as raw handle exposure AND full body
  reshape (guest-written bytes reach `globalThis.fetch` as the
  request body).
- [`test/websocket-async-runtime-guest-instantiate.test.ts`](test/websocket-async-runtime-guest-instantiate.test.ts) —
  websocket sibling of the baseline test.
- [`test/runtime-guest-host-stream.test.ts`](test/runtime-guest-host-stream.test.ts) —
  smoke of the underlying `wasmcm_stream_new_pair_host` +
  `_write_host_bytes` + `_close_writer_host` primitives.

Both directions of both wire adapters are functional end-to-end;
no remaining router stubs.

## Development

```bash
npm install
npm run typecheck
npm run test         # vitest
npm run build        # tsup → dist/
```

The `prepare` script runs `tsup` on `npm install` — that's how
`github:` consumers get a built `dist/` even before we push a
snapshot.

Every push refreshes the `dist/` snapshot committed alongside `src/`
so consumers who install with `--ignore-scripts` still get a working
package.

## Related packages

- [wasmos](https://github.com/tegmentum/wasmos) — WIT contracts,
  Rust host embedder, and all three adapters (wasmtime, WAMR, JS).
- [wasmbrowsers](https://github.com/tegmentum/wasmbrowsers) —
  browser loader that consumes this package.
- [wasmworkers](https://github.com/tegmentum/wasmworkers) —
  Cloudflare Workers loader that consumes this package.
- [`@wasmos/wasi-plugins`](https://github.com/tegmentum/wasmos/tree/main/packages/wasi-plugins) —
  in-repo WASI 0.2 plugin implementations for JS runtimes; this
  package's `wasi:*` provider. Ported verbatim from
  `@tegmentum/wasi-polyfill` (MIT).

## The tegmentum wasm ecosystem

Ten repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmjs`](https://github.com/tegmentum/wasmjs) | Ergonomic JS API — three layers (WebAssembly-mirror + `launch()` + fluent builder) composing the whole stack |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

MIT
