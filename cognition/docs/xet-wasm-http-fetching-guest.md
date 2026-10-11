# HTTP-fetching WASM guest via wasi:http

`cognition-model-component` (from xet-wasm) picked up
`wasi:http/outgoing-handler@0.2.3` imports on 2026-08-29 (visible in
`~/git/xet-wasm/crates/cognition-model-component/wit/store.wit`).
This is the seam that lets the guest do its OWN HTTP fetches from
inside the wasm — rather than relying on a JS-side origin like
`cognition-web`'s `resolveModel` calling `fetch()` on the JS side.

## What this unlocks

**Before wasi:http on the guest:**

- Native lane: guest calls `store.resolve(model_ref)`; the wac-plugged
  `cognition-model-component` reads from `wasi:filesystem` preopens
  (the `/cognition-cache` mount the native host wires up). All
  filesystem-backed — no network from the guest.
- Browser lane: guest is unaware of the store; JS calls
  `openCognitionStore(namespace)` + `resolveModel({modelRef})` and
  hands raw bytes to the guest through the smoke consumer's imports.

**After wasi:http on the guest:**

- Native lane: guest can fall through to `HuggingfaceOrigin` inside
  the wasm when the CAS misses. The `cognition-model-component`'s
  `resolve` code path can now do the HTTP GET itself instead of
  bubbling back to the caller. Cache-miss becomes transparent to
  the caller.
- Browser lane: same story. In a browser, `wasi:http` maps to the
  page's `fetch()` under the hood (via wasmos-browser's adopt
  pipeline plumbing that wires `wasi:http/outgoing-handler` to
  browser fetch). The guest resolves + fetches without any JS glue.
- Adopt lane: the same `cognition-model-component` binary works
  identically native + browser — cache lookup + HTTP fallback
  wholly inside the guest.

## Native satisfier requirement

Any wasmtime host that instantiates a CAS-composed artifact must
provide `wasi:http` on its linker. Landed at cognition commit
`364b600` — `wasi-nn-native-host` picks up wasmtime-wasi-http 48.0.1
and calls `add_only_http_to_linker_sync` alongside the other
wasi:* satisfiers.

Without this the composed artifact traps at instantiate with:

> component imports instance `wasi:http/types@0.2.3`, but a matching
> implementation was not found in the linker

## Browser satisfier requirement

For adopt-lane artifacts, wasmos-browser needs to satisfy
`wasi:http/outgoing-handler` by mapping it to `fetch()`. The exact
wiring lives in `web/src/runtime/speech.js` adopt boot chain (same
pattern the `wasi:filesystem` browser satisfier follows).

### Live end-to-end (2026-08-29)

`web/src/runtime/wasi-http-impl.js` + `web/src/runtime/wasi-io-impl.js`
now cover the whole surface the cognition-model-component
imports. Wire ordering (12 wasi:http funcs + 8 wasi:io funcs)
sourced from `wasm-tools component wit` on
cognition-model-component. Opt-in via
`configureRuntimePipeline({ wasiHttpEnabled: true })` — the flag
name is kept for compatibility; it now registers all 5
interfaces (wasi:io/poll, wasi:io/error, wasi:io/streams,
wasi:http/types, wasi:http/outgoing-handler).

**What works end-to-end:**

- `fields.constructor` / `outgoing-request.constructor` + all 4
  outgoing-request setters (method, path-with-query, scheme,
  authority) with proper canonical-ABI arg decoding via
  `web/src/runtime/codec.js`.
- `outgoing-handler.handle()` — decodes the OutgoingRequest,
  builds a URL, fires a sync `XMLHttpRequest` with
  `overrideMimeType('text/plain; charset=x-user-defined')` so
  raw bytes round-trip losslessly, stashes the bytes on a
  future-incoming-response handle.
- `incoming-response.status` / `incoming-response.consume`.
- `incoming-body.stream()` — hands off the buffered bytes to
  `wasi-io-impl.js::registerInMemoryInputStream`, returning a
  wasi:io/streams input-stream handle backed by that buffer.
- `future-incoming-response.subscribe()` — returns an
  always-ready pollable via `registerReadyPollable`.
- `future-incoming-response.get()` returns the settled
  IncomingResponse in a single shot.
- wasi:io/streams `input-stream.read` / `blocking-read` chunk
  through the buffered bytes; EOF surfaces as
  `stream-error::closed` (matches wasmtime-wasi semantics).
- wasi:io/streams `input-stream.subscribe` returns a ready
  pollable; wasi:io/poll `pollable.block` is a no-op (our fetch
  is synchronous, so nothing to wait on).

### Compromise: sync XHR

`handle()` uses `XMLHttpRequest.open(..., false)` which blocks
the main thread for the duration of the fetch. This is
deliberate: cognition-model-component's `resolve` path is
synchronous (it doesn't `.await`), so the JS-side impl of
wasi:http/outgoing-handler needs a synchronous fetch. Async
fetch + JSPI suspension would work but requires the composed
component to import an async-flavoured hostcall bridge, which
xet-wasm does not currently emit.

Sync XHR on the main thread cannot use `responseType =
'arraybuffer'` (workers only), so the impl uses the canonical
`overrideMimeType('text/plain; charset=x-user-defined')`
workaround — responseText yields each raw byte in the low 8
bits of a UTF-16 code unit, losslessly recoverable via
`code & 0xff`. Binary payloads (Xet CAS xorb ranges, GGUF
model blobs) round-trip byte-identical.

### Cognition consumer status

- **Native lane: complete.** `wasi-nn-native-host` wires
  `wasmtime-wasi-http`, composed artifacts instantiate and can
  HTTP-fetch from within the guest end-to-end (commit `364b600`).
- **Browser lane: live.** wasi:io/{poll,error,streams} +
  wasi:http/{types,outgoing-handler} all registered on the adopt
  provider chain. The composed cognition-model-component can
  now resolve → cache-miss → HuggingfaceOrigin HTTP fetch →
  bytes back to the guest, all inside the wasm, with no JS-side
  origin glue.

### Regression coverage

Two proofs guard against silent regressions in the router flow:

- **Node regression test** at
  `web/test/adopt-wasi-http-routers.test.mjs` — stubs XHR with a
  fetch-backed shim mirroring the browser's overrideMimeType
  charset-x-user-defined path, drives the exact 12-call sequence
  the wasm guest emits, and asserts (a) URL construction correctness
  (guards the option<T> setter unwrap that regressed once), (b)
  overrideMimeType is set (guards binary-safety), (c) byte-identical
  sha256 vs the HF fixture.
- **Browser panel** at `web/public/runtime/cognition-store-demo.html`
  ("wasi:http router smoke (browser sync-XHR + CORS)") — same
  driver logic runs against real sync XHR, proves the sync-XHR +
  overrideMimeType path works in a real browser and that HF CDN
  URLs return `access-control-allow-origin: <dev-origin>` at both
  the 307 redirect and the final 200 (verified 2026-08-29).

### Known sync-XHR + browser reality

- Sync XMLHttpRequest fires deprecation warnings in Chrome/Firefox
  console but still works. Some browsers may show a "This page is
  making a lot of synchronous network requests" throttle after
  ~50 in a row.
- Sync XHR on the main thread cannot use `responseType =
  'arraybuffer'` (workers only). The charset-x-user-defined
  workaround is the canonical binary-safe path.
- CORS behavior on HuggingFace CDN: allowed for GET from any
  origin — headers seen include
  `access-control-allow-origin: <request origin>` and
  `access-control-max-age: 86400`.

## Design implication

The store WIT is now the SOLE seam for model bytes on both native
and browser — the caller says `resolve(model_ref)` and the guest
decides (cache hit / HF fetch / Xet CAS reconstruct / peer swarm)
based on its manifest + attached origins. Cognition-side code
doesn't branch on native vs browser anymore.

## Reference

- xet-wasm `cognition-model-component/wit/store.wit` — the WIT
  surface that imports `wasi:http/outgoing-handler@0.2.3`.
- cognition `crates/wasi-nn-native-host/src/native.rs` — wires
  `wasmtime_wasi_http::p2::add_only_http_to_linker_sync`.
- wasi-http `v0.2.3` spec:
  https://github.com/WebAssembly/wasi-http/tree/v0.2.3/wit
