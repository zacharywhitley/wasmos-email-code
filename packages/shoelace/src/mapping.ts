// Shoelace-to-Vela mapping tables.
//
// The DSL that the design doc sketches:
//
//     adapter shoelace {
//       map sl-button {
//         part::base   -> button.root
//         part::label  -> button.label
//         part::prefix -> button.icon
//       }
//       map sl-dialog { part::panel -> dialog.surface ... }
//     }
//
// lands in TS as data. The adapter runtime reads this table, walks a
// Vela `ResolvedBundle`, and produces a mirrored bundle whose
// `component` + `part` fields refer to the Shoelace component's
// tag + part name. The CSS backend then emits ::part() rules for
// `sl-button::part(base)`, `sl-dialog::part(panel)`, etc., pulling
// the same theme tokens the Vela bundle references.
//
// Each entry answers three questions:
//
//   1. What Shoelace tag does this Vela component map to?
//      (`tagName` — `vela-button` → `sl-button`.)
//   2. Which Shoelace ::part() name does each Vela part map to?
//      (`parts` — `root` → `base`, etc. Missing parts drop.)
//   3. Do variant attribute values need translation?
//      (`variantMap` — Shoelace's `sl-button` has `variant="danger"`
//      where Vela has `variant="destructive"`, so a mapping table
//      rewrites the attribute value.)
//
// Scope discipline per the delivery brief:
//
//   - `sl-button` is covered in depth (every variant, every part
//     that reaches an atom Vela knows how to describe).
//   - `sl-dialog`, `sl-input`, `sl-select`, `sl-checkbox` get a
//     minimal viable mapping (the obvious 1:1 parts only). Parts
//     that don't cleanly map to a Vela role today are documented in
//     the TODO comment on each entry and omitted — the design doc
//     explicitly permits leaving less-obvious mappings unshipped
//     rather than inventing roles under time pressure.

/** Rewrite rule for one Vela part → Shoelace part. */
export interface PartMap {
  /** The Shoelace `<sl-*>` custom element name. */
  tagName: string;
  /** vela-part → sl-part. Absent keys drop the corresponding style. */
  parts: Record<string, string>;
  /**
   * Optional per-attribute value translation. Keyed by attribute name
   * (Vela's variant discriminator lives on `variant=""`; Shoelace
   * uses the same attribute name, so the outer key is nearly always
   * `variant`). The inner map rewrites Vela's value to Shoelace's.
   * Unmapped values pass through unchanged.
   */
  variantMap?: Record<string, Record<string, string>>;
}

/**
 * The full mapping table. New Vela components / Shoelace equivalents
 * add entries here; the runtime picks them up without other changes.
 */
export const SHOELACE_MAP: Record<string, PartMap> = {
  // sl-button — depth-first per the brief. Shoelace exposes:
  //   base, prefix, label, suffix, caret, spinner
  // We map every part that has a Vela peer. `suffix` and `caret` are
  // omitted: Vela's button doesn't declare a suffix or caret slot
  // today, so there is nothing on the Vela side to source the styling
  // from. Consumers who use those Shoelace slots will get the
  // Shoelace default styling, unaffected by the adapter.
  "vela-button": {
    tagName: "sl-button",
    parts: {
      root: "base",
      label: "label",
      icon: "prefix",
      spinner: "spinner",
    },
    variantMap: {
      // Shoelace variant vocabulary (default | primary | success |
      // neutral | warning | danger | text) vs. Vela's four-variant
      // seed. `secondary` → `neutral` and `destructive` → `danger`
      // are the natural pairings; `quiet` → `text` matches Shoelace's
      // ghost-button treatment.
      variant: {
        primary: "primary",
        secondary: "neutral",
        quiet: "text",
        destructive: "danger",
      },
    },
  },

  // sl-dialog — minimal viable mapping per brief. Shoelace exposes:
  //   base, overlay, panel, header, header-actions, title,
  //   close-button, close-button__base, body, footer
  //
  // TODO: `overlay` maps to a `scrim.modal` role that Vela's seed
  // theme has as a token but no reference Vela component yet uses;
  // when <vela-dialog> lands, wire scrim → overlay here.
  // TODO: `header-actions` and the double-underscore exported part
  // `close-button__base` are Shoelace-specific composition and don't
  // have a Vela peer; leave them to Shoelace defaults.
  "vela-dialog": {
    tagName: "sl-dialog",
    parts: {
      surface: "panel",
      header: "header",
      title: "title",
      "close-button": "close-button",
      body: "body",
      footer: "footer",
    },
  },

  // sl-input — minimal viable. Shoelace exposes:
  //   form-control, form-control-label, form-control-input,
  //   form-control-help-text, base, input, prefix, clear-button,
  //   password-toggle-button, suffix
  //
  // Depth-first mapping is BASE (the framed control) + INPUT (the
  // internal <input>). The rest are Shoelace's form-control
  // composition (label wrapper, help text wrapper) that Vela's
  // Phase-2-target <vela-input> hasn't defined role hints for yet.
  //
  // TODO: form-control-label / form-control-help-text once Vela
  // ships a form-control role vocabulary.
  // TODO: clear-button / password-toggle-button map to action.quiet,
  // but the rule the CSS backend emits would compete with Shoelace's
  // internal :hover styles in a non-obvious way — deferred until we
  // have a working <vela-input> to compare against.
  "vela-input": {
    tagName: "sl-input",
    parts: {
      root: "base",
      input: "input",
      prefix: "prefix",
      suffix: "suffix",
    },
  },

  // sl-select — minimal viable. Shoelace exposes (2.x):
  //   form-control, form-control-label, form-control-input,
  //   form-control-help-text, base, combobox, prefix, display-input,
  //   listbox, tags, tag, tag__base, tag__content,
  //   tag__remove-button, tag__remove-button__base, clear-button,
  //   expand-icon
  //
  // The "combobox" part is the Shoelace equivalent of the framed
  // trigger control; mapping our `root` there is the natural
  // 1:1. The listbox / tags / expand-icon parts don't have Vela
  // role peers today — deferred.
  //
  // TODO: listbox → surface.overlay + typography.body.m + border once
  // <vela-select> defines its dropdown anatomy.
  // TODO: tag / tag__base — Vela has no chip role yet.
  // TODO: expand-icon → text.tertiary; deferred, waiting for
  // <vela-select> to define the icon role.
  "vela-select": {
    tagName: "sl-select",
    parts: {
      root: "combobox",
      input: "display-input",
      prefix: "prefix",
    },
  },

  // sl-checkbox — minimal viable. Shoelace exposes:
  //   base, control, control--checked, control--indeterminate,
  //   checked-icon, indeterminate-icon, label
  //
  // The visual surface for a checkbox is the SQUARE (`control`), not
  // the outer wrapper. `label` gets the text.
  //
  // TODO: `checked-icon` / `indeterminate-icon` — Vela has no
  // dedicated icon role for these atoms; the icons inherit
  // `currentColor` from their parent anyway, so leaving them to
  // Shoelace's defaults is not visually costly.
  // TODO: `control--checked` and `control--indeterminate` variant
  // parts map to Vela's `selected` state; the CSS backend does not
  // yet emit variant-part rules, so deferred.
  "vela-checkbox": {
    tagName: "sl-checkbox",
    parts: {
      root: "control",
      label: "label",
    },
  },
};
