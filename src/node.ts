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

// KV + continuity bindings — the in-memory reference impl is
// runtime-agnostic, so this Node entry only adds the
// Node-flavoured convenience factory name; the classes are shared
// with the browser / jspi entries.
export { makeInMemoryKvForNode } from './kv-node.js'
export { makeContinuityBundleForNode } from './continuity-node.js'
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
