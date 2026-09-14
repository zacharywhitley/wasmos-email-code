/**
 * @tegmentum/wasmos-host-js — shared JS implementation of the
 * `host:js@0.1.0` WIT package.
 *
 * Consumed by @tegmentum/wasmbrowsers and @tegmentum/wasmworkers.
 * See individual modules for the design rationale on each surface.
 */

export * from './host-js.js'
export * from './caps.js'
export * from './marshal.js'
export * from './wasi-plumbing.js'
// http-types is re-exported by host-js.js, but explicit re-export
// here keeps the top-level surface obvious to consumers.
export type { WasmosHostHttpRequest, WasmosHostHttpResponse } from './http-types.js'

// Reference implementation of `browser:fetch-async@0.3.0`
// (browser-wit/fetch-async.wit) — streaming-native fetch using
// `ReadableStream<Uint8Array>` on both directions. Standalone
// module, no wire dependency on the http-* SAB transports.
export * from './browser-fetch-async.js'

// Reference implementation of `browser:websocket-async@0.3.0`
// (browser-wit/websocket-async.wit) — WebSocket over
// `stream<frame>`; sibling of browser-fetch-async, uses the
// standard `WebSocket` global.
export * from './browser-websocket-async.js'

// Bridge between JS ReadableStream/WritableStream and the
// component-model `stream<u8>` handle protocol. Generator-
// independent — sits beside wit-js-bindgen's per-module scheduler
// and gives host code a place to convert between JS-native
// streaming primitives and Scheduler-managed handles.
export * from './cm-stream-bridge.js'

// Wire adapter — maps the resource shape wit-js-bindgen emits for
// `browser:fetch-async` onto the JS-native `fetchAsyncSend`
// reference impl. Feeds the generator's `createImportBag` for
// wasm components importing browser:fetch-async.
export * from './fetch-async-wire.js'

// Sibling of fetch-async-wire — same pattern for browser:websocket-async.
// Feeds `createImportBag` for wasm components importing
// browser:websocket-async.
export * from './websocket-async-wire.js'

// Tagged-wire codec for the wasm-cm runtime-guest protocol —
// encode/decode helpers for hand-authored host-provider routers.
export * from './tagged-wire-codec.js'

// Reference host-provider router for `browser:fetch-async@0.3.0`,
// targeting the runtime-guest scaffold in `@tegmentum/wasmos-browser`.
// Drives fetchAsyncSend under the covers.
export * from './runtime-guest-router-fetch.js'

// Sibling router for `browser:websocket-async@0.3.0`. Drives
// websocketConnect under the covers.
export * from './runtime-guest-router-websocket.js'
