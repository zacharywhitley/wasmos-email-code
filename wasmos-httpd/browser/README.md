# wasmos-httpd/browser — axum lane

Browser Service Worker adapter for the `wasmos-app-axum.wasm`
component, using **`wit-js-bindgen`** (not jco) with the
`--auto-alias-wasi` flag from fix #6.

**Status: green in Node** — `node --test browser/test/` runs the
component (`wasmos-app-axum.wasm`, ~375 KB) through the same JS host
that powers the Service Worker path; **7/7** node-smoke +
**9/9** gateway-stress + **6/6** registry-smoke = 22/22 pass.

The axum component is the only lane — it covers every route the
earlier hand-rolled component did and adds the request-body path,
`/hello/{name}`, `/counter`, and `POST /echo`.

## Architecture

```
Browser fetch event  (any /api/* path)
  └─ Service Worker  (src/sw.js)
       └─ serve(handler, request)     src/request-bridge.mjs
             ├─ readRequestBody       await request.arrayBuffer()
             ├─ buildIncomingRequest  wasi:http IncomingRequest wrapping bytes
             ├─ new ResponseOutparam  captures whatever the guest calls set() with
             ├─ handler.handle(req, out)  src/boot.mjs → bindings-axum/root.mjs
             └─ extractResponse(out)  OutgoingResponse → browser Response

Node smoke test  (test/node-smoke.mjs)
  └─ same serve() and boot() — no wasmtime, no jco, no browser.
```

`boot.mjs` loads `modules-axum/main.wasm` (the primary core module
unbundled from `wasmos-app-axum.wasm`) and wires the JS host classes
in `src/wasi-{http,io,cli,clocks,random}.mjs` to the WASI 0.2.12
imports the guest declares. The axum component is a native wasip2
build with no `wasi_snapshot_preview1` linkage, so no adapter shell
or `extraImports` stub table is needed.

## Layout

```
browser/
├── bindings-axum/
│   ├── root.mjs         wit-js-bindgen output (`--auto-alias-wasi`)
│   └── root.d.ts
├── modules-axum/
│   └── main.wasm        primary core module (~357 KB) — from cargo build
├── src/
│   ├── wasi-http.mjs    Fields, IncomingRequest, IncomingBody, InputStream,
│   │                    FutureTrailers, OutgoingResponse, OutgoingBody,
│   │                    OutputStream, ResponseOutparam, IoError
│   ├── wasi-io.mjs      Pollable (always ready), Poll.poll (returns all ready)
│   ├── wasi-cli.mjs     environment/exit/stdout/stderr/stdin/terminal-* stubs
│   ├── wasi-clocks.mjs  monotonic-clock (now, subscribe-duration, …)
│   ├── wasi-random.mjs  insecure-seed (returns [BigInt, BigInt])
│   ├── boot.mjs         instantiate + wire → returns { handle(req, out) }
│   ├── request-bridge.mjs  WHATWG Request ↔ wasi:http types
│   ├── registry-client.mjs registry-shim helper (unrelated to the WASM host)
│   ├── sw.js            Service Worker — intercepts /api/* fetches
│   └── main.js          page script — registers SW, provides a UI
├── test/
│   ├── node-smoke.mjs      pure JS host — GET /, /health, /hello, /hello/{name},
│   │                       /whoami, /counter (verifies static state persists),
│   │                       POST /echo
│   ├── gateway-stress.mjs  spawns `wasmos http gateway` + hits it (unchanged)
│   └── registry-smoke.mjs  spawns `wasmos registry serve` + hits it (unchanged)
├── index.html              demo page
└── package.json
```

## Run — Node tests

```bash
npm test           # runs all three suites → 22/22 pass
```

Or piecewise:

```bash
node --test browser/test/node-smoke.mjs        # 7 pass
node --test browser/test/gateway-stress.mjs    # 9 pass
node --test browser/test/registry-smoke.mjs    # 6 pass
```

## Run — browser demo

Requires a modern browser (Chrome, Firefox, Safari) with Service Worker
support. Modules and Service Worker both require an HTTP origin (not
`file://`).

```bash
python3 -m http.server 8770 --directory browser/
```

Open http://localhost:8770/ — the first load registers the Service
Worker and reloads to take control. Then click any of the route buttons;
each fetch is intercepted by the SW and served by the axum component.

## Regenerate everything

```bash
# 1. Rebuild the axum component
cargo build --release -p wasmos-app-axum --target wasm32-wasip2

# 2. Extract the core module from the component wrapper
npm run --prefix browser unbundle

# 3. Regenerate wit-js-bindgen bindings (uses --auto-alias-wasi)
npm run --prefix browser gen-bindings
```

## wit-js-bindgen fixes required

Everything needed to make the axum lane green now lives in
`~/git/wit-js-bindgen` (fix #6 shipped in round 3):

- **fix #6 — `--auto-alias-wasi`.** The axum component is compiled
  against WIT that declares imports at `wasi:*@0.2.12`, but the linked
  core module also references older `0.2.<N>` versions of the same
  interfaces (via transitive deps like `wstd` at 0.6.8). Without
  aliases, instantiation trapped with "unknown import" for every older
  version. With `--auto-alias-wasi`, wit-js-bindgen emits
  `_wasmImports["wasi:X@0.2.<N>"] ??= _wasmImports["wasi:X@0.2.<latest>"]`
  for every declared interface, so one host implementation covers every
  version the core module happens to touch.

The earlier fixes (1-5) from the round 2 investigation — resource-method
type-closure, module-scope handle tables, alias resolution in
`handle_resource_id`, flat-lift for Option/Result/Variant, and the
`extraImports` parameter — are prerequisites and already on `main`.

## What's covered vs. deliberately not

Covered:
- Every route on `wasmos-app-axum` works through the JS host.
- Request bodies flow end-to-end (POST /echo).
- The Service Worker boots the component and routes /api/* through it.
- Static state (`AtomicU64` counter) persists across requests within a
  single `boot()` — proven by node-smoke's `/counter` monotonicity check.

Not this cut:
- Streaming response bodies (SSE, chunked) — our OutputStream buffers
  in memory, which is fine because every wstd-axum handler in this
  crate returns a Full body. Would require streaming the OutgoingBody
  concurrently with `handle()` returning to the JS host.
- Real automated browser test — the Service Worker path is manually
  verified in a browser. A Playwright or WebDriver harness would fit
  the pattern but adds a large tooling dep.
- Hot-reload / incremental replace of the wasm module — a fresh boot
  is required to pick up a rebuild.
