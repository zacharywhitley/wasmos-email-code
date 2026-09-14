/**
 * Cloudflare Workers WebSocket public entry — the JSPI-backed
 * `wasmos:host/websocket` transport specialized for workerd.
 * Consumers reach it via the
 * `@tegmentum/wasmos-host-js/workers-ws` subpath.
 *
 * See `./src/websocket-workers.ts` for the full design rationale
 * (subrequest hook, Durable Objects sibling, hibernation notes).
 * The transport itself is JSPI, so runtimes without
 * `WebAssembly.Suspending` cannot use it — Workers has JSPI on-by-
 * default per `wasmos/docs/http-on-cf-workers.md` §3, so this is
 * safe on any reasonably-recent workerd release.
 */

export {
  enableWebsocketForJspiWorkers,
  enableWebsocketForDurableObject,
  makeWorkersWebsocketOpen,
  DO_STATE_SLOT,
  type WebsocketWorkersOptions,
  type WebsocketDurableObjectOptions,
  type DurableObjectStateLike,
} from './websocket-workers.js'

// Re-export the shared frame + connection types so callers writing a
// Workers-only bundle don't have to reach into the generic /jspi
// subpath for the sibling types.
export type { JspiConnection } from './websocket-jspi.js'
export type { WsFrame } from './websocket-protocol.js'
