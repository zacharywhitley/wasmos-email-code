/**
 * Node-only public entry — imports Node built-ins (`worker_threads`)
 * and must NOT be pulled in from browser or Cloudflare Workers
 * bundles. Consumers reach it via the `@tegmentum/wasmos-host-js/node`
 * subpath so those bundlers never see the `node:` imports.
 *
 * Everything runtime-agnostic still lives in the default entry
 * (`@tegmentum/wasmos-host-js`).
 */

export {
  enableHttpForNodeWorker,
  runHttpNodeMainHandler,
  type HttpNodeClientOptions,
  type HttpNodeHandlerOptions,
} from './http-node.js'

export {
  enableWebsocketForNodeWorker,
  runWebsocketNodeMainHandler,
  type WebsocketNodeClientOptions,
  type WebsocketNodeHandlerOptions,
} from './websocket-node.js'

// Re-export the runtime-agnostic protocol so tests and adventurous
// embedders can build their own transport against the same wire
// format.
export * from './http-protocol.js'
export * from './websocket-protocol.js'
