// D-019 Phase-4 JSPI-adapter barrel.
//
// Public surface for `@wasmos/host-component/jspi`. Side-effects
// safe — no globals installed, no ambient JSPI probe at module
// load; `jspiAvailable()` is a per-call check the caller invokes
// explicitly (or `createJspiAdapter` invokes on the caller's
// behalf at construction time).
//
// Subpath export ordering mirrors the pattern the worker barrel
// established (`./worker/index.ts`): the availability probe first,
// then the adapter surface, then the failure class.

export { jspiAvailable } from "./availability.js";
export {
  createJspiAdapter,
  isJspiAdapter,
  JspiUnavailableError,
  type JspiAdapter,
} from "./adapter.js";
