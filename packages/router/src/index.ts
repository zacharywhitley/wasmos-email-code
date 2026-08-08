// @vela/router — public barrel.
//
// Re-exports the framework-neutral primitives every caller needs.
//
// Guards (`@vela/router/guards`) are deliberately NOT re-exported
// from this barrel — they depend on `@vela/auth-reactive` (an
// OPTIONAL peer dep), and a page that only wants routing should not
// pull the auth-reactive bridge into its bundle graph. Callers that
// want guards import them from the subpath explicitly:
//
//   import { requireAuthenticated, requireRole } from "@vela/router/guards";
//
// Subpath-only exports (available but not re-emitted here for the
// same tree-shaking reason):
//
//   @vela/router/parse           — pattern parsing / matching / query
//   @vela/router/router          — Router class
//   @vela/router/memory-history  — SSR + test history driver
//   @vela/router/browser-history — window.history + popstate binding
//   @vela/router/guards          — pre-baked auth guards (opt-in)

export { Router } from "./router.js";
export type { CurrentRouteHandle, RouterOptions } from "./router.js";

export type {
  GuardOutcome,
  QueryParams,
  RouteDef,
  RouteMatch,
  RouteParams,
  RouterEvent,
} from "./types.js";

export {
  buildUrl,
  encodeQuery,
  matchPath,
  parsePattern,
  parseQuery,
  parseUrl,
} from "./parse.js";
export type { CompiledPattern, Segment } from "./parse.js";

export { createMemoryHistory } from "./memory-history.js";
export type { History, MemoryHistoryOptions } from "./memory-history.js";

export { installBrowserHistory } from "./browser-history.js";
export type {
  BrowserHistoryHandle,
  BrowserHistoryOptions,
} from "./browser-history.js";
