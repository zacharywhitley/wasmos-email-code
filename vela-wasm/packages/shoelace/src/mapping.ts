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
//   - `sl-dialog`, `sl-input`, `sl-select`, `sl-checkbox` have their
//     second-pass mapping: every Shoelace part with a peer on the
//     shipped <vela-*> component is wired up. Parts that would
//     require a new role in Vela's 39-role catalog stay TODO'd —
//     role additions go through the D-011 process, not the adapter.
//   - Parts that a Shoelace component exposes but the Vela peer
//     has no matching part / role for are documented in the TODO
//     comment on each entry and omitted — the design doc explicitly
//     permits leaving less-obvious mappings unshipped rather than
//     inventing roles under time pressure.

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

  // sl-dialog — second-pass mapping. Shoelace exposes:
  //   base, overlay, panel, header, header-actions, title,
  //   close-button, close-button__base, body, footer
  //
  // With <vela-dialog> shipped (parts: scrim, surface, header, title,
  // close-button, body, footer), the natural pairings are:
  //   scrim   → overlay   (both are the full-viewport backdrop under
  //                        a modal — sourcing scrim colour + opacity
  //                        from Vela's dialog scrim styling)
  //   surface → panel     (the framed dialog surface)
  //   header  → header    (the header strip)
  //   title   → title
  //   body    → body
  //   footer  → footer
  //   close-button → close-button
  //
  // TODO: `header-actions` is a Shoelace-side wrapper around the
  // header's action group (close button + any header-slotted extras).
  // Vela's dialog has no separate header-actions part — the `header`
  // part already covers the whole strip and `close-button` covers the
  // button itself. Mapping either Vela peer here would double-emit
  // styles the header rule already applies; leaving it to Shoelace's
  // default (transparent flex container) is correct.
  // TODO: `close-button__base` is Shoelace's exported inner part from
  // its <sl-icon-button> — a nested-component export whose styles the
  // outer close-button rule already covers through parts flattening;
  // leave to Shoelace defaults.
  "vela-dialog": {
    tagName: "sl-dialog",
    parts: {
      scrim: "overlay",
      surface: "panel",
      header: "header",
      title: "title",
      "close-button": "close-button",
      body: "body",
      footer: "footer",
    },
  },

  // sl-input — second-pass mapping. Shoelace exposes:
  //   form-control, form-control-label, form-control-input,
  //   form-control-help-text, base, input, prefix, clear-button,
  //   password-toggle-button, suffix
  //
  // With <vela-input> shipped (parts: root, label, field, description,
  // error), the natural pairings are:
  //   root  → base                (framed control)
  //   field → input               (internal <input> element — Vela
  //                                calls the interactive element
  //                                `field`; Shoelace calls it `input`)
  //   label → form-control-label  (the visible label surface —
  //                                Vela's label styling flows onto
  //                                Shoelace's form-control-label,
  //                                which is Shoelace's label part
  //                                exposed for consumer theming)
  //
  // `description` → `form-control-help-text` — the second-batch role
  // additions to the seed catalog (docs/styling-ir/roles.md, chip +
  // text.help / text.error PR) introduced `text.help`, which is the
  // role Vela's <vela-input> `description` part carries. Wiring it
  // to Shoelace's shared help-text part unblocks the description
  // styling. The `error` part is deliberately NOT mapped: Shoelace
  // collapses help + error into the SAME part (form-control-help-text
  // renders the invalid message when data-user-invalid is set), so
  // mapping Vela's `error` here would emit a second rule targeting
  // the same selector — the error colour is delivered instead by
  // Shoelace's own invalid-state CSS reading --sl-color-danger-*
  // via the alias block.
  //
  // TODO: `error` — see above. Shoelace's part surface doesn't
  // separate help from error today; when a future Shoelace version
  // adds a distinct error part (or the adapter grows a state-part
  // synthesis path), map `error` → that part.
  // TODO: `clear-button` — would need an `action.quiet`-sized icon
  // button role that vela-input doesn't currently declare as a part.
  // Adding one is a role-catalog change (D-011 process), not adapter
  // scope — the adapter must not invent roles.
  // TODO: `password-toggle-button` — same reasoning as clear-button;
  // waiting on the same role addition.
  // TODO: `prefix` / `suffix` — Vela's Phase-2 <vela-input> doesn't
  // declare prefix/suffix slots or parts today. Adding here would
  // reference non-existent Vela parts and emit nothing.
  "vela-input": {
    tagName: "sl-input",
    parts: {
      root: "base",
      field: "input",
      label: "form-control-label",
      description: "form-control-help-text",
    },
  },

  // sl-select — second-pass mapping. Shoelace exposes (2.x):
  //   form-control, form-control-label, form-control-input,
  //   form-control-help-text, base, combobox, prefix, display-input,
  //   listbox, tags, tag, tag__base, tag__content,
  //   tag__remove-button, tag__remove-button__base, clear-button,
  //   expand-icon
  //
  // With <vela-select> shipped (parts: root, label, field,
  // description, error — native <select> underneath, no dropdown
  // panel of its own), the natural pairings are:
  //   root  → combobox            (framed trigger control)
  //   field → display-input       (interactive control surface)
  //   label → form-control-label  (label styling — parallels
  //                                sl-input's mapping)
  //
  // `description` → `form-control-help-text` — parallels sl-input's
  // help-text mapping (same Shoelace part surface, same text.help
  // role on the Vela side).
  //
  // The `tag*` family of exported sub-parts (Shoelace's multi-select
  // renders one <sl-tag> per selected value; its base / content /
  // remove-button parts are re-exposed via the exportparts chain as
  // `tag__base`, `tag__content`, `tag__remove-button`) now maps
  // through the dedicated `vela-chip` entry below rather than being
  // wired directly here. Doing it through vela-chip keeps the source
  // of truth for chip styling in one place: any consumer that
  // registers `velaChipBundle` gets both a first-party <vela-chip>
  // AND the multi-select tags on <sl-select> tinted through the same
  // roles, without extra plumbing on this entry.
  //
  // TODO: `listbox` — the natural styling would be a floating panel
  // (surface.overlay + dialog.body typography for the panel body,
  // text.primary for items). Vela's <vela-select> hands off to the
  // native <select>'s popup and declares no listbox part today, so
  // there is no Vela-side style to source from. When Vela ships a
  // custom-listbox anatomy, wire it here — not before.
  // TODO: `expand-icon` — Vela's <vela-select> has no separate icon
  // part (the native <select> paints its own arrow); deferred.
  // TODO: `clear-button` — same reasoning as sl-input's clear-button;
  // needs a role Vela doesn't yet declare.
  "vela-select": {
    tagName: "sl-select",
    parts: {
      root: "combobox",
      field: "display-input",
      label: "form-control-label",
      description: "form-control-help-text",
    },
  },

  // sl-checkbox — second-pass mapping. Shoelace exposes:
  //   base, control, control--checked, control--indeterminate,
  //   checked-icon, indeterminate-icon, label
  //
  // With <vela-checkbox> shipped (parts: root, box, checkmark, label),
  // the natural pairings are:
  //   box       → control       (the square proxy — the visual
  //                              surface for a checkbox is the box,
  //                              not the outer wrapper)
  //   checkmark → checked-icon  (the ✓ glyph. Vela paints the mark
  //                              with the on-accent content colour
  //                              against the action.primary box
  //                              surface, matching the "text.on-accent
  //                              on action.primary" pairing the brief
  //                              calls out)
  //   label     → label
  //
  // The previous mapping used `root → control` — that was a
  // pre-<vela-checkbox> shim. Now that vela-checkbox declares a
  // distinct `box` part for the square, `root` (the outer label
  // wrapper) has no direct Shoelace peer and drops.
  //
  // TODO: `base` — Shoelace's outer wrapper. Vela's `root` is the
  // <label> that hosts both the box and the text; mapping root → base
  // would double-emit surface styling under the box rule. Left to
  // Shoelace's default (transparent flex container).
  // TODO: `indeterminate-icon` — Vela's checkbox doesn't ship an
  // indeterminate visual state today; nothing to source from. A
  // candidate `state.indeterminate` role was considered for the
  // second-batch role additions (docs/styling-ir/roles.md) and
  // descoped: it needed a new RoleFamily variant that would collide
  // with the state-block vocabulary (state default / hover /
  // focus-visible / disabled), and this mapping stays doubly-blocked
  // (missing role + missing Vela part) until a Vela indeterminate
  // atom lands.
  // TODO: `control--checked` and `control--indeterminate` variant
  // parts map to Vela's `selected` state; the CSS backend does not
  // yet emit variant-part rules, so deferred.
  "vela-checkbox": {
    tagName: "sl-checkbox",
    parts: {
      box: "control",
      checkmark: "checked-icon",
      label: "label",
    },
  },

  // sl-tag — depth-first mapping. Shoelace exposes:
  //   base, content, remove-button
  //
  // With <vela-chip> shipped (parts: root, label, icon,
  // remove-button), the natural pairings are:
  //   root          → base           (the framed pill surface —
  //                                   chip.background / chip.border
  //                                   land here through the neutral
  //                                   variant, or a status.* role
  //                                   surface for the status
  //                                   variants; the sl-tag base is
  //                                   the equivalent framed element)
  //   label         → content        (the label text surface —
  //                                   Shoelace calls its label part
  //                                   `content`)
  //   remove-button → remove-button  (identical part name on both
  //                                   sides; a chip.* role that
  //                                   specifically covers the close
  //                                   affordance hasn't landed yet,
  //                                   but the Vela primitive's
  //                                   shadow-root CSS provides layout
  //                                   and consumers reach through
  //                                   ::part(remove-button) for
  //                                   colour — the mapping wires the
  //                                   Vela-side part-name through so
  //                                   any style Vela DOES emit on it
  //                                   lands on the peer)
  //
  // Variant vocabulary: Shoelace's sl-tag uses variants
  // `primary | success | neutral | warning | danger | text`. Vela's
  // chip variants are `neutral | info | success | warning | error`.
  // The pairings are natural: neutral/success/warning identity-map;
  // info → primary (Shoelace's blue tone); error → danger (its red
  // tone).
  //
  // sl-select renders one <sl-tag> per selected value in its
  // multi-select mode and re-exposes those parts as `tag__base`,
  // `tag__content`, `tag__remove-button` via exportparts. Because
  // a document-level `sl-tag::part(base)` selector reaches every
  // <sl-tag> element regardless of shadow-root nesting, the
  // sl-select tag surface is styled transitively by this entry —
  // no separate `tag__*` block on the sl-select entry needed.
  //
  // TODO: `icon` — Vela's chip has an optional icon slot; sl-tag
  // has no icon part. Shoelace's convention is to slot an
  // <sl-icon> ahead of the label text (the slot inherits colour
  // from the tag's text colour), so the icon reaches through
  // `sl-tag::part(content)`'s currentColor cascade — no direct
  // part mapping needed.
  "vela-chip": {
    tagName: "sl-tag",
    parts: {
      root: "base",
      label: "content",
      "remove-button": "remove-button",
    },
    variantMap: {
      variant: {
        neutral: "neutral",
        info: "primary",
        success: "success",
        warning: "warning",
        error: "danger",
      },
    },
  },
};
