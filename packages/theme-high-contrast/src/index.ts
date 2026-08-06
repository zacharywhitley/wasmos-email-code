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
