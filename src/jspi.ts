/**
 * JSPI public entry — WebAssembly JavaScript Promise Integration
 * transport for `wasmos:host/http`. Consumers reach it via the
 * `@tegmentum/wasmos-host-js/jspi` subpath.
 *
 * The runtime-agnostic protocol shared with the SAB transports lives
 * in the default entry (`@tegmentum/wasmos-host-js`) and stays
 * unchanged; JSPI does not use SharedArrayBuffer, but re-exporting
 * the request/response shape helps callers with a mixed transport
 * strategy.
 *
 * ## When to reach for this transport
 *
 *  - **Cloudflare Workers.** JSPI is present on any reasonably-recent
 *    workerd without a compat flag; SAB is *never* available in
 *    Workers (no COOP/COEP handshake exists). See
 *    `wasmos/docs/http-on-cf-workers.md` for the full recipe.
 *  - **Modern browsers.** JSPI ships in Chrome (M128+, no flag) and
 *    is progressing in Firefox / Safari; it dodges the cross-origin
 *    isolation requirement the SAB transport imposes on hosting
 *    pages (COOP: same-origin + COEP: require-corp).
 *  - **Node ≥ 22.** JSPI is on-by-default from Node 22 onward. On
 *    older Node, prefer the `./node` SAB transport.
 *
 * ## What still needs doing at build time
 *
 * The composed wasm must be transpiled with jco flags that mark the
 * import as async:
 *
 *     jco transpile <composed>.wasm \
 *       --instantiation async \
 *       --import-bindings hybrid \
 *       --async-mode jspi \
 *       --async-imports 'wasmos:host/http@0.1.0#fetch' \
 *       --async-exports '<the-export-that-triggers-fetch>'
 *
 * Without those flags jco emits sync bindings and the async function
 * this module returns will get called with sync-return semantics —
 * jco writes a Promise into wasm and the guest sees garbage.
 */

export {
  enableHttpForJspi,
  makeJspiHttpFetch,
  type HttpJspiOptions,
} from './http-jspi.js'

export {
  enableWebsocketForJspi,
  makeJspiWebsocketOpen,
  makeJspiWebsocketSend,
  makeJspiWebsocketRecv,
  makeJspiWebsocketClose,
  type WebsocketJspiOptions,
  type JspiConnection,
} from './websocket-jspi.js'

// Re-export the request/response shape so callers writing a mixed
// transport (JSPI on Workers, SAB elsewhere) can name the types from
// a single import.
export type {
  WasmosHostHttpRequest,
  WasmosHostHttpResponse,
} from './http-types.js'
export type { WsFrame } from './websocket-protocol.js'

// KV + continuity bindings — both interfaces are purely sync (no
// async I/O), so JSPI wrapping is a no-op; still exported here for
// consumers who compose the JSPI entry into a single import subpath.
export { makeInMemoryKvForJspi } from './kv-jspi.js'
export { makeContinuityBundleForJspi } from './continuity-jspi.js'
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
