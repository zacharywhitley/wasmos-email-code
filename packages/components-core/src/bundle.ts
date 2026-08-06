// Pre-compiled ResolvedBundle for the Phase 1 + Phase 2 core
// components.
//
// In Phase 2+ this file will (eventually) be replaced by build-
// time output from wasmos-styling-ir::compile against .style
// sources. For now we hand-write the bundle in TS — the shape is
// small, the build infrastructure to invoke the Rust compiler
// from vite isn't wired up yet, and the paper compile already
// validated every value.
//
// The bundles mirror exactly what compile.rs would produce for
// each component's .style source. The CSS backend emits one
// ::part(<part>) rule per variant + state; token references
// resolve to CSS custom properties on the host so runtime theme
// swap is a single custom-property block rewrite (see the runtime
// theme-swap spec).

import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";

// -------------------------------------------------------------------
// vela-button (Phase 1)
// -------------------------------------------------------------------

function buildButtonVariant(
  variantValue: string,
  role: string,
  surfaceToken: string,
  surfaceHoverToken: string,
  contentToken: string,
): ResolvedStyle {
  return {
    component: "vela-button",
    part: "root",
    variant: ["variant", variantValue],
    role,
    base: [
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "radius.control",
          resolved: "6px",
        },
      },
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "spacing.inline.m",
          resolved: "16px",
        },
      },
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "spacing.block.m",
          resolved: "8px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.family",
          resolved: "system-ui, sans-serif",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.size",
          resolved: "14px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.weight",
          resolved: "500",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.line-height",
          resolved: "1.5",
        },
      },
    ],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: surfaceToken, resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: contentToken, resolved: "" },
          },
          { axis: "border", kind: { tag: "literal", value: "none" } },
          {
            axis: "elevation",
            kind: {
              tag: "token",
              name: "elevation.raised",
              resolved: "",
            },
          },
        ],
      },
      {
        name: "hover",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: surfaceHoverToken, resolved: "" },
          },
        ],
      },
      {
        name: "focus-visible",
        properties: [
          {
            axis: "focus",
            kind: { tag: "role", id: "focus.strong", resolved: "" },
          },
        ],
      },
      {
        name: "disabled",
        properties: [
          {
            axis: "opacity",
            kind: {
              tag: "token",
              name: "opacity.disabled",
              resolved: "",
            },
          },
          { axis: "interaction", kind: { tag: "literal", value: "blocked" } },
        ],
      },
    ],
    extensions: [],
  };
}

/** The vela-button style bundle. */
export const velaButtonBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    buildButtonVariant(
      "primary",
      "action.primary",
      "color.accent",
      "color.accent-hover",
      "color.on-accent",
    ),
    buildButtonVariant(
      "secondary",
      "action.secondary",
      "color.secondary",
      "color.secondary-hover",
      "color.on-secondary",
    ),
    buildButtonVariant(
      "quiet",
      "action.quiet",
      "color.quiet",
      "color.quiet-hover",
      "color.on-quiet",
    ),
    buildButtonVariant(
      "destructive",
      "action.destructive",
      "color.destructive",
      "color.destructive-hover",
      "color.on-destructive",
    ),
  ],
};

// -------------------------------------------------------------------
// vela-dialog (Phase 2)
//
// Roles used (per docs/styling-ir/roles.md):
//   - surface.overlay  → the floating dialog surface
//   - text.primary     → title + body text
//   - scrim.modal      → the backdrop (rgba(17,24,39,0.56) in the
//                        light seed)
//   - surface.raised   → header bar (via elevation.raised)
//
// The dialog uses tokens for colour (color.surface, color.text)
// and role references for focus. The scrim uses a literal-ish
// approach: the scrim surface resolves through a `color.surface`
// token but the CSS backend also adds an opacity override in
// state.default. In practice the scrim's rgba lives in the
// theme's `color.scrim-modal` token (already scoped in the
// paper-compile appendix; see the token additions below).
// -------------------------------------------------------------------

function buildDialogSurface(variant: string, role: string): ResolvedStyle {
  return {
    component: "vela-dialog",
    part: "surface",
    variant: ["variant", variant],
    role,
    base: [
      // Rounded overlay surface.
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "radius.container",
          resolved: "12px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.family",
          resolved: "system-ui, sans-serif",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.size",
          resolved: "14px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.line-height",
          resolved: "1.5",
        },
      },
    ],
    states: [
      {
        name: "default",
        properties: [
          // Overlay surface = theme surface (white on light; near-
          // black on dark).
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface", resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: "color.text", resolved: "" },
          },
          { axis: "border", kind: { tag: "literal", value: "none" } },
          {
            axis: "elevation",
            kind: { tag: "token", name: "elevation.overlay", resolved: "" },
          },
        ],
      },
    ],
    extensions: [
      {
        backend: "web",
        decls: [
          // The dialog surface has interior padding — theme spacing
          // isn't wired to a specific axis in the IR, so the CSS
          // extension is the escape hatch (design doc's Extensions
          // section covers this).
          { key: "css-property", rawValue: "padding 1rem 1.25rem" },
        ],
      },
    ],
  };
}

function buildDialogScrim(): ResolvedStyle {
  return {
    component: "vela-dialog",
    part: "scrim",
    variant: null,
    role: null,
    base: [],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: {
              tag: "token",
              name: "color.scrim-modal",
              resolved: "",
            },
          },
        ],
      },
    ],
    extensions: [],
  };
}

/** vela-dialog style bundle. */
export const velaDialogBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    buildDialogSurface("default", "surface.overlay"),
    buildDialogSurface("destructive", "surface.overlay"),
    buildDialogScrim(),
  ],
};

// -------------------------------------------------------------------
// vela-input (Phase 2)
//
// Roles used:
//   - surface.application → field background
//   - text.primary        → field value
//   - border.strong       → field border (via color.text-disabled
//                            token proxy in the light theme — see
//                            below)
//   - border.focus        → focused input outline (role reference)
//   - border.error        → invalid input outline (role reference)
//
// The theme doesn't publish a `color.border-strong` token — the
// seed only carries action/surface/text/focus colours. We resolve
// the input's border via a role reference so its resolved value
// (from the role catalog's reference-light-value) is baked in as
// the CSS custom-property fallback. Runtime theme swap that
// wanted per-theme border tones would first need the theme to
// publish `color.border-strong` and friends; that's a token-layer
// extension, not a compiler change, and stays deferred until a
// theme's design work motivates it.
// -------------------------------------------------------------------

function buildInputField(variant: string): ResolvedStyle {
  const invalid = variant === "invalid";
  return {
    component: "vela-input",
    part: "field",
    variant: ["variant", variant],
    role: null,
    base: [
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "radius.control",
          resolved: "6px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.family",
          resolved: "system-ui, sans-serif",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.size",
          resolved: "14px",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.line-height",
          resolved: "1.5",
        },
      },
    ],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface", resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: "color.text", resolved: "" },
          },
          {
            axis: "border",
            kind: invalid
              ? { tag: "role", id: "border.error", resolved: "#dc2626" }
              : { tag: "role", id: "border.strong", resolved: "#9ca3af" },
          },
        ],
      },
      {
        name: "focus-visible",
        properties: [
          {
            axis: "focus",
            kind: { tag: "role", id: "focus.strong", resolved: "" },
          },
        ],
      },
      {
        name: "disabled",
        properties: [
          {
            axis: "opacity",
            kind: {
              tag: "token",
              name: "opacity.disabled",
              resolved: "",
            },
          },
          { axis: "interaction", kind: { tag: "literal", value: "blocked" } },
        ],
      },
    ],
    extensions: [
      {
        backend: "web",
        decls: [
          // Native <input> ships with padding + border style; the
          // IR overrides border-color per state above. The
          // border-width/style shorthand lives in the extension so
          // the border becomes visible even before the browser's
          // default kicks in on <textarea>.
          { key: "css-property", rawValue: "border-width 1px" },
          { key: "css-property", rawValue: "border-style solid" },
          { key: "css-property", rawValue: "padding 0.4rem 0.6rem" },
        ],
      },
    ],
  };
}

/** vela-input style bundle. */
export const velaInputBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [buildInputField("default"), buildInputField("invalid")],
};

// -------------------------------------------------------------------
// vela-select (Phase 2)
//
// Same axes as vela-input, since a native <select> renders with a
// similar box.
// -------------------------------------------------------------------

function buildSelectField(variant: string): ResolvedStyle {
  const style = buildInputField(variant);
  return { ...style, component: "vela-select" };
}

/** vela-select style bundle. */
export const velaSelectBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [buildSelectField("default"), buildSelectField("invalid")],
};

// -------------------------------------------------------------------
// vela-checkbox (Phase 2)
//
// Roles used:
//   - action.toggle → the box surface when checked
//   - text.on-accent → the checkmark on the checked box
//   - border.strong → the box outline when unchecked
//   - focus.strong → focus ring
// -------------------------------------------------------------------

function buildCheckboxBox(variant: string): ResolvedStyle {
  const invalid = variant === "invalid";
  return {
    component: "vela-checkbox",
    part: "box",
    variant: ["variant", variant],
    role: "action.toggle",
    base: [],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface", resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: "color.text", resolved: "" },
          },
          {
            axis: "border",
            kind: invalid
              ? { tag: "role", id: "border.error", resolved: "#dc2626" }
              : { tag: "role", id: "border.strong", resolved: "#9ca3af" },
          },
        ],
      },
      {
        name: "focus-visible",
        properties: [
          {
            axis: "focus",
            kind: { tag: "role", id: "focus.strong", resolved: "" },
          },
        ],
      },
      {
        name: "disabled",
        properties: [
          {
            axis: "opacity",
            kind: { tag: "token", name: "opacity.disabled", resolved: "" },
          },
          { axis: "interaction", kind: { tag: "literal", value: "blocked" } },
        ],
      },
    ],
    extensions: [
      {
        backend: "web",
        decls: [
          // The "checked" state is not in the compile-time state
          // vocabulary the emitter supports as a pseudo-class, so
          // we synthesise the visual via the `data-vela-state`
          // attribute selector the component stamps.
          {
            key: "css-property",
            rawValue:
              "--vela-checkbox-checked-bg var(--vela-color-accent)",
          },
        ],
      },
    ],
  };
}

/** vela-checkbox style bundle. */
export const velaCheckboxBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [buildCheckboxBox("default"), buildCheckboxBox("invalid")],
};

// -------------------------------------------------------------------
// vela-table (Phase 2)
//
// Roles used:
//   - surface.application → base table background
//   - surface.panel       → header row background
//   - text.primary        → cell text
//   - text.secondary      → header cell text
//   - border.subtle       → row separators (role reference)
//   - selection.background→ striped rows (variant=striped)
// -------------------------------------------------------------------

function buildTableRoot(variant: string): ResolvedStyle {
  return {
    component: "vela-table",
    part: "root",
    variant: ["variant", variant],
    role: null,
    base: [
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.family",
          resolved: "system-ui, sans-serif",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.size",
          resolved: "14px",
        },
      },
    ],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface", resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: "color.text", resolved: "" },
          },
        ],
      },
    ],
    extensions: [],
  };
}

function buildTableHeader(variant: string): ResolvedStyle {
  return {
    component: "vela-table",
    part: "header",
    variant: ["variant", variant],
    role: null,
    base: [],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface-panel", resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: "color.text-secondary", resolved: "" },
          },
        ],
      },
    ],
    extensions: [
      {
        backend: "web",
        decls: [
          { key: "css-property", rawValue: "text-align left" },
          { key: "css-property", rawValue: "font-weight 600" },
        ],
      },
    ],
  };
}

/** vela-table style bundle. */
export const velaTableBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    buildTableRoot("default"),
    buildTableRoot("striped"),
    buildTableRoot("compact"),
    buildTableHeader("default"),
    buildTableHeader("striped"),
    buildTableHeader("compact"),
  ],
};
