/**
 * Browser-only public entry — the Web-Worker + SharedArrayBuffer
 * transport for `wasmos:host/http`. Consumers reach it via the
 * `@tegmentum/wasmos-host-js/browser` subpath.
 *
 * The runtime-agnostic protocol lives in the default entry
 * (`@tegmentum/wasmos-host-js`) and is re-exported here for
 * embedders that want to build their own transport against the same
 * wire format.
 *
 * ## Hard prerequisites for consumers
 *
 * The hosting page MUST be served with:
 *
 *   Cross-Origin-Opener-Policy:   same-origin
 *   Cross-Origin-Embedder-Policy: require-corp
 *
 * Without these, `SharedArrayBuffer` is not constructable and
 * `enableHttpForBrowserWorker` throws early with a diagnostic that
 * names the required headers.
 *
 * Additionally, the wasm side MUST live in a dedicated Web Worker
 * (not the main thread): `Atomics.wait` is spec-forbidden on the
 * browser main thread.
 *
 * See `http-browser.ts` for the full topology (channel wiring,
 * init handshake) and the timeout semantics.
 */

export {
  enableHttpForBrowserWorker,
  runHttpBrowserFetchWorker,
  type HttpBrowserClientOptions,
  type HttpBrowserFetchWorkerOptions,
} from './http-browser.js'

export {
  enableWebsocketForBrowserWorker,
  runWebsocketBrowserWorker,
  type WebsocketBrowserClientOptions,
  type WebsocketBrowserWorkerOptions,
} from './websocket-browser.js'

// Re-export the runtime-agnostic protocol so tests and adventurous
// embedders can build their own transport against the same wire
// format.
export * from './http-protocol.js'
export * from './websocket-protocol.js'

// KV + continuity bindings — no browser-specific transport (in-memory
// reference impl runs verbatim on every runtime), so the browser
// entry re-exports the shared surface plus the convenience factory
// with the browser-flavoured name.
export { makeInMemoryKvForBrowser } from './kv-browser.js'
export { makeContinuityBundleForBrowser } from './continuity-browser.js'
export type * from './kv-types.js'
export type * from './continuity-types.js'
export {
  ContinuityKvProtocol,
  FenceError,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeKvImports,
  makeSubstrateImports,
  type FenceState,
} from './host-js.js'
