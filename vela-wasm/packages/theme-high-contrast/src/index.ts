// @vela/theme-high-contrast — WCAG-focused accessibility theme.
//
// Design commitments:
//   - Every text-on-surface pair passes AA at minimum (many pass
//     AAA). Pure hues (blue / red) rather than tuned palette blends;
//     saliency wins over sophistication.
//   - Focus ring uses a distinct hue (red) so it never looks like a
//     hover or an accent — a sighted keyboard user identifies focus
//     out of any context.
//   - Wider focus-ring widths (4px) so low-vision users hit the
//     visual threshold.
//   - Reduced-motion friendly (motion.standard.duration = 0ms) —
//     users who need this theme are the same population that
//     benefits from suppressed motion.

export interface Theme {
  name: string;
  tokens: Record<string, string>;
}

export const highContrastTheme: Theme = {
  name: "high-contrast",
  tokens: {
    // Action / accent
    "color.accent": "#0000ff",
    "color.accent-hover": "#0000cc",
    "color.on-accent": "#ffffff",
    "color.secondary": "#ffffff",
    "color.secondary-hover": "#e5e7eb",
    "color.on-secondary": "#000000",
    "color.destructive": "#c00000",
    "color.destructive-hover": "#8b0000",
    "color.on-destructive": "#ffffff",
    "color.quiet": "transparent",
    "color.quiet-hover": "#e5e7eb",
    "color.on-quiet": "#000000",

    // Surface / text
    "color.surface": "#ffffff",
    "color.surface-panel": "#ffffff",
    "color.text": "#000000",
    "color.text-secondary": "#000000",
    "color.text-disabled": "#767676",

    // Focus ring — distinct red hue for saliency.
    "color.focus-strong": "#ff0000",
    "color.focus-default": "#ff0000",

    // Scrim — full black in high-contrast mode so the modal
    // surface is unambiguous against the backdrop.
    "color.scrim-overlay": "rgba(0, 0, 0, 0.85)",
    "color.scrim-modal": "rgba(0, 0, 0, 0.92)",
    "color.scrim-tooltip": "rgba(0, 0, 0, 0.7)",

    // Help / error text (seed roles text.help + text.error). Help
    // collapses to pure black (same as text.secondary in this
    // theme) — HC users can't rely on tone shifts for hierarchy so
    // help text uses the same maximum-contrast pairing as body.
    // Error is the destructive red already tuned for AA on white.
    "color.text-help": "#000000",
    "color.text-error": "#c00000",

    // Chip surface / text / border (seed roles chip.*). In HC the
    // chip surface flattens to the same paper white as the panel —
    // saliency comes from typography weight and the strong border,
    // not tone. Text is pure black for max legibility.
    "color.chip-background": "#ffffff",
    "color.chip-text": "#000000",
    "color.chip-border": "#000000",

    // Chart palette (seed roles chart.*). Landed 2026-08-08 per
    // D-018's chart-palette follow-up. HC swaps out the pastel
    // ColorBrewer Set2 (light + dark themes) for the
    // Okabe-Ito colourblind-safe palette (Masataka Okabe & Kei
    // Ito, "Color Universal Design", 2008) — every hue is a strong
    // saturated primary chosen for maximum discriminability under
    // colour-vision deficiency AND for luminance separation against
    // paper white. Black is excluded from the categorical set to
    // avoid collision with the axis / grid roles below.
    //
    // Sequential and diverging on HC collapse to two-tone binary
    // ramps (paper-white → black; deep-red / paper-white / deep-blue
    // ) — a low-vision user reads a ramp as a step function, not
    // as continuous shading, so blending anchors that already differ
    // by 20:1 gives every position on the ramp maximum saliency.
    "color.chart-categorical.1": "#0072b2",
    "color.chart-categorical.2": "#d55e00",
    "color.chart-categorical.3": "#009e73",
    "color.chart-categorical.4": "#cc79a7",
    "color.chart-categorical.5": "#f0e442",
    "color.chart-categorical.6": "#56b4e9",
    "color.chart-categorical.7": "#e69f00",
    "color.chart-categorical.8": "#999999",
    "color.chart-sequential.start": "#ffffff",
    "color.chart-sequential.end": "#000000",
    "color.chart-diverging.warm": "#c00000",
    "color.chart-diverging.neutral": "#ffffff",
    "color.chart-diverging.cool": "#0000ff",
    // Axis + grid MUST hit WCAG AAA large-graphical 4.5:1 against
    // surface.application per docs/styling-ir/roles.md §"Chart palette".
    // Pure black on paper white lands at 21:1 — well over the bar. In
    // HC there's no meaningful distinction between "recede" and
    // "read": a low-vision user's utility comes from BOTH the axis
    // AND the grid being locatable, so both collapse to the same
    // pure-black tone. Chart mark differentiation still comes from
    // hue (the Okabe-Ito palette), not from the scaffolding.
    "color.chart-axis-line": "#000000",
    "color.chart-grid": "#000000",

    // Shape / spacing / typography
    "radius.control": "6px",
    "radius.container": "12px",
    "spacing.inline.m": "16px",
    "spacing.block.m": "8px",
    "spacing.inline.s": "12px",
    "spacing.block.s": "6px",
    "spacing.inline.l": "20px",
    "spacing.block.l": "12px",
    "typography.body.m.family": "system-ui, -apple-system, sans-serif",
    "typography.body.m.size": "14px",
    "typography.body.m.weight": "600",
    "typography.body.m.line-height": "1.5",

    // Elevation — omit shadows entirely; users who need this theme
    // often can't see them anyway, and they hurt salience of the
    // primary content.
    "elevation.raised": "none",
    "elevation.overlay": "none",

    // Motion — reduced.
    "motion.standard.duration": "0ms",
    "motion.standard.easing": "linear",

    "opacity.disabled": "0.6",

    // Focus-ring shape — WIDER than the standard themes to hit the
    // salience threshold for low-vision users.
    "focus.default.width": "3px",
    "focus.default.offset": "3px",
    "focus.strong.width": "4px",
    "focus.strong.offset": "3px",
  },
};

export default highContrastTheme;
