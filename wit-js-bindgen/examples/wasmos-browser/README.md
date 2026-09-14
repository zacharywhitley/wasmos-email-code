# @tegmentum/wasmos-browser

Browser-side boot scaffold for wasm-cm's **runtime-guest** — the
portable executor that lets a browser page run WIT-typed
`@tegmentum/wasm-cm` component workloads without jco.

This package fetches the raw `wasmcm_runtime_guest.wasm` core module,
binds the two host-side WIT interfaces
(`wasmos:host/transport@0.1.0` and
`wasmos:host/embedder-callbacks@0.1.0`) as JS closures using the
[`wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)
runtime-guest pattern, and returns a driver that speaks the runtime-
guest's raw C-ABI (`wasmcm_parse_v2`, `wasmcm_register_host_provider`,
`wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`).

It is the browser sibling of the Node `wasmos-embedder` example — the
same runtime-guest pattern that the JVM Endive lane and the Rust
`hosts/rust` wasmtime lane implement. All four lanes stay behavior-
identical on purpose.

## What this package is (and is not)

- **Is** a boot scaffold: fetch the runtime-guest, wire up transport
  + embedder callbacks, hand back a driver.
- **Is not** the higher-level host-protocol layer that a real
  workload needs (checkpointing, continuity, storage effects,
  scheduler, ...). Those live in
  [`@tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js)
  under the `./browser/continuity-only` export (and siblings).
  Consumers typically layer wasmos-host-js on top of this package.

## Install

```sh
npm install @tegmentum/wasmos-browser
```

## Boot

```js
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'

const { driver, ex, instance, memory } = await bootRuntimeGuestFromUrl(
  runtimeGuestUrl,
)
// driver:   the parse/register/instantiate/call-export facade
// ex:       the raw runtime-guest WebAssembly exports
// instance: the WebAssembly.Instance
// memory:   the WebAssembly.Memory shared with the runtime-guest
```

Or, if you already have the raw bytes (custom fetch, caching layer,
manifest-based delivery, IndexedDB blob, ...):

```js
import { bootRuntimeGuest } from '@tegmentum/wasmos-browser'

const bytes = await (await fetch('/my-cached-runtime-guest.wasm')).arrayBuffer()
const { driver } = await bootRuntimeGuest(new Uint8Array(bytes))
```

## Serving `runtime-guest.wasm`

The runtime-guest is a ~1.7 MB `.wasm` blob. It **must** be reachable
by URL at page-load time — this package's ES module cannot inline it.
Three common ways:

### Vite / Rollup / Rolldown

The `?url` suffix on the wasm import above tells Vite to emit the
file as a hashed static asset and give you back its final URL. Works
out of the box — no plugin needed. Example `vite.config.mjs` snippet:

```js
export default {
  optimizeDeps: {
    // Never pre-bundle this package; leaving it alone keeps
    // both the ESM entry and the wasm asset export intact.
    exclude: ['@tegmentum/wasmos-browser'],
  },
}
```

### esbuild

Use the `file` loader for `.wasm`, then import as URL:

```js
// esbuild.config.mjs
export default {
  loader: { '.wasm': 'file' },
  assetNames: 'assets/[name]-[hash]',
}
```

```js
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm'
```

### Plain HTTP (no bundler)

Copy the file into your static dir at build time and point at it:

```sh
cp node_modules/@tegmentum/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm \
   public/wasmcm_runtime_guest.wasm
```

```js
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
const { driver } = await bootRuntimeGuestFromUrl('/wasmcm_runtime_guest.wasm')
```

Whichever path you take, make sure the server serves `.wasm` with
`Content-Type: application/wasm` — the streaming `WebAssembly.
instantiateStreaming` path this loader uses requires it. (The
loader falls back to `WebAssembly.instantiate(ArrayBuffer)` if
streaming fails, so a mis-typed response works but is slower.)

## Register a host provider

Once boot returns, register the interfaces the workload imports. The
provider handle it returns is the token you route callbacks against.

```js
const providerHandle = driver.registerHostProvider(
  'wasip2:host/primitives@0.1.0', // WIT interface id
  /* funcCount */ 3,              // number of imports the workload uses
)

// TODO: wire your provider's dispatch here. The exact shape lives
// in @tegmentum/wasmos-host-js — this scaffold only carries the
// registration primitive; the host-protocol semantics are layered
// on top.
```

For real host-protocol implementations, see
[`@tegmentum/wasmos-host-js`'s `./browser/continuity-only` export](
https://github.com/tegmentum/wasmos-host-js) — it plugs into the
driver returned here.

## Parse + instantiate + call an export

The driver mirrors the Node lane and the JVM/Rust lanes 1:1:

```js
// Load your compiled workload component (a .wasm blob emitted by
// wasm-tools / wit-component / wasm-cm's own build).
const workloadBytes = new Uint8Array(
  await (await fetch('/my-workload.wasm')).arrayBuffer(),
)

// Parse the component and get back a handle. Any real
// `cargo component build`-produced component is bigger than the
// runtime-guest's 64 KiB dispatch-scratch cap; `parseComponent`
// detects that automatically and falls back to the wit-bindgen
// `cabi_realloc` heap. Callers do nothing special — pass the bytes
// and it handles both sizes.
const componentHandle = driver.parseComponent(workloadBytes)

// Instantiate it, wiring each imported interface to a provider you
// registered above.
const instanceHandle = driver.instantiateWithImports(componentHandle, [
  { interfaceName: 'wasip2:host/primitives@0.1.0', providerHandle },
])

// Call any exported function. Args + return are raw byte frames —
// wit-js-bindgen (or the higher-level wasmos-host-js) is what lifts
// them to typed JS values on both sides.
const resultFrame = driver.callExport(instanceHandle, 'my-export', new Uint8Array(0))
```

## Typed bindings for the byte-frame wire

The driver speaks raw byte frames. To lift them to typed JS
per your workload's WIT, use `wit-js-bindgen`'s
`--role runtime-guest` emitter:

```sh
wit-js-bindgen path/to/wit --role runtime-guest --out src/gen
```

Then, in your workload code:

```js
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
import { bindRuntimeGuest, registerHostProviders } from './gen/w.runtime-guest.mjs'

const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl)
const handles = registerHostProviders(driver, {
  'wasi:cli/environment@0.2.6': { getEnvironment() { return [] } },
})
const componentHandle = driver.parseComponent(workloadBytes)
const instanceHandle = driver.instantiateWithImports(
  componentHandle,
  Object.entries(handles).map(([interfaceName, providerHandle]) =>
    ({ interfaceName, providerHandle })),
)
const api = bindRuntimeGuest(driver, instanceHandle)
api.someTypedExport(...) // marshalled through the byte-frame codec
```

The `--role runtime-guest` emitter inlines its own
`encodeFrame`/`decodeFrame` mirroring
`wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs` — no runtime
dependency on `@wasmos/codec` or jco. Full deep-dive:
[`wit-js-bindgen/docs/runtime-guest-role.md`](../../docs/runtime-guest-role.md).

The examples in this directory that hand-roll a subset of the
codec (notably `form-recovery/main.mjs`, which implements 7 of the
25 codec tags) predate the emitter. They still work — the codec's
wire format is stable — but new workloads should use the emitter
instead of a hand-rolled codec.

## Embedder hooks — `instrumentCore` / `instantiateCore`

`bootRuntimeGuest` accepts two optional callbacks that intercept every
workload core-module compile + instantiate that flows through the
runtime-guest's transport lane. Both default to a no-op pass-through
— existing consumers who don't opt in are unaffected.

- `instrumentCore(bytes: Uint8Array) => Uint8Array | Promise<Uint8Array>`
  runs before compilation. Return the transformed bytes. Typical use:
  `wasm-opt --log-execution` inserting `env.log_execution` calls at
  loop headers so a runaway workload can be preempted from JS.

- `instantiateCore(module: WebAssembly.Module, imports: WebAssembly.Imports) => WebAssembly.Instance | Promise<WebAssembly.Instance>`
  replaces the default `new WebAssembly.Instance` /
  `WebAssembly.instantiate` call. The `imports` object is the one the
  runtime-guest built from its imports frame; the hook may merge in
  additional bindings before instantiating — e.g. supply
  `env.log_execution` as a JSPI `WebAssembly.Suspending` function so
  the auto-instrumented core module can suspend for a scheduler
  quantum or trap on deadline overrun.

```js
import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser'
import runtimeGuestUrl from '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
import { instrumentBytes } from './my-preempt-transform.mjs' // wraps wasm-opt

const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl, {
  jspi: true,
  instrumentCore: (bytes) => instrumentBytes(bytes),
  instantiateCore: (module, imports) => {
    const env = imports.env ?? (imports.env = {})
    env.log_execution = new WebAssembly.Suspending(async () => {
      await scheduler.yield() // returns when this actor's quantum resumes
    })
    return WebAssembly.instantiate(module, imports)
  },
})
```

Promise-returning `instrumentCore` requires JSPI mode (the sync
compile path throws on a Promise return). Promise-returning
`instantiateCore` works on the async instantiate paths — JSPI mode
or when the workload declares imports (`hostInstantiateWithImports`).

Shape parity with `@tegmentum/wasi-polyfill`'s `instrumentCore` +
`instantiateCore` hooks, ported from the jco path to the runtime-guest
pattern. A minimal end-to-end verification of the seam lives at
`src/node-smoke-hooks.mjs` (run via `npm run test:node-smoke:hooks`).

## Multiple runtime-guest instances on one page

`bootRuntimeGuest` returns a bundle with its own **isolated transport
instance** — private handle tables, guest-memory triple, and
dispatch-callback singletons. Booting a second runtime-guest on the
same page yields a second bundle whose state does not collide with the
first's, and each bundle's actor callbacks route back to its own
runtime-guest.

### Why isolation matters — the shadow-stack constraint on wasm32

Under JSPI (`WebAssembly.Suspending` + `WebAssembly.promising`), the
browser preserves each fiber's operand stack and its `__stack_pointer`
global value across suspend/resume. But the **shadow stack itself
lives in linear memory** and is shared across every JSPI fiber on the
same wasm instance — Rust code on `wasm32-unknown-unknown` uses
`__stack_pointer` to spill locals into a shared shadow-stack area.
Two live fibers therefore write to overlapping ranges of the same
region; when the first fiber resumes, dereferences of its saved
locals hit whatever the second fiber wrote there.

For most workloads this is invisible: only one JSPI fiber is alive at
a time. It bites when a long-lived actor parks on a suspending host
call (e.g. `host.recv` in a loop-actor world) and a peer actor's
dispatch reaches back into the same runtime-guest while the first is
still parked. See
[`girder/memory/loop-recv-reply-shadow-stack.md`](https://github.com/tegmentum/girder/blob/main/memory/loop-recv-reply-shadow-stack.md)
for a concrete diagnosis + repro.

### The pattern — one runtime-guest per long-lived JSPI fiber

Give each long-lived-JSPI-parked actor its own runtime-guest so its
shadow stack is private. Turn-actors that never park across a suspend
can keep sharing one instance.

```js
import {
  bootRuntimeGuest,
  withFreshRuntimeGuest,
} from '@tegmentum/wasmos-browser'

// Shared instance for turn-style actors.
const shared = await bootRuntimeGuest(bytes, { jspi: 'auto' })

// Fresh isolated instance for a loop-actor (long-lived JSPI stack).
await withFreshRuntimeGuest(bytes, async (loopBoot) => {
  await loopBoot.driver.parseComponent(loopActorBytes)
  // ... instantiate + run the loop-actor here
})
```

Reusing the compiled `WebAssembly.Module` avoids repeat compile cost:

```js
const shared = await bootRuntimeGuest(bytes, { jspi: 'auto' })
// shared.module is a WebAssembly.Module already compiled once.
const fresh = await bootRuntimeGuest(shared.module, { jspi: 'auto' })
```

### `createTransport` — sharing state across boots

The default (fresh transport per boot) covers the isolation case. If
you want two boots to share a transport (e.g. register a precompiled
module once and reference it from siblings), construct one explicitly
and hand it to each boot:

```js
import { createTransport, bootRuntimeGuest } from '@tegmentum/wasmos-browser'

const transport = createTransport()
const a = await bootRuntimeGuest(bytes, { jspi: 'auto', transport })
const b = await bootRuntimeGuest(bytes, { jspi: 'auto', transport })
// a and b share the same transport's HandleTables etc.
```

## What it does not do

- **No workload-typed bindings out of the box.** The driver speaks
  raw byte frames; use `--role runtime-guest` above (or layer
  `@tegmentum/wasmos-host-js` on top) to get typed calls.
- **No continuity workflow.** Same — see the `wasmos-host-js`
  `browser/continuity-only` export.
- **No `browser:fetch-async` / `browser:websocket-async` impls.** Same
  — those are in `@tegmentum/wasmos-host-js`, exposed as
  `makeFetchAsyncWireImpl` / `makeWebsocketAsyncWireImpl`. Compose them
  into the wit-js-bindgen impl bag alongside this scaffold's
  runtime-guest imports. See wasmos-host-js's README §Usage for the
  end-to-end wiring example. Reference vitest suites in that repo
  (`test/fetch-async-runtime-guest-instantiate.test.ts` /
  `test/websocket-async-runtime-guest-instantiate.test.ts`) drive real
  cargo-built guest components (from wasmos's
  `examples/guest-demo-fetch-async` / `guest-demo-websocket-async`)
  through this scaffold's tagged-wire path — `bootRuntimeGuest` →
  `parseComponent` → `registerHostProvider` → `registerRouter` →
  `instantiateWithImports` → `callExport("probe")` returns cleanly.
- **No jco transpilation.** By design. The runtime-guest is the
  portable executor; jco is not on this path.
- **No Node fallback.** The `bootRuntimeGuestFromUrl` entry point
  requires `fetch` + browser `WebAssembly.instantiateStreaming`. Use
  the Node `wasmos-embedder` example for Node.
- **No TypeScript type declarations yet.** The API surface is small
  (`bootRuntimeGuestFromUrl`, `bootRuntimeGuest`,
  `readRuntimeGuestBytes`, `RuntimeGuestError`). Types will follow.

## Version

This package follows the wit-js-bindgen release-cadence policy — see
[`wit-js-bindgen/docs/release-cadence.md`](
https://github.com/tegmentum/wit-js-bindgen/blob/main/docs/release-cadence.md).
Pre-1.0: head-tracking; the bundled `runtime-guest/wasmcm_runtime_guest.wasm`
is regenerated from wasm-cm HEAD alongside every wit-js-bindgen bump.

## License

Apache-2.0.
