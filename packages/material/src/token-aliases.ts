// Material Web ↔ Vela token alias block.
//
// Where the Shoelace adapter's alias block was a belt-and-braces
// backstop (the ::part() rules did most of the theming; the
// aliases covered the long tail Shoelace's internal stylesheet
// draws on for atoms we didn't map), Material's alias block is
// the PRIMARY reach mechanism. Material Web exposes almost no
// Shadow DOM parts — the button surface, the label text, the
// dialog container, the text field's outline, the checkbox box
// are all controlled via per-component custom properties like
// `--md-filled-button-container-color` and
// `--md-outlined-text-field-focus-outline-color`.
//
// The alias block redirects those component tokens (and the
// system-level `--md-sys-color-*` fallbacks that most of them
// resolve to by default) through the Vela theme's `--vela-*`
// custom properties. Runtime theme swap re-cascades every
// aliased token in one step, same as it does for Vela's own
// components.
//
// Structural note vs. the Shoelace alias block: this one is
// substantially larger and includes per-component mappings for
// every component in the mapping table, not just a global system-
// token block. That size difference IS the D-007 Tier-2 evidence
// — Material demanded its own theme-token adapter layer where
// Shoelace didn't.

/**
 * The full Material token-alias CSS.
 *
 * Layered from broadest to narrowest:
 *
 *   1. `--md-sys-color-*` — the system-level colour scheme every
 *      Material component defaults its per-component tokens to.
 *      Aliasing here alone gives every un-mapped Material component
 *      an on-theme surface for free.
 *
 *   2. `--md-sys-shape-corner-*` — Material's shape scale. Vela's
 *      radius scale is coarser (control/container), so we alias
 *      the two levels Material actually uses on the mapped
 *      components (`extra-small` for text field, `full` for
 *      buttons) to the closest Vela radius.
 *
 *   3. Per-component tokens — the primary reach point for atoms
 *      that aren't part-exposed. Mapped in the same order as
 *      MATERIAL_MAP: buttons, dialog, text field, select, checkbox.
 *      Each block redirects the specific `--md-<component>-*`
 *      tokens the component's shipped stylesheet reads.
 *
 * Comments call out which Vela role or token the Material token
 * lands on. Where a Material token has no clean Vela peer
 * (Material's tonal button, Material's `on-surface-variant` for
 * disabled text), we alias to the nearest surface + note the
 * approximation.
 */
export const MATERIAL_TOKEN_ALIASES = `
:root {
  /* ---------------------------------------------------------- *
   * 1. System colours (--md-sys-color-*)
   *    The colour scheme every Material component defaults to. *
   * ---------------------------------------------------------- */

  /* Primary ramp → Vela accent. Applies broadly:
   *   md-filled-button container, md-checkbox selected container,
   *   md-outlined-text-field focus outline, md-outlined-button label,
   *   md-*-select's active indicator. */
  --md-sys-color-primary: var(--vela-color-accent);
  --md-sys-color-on-primary: var(--vela-color-on-accent);
  --md-sys-color-primary-container: var(--vela-color-accent);
  --md-sys-color-on-primary-container: var(--vela-color-on-accent);

  /* Secondary ramp → Vela secondary. Applies to md-filled-tonal-button. */
  --md-sys-color-secondary: var(--vela-color-secondary);
  --md-sys-color-on-secondary: var(--vela-color-on-secondary);
  --md-sys-color-secondary-container: var(--vela-color-secondary);
  --md-sys-color-on-secondary-container: var(--vela-color-on-secondary);

  /* Tertiary → keep aligned with secondary (Vela has no tertiary
     role today; adopting Material's would be a role-catalog
     expansion, out of scope per the delivery brief). */
  --md-sys-color-tertiary: var(--vela-color-secondary);
  --md-sys-color-on-tertiary: var(--vela-color-on-secondary);

  /* Error ramp → Vela destructive. Feeds md-checkbox's error
     state, md-outlined-text-field's error outline, and the
     destructive-variant button (see the .vela-material-destructive
     scoped block below). */
  --md-sys-color-error: var(--vela-color-destructive);
  --md-sys-color-on-error: var(--vela-color-on-destructive);
  --md-sys-color-error-container: var(--vela-color-destructive);
  --md-sys-color-on-error-container: var(--vela-color-on-destructive);

  /* Surface ramp → Vela surface. Material has a much richer
     surface scale (surface, surface-container, surface-container-low,
     -high, -highest, surface-dim, surface-bright, background); we
     alias every level to Vela's single surface token and rely on
     the per-component overrides below for the atoms where the
     coarser resolution would flatten too much. */
  --md-sys-color-surface: var(--vela-color-surface);
  --md-sys-color-on-surface: var(--vela-color-text);
  --md-sys-color-surface-container: var(--vela-color-surface);
  --md-sys-color-surface-container-low: var(--vela-color-surface);
  --md-sys-color-surface-container-high: var(--vela-color-surface);
  --md-sys-color-surface-container-highest: var(--vela-color-surface);
  --md-sys-color-surface-container-lowest: var(--vela-color-surface);
  --md-sys-color-surface-variant: var(--vela-color-secondary);
  --md-sys-color-on-surface-variant: var(--vela-color-text);
  --md-sys-color-surface-dim: var(--vela-color-surface);
  --md-sys-color-surface-bright: var(--vela-color-surface);
  --md-sys-color-background: var(--vela-color-surface);
  --md-sys-color-on-background: var(--vela-color-text);

  /* Outline ramp → Vela's border tokens. Vela's seed themes don't
     expose per-theme border colours today (see the note in
     packages/components-core/src/bundle.ts on why the input's
     border resolves through a role reference instead), so we
     alias outline to the text token as a stand-in — good enough
     for contrast, off from the design intent. Marked TODO for the
     day the theme grows a border ramp. */
  --md-sys-color-outline: var(--vela-color-text);
  --md-sys-color-outline-variant: var(--vela-color-text);

  /* Scrim — Vela publishes color.scrim-modal in every theme;
     Material's scrim variable applies to md-dialog's ::backdrop. */
  --md-sys-color-scrim: var(--vela-color-scrim-modal);

  /* Inverse colours — used by Material's snackbar and inverse
     surfaces. Vela has no inverse role today; leave to Material
     defaults. */

  /* ---------------------------------------------------------- *
   * 2. Shape scale (--md-sys-shape-corner-*)
   * ---------------------------------------------------------- */

  --md-sys-shape-corner-extra-small: var(--vela-radius-control);
  --md-sys-shape-corner-small: var(--vela-radius-control);
  --md-sys-shape-corner-medium: var(--vela-radius-control);
  --md-sys-shape-corner-large: var(--vela-radius-container);
  --md-sys-shape-corner-extra-large: var(--vela-radius-container);
  /* Material's button default is 'corner-full' (100% pill shape).
     Vela's buttons are rectangles at radius.control; we override
     the button-specific container-shape below to keep the pair
     visually consistent. 'corner-full' at the system level stays
     on Material's shipped value for any component (chip, badge)
     the adapter does not cover. */

  /* ---------------------------------------------------------- *
   * 3. Per-component tokens
   *    Where the actual reach happens for atoms that aren't
   *    part-exposed. Order matches MATERIAL_MAP:                *
   *    buttons → dialog → text field → select → checkbox.       *
   * ---------------------------------------------------------- */

  /* md-filled-button — the primary-variant target. Reaches the
     button surface, label, focus outline, and container shape.
     The pill-shape default (--md-sys-shape-corner-full) is
     overridden here to Vela's control radius so <md-filled-button>
     and <vela-button> read as siblings. */
  --md-filled-button-container-color: var(--vela-color-accent);
  --md-filled-button-container-shape: var(--vela-radius-control);
  --md-filled-button-label-text-color: var(--vela-color-on-accent);
  --md-filled-button-hover-container-color: var(--vela-color-accent-hover);
  --md-filled-button-hover-label-text-color: var(--vela-color-on-accent);
  --md-filled-button-focus-container-color: var(--vela-color-accent);
  --md-filled-button-pressed-container-color: var(--vela-color-accent-hover);
  --md-filled-button-icon-color: var(--vela-color-on-accent);

  /* md-outlined-button — the secondary-variant target. Reaches
     the outline, label, and container shape. The button surface
     stays transparent (Material's outlined-button default). */
  --md-outlined-button-outline-color: var(--vela-color-text);
  --md-outlined-button-container-shape: var(--vela-radius-control);
  --md-outlined-button-label-text-color: var(--vela-color-text);
  --md-outlined-button-hover-label-text-color: var(--vela-color-text);
  --md-outlined-button-icon-color: var(--vela-color-text);

  /* md-text-button — the quiet-variant target. Label-only styling. */
  --md-text-button-container-shape: var(--vela-radius-control);
  --md-text-button-label-text-color: var(--vela-color-text);
  --md-text-button-hover-label-text-color: var(--vela-color-text);
  --md-text-button-icon-color: var(--vela-color-text);

  /* md-dialog — every atom (container, headline, body text) is
     token-reached. */
  --md-dialog-container-color: var(--vela-color-surface);
  --md-dialog-container-shape: var(--vela-radius-container);
  --md-dialog-headline-color: var(--vela-color-text);
  --md-dialog-supporting-text-color: var(--vela-color-text);

  /* md-outlined-text-field — container/outline/label/input all
     token-reached. Supporting-text tokens are wired to the
     second-batch text.help / text.error role additions (seed
     catalog docs/styling-ir/roles.md); the two supporting-text
     variants Material exposes (default + error) line up 1:1 with
     the two roles. */
  --md-outlined-text-field-outline-color: var(--vela-color-text);
  --md-outlined-text-field-hover-outline-color: var(--vela-color-text);
  --md-outlined-text-field-focus-outline-color: var(--vela-color-accent);
  --md-outlined-text-field-container-shape: var(--vela-radius-control);
  --md-outlined-text-field-label-text-color: var(--vela-color-text);
  --md-outlined-text-field-focus-label-text-color: var(--vela-color-accent);
  --md-outlined-text-field-input-text-color: var(--vela-color-text);
  --md-outlined-text-field-caret-color: var(--vela-color-accent);
  --md-outlined-text-field-supporting-text-color: var(--vela-color-text-help);
  --md-outlined-text-field-error-outline-color: var(--vela-color-destructive);
  --md-outlined-text-field-error-label-text-color: var(--vela-color-destructive);
  --md-outlined-text-field-error-supporting-text-color: var(--vela-color-text-error);

  /* md-outlined-select — same axes as text field; also has
     leading/trailing icon slots and its own supporting-text tokens
     bound to the same text.help / text.error role additions. */
  --md-outlined-field-outline-color: var(--vela-color-text);
  --md-outlined-field-focus-outline-color: var(--vela-color-accent);
  --md-outlined-field-container-shape: var(--vela-radius-control);
  --md-outlined-field-label-text-color: var(--vela-color-text);
  --md-outlined-field-content-color: var(--vela-color-text);
  --md-outlined-field-supporting-text-color: var(--vela-color-text-help);
  --md-outlined-field-error-supporting-text-color: var(--vela-color-text-error);

  /* md-checkbox — the box surface, the checkmark, and the outline. */
  --md-checkbox-outline-color: var(--vela-color-text);
  --md-checkbox-selected-container-color: var(--vela-color-accent);
  --md-checkbox-selected-icon-color: var(--vela-color-on-accent);
  --md-checkbox-selected-hover-container-color: var(--vela-color-accent-hover);
  --md-checkbox-container-shape: var(--vela-radius-control);
  --md-checkbox-focus-outline-color: var(--vela-color-focus-strong);

  /* md-assist-chip / md-filter-chip / md-input-chip /
     md-suggestion-chip — Material's chip family. Container colour
     stays transparent by default in Material (outlined look);
     Vela's neutral chip fills. We bind container-color to the Vela
     chip surface AND leave outline-color pointing at the chip
     border so the outlined + filled look reads sibling-similar.
     Label + leading-icon colour bind to the Vela chip text token.
     Consumers who want the pill shape override
     --md-<variant>-chip-container-shape to a large value; Vela's
     chip primitive itself uses a 999px radius. */
  --md-assist-chip-container-color: var(--vela-color-chip-background);
  --md-assist-chip-outline-color: var(--vela-color-chip-border);
  --md-assist-chip-label-text-color: var(--vela-color-chip-text);
  --md-assist-chip-leading-icon-color: var(--vela-color-chip-text);
  --md-assist-chip-focus-label-text-color: var(--vela-color-chip-text);
  --md-assist-chip-focus-outline-color: var(--vela-color-focus-strong);

  --md-filter-chip-container-color: var(--vela-color-chip-background);
  --md-filter-chip-outline-color: var(--vela-color-chip-border);
  --md-filter-chip-label-text-color: var(--vela-color-chip-text);
  --md-filter-chip-leading-icon-color: var(--vela-color-chip-text);
  --md-filter-chip-selected-container-color: var(--vela-color-accent);
  --md-filter-chip-selected-label-text-color: var(--vela-color-on-accent);
  --md-filter-chip-selected-leading-icon-color: var(--vela-color-on-accent);

  --md-input-chip-container-color: var(--vela-color-chip-background);
  --md-input-chip-outline-color: var(--vela-color-chip-border);
  --md-input-chip-label-text-color: var(--vela-color-chip-text);
  --md-input-chip-leading-icon-color: var(--vela-color-chip-text);
  --md-input-chip-trailing-icon-color: var(--vela-color-chip-text);
  --md-input-chip-selected-container-color: var(--vela-color-accent);
  --md-input-chip-selected-label-text-color: var(--vela-color-on-accent);

  --md-suggestion-chip-container-color: var(--vela-color-chip-background);
  --md-suggestion-chip-outline-color: var(--vela-color-chip-border);
  --md-suggestion-chip-label-text-color: var(--vela-color-chip-text);
  --md-suggestion-chip-leading-icon-color: var(--vela-color-chip-text);
}

/* Error-variant chip scope — Vela's <vela-chip variant="error"> maps
   to md-assist-chip per the mapping table; because Material has no
   dedicated error chip tag, the retint is scoped by the consumer
   applying class="vela-material-chip-error" to a <md-assist-chip> (or
   any other chip tag) for the destructive-ramp variant. Parallels
   the .vela-material-destructive posture on md-filled-button. */
.vela-material-chip-error md-assist-chip,
md-assist-chip.vela-material-chip-error,
.vela-material-chip-error md-input-chip,
md-input-chip.vela-material-chip-error,
.vela-material-chip-error md-filter-chip,
md-filter-chip.vela-material-chip-error,
.vela-material-chip-error md-suggestion-chip,
md-suggestion-chip.vela-material-chip-error {
  --md-assist-chip-container-color: var(--vela-color-destructive);
  --md-assist-chip-label-text-color: var(--vela-color-on-destructive);
  --md-assist-chip-leading-icon-color: var(--vela-color-on-destructive);
  --md-assist-chip-outline-color: var(--vela-color-destructive);
  --md-input-chip-container-color: var(--vela-color-destructive);
  --md-input-chip-label-text-color: var(--vela-color-on-destructive);
  --md-input-chip-leading-icon-color: var(--vela-color-on-destructive);
  --md-input-chip-trailing-icon-color: var(--vela-color-on-destructive);
  --md-input-chip-outline-color: var(--vela-color-destructive);
  --md-filter-chip-container-color: var(--vela-color-destructive);
  --md-filter-chip-label-text-color: var(--vela-color-on-destructive);
  --md-filter-chip-outline-color: var(--vela-color-destructive);
  --md-suggestion-chip-container-color: var(--vela-color-destructive);
  --md-suggestion-chip-label-text-color: var(--vela-color-on-destructive);
  --md-suggestion-chip-outline-color: var(--vela-color-destructive);
}

/* Destructive variant scope — Vela's <vela-button variant="destructive">
   maps to md-filled-button per the mapping table; because Material has
   no dedicated danger tag, the destructive tint has to be scoped by
   the consumer via a class the adapter documents. Consumers apply
   class="vela-material-destructive" to a <md-filled-button> for the
   error-ramp variant. */
.vela-material-destructive md-filled-button,
md-filled-button.vela-material-destructive {
  --md-filled-button-container-color: var(--vela-color-destructive);
  --md-filled-button-hover-container-color: var(--vela-color-destructive-hover);
  --md-filled-button-focus-container-color: var(--vela-color-destructive);
  --md-filled-button-pressed-container-color: var(--vela-color-destructive-hover);
  --md-filled-button-label-text-color: var(--vela-color-on-destructive);
  --md-filled-button-hover-label-text-color: var(--vela-color-on-destructive);
  --md-filled-button-icon-color: var(--vela-color-on-destructive);
}
`;

/** DOM helper — injects the alias block into a document, idempotently.
 *
 * The element carries `data-vela-material="tokens"` so the adapter
 * can find it and rewrite its textContent if the caller ever needs
 * to update it. In practice the block is a set of `var()` lookups
 * and never needs rewriting — the theme swap cascade handles the
 * value change.
 */
export function installMaterialTokenAliases(
  doc: Document,
): HTMLStyleElement {
  const existing = doc.querySelector(
    'style[data-vela-material="tokens"]',
  ) as HTMLStyleElement | null;
  if (existing) {
    if (existing.textContent !== MATERIAL_TOKEN_ALIASES) {
      existing.textContent = MATERIAL_TOKEN_ALIASES;
    }
    return existing;
  }
  const el = doc.createElement("style");
  el.setAttribute("data-vela-material", "tokens");
  el.textContent = MATERIAL_TOKEN_ALIASES;
  doc.head.appendChild(el);
  return el;
}
