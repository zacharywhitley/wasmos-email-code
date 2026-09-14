// Material Web bundle adapter — the runtime translator.
//
// Sibling of @vela/shoelace/src/adapter.ts. Where the Shoelace
// adapter is a straight (component, part) → (tag, part) remap, the
// Material adapter has to handle two structural differences:
//
//   1. Material has NO variant attribute — variants are separate
//      tags (md-filled-button vs md-outlined-button vs
//      md-text-button). The output style for a variant-carrying
//      Vela style therefore has `variant: null` and the emitted
//      selector is a bare tag (`md-filled-button::part(...) {...}`
//      or `md-filled-button {...}` when the part is empty).
//
//   2. Most Material components don't expose the atoms Vela's role
//      catalog names via ::part(). The mapping table's `parts` is
//      empty for those; the remap produces zero output styles for
//      them, and the theme reach happens entirely through the
//      token-alias block. That's the honest D-007 Tier-2 shape.
//
// Consumers who need a `<vela-*>` peer of a Material component to
// render at all need Vela's own components-core installed too — the
// adapter is a theming bridge, not a component polyfill. Same
// contract as @vela/shoelace.

import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";
import { MATERIAL_MAP, type PartMap } from "./mapping.js";

/**
 * Remap every style in `velaBundle` whose component appears in the
 * Material mapping table onto its Material tag + part. Styles whose
 * component is not in the table, or whose part has no Material
 * peer, drop.
 *
 * If a style's variant appears in the mapping's `tagPerVariant`,
 * the output style uses that tag AND clears the `variant` field so
 * the CSS backend emits a plain tag selector (Material components
 * have no `variant` attribute, so an attribute selector wouldn't
 * match anything).
 *
 * Otherwise the output style keeps its variant, in case a
 * consumer's Material extension does add an attribute variant to a
 * shipped component. That's a permissive fall-through; the shipped
 * seed map only uses tagPerVariant on vela-button today.
 *
 * TOKEN SEEDING (Tier-2-specific): after the direct remap, the
 * function appends one "seeder" style per unique Material target
 * tag. Each seeder style targets a non-part-reachable pseudo-part
 * (`vela-tokens`) and copies the input style's token references
 * verbatim. The CSS backend responds by emitting a host block per
 * component tag that carries every referenced `--vela-*` custom
 * property — which is exactly what the alias block's
 * `var(--vela-*)` lookups need to resolve against.
 *
 * Without seeding, the alias block sets e.g.
 * `--md-filled-button-container-color: var(--vela-color-accent)`
 * on `:root` but `--vela-color-accent` is only defined on
 * `vela-button` hosts (per the CSS backend's per-component host-
 * block emission), so the var chain resolves to empty on
 * md-filled-button. With seeding, md-filled-button gets its own
 * host block with the same Vela token declarations, and the alias
 * chain resolves correctly.
 *
 * The seeder pseudo-part is deliberately named `vela-tokens` so
 * the emitted `md-filled-button::part(vela-tokens)` rule matches
 * nothing (Material components have no such part) — the rule is
 * inert; only the accompanying host block matters.
 */
export function remapBundleForMaterial(
  velaBundle: ResolvedBundle,
  mapping: Record<string, PartMap> = MATERIAL_MAP,
): ResolvedBundle {
  const mappedStyles: ResolvedStyle[] = [];
  for (const style of velaBundle.styles) {
    const entry = mapping[style.component];
    if (!entry) continue;
    const materialPart = entry.parts[style.part];
    if (!materialPart) continue;
    mappedStyles.push(rewriteOne(style, entry, materialPart));
  }

  const seeders = buildTokenSeeders(velaBundle, mapping);

  return {
    themeName: velaBundle.themeName,
    themeTokens: velaBundle.themeTokens,
    styles: [...mappedStyles, ...seeders],
  };
}

/**
 * Build one "host block seeder" style per unique Material target
 * tag. Each seeder pulls the input bundle's token references into
 * a fresh style with `component = <md-*>` so the CSS backend
 * emits a `md-*` host block populated with the Vela token
 * declarations. See the docstring above for why this is needed.
 *
 * The seeder's target part is `vela-tokens`, chosen to be a name
 * no Material component exposes so the accompanying
 * `::part(vela-tokens)` rule matches nothing at runtime; only its
 * host-block side-effect matters.
 */
function buildTokenSeeders(
  velaBundle: ResolvedBundle,
  mapping: Record<string, PartMap>,
): ResolvedStyle[] {
  const targetTags = new Set<string>();
  const referencedProperties: ResolvedStyle["states"][number]["properties"] =
    [];
  const seenTokens = new Set<string>();

  for (const style of velaBundle.styles) {
    const entry = mapping[style.component];
    if (!entry) continue;
    // Every possible target tag for this component (default + all
    // tagPerVariant values) needs a host block.
    targetTags.add(entry.tagName);
    if (entry.tagPerVariant) {
      for (const t of Object.values(entry.tagPerVariant)) targetTags.add(t);
    }

    // Collect token-carrying properties. Base + every state.
    for (const state of style.states) {
      for (const p of state.properties) {
        if (
          (p.kind.tag === "token" || p.kind.tag === "static-token") &&
          !seenTokens.has(p.kind.name)
        ) {
          seenTokens.add(p.kind.name);
          referencedProperties.push(p);
        }
      }
    }
    for (const p of style.base) {
      if (
        (p.kind.tag === "token" || p.kind.tag === "static-token") &&
        !seenTokens.has(p.kind.name)
      ) {
        seenTokens.add(p.kind.name);
        referencedProperties.push(p);
      }
    }
  }

  if (targetTags.size === 0 || referencedProperties.length === 0) return [];

  const seeders: ResolvedStyle[] = [];
  for (const tag of targetTags) {
    seeders.push({
      component: tag,
      part: "vela-tokens",
      variant: null,
      role: null,
      base: [],
      states: [
        {
          name: "default",
          properties: referencedProperties,
        },
      ],
      extensions: [],
    });
  }
  return seeders;
}

function rewriteOne(
  style: ResolvedStyle,
  entry: PartMap,
  materialPart: string,
): ResolvedStyle {
  const perVariantTag = pickTagForVariant(style, entry);
  return {
    // If we resolved a per-variant tag, the tag IS the variant —
    // clear the variant field so the emitter doesn't produce
    // `md-filled-button[variant="primary"]::part(...)` (a selector
    // that never matches — Material has no variant attribute).
    component: perVariantTag ?? entry.tagName,
    part: materialPart,
    variant: perVariantTag ? null : rewriteVariant(style.variant, entry),
    role: style.role,
    base: style.base,
    states: style.states,
    extensions: style.extensions,
  };
}

/**
 * Return the per-variant Material tag if the mapping table has one
 * for this style's variant value, or null to fall through to
 * `entry.tagName`.
 *
 * Style with no variant → null (use default tag).
 * Style with variant not in `tagPerVariant` → null.
 * Style with variant in `tagPerVariant` → that tag.
 */
function pickTagForVariant(
  style: ResolvedStyle,
  entry: PartMap,
): string | null {
  if (!entry.tagPerVariant) return null;
  if (!style.variant) return null;
  const [, value] = style.variant;
  return entry.tagPerVariant[value] ?? null;
}

/**
 * Same shape as the Shoelace variant rewrite. Rarely used in the
 * Material adapter (Material's variants are tag-level, not
 * attribute-level) but kept as an escape hatch for the odd
 * component that ships a boolean attribute variant (md-chip's
 * `selected`, md-tabs' `active`).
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
