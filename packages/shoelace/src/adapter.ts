// Shoelace bundle adapter — the runtime translator.
//
// The design doc's DSL (see docs/vela-styling-ir.md §"Third-party
// adapters") is materialised here in TypeScript. Given a Vela
// `ResolvedBundle` (whose `styles` name Vela components + parts +
// variants) and a mapping table (see `mapping.ts`), this module
// produces a mirrored `ResolvedBundle` whose styles name Shoelace
// components + parts. The CSS backend does the rest — the resulting
// CSS is `sl-button[variant="primary"]::part(base) { background:
// var(--vela-color-accent); ... }` etc., reading the same theme
// tokens the Vela styles reference.
//
// The design point is that adapters do NOT re-implement styling —
// they retarget existing styling. If Vela's button hover surface
// changes tomorrow, the Shoelace adapter picks up the change for
// free.

import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";
import { SHOELACE_MAP, type PartMap } from "./mapping.js";

/**
 * Remap every style in `velaBundle` whose component appears in the
 * Shoelace mapping table onto its Shoelace tag + part. Styles whose
 * component is not in the table (or whose part has no Shoelace peer)
 * drop.
 *
 * The output bundle preserves the source bundle's `themeName` +
 * `themeTokens` fields — the CSS backend uses `themeTokens` only for
 * inlined bundle-shipped tokens; adapter output flows through the
 * runtime's registered theme.
 */
export function remapBundleForShoelace(
  velaBundle: ResolvedBundle,
  mapping: Record<string, PartMap> = SHOELACE_MAP,
): ResolvedBundle {
  const mappedStyles: ResolvedStyle[] = [];
  for (const style of velaBundle.styles) {
    const entry = mapping[style.component];
    if (!entry) continue;
    const shoelacePart = entry.parts[style.part];
    if (!shoelacePart) continue;

    const rewritten: ResolvedStyle = {
      component: entry.tagName,
      part: shoelacePart,
      variant: rewriteVariant(style.variant, entry),
      role: style.role,
      base: style.base,
      states: style.states,
      // Extensions are backend-scoped; a `web` extension the Vela
      // side wants applied to `::part(root)` still applies to
      // `sl-*::part(base)` (or whatever the mapped part is). If a
      // future component ships an `extension web` that's
      // Vela-anatomy-specific (e.g. targets a Vela DOM structure
      // that Shoelace doesn't share), the adapter can filter here.
      extensions: style.extensions,
    };
    mappedStyles.push(rewritten);
  }

  return {
    themeName: velaBundle.themeName,
    themeTokens: velaBundle.themeTokens,
    styles: mappedStyles,
  };
}

/**
 * Rewrite a variant attribute pair using the mapping's variantMap.
 *
 * A style with `variant: ["variant", "destructive"]` becomes
 * `variant: ["variant", "danger"]` under the sl-button mapping,
 * because Shoelace has no `destructive` variant and the closest
 * peer is `danger`. Unmapped values pass through — a Vela consumer
 * who invents their own variant name gets an sl-* selector for the
 * same value, which is a valid choice under Shoelace's fully-open
 * variant vocabulary (Shoelace won't recognise it but the ::part()
 * rule still applies).
 */
function rewriteVariant(
  variant: [string, string] | null,
  entry: PartMap,
): [string, string] | null {
  if (!variant) return null;
  const [attr, value] = variant;
  const attrMap = entry.variantMap?.[attr];
  if (!attrMap) return variant;
  const mapped = attrMap[value];
  if (!mapped) return variant;
  return [attr, mapped];
}
