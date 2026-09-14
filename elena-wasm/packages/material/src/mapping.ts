// Material Web ↔ Vela mapping tables.
//
// Where the Shoelace mapping table is depth-first on ::part()
// remapping, Material's is deliberately shallow — Material Web's
// public part surface is limited to three decorative sub-components
// (<md-focus-ring>, <md-ripple>, <md-elevation>) plus md-select's
// `field` and `menu` exports. The visual atoms Vela's role catalog
// actually names (the button surface, the label text, the text
// field's outline, the dialog container, the checkbox box) are NOT
// part-reachable on the Material components. Instead they're
// controlled via Material's per-component custom-property theming
// API (`--md-filled-button-container-color`,
// `--md-outlined-text-field-focus-outline-color`,
// `--md-dialog-container-color`, ...) which the adapter reaches via
// its token-alias block (see token-aliases.ts).
//
// This is the D-007 "partial fit" verdict: the adapter honestly
// documents what parts it CAN reach and defers everything else to
// the token-alias layer. See `packages/material/README.md` for the
// full Tier-2 write-up.
//
// One structural difference from the Shoelace mapping worth calling
// out: Vela's `<vela-button>` has four variants (primary, secondary,
// quiet, destructive); Material has five separate button tags
// (md-filled-button, md-outlined-button, md-text-button,
// md-filled-tonal-button, md-elevated-button) with no `variant`
// attribute. Because the tag itself IS the variant selector, this
// mapping table introduces a `tagPerVariant` field the adapter uses
// to split one Vela styled bundle into multiple per-tag output
// styles.

/** Rewrite rule for one Vela component → Material component(s). */
export interface PartMap {
  /**
   * The default Material `<md-*>` tag name. Used when a style has no
   * variant, or when a style's variant value isn't listed in
   * `tagPerVariant`.
   */
  tagName: string;
  /**
   * Optional per-variant tag override. Where Shoelace collapses
   * button variants under one `<sl-button variant="...">`, Material
   * Web splits them across distinct tags (md-filled-button,
   * md-text-button, ...). When present, the adapter emits one
   * output style per variant using that variant's tag; the emitted
   * style has `variant: null` so the CSS backend produces a bare
   * tag selector rather than a `[variant="..."]` attribute selector
   * (Material components carry no such attribute).
   */
  tagPerVariant?: Record<string, string>;
  /**
   * vela-part → material-part. Absent keys drop the corresponding
   * style. Empty on purpose for most components — see
   * `partsUnreachable` below for what we deliberately don't cover
   * via parts.
   */
  parts: Record<string, string>;
  /**
   * Documentation only. Vela parts we CAN'T reach via ::part() on
   * the Material component, with the reason — usually "the atom is
   * not exposed as a part; reach it via --md-<component>-<token>
   * custom property instead" (see token-aliases.ts for the
   * corresponding alias).
   *
   * Not consumed by the adapter runtime; kept alongside `parts` so a
   * future contributor extending the mapping table sees at a glance
   * what's been deferred and why.
   */
  partsUnreachable?: Record<string, string>;
  /**
   * Optional per-attribute value translation (same shape as
   * @vela/shoelace's PartMap). Rarely useful for Material because
   * variants are tag-level, not attribute-level; kept for symmetry
   * so a future Material component that DOES use an attribute
   * variant (e.g. md-chip's `selected` boolean) can wire in here.
   */
  variantMap?: Record<string, Record<string, string>>;
}

/**
 * The full mapping table. Scoped to the components named in the
 * delivery brief for the initial ship: md-filled-button /
 * md-text-button / md-outlined-button (all reached through the
 * `vela-button` entry via `tagPerVariant`), md-dialog,
 * md-outlined-text-field, md-outlined-select, md-checkbox.
 */
export const MATERIAL_MAP: Record<string, PartMap> = {
  // vela-button — three Material button tags per Vela variant:
  //
  //   primary     → md-filled-button        (highest emphasis)
  //   secondary   → md-outlined-button      (medium emphasis)
  //   quiet       → md-text-button          (low emphasis)
  //   destructive → md-filled-button        (with --md-sys-color-primary
  //                                          swapped to the error ramp
  //                                          via the alias block, since
  //                                          Material has no first-class
  //                                          "danger" button tag)
  //
  // Every one of these tags exposes only three parts:
  // `focus-ring` (delegated to <md-focus-ring>), `ripple`
  // (<md-ripple>), and `elevation` (<md-elevation>). None of them
  // expose the button surface, the label, the icon, or the spinner
  // as a part. The surface + label colours are reached via
  // `--md-filled-button-container-color` +
  // `--md-filled-button-label-text-color` etc. — see the alias
  // block. Vela's `root` / `label` / `icon` / `spinner` parts
  // therefore drop through the mapping and get their styling from
  // the token aliases.
  //
  // TODO: expose Vela's `focus` sub-role so vela-button::part(root)
  // in the focus-visible state can drive md-*-button::part(focus-ring)
  // through the bundle-remap path. Today Vela's button emits its
  // focus outline on `root`, so there's nothing on the Vela side
  // whose part-name is `focus-ring`.
  "vela-button": {
    tagName: "md-filled-button",
    tagPerVariant: {
      primary: "md-filled-button",
      secondary: "md-outlined-button",
      quiet: "md-text-button",
      // Material has no dedicated "danger" tag — the destructive
      // variant reuses md-filled-button but is retinted by the
      // adapter's alias block (which rewrites the button's
      // container-color to var(--vela-color-destructive) under a
      // scoped selector — see token-aliases.ts).
      destructive: "md-filled-button",
    },
    parts: {
      // No Vela → Material part maps. All surfaces reach through
      // token aliases; see partsUnreachable + token-aliases.ts.
    },
    partsUnreachable: {
      root: "no part on md-*-button; use --md-<variant>-button-container-color",
      label:
        "no part on md-*-button; use --md-<variant>-button-label-text-color",
      icon: "no part on md-*-button; use --md-<variant>-button-icon-color",
      spinner: "md-*-button has no loading spinner atom",
    },
  },

  // vela-dialog — md-dialog exposes NO parts. Every atom (surface,
  // scrim, headline, supporting-text) is reached via
  // `--md-dialog-*` tokens.
  //
  // TODO: md-dialog composes its scrim via a ::backdrop pseudo-
  // element the Vela CSS backend can't target through the mapping
  // table today. Vela's `scrim` part gets the scrim colour from
  // the alias block's `--md-sys-color-scrim` redirect; that lands
  // on md-dialog's ::backdrop via Material's shipped stylesheet.
  "vela-dialog": {
    tagName: "md-dialog",
    parts: {
      // Empty — all atoms reach through token aliases.
    },
    partsUnreachable: {
      surface: "no part on md-dialog; use --md-dialog-container-color",
      header: "no part on md-dialog; use --md-dialog-headline-color",
      title: "no part on md-dialog; use --md-dialog-headline-color",
      body: "no part on md-dialog; use --md-dialog-supporting-text-color",
      footer: "no part on md-dialog; use slot=actions styling",
      "close-button": "md-dialog has no built-in close-button atom",
      scrim: "no part on md-dialog; scrim reaches via --md-sys-color-scrim",
    },
  },

  // vela-input → md-outlined-text-field. md-outlined-text-field
  // exposes NO parts on its host — the internal <md-outlined-field>
  // is not part-exposed either. Everything routes through
  // `--md-outlined-text-field-*` tokens.
  //
  // The second-batch role additions (text.help + text.error) don't
  // change this — Material Web reaches supporting-text via the
  // dedicated `--md-outlined-text-field-supporting-text-color` and
  // `--md-outlined-text-field-error-supporting-text-color`
  // custom properties, which the alias block now redirects at the
  // new --vela-color-text-help / --vela-color-text-error tokens.
  // See partsUnreachable below for the description / error
  // annotations.
  //
  // TODO: md-filled-text-field is an alternative Vela consumers
  // may prefer for a lower-emphasis field surface. Not wired
  // today — a follow-on entry with tagPerVariant would allow
  // `<vela-input variant="filled">` → md-filled-text-field.
  "vela-input": {
    tagName: "md-outlined-text-field",
    parts: {
      // Empty — all atoms reach through token aliases.
    },
    partsUnreachable: {
      root: "no part on md-outlined-text-field; use --md-outlined-text-field-container-color",
      field:
        "no part on md-outlined-text-field; use --md-outlined-text-field-container-color",
      input:
        "no part on md-outlined-text-field; use --md-outlined-text-field-input-text-color",
      prefix:
        "no part on md-outlined-text-field; the leading-icon slot inherits the label color",
      suffix:
        "no part on md-outlined-text-field; the trailing-icon slot inherits the label color",
      description:
        "no part on md-outlined-text-field for help text; use --md-outlined-text-field-supporting-text-color (bound to text.help via the alias block)",
      error:
        "no part on md-outlined-text-field for error text; use --md-outlined-text-field-error-supporting-text-color (bound to text.error via the alias block)",
    },
  },

  // vela-select → md-outlined-select. md-outlined-select is the
  // ONE component in this mapping that exposes non-decorative
  // parts: `field` (the trigger control, which is an
  // <md-outlined-field>) and `menu` (the <md-menu> that opens
  // beneath). Both are useful:
  //
  //   root  → field  (the trigger surface — the visible closed
  //                   control the user clicks)
  //
  // The `menu` part is deferred until Vela's select role catalog
  // grows a `listbox` role (Vela's <vela-select> today only
  // declares root/input/prefix; there's no listbox atom on the
  // Vela side to source the styling from). The mapping table
  // documents the deferred entry as a TODO so the day someone
  // adds `select.listbox` to the role catalog, the wire-up is a
  // one-line change here.
  "vela-select": {
    tagName: "md-outlined-select",
    parts: {
      root: "field",
    },
    partsUnreachable: {
      input:
        "md-outlined-select's display-input is not part-exposed; use --md-outlined-field-content-color",
      prefix:
        "md-outlined-select has no prefix part; leading-icon slot inherits color from --md-outlined-field-leading-content-color",
      description:
        "md-outlined-select has no supporting-text part; alias block redirects --md-outlined-field-supporting-text-color at --vela-color-text-help",
      error:
        "md-outlined-select has no supporting-text part; alias block redirects --md-outlined-field-error-supporting-text-color at --vela-color-text-error",
    },
    // TODO: `listbox → menu` once Vela's select role catalog names
    // the dropdown surface.
  },

  // vela-checkbox → md-checkbox. md-checkbox exposes only
  // `focus-ring` (delegating to <md-focus-ring>). The checkbox box
  // itself, the checkmark icon, and the label are all reached via
  // `--md-checkbox-*` tokens.
  //
  // TODO: expose a `focus.strong` role driven part on the Vela
  // side so the checkbox's focus outline can hop through
  // `md-checkbox::part(focus-ring)` rather than only through the
  // alias block. Today's mapping keeps `parts` empty; the focus
  // ring lands on Material's shipped focus-ring colour, which is
  // itself aliased to Vela's focus token in the alias block.
  "vela-checkbox": {
    tagName: "md-checkbox",
    parts: {
      // Empty — all atoms reach through token aliases.
    },
    partsUnreachable: {
      root: "no part on md-checkbox for the box; use --md-checkbox-outline-color / --md-checkbox-selected-container-color",
      box: "no part on md-checkbox for the box; use --md-checkbox-selected-container-color",
      label: "no part on md-checkbox; the label comes from slotted text",
      // Note: md-checkbox exposes `indeterminate` visuals via
      // `--md-checkbox-selected-icon` variants, but Vela's checkbox
      // ships no indeterminate atom today; a candidate
      // `state.indeterminate` role was descoped from the seed
      // catalog's second batch (would have needed a new RoleFamily
      // variant colliding with the state-block vocabulary). This
      // atom stays deferred pending both a Vela indeterminate part
      // AND the corresponding role.
    },
  },

  // vela-chip → four Material chip tags per intended affordance:
  //
  //   neutral / info / success / warning → md-assist-chip
  //     Assist is the general-purpose "labelled affordance" flavour;
  //     it's the closest Material peer for a Vela chip that is not
  //     specifically a filter, input, or suggestion.
  //   error                              → md-assist-chip
  //     Same tag; the error variant retint lands via the
  //     .vela-material-chip-error scoped block in the alias file
  //     (parallels the destructive button's .vela-material-destructive
  //     block).
  //
  // Beyond that per-variant routing, the Vela primitive maps
  // conceptually onto three Material chip tags depending on the
  // affordance the consumer needs:
  //
  //   md-assist-chip      — the default, general-purpose chip.
  //                         Non-selectable, non-removable.
  //   md-filter-chip      — for filter-toggle chips (selected boolean).
  //                         Vela's chip has no selected state today;
  //                         a consumer that wires their own selection
  //                         handling still gets a filter chip themed
  //                         through the aliases.
  //   md-input-chip       — for removable chips (has a trailing X).
  //                         Vela's `removable` chip lines up here.
  //   md-suggestion-chip  — for suggestion pills (interactive but
  //                         non-selection). Themed through aliases;
  //                         Vela has no `suggestion` intent knob so
  //                         no per-variant routing.
  //
  // A single Vela variant maps to ONE tag per row (Material's tag IS
  // the variant); the mapping table's `tagPerVariant` therefore all
  // resolve to md-assist-chip. Consumers who want the removable
  // affordance render <md-input-chip> directly and pick up the
  // adapter's alias block; the token aliases below cover assist +
  // input variants explicitly so both are theme-swept.
  //
  // Every md-*-chip exposes only `focus-ring` (via <md-focus-ring
  // part="focus-ring">) — same Tier-2 posture as md-*-button.
  // Container colour, label colour, outline colour all reach
  // through the `--md-<variant>-chip-*` custom-property tokens the
  // alias block redirects at the Vela chip tokens.
  //
  // TODO: `remove-button` — vela-chip's remove-button part has no
  // md-input-chip part peer (Material's remove affordance is
  // internal and reached through --md-input-chip-trailing-icon-color).
  // The alias block covers colour; the part itself is not reachable
  // via ::part(). Same Tier-2 posture as md-*-button parts.
  // TODO: `icon` — Vela's chip has an optional icon slot; Material
  // chips slot a leading-icon (colour via
  // --md-<variant>-chip-leading-icon-color). No part peer; alias
  // covers colour.
  "vela-chip": {
    tagName: "md-assist-chip",
    tagPerVariant: {
      neutral: "md-assist-chip",
      info: "md-assist-chip",
      success: "md-assist-chip",
      warning: "md-assist-chip",
      // Error falls back to md-assist-chip; the retint lands via
      // the .vela-material-chip-error scoped block in the alias
      // block. Parallels the destructive-button posture.
      error: "md-assist-chip",
    },
    parts: {
      // Empty — same as vela-button. Chip atoms reach through the
      // token-alias block; the CSS backend still emits a host block
      // per target tag thanks to the seeder pass.
    },
    partsUnreachable: {
      root: "no part on md-*-chip; use --md-<variant>-chip-container-color / --md-<variant>-chip-outline-color",
      label:
        "no part on md-*-chip; use --md-<variant>-chip-label-text-color",
      icon:
        "no part on md-*-chip; leading icon reaches through --md-<variant>-chip-leading-icon-color",
      "remove-button":
        "no part on md-input-chip for the trailing remove affordance; use --md-input-chip-trailing-icon-color (bound to chip.text via the alias block)",
    },
  },
};
