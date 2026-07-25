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
