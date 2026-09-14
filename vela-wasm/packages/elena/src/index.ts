// @wasmos/elena — Elena adapter for wasmos:ui reactive views.
//
// Public surface:
//   import { WasmOSView } from "@wasmos/elena";
//   class Foo extends WasmOSView(Elena(HTMLElement)) {
//     static tagName = "foo";
//     static wasmos = { component: "sha256:...", projection: "foo" };
//   }
//   Foo.define();

export { WasmOSView } from "./mixin.js";
export type { WasmOSViewConfig } from "./mixin.js";
export { buildCommand, installEventDelegation } from "./dispatch.js";
export { startPump } from "./pump.js";
export { WidenedElena } from "./elena-base.js";
export type { ElenaBase, ElenaInstance } from "./elena-base.js";
