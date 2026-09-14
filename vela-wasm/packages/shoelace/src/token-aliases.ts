// Shoelace ↔ Vela token alias block.
//
// The bundle-remap path (see adapter.ts) covers the parts our mapping
// table names explicitly. But Shoelace components internally reference
// dozens of tokens (`--sl-color-primary-600`, `--sl-border-radius-medium`,
// ...) that our per-part rules never touch — for example the ring
// colour Shoelace uses under `:focus-visible`, or the border it draws
// around outlined variants.
//
// The pragmatic fix is a tiny CSS block that redirects Shoelace's own
// custom properties to point at the Vela theme's tokens. It's a
// belt-and-braces play: the ::part() rules are authoritative for the
// atoms Vela knows how to describe, and the token alias covers the
// long tail so unmapped parts still resolve to on-theme values.
//
// This block is emitted ONCE at install time (idempotent — the
// runtime looks for an existing element by data-vela-shoelace and
// rewrites in place). The consumer must have registered a Vela theme
// first, so the `--vela-*` custom properties reach `:root` via
// whatever bundle the runtime injected.

/**
 * The token-alias CSS. Sets Shoelace's internal custom properties
 * to reference the Vela theme's custom properties. The `var(--vela-*)`
 * lookups resolve at CSS cascade time against whatever theme the
 * @wasmos/styling runtime has active.
 *
 * The mapping choices are intentionally conservative:
 *
 *   - Primary ramp (500..700) → accent + accent-hover pair.
 *   - Danger ramp → destructive + destructive-hover.
 *   - Neutral 100..200 → secondary + secondary-hover (light-mode
 *     approximation; a dark theme is handled by the theme swap
 *     rewriting the --vela-color-* values that these aliases
 *     resolve to).
 *   - Border radius medium → radius.control.
 *   - Focus ring width + colour → focus-strong tokens.
 *
 * Shoelace also exposes typography tokens (`--sl-font-sans`, `--sl-font-size-medium`);
 * we alias them onto Vela's body.m tokens so cross-vendor text lines
 * up in weight + size.
 */
export const SHOELACE_TOKEN_ALIASES = `
:root, .sl-theme-light, .sl-theme-dark {
  /* Primary ramp — Shoelace's 600 shade is the button surface. */
  --sl-color-primary-50:  var(--vela-color-accent);
  --sl-color-primary-100: var(--vela-color-accent);
  --sl-color-primary-200: var(--vela-color-accent);
  --sl-color-primary-300: var(--vela-color-accent);
  --sl-color-primary-400: var(--vela-color-accent);
  --sl-color-primary-500: var(--vela-color-accent);
  --sl-color-primary-600: var(--vela-color-accent);
  --sl-color-primary-700: var(--vela-color-accent-hover);
  --sl-color-primary-800: var(--vela-color-accent-hover);
  --sl-color-primary-900: var(--vela-color-accent-hover);
  --sl-color-primary-950: var(--vela-color-accent-hover);

  /* Danger ramp → destructive. */
  --sl-color-danger-500: var(--vela-color-destructive);
  --sl-color-danger-600: var(--vela-color-destructive);
  --sl-color-danger-700: var(--vela-color-destructive-hover);

  /* Neutral ramp used for secondary/quiet-ish surfaces. Shoelace's
     neutral variant uses 0/100/1000; the exact map is theme-dependent
     but resolving from Vela's secondary pair covers the primary
     surface-and-text pairs Shoelace's own stylesheet reads. */
  --sl-color-neutral-0:    var(--vela-color-surface);
  --sl-color-neutral-1000: var(--vela-color-text);
  --sl-color-neutral-100:  var(--vela-color-secondary);
  --sl-color-neutral-200:  var(--vela-color-secondary-hover);

  /* Shape. */
  --sl-border-radius-small:  var(--vela-radius-control);
  --sl-border-radius-medium: var(--vela-radius-control);
  --sl-border-radius-large:  var(--vela-radius-container);

  /* Focus. */
  --sl-focus-ring-color: var(--vela-color-focus-strong);
  --sl-focus-ring-width: var(--vela-focus-strong-width);
  --sl-focus-ring-offset: var(--vela-focus-strong-offset);

  /* Typography. Shoelace and Vela both use system stacks — keep the
     family aligned so the two buttons's baselines match. */
  --sl-font-sans:        var(--vela-typography-body-m-family);
  --sl-font-size-medium: var(--vela-typography-body-m-size);
  --sl-font-weight-semibold: var(--vela-typography-body-m-weight);
  --sl-line-height-normal:   var(--vela-typography-body-m-line-height);

  /* Motion — the reduced-motion media query on the consumer side
     re-cascades over these values via the Vela runtime. */
  --sl-transition-fast: var(--vela-motion-standard-duration) var(--vela-motion-standard-easing);
  --sl-transition-medium: var(--vela-motion-standard-duration) var(--vela-motion-standard-easing);
}
`;

/** DOM helper — injects the alias block into a document, idempotently.
 *
 * The element carries `data-vela-shoelace="tokens"` so the adapter
 * can find it and rewrite its textContent if the caller ever needs
 * to update it (e.g. after a theme with a different token vocabulary
 * is registered). In practice the block is a set of `var()` lookups
 * and never needs rewriting — the theme swap cascade handles the
 * value change.
 */
export function installShoelaceTokenAliases(doc: Document): HTMLStyleElement {
  const existing = doc.querySelector(
    'style[data-vela-shoelace="tokens"]',
  ) as HTMLStyleElement | null;
  if (existing) {
    if (existing.textContent !== SHOELACE_TOKEN_ALIASES) {
      existing.textContent = SHOELACE_TOKEN_ALIASES;
    }
    return existing;
  }
  const el = doc.createElement("style");
  el.setAttribute("data-vela-shoelace", "tokens");
  el.textContent = SHOELACE_TOKEN_ALIASES;
  doc.head.appendChild(el);
  return el;
}
