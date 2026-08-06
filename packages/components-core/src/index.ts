// @vela/components-core — reference Vela components.
//
// Phase 1 ships one component: <vela-button>. Registration is
// explicit so consumers can control when the custom element defines;
// call `defineVelaButton()` (or `installCore()` for the whole set)
// during app boot.
//
// Styling is orthogonal — a consumer registers @vela/theme-light and
// applies the core bundle via @wasmos/styling before or after the
// component is defined. Neither the theme nor the bundle is loaded
// at import time; the consumer opts in.

import {
  registerBundle,
  registerTheme,
  applyBundle,
  setTheme,
} from "@wasmos/styling";
import type { Theme } from "@wasmos/styling-css";
import { velaButtonBundle } from "./bundle.js";
import { defineVelaButton } from "./vela-button.js";

export { defineVelaButton, VELA_BUTTON_PARTS, VelaButton } from "./vela-button.js";
export { velaButtonBundle } from "./bundle.js";

/** Install the whole Phase 1 component set:
 *
 *   - defines every component's custom element
 *   - registers the bundled resolved-IR for the component set
 *
 * The caller registers a theme separately (via
 * `@wasmos/styling`'s `registerTheme`) and calls `applyBundle` once
 * a theme is chosen. If a theme is passed here, the runtime applies
 * the bundle immediately.
 */
export function installCore(opts: { theme?: Theme } = {}): void {
  defineVelaButton();
  registerBundle("vela-components-core", velaButtonBundle);
  if (opts.theme) {
    registerTheme(opts.theme);
    // Explicitly activate — registerTheme only sets the current
    // theme if none is active, and callers may have registered other
    // themes first (e.g. for a theme picker).
    setTheme(opts.theme.name);
    applyBundle("vela-components-core");
  }
}
