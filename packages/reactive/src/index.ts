// @vela/reactive — progressive-reactivity primitives per D-014.
//
// Public entry. Re-exports the triad so a caller can either:
//
//   import { derive, effect, compute } from "@vela/reactive";
//
// or pull a single primitive for maximum tree-shaking:
//
//   import { derive }  from "@vela/reactive/derive";
//   import { effect } from "@vela/reactive/effect";
//   import { compute } from "@vela/reactive/compute";
//
// The declarative `data-derive` / `data-effect` / `data-compute`
// scanner is a separate subpath (`@vela/reactive/bootstrap`) so it
// only pulls in when a page actually wants the `<script>`-tag entry
// point. See ./bootstrap.ts.

export { derive } from "./derive.js";
export { effect } from "./effect.js";
export { compute } from "./compute.js";
export { computeSelector } from "./computed-selector.js";
export type { ComputedSelector } from "./computed-selector.js";
export { syncAcrossDocuments } from "./cross-doc.js";
export type { SyncHandle, SyncOptions, BroadcastChannelLike } from "./cross-doc.js";
export { eventCell } from "./event-input.js";
export type { EventCell, EventExtractor } from "./event-input.js";
export type { Dep } from "./deps.js";
export type { Target, Disposable } from "./derive.js";
export type { ReadonlyCell } from "./graph.js";
export { flushSync } from "./scheduler.js";
export {
  installGlobal,
  installReactiveOnBoot,
  scanDeclarative,
  parseDsl,
} from "./bootstrap.js";
