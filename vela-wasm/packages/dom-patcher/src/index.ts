// Public surface for @wasmos/dom-patcher.
//
//   import { DomPatcher } from "@wasmos/dom-patcher";
//   const patcher = DomPatcher.mount(rootEl, snapshot);
//   const result = patcher.applyPatch(patch);
//   if (!result.ok) { /* discriminated-union recovery */ }
//
// Framework-neutral: takes only an `HTMLElement`, patch-set shapes
// from `@wasmos/protocol`, and an optional `onAudit` callback. Elena
// and any other frontend adapter consumes this module identically.

export { DomPatcher } from "./patcher.js";
export type {
  HydrateError,
  HydrateViewMeta,
  MountOptions,
  PatchResult,
  PatcherAuditEvent,
} from "./patcher.js";
export { ALLOWED_STATE_MARKERS } from "./validate.js";
export type { SecurityViolation } from "./validate.js";
export type { HydrateNodeExpectation } from "./hydrate.js";
