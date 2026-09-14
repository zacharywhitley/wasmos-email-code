// @vela/components-core — reference Vela components.
//
// Phase 1 shipped one component (<vela-button>); Phase 2 adds
// <vela-dialog>, <vela-input>, <vela-select>, <vela-checkbox>,
// and <vela-table>. Registration is explicit so consumers can
// control when each custom element defines; call the per-element
// `defineVela*()` helper, or `installCore()` for the whole set.
//
// Styling is orthogonal — a consumer registers @vela/theme-light
// and applies the core bundles via @wasmos/styling before or
// after the components are defined. Neither the theme nor the
// bundles are loaded at import time; the consumer opts in.

import {
  registerBundle,
  registerTheme,
  applyBundle,
  setTheme,
} from "@wasmos/styling";
import type { Theme } from "@wasmos/styling-css";
import {
  velaButtonBundle,
  velaDialogBundle,
  velaInputBundle,
  velaSelectBundle,
  velaCheckboxBundle,
  velaTableBundle,
  velaChipBundle,
} from "./bundle.js";
import { defineVelaButton } from "./vela-button.js";
import { defineVelaDialog } from "./vela-dialog.js";
import { defineVelaInput } from "./vela-input.js";
import { defineVelaSelect } from "./vela-select.js";
import { defineVelaCheckbox } from "./vela-checkbox.js";
import { defineVelaTable } from "./vela-table.js";
import { defineVelaChip } from "./vela-chip.js";

export {
  defineVelaButton,
  VELA_BUTTON_PARTS,
  VelaButton,
} from "./vela-button.js";
export {
  defineVelaDialog,
  VELA_DIALOG_PARTS,
  VelaDialog,
  type VelaDialogCloseReason,
} from "./vela-dialog.js";
export {
  defineVelaInput,
  VELA_INPUT_PARTS,
  VelaInput,
} from "./vela-input.js";
export {
  defineVelaSelect,
  VELA_SELECT_PARTS,
  VelaSelect,
} from "./vela-select.js";
export {
  defineVelaCheckbox,
  VELA_CHECKBOX_PARTS,
  VelaCheckbox,
} from "./vela-checkbox.js";
export {
  defineVelaTable,
  VELA_TABLE_PARTS,
  VelaTable,
} from "./vela-table.js";
export {
  defineVelaChip,
  VELA_CHIP_PARTS,
  VelaChip,
} from "./vela-chip.js";
export {
  velaButtonBundle,
  velaDialogBundle,
  velaInputBundle,
  velaSelectBundle,
  velaCheckboxBundle,
  velaTableBundle,
  velaChipBundle,
} from "./bundle.js";

/** Install the whole core component set:
 *
 *   - defines every component's custom element
 *   - registers the bundled resolved-IR for every component
 *
 * The caller registers a theme separately (via
 * `@wasmos/styling`'s `registerTheme`) and calls `applyBundle` once
 * a theme is chosen. If a theme is passed here, the runtime applies
 * every bundle immediately.
 */
export function installCore(opts: { theme?: Theme } = {}): void {
  defineVelaButton();
  defineVelaDialog();
  defineVelaInput();
  defineVelaSelect();
  defineVelaCheckbox();
  defineVelaTable();
  defineVelaChip();

  registerBundle("vela-components-core", velaButtonBundle);
  registerBundle("vela-components-core-dialog", velaDialogBundle);
  registerBundle("vela-components-core-input", velaInputBundle);
  registerBundle("vela-components-core-select", velaSelectBundle);
  registerBundle("vela-components-core-checkbox", velaCheckboxBundle);
  registerBundle("vela-components-core-table", velaTableBundle);
  registerBundle("vela-components-core-chip", velaChipBundle);

  if (opts.theme) {
    registerTheme(opts.theme);
    // Explicitly activate — registerTheme only sets the current
    // theme if none is active, and callers may have registered other
    // themes first (e.g. for a theme picker).
    setTheme(opts.theme.name);
    applyBundle("vela-components-core");
    applyBundle("vela-components-core-dialog");
    applyBundle("vela-components-core-input");
    applyBundle("vela-components-core-select");
    applyBundle("vela-components-core-checkbox");
    applyBundle("vela-components-core-table");
    applyBundle("vela-components-core-chip");
  }
}
