# browser-wit

WIT contracts for **cross-browser Web platform capabilities** — the
subset of Web APIs that every modern browser implements the same way.
`fetch`, `console`, `crypto.getRandomValues`, `performance.now`,
`localStorage`, DOM, canvas, WebGPU, and friends.

A component built against these packages runs on any browser without
a per-browser adapter. Anywhere a "browser-shaped" JS host exists —
Chrome, Firefox, Safari, Edge, Cloudflare Workers, Deno with browser
polyfills — the same host implementation satisfies the same imports.

## Scope

**In scope:** interfaces whose semantics are stable across the four
major browser engines (Blink, Gecko, WebKit) and vendor-neutral
runtimes that emulate them.

**Out of scope, moved to sibling repos:**

| WIT namespace | Repo (planned or existing) | Owns |
|---------------|---------------------------|------|
| `chrome:*` | `tegmentum/chrome-wit` | Chrome-only APIs (chrome.tabs, MV3 extensions, WebGPU compute quirks, …) |
| `safari:*` | `tegmentum/safari-wit` | Safari-only APIs |
| `firefox:*` | `tegmentum/firefox-wit` | Firefox-only APIs |
| `edge:*` | `tegmentum/edge-wit` | Edge-only (WebView2, …) |
| `node:*` | `tegmentum/node-wit` | Node.js host APIs |
| `deno:*` | `tegmentum/deno-wit` | Deno host APIs |
| `workers:*` | `tegmentum/workers-wit` | Cloudflare Workers bindings (KV, R2, D1, DurableObjects, …) |

Split rationale: each namespace has a different semantic gravity.
Cross-browser stuff belongs together (portability is the value);
browser-specific stuff belongs apart (opt-in coupling); non-browser
JS runtimes are separate ecosystems.

## Packages shipping today

Draft — each package has a version pinned at `0.1.0`. Interfaces
grow as we build implementations against them and hit real
requirements.

| Package | Interface | Purpose |
|---------|-----------|---------|
| `browser:crypto@0.1.0` | `random` | `getRandomValues` — random-bytes, random-u64 |
| `browser:time@0.1.0` | `monotonic`, `wall` | `performance.now`, `Date.now` |
| `browser:console@0.1.0` | `console` | `console.log/error/warn/info/debug` |
| `browser:fetch@0.1.0` | `fetch` | `fetch()` + streaming response body |
| `browser:fetch-async@0.3.0` | `fetch-async` | Streaming-native fetch — `stream<u8>` bodies both directions (request + response). Sibling of `browser:fetch@0.2.0`, aligned with `wasi:http@0.3.0`. See `docs/wasip3-plan.md` §6. |
| `browser:web-stream@0.1.0` | `types` | Shared streaming vocabulary — WebSocket frames, backpressured chunks — reusable across future streaming browser APIs (websocket-async, mediastream). |
| `browser:websocket-async@0.3.0` | `websocket-async` | WebSocket over `stream<frame>` — duplex frame streams, subprotocol negotiation, RFC 6455 close-info. First consumer of `browser:web-stream@0.1.0`'s `frame` vocabulary. |
| `browser:process@0.1.0` | `args`, `env`, `exit` | Process args / env / exit — empty defaults on web, real on Deno/Bun/Node |
| `browser:stdio@0.1.0` | `stdin`, `stdout`, `stderr` | Byte-level stdio; default binds to `console.log`/`console.error` |
| `browser:filesystem@0.2.1` | `preopens`, `files` | Opaque-descriptor fs; OPFS on web, native fs on server-shaped hosts; 0.2.0 added `fs-readdir-{open,next,close}`, 0.2.1 adds `fs-{mkdir,unlink,rmdir,rename}-at` + positional `fs-p{read,write}` + `fs-set-times{,-at}` |
| `browser:webgpu@0.8.0` | `types`, `gpu` | WebGPU — feature-complete against VTK's Rendering/WebGPU needs. Covers triangle path (v0.1) + buffers (v0.2) + bind groups & explicit layouts (v0.3) + vertex/index buffers (v0.4) + textures & samplers (v0.5) + depth/stencil/blend/cull/MSAA (v0.6) + compute pipelines + render bundles (v0.7). Only spec gap remaining: compressed texture formats (BC / ETC2 / ASTC), additive when a consumer needs them. |
| `tegmentum:common@0.1.0` | `errors`, `handles` | Shared vocabulary tenant — error-category enum + error record used across tegmentum WIT families |

Placeholders for the rest of the migration surface (canvas, dom,
storage, events, media, notifications, geolocation, clipboard,
history, screen, fullscreen, vibration, service-worker, worker,
websocket, broadcast-channel, animation) come as the
`@tegmentum/wasi-polyfill` migration progresses per its
[wasm migration plan](https://github.com/tegmentum/wasi-polyfill#wasm-migration).

## Layout

```
browser-wit/
├── LICENSE                    Apache-2.0
├── README.md                  this file
├── crypto.wit                 browser:crypto@0.1.0
├── time.wit                   browser:time@0.1.0
├── console.wit                browser:console@0.1.0
├── fetch.wit                  browser:fetch@0.1.0
├── fetch-async.wit            browser:fetch-async@0.3.0
├── web-stream.wit             browser:web-stream@0.1.0
├── websocket-async.wit        browser:websocket-async@0.3.0
├── process.wit                browser:process@0.1.0
├── stdio.wit                  browser:stdio@0.1.0
├── filesystem.wit             browser:filesystem@0.2.1
├── webgpu.wit                 browser:webgpu@0.1.0
└── common.wit                 tegmentum:common@0.1.0
```

Each WIT file is a self-contained package declaration. Consumers
pull the whole repo via git dep or copy the specific files they
want into their `wit/deps/` tree. The WIT files carry no external
dependencies — anyone can drop them in without pulling a graph.

## Coupling with the wider ecosystem

Consumed by:

- `@tegmentum/wasi-polyfill` — during its migration from JS-side
  implementations to wasm components that import these interfaces.
- Any host-side JS runtime under `tegmentum/*` that exposes browser
  capabilities to wasm components — `wasmbrowsers` today, more later.

Aligned with:

- `wasm-cm` — canonical ABI for lift/lower obeyed here; the WIT
  types resolve through `wasmcm-types`.
- `wit-js-bindgen` — emits the JS glue that browsers write to satisfy
  these imports.

## Versioning

- **0.x** — every interface is subject to breaking change. Pin by
  git SHA if you depend on stability.
- **1.0+** — semver-clean. Only additive changes in minor bumps;
  breaking changes bump major.

## The tegmentum wasm ecosystem

Ten repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | **This repo** — WIT contracts for cross-browser Web platform capabilities |
| [`tegmentum/wasmjs`](https://github.com/tegmentum/wasmjs) | Ergonomic JS API — three layers (WebAssembly-mirror + `launch()` + fluent builder) composing the whole stack |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing. **Consumer glue for this repo's `-async` packages**: `makeFetchAsyncWireImpl` (for `browser:fetch-async`) and `makeWebsocketAsyncWireImpl` (for `browser:websocket-async`) produce the impls bag `wit-js-bindgen --role implementer`'s `createImportBag` expects. |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0. See [`LICENSE`](LICENSE).
