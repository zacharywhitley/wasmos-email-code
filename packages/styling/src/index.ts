// @wasmos/styling — the runtime for the Vela Styling IR.
//
// Responsibilities (per the design doc's Runtime section):
//   - Theme loading (from a bundled registry, from a fetched URL).
//   - Dynamic theme switching (setTheme(name)) with no unmounts.
//   - Backend selection (the CSS backend is the default; alternative
//     backends register via `setBackend()`).
//   - Bundle registration (one bundle per component-set the app
//     ships; the runtime keeps a registry keyed by bundle name).
//
// Design notes:
//   - The runtime never re-emits the ::part() rule block on theme
//     swap. The whole point of the CSS backend's custom-property
//     shape (paper compile section "Why custom properties …") is
//     that a theme swap is a single host-block rewrite; the browser
//     re-cascades the ::part() rules automatically. This module
//     implements that: on setTheme, only the host block DOM node
//     gets its textContent replaced.
//   - Bundles registered without a theme are eagerly emitted at
//     apply-time; a theme swap re-emits the host block with the new
//     token values.

export {
  applyBundle,
  clearAll,
  getCurrentTheme,
  registerBundle,
  registerTheme,
  setBackend,
  setTheme,
  __resetForTests,
} from "./runtime.js";
export type { Backend, StylingRuntimeOptions } from "./runtime.js";
export type {
  ResolvedBundle,
  ResolvedStyle,
  Theme,
} from "@wasmos/styling-css";
