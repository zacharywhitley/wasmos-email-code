// @vela/theme-light — reference light theme for the Vela Styling IR.
//
// Values mirror the seed light theme documented in
// `docs/styling-ir/paper-compile.md` and `docs/vela-styling-ir.md`.
// This file is the runtime shape @wasmos/styling reads.
//
// Contract with the Phase 1 role catalog and vela-button style
// bundle:
//   - color.accent          / .accent-hover / .on-accent : action.primary
//   - color.destructive     / .destructive-hover / .on-destructive : action.destructive
//   - color.secondary       / .secondary-hover / .on-secondary : action.secondary
//   - color.surface         : surface.application (also read by the CSS backend
//                             for focus-ring contrast validation)
//   - color.text            : text.primary
//   - color.text-secondary  : text.secondary
//   - color.focus-strong    : focus.strong role's target
//   - radius.control        : control-shape radius
//   - spacing.inline.m      / .block.m : density.normal padding pair
//   - typography.body.m.*   : bundled font
//   - elevation.raised      : state.default box-shadow
//   - motion.standard.*     : implicit-transition defaults
//   - opacity.disabled      : state.disabled fade
//   - focus.strong.width    / .offset : focus-ring shape

export interface Theme {
  name: string;
  tokens: Record<string, string>;
}

export const lightTheme: Theme = {
  name: "light",
  tokens: {
    // Action / accent palette — primary
    "color.accent": "#2563eb",
    "color.accent-hover": "#1d4ed8",
    "color.on-accent": "#ffffff",
    // Action / accent — secondary
    "color.secondary": "#e5e7eb",
    "color.secondary-hover": "#d1d5db",
    "color.on-secondary": "#111827",
    // Action / accent — destructive
    "color.destructive": "#dc2626",
    "color.destructive-hover": "#b91c1c",
    "color.on-destructive": "#ffffff",
    // Action / accent — quiet
    "color.quiet": "transparent",
    "color.quiet-hover": "rgba(17, 24, 39, 0.08)",
    "color.on-quiet": "#111827",

    // Surface / text
    "color.surface": "#ffffff",
    "color.surface-panel": "#f9fafb",
    "color.text": "#111827",
    "color.text-secondary": "#4b5563",
    "color.text-disabled": "#9ca3af",

    // Focus ring
    "color.focus-strong": "#1e3a8a",
    "color.focus-default": "#2563eb",

    // Scrim (Phase 2 — used by <vela-dialog> backdrop). Values
    // mirror the seed catalog's scrim.* rows.
    "color.scrim-overlay": "rgba(17, 24, 39, 0.32)",
    "color.scrim-modal": "rgba(17, 24, 39, 0.56)",
    "color.scrim-tooltip": "rgba(17, 24, 39, 0.16)",

    // Help / error text (seed roles text.help + text.error). Help
    // uses the tertiary-gray tone; error reuses the destructive
    // ramp. Both pass WCAG AA against surface.application (see
    // crates/wasmos-styling-ir/src/contrast.rs).
    "color.text-help": "#6b7280",
    "color.text-error": "#dc2626",

    // Chip surface / text / border (seed roles chip.*). The chip
    // triple is neutral-gray on light — a small tag surface tuned
    // one step darker than surface.panel-alt so tags read as
    // distinct affordances against the page. chip.text is the
    // primary-text tone; chip.border is a hairline that separates
    // the chip from adjacent chips without competing with the label.
    "color.chip-background": "#e5e7eb",
    "color.chip-text": "#111827",
    "color.chip-border": "#d1d5db",

    // Chart palette (seed roles chart.*). Landed 2026-08-08 per
    // D-018's chart-palette follow-up (see docs/styling-ir/roles.md
    // §"Chart palette"). Values sourced from published, citation-
    // grade palettes:
    //   categorical — ColorBrewer Set2 (Cynthia Brewer, colorblind-
    //     and print-safe, 8-class qualitative; colorbrewer2.org)
    //   sequential  — viridis anchors (Nathaniel Smith / Stéfan van
    //     der Walt, perceptually uniform)
    //   diverging   — ColorBrewer RdBu anchors + a light neutral
    //     midpoint (colorbrewer2.org, 3-class diverging)
    // Renderers cycle chart.categorical.1..8 for N>8; sequential /
    // diverging anchors are interpolated by the consumer.
    "color.chart-categorical.1": "#66c2a5",
    "color.chart-categorical.2": "#fc8d62",
    "color.chart-categorical.3": "#8da0cb",
    "color.chart-categorical.4": "#e78ac3",
    "color.chart-categorical.5": "#a6d854",
    "color.chart-categorical.6": "#ffd92f",
    "color.chart-categorical.7": "#e5c494",
    "color.chart-categorical.8": "#b3b3b3",
    "color.chart-sequential.start": "#440154",
    "color.chart-sequential.end": "#fde725",
    "color.chart-diverging.warm": "#b2182b",
    "color.chart-diverging.neutral": "#f7f7f7",
    "color.chart-diverging.cool": "#2166ac",
    // Axis + grid recede into the background — the chart's data
    // marks carry the visual weight, not the scaffolding. Axis
    // targets WCAG 2.1 SC 1.4.11 non-text 3:1 against
    // surface.application; grid is intentionally sub-threshold
    // (gridlines hint at position, they aren't individually read).
    "color.chart-axis-line": "#9ca3af",
    "color.chart-grid": "#e5e7eb",

    // Shape
    "radius.control": "6px",
    "radius.container": "12px",

    // Density (normal) spacing
    "spacing.inline.m": "16px",
    "spacing.block.m": "8px",
    "spacing.inline.s": "12px",
    "spacing.block.s": "6px",
    "spacing.inline.l": "20px",
    "spacing.block.l": "12px",

    // Typography bundle (body.m)
    "typography.body.m.family": "system-ui, -apple-system, sans-serif",
    "typography.body.m.size": "14px",
    "typography.body.m.weight": "500",
    "typography.body.m.line-height": "1.5",

    // Elevation
    "elevation.raised": "0 1px 2px rgba(0,0,0,0.06)",
    "elevation.overlay": "0 8px 24px rgba(0,0,0,0.12)",

    // Motion
    "motion.standard.duration": "120ms",
    "motion.standard.easing": "cubic-bezier(0.2, 0, 0.2, 1)",

    // Opacity
    "opacity.disabled": "0.5",

    // Focus-ring shape
    "focus.default.width": "2px",
    "focus.default.offset": "2px",
    "focus.strong.width": "3px",
    "focus.strong.offset": "2px",
  },
};

export default lightTheme;
