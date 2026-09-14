// @vela/theme-dark — reference dark theme for the Vela Styling IR.
//
// Every token the light seed provides is present here. Colour choices
// were tuned so text roles paired against action / status surfaces
// still pass WCAG AA (paper-compile Gap 6):
//   - white text on `color.accent`   #1d4ed8  → ~6.11:1 (AA + AAA)
//   - white text on `color.destructive` #b91c1c → ~6.29:1
//   - white text on `color.secondary`  #374151 → ~10.4:1 (dark chip)
//
// Surface stays dark; text roles flip to light. Motion / focus /
// spacing / typography inherit the light theme's shape (they're
// resolution-neutral: only colour tokens need to shift).

export interface Theme {
  name: string;
  tokens: Record<string, string>;
}

export const darkTheme: Theme = {
  name: "dark",
  tokens: {
    // Action / accent — primary (darkened relative to light so that
    // white text on this surface still passes AA; see paper-compile
    // Gap 6).
    "color.accent": "#1d4ed8",
    "color.accent-hover": "#1e40af",
    "color.on-accent": "#ffffff",

    // Action — secondary. On dark surfaces "secondary" is a dark chip
    // so it doesn't dominate; label is white for contrast.
    "color.secondary": "#374151",
    "color.secondary-hover": "#4b5563",
    "color.on-secondary": "#f9fafb",

    // Action — destructive
    "color.destructive": "#b91c1c",
    "color.destructive-hover": "#991b1b",
    "color.on-destructive": "#ffffff",

    // Action — quiet
    "color.quiet": "transparent",
    "color.quiet-hover": "rgba(249, 250, 251, 0.08)",
    "color.on-quiet": "#f9fafb",

    // Surface / text (flipped from light)
    "color.surface": "#0b1220",
    "color.surface-panel": "#111827",
    "color.text": "#f9fafb",
    "color.text-secondary": "#d1d5db",
    "color.text-disabled": "#6b7280",

    // Focus ring
    "color.focus-strong": "#93c5fd",
    "color.focus-default": "#3b82f6",

    // Scrim (Phase 2 — used by <vela-dialog> backdrop). Darker
    // scrim on dark surfaces so the modal reads as separated.
    "color.scrim-overlay": "rgba(0, 0, 0, 0.5)",
    "color.scrim-modal": "rgba(0, 0, 0, 0.72)",
    "color.scrim-tooltip": "rgba(0, 0, 0, 0.24)",

    // Help / error text (seed roles text.help + text.error). Help
    // uses the secondary-text tone (light gray on the dark surface);
    // error is a lighter red so red-on-dark passes AA. Both
    // pass WCAG AA against surface #0b1220 (see contrast.rs).
    "color.text-help": "#d1d5db",
    "color.text-error": "#f87171",

    // Chip surface / text / border (seed roles chip.*). On dark
    // surfaces the chip uses the same dark-gray tone as
    // action.secondary so a chip and a secondary button read as
    // siblings; label is light for contrast; border is a lighter
    // gray hairline separating chips from adjacent surfaces.
    "color.chip-background": "#374151",
    "color.chip-text": "#f9fafb",
    "color.chip-border": "#4b5563",

    // Chart palette (seed roles chart.*). Landed 2026-08-08 per
    // D-018's chart-palette follow-up. Same source palettes as the
    // light theme (ColorBrewer Set2 categorical, viridis sequential,
    // ColorBrewer RdBu diverging) so a chart re-themes without a
    // palette-family swap — perceptual identity is preserved. Set2
    // reads well on dark surfaces without a luminance rework (the
    // hues are middle-value pastels; only white/black-adjacent
    // categorical palettes need dark-theme tuning). Sequential
    // anchors are kept aligned with the light theme so a sequential
    // legend maps to the same scalar range across themes; the
    // diverging neutral shifts to a dark-gray tone so the midpoint
    // sits on the surface's own luminance rather than a paper white.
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
    "color.chart-diverging.warm": "#d6604d",
    "color.chart-diverging.neutral": "#374151",
    "color.chart-diverging.cool": "#4393c3",
    // Axis + grid on the dark surface (#0b1220). Axis clears the
    // non-text 3:1 threshold (~4.24:1); grid recedes further into
    // the surface as a positional hint.
    "color.chart-axis-line": "#6b7280",
    "color.chart-grid": "#1f2937",

    // Shape / spacing / typography (identical to light — resolution
    // is not colour-dependent).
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
    "typography.body.m.weight": "500",
    "typography.body.m.line-height": "1.5",

    // Elevation — darker shadow ambient on dark surface reads better
    // as a subtle luminance ring.
    "elevation.raised": "0 1px 2px rgba(0,0,0,0.4)",
    "elevation.overlay": "0 8px 24px rgba(0,0,0,0.6)",

    "motion.standard.duration": "120ms",
    "motion.standard.easing": "cubic-bezier(0.2, 0, 0.2, 1)",

    "opacity.disabled": "0.5",

    "focus.default.width": "2px",
    "focus.default.offset": "2px",
    "focus.strong.width": "3px",
    "focus.strong.offset": "2px",
  },
};

export default darkTheme;
