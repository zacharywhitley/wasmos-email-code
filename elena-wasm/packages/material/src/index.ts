// @vela/material — Material Web adapter for the Vela Styling IR.
//
// Public surface:
//
//   - installMaterialAdapter(opts) — one-call setup. Given Vela
//     bundles produced by e.g. @vela/components-core, produces the
//     mirrored Material bundle (usually empty; Material's part
//     surface is sparse), registers it with the runtime, and
//     injects the token-alias block. Idempotent.
//   - remapBundleForMaterial(bundle) — pure function; useful for
//     tests + advanced consumers that assemble their own runtime
//     wiring.
//   - MATERIAL_MAP — the mapping table; export lets consumers
//     inspect / extend / override.
//
// The design doc (docs/vela-styling-ir.md §"Third-party adapters",
// Phase 2+ in Delivery phases) frames this as the SECOND third-
// party design-system adapter, and the first landing under D-007
// Tier 2 (partial fit). Material Web's per-component custom-
// property theming API — not its Shadow DOM parts — is where the
// theme actually reaches, so the shape of this adapter is
// deliberately alias-heavy compared to @vela/shoelace. The
// README documents that in full.
//
// Consumers pick their @material/web version (peer dep in
// package.json) and register whichever components they use
// (`import "@material/web/button/filled-button.js";` etc.).

import {
  registerBundle,
  applyBundle,
  type StylingRuntimeOptions,
} from "@wasmos/styling";
import type { ResolvedBundle } from "@wasmos/styling-css";
import { remapBundleForMaterial } from "./adapter.js";
import { installMaterialTokenAliases } from "./token-aliases.js";

export { remapBundleForMaterial } from "./adapter.js";
export {
  MATERIAL_TOKEN_ALIASES,
  installMaterialTokenAliases,
} from "./token-aliases.js";
export { MATERIAL_MAP, type PartMap } from "./mapping.js";

/** The bundle name the adapter registers with `@wasmos/styling`.
 * Consumers can `applyBundle(MATERIAL_BUNDLE_NAME)` explicitly if
 * they need to re-emit against a new theme. */
export const MATERIAL_BUNDLE_NAME = "vela-material-adapter";

export interface InstallMaterialAdapterOptions extends StylingRuntimeOptions {
  /**
   * The Vela bundles to mirror onto Material. Typically this is
   * `[velaButtonBundle]` from @vela/components-core; consumers who
   * ship their own Vela component bundles pass them here to have
   * the Material adapter cover their components too.
   *
   * Under the Tier-2 shape most bundles will contribute zero
   * output styles (Material doesn't expose the parts) — the value
   * of registering them is that IF a consumer's bundle DOES name a
   * part the mapping table reaches (e.g. `vela-select::part(root)`
   * → `md-outlined-select::part(field)`), that reach lands
   * automatically.
   */
  bundles: ResolvedBundle[];
  /**
   * Skip injection of the token-alias block. Useful for tests that
   * only want to exercise the bundle-remap path, or for consumers
   * who prefer to author their own Material tokens by hand.
   * Defaults to false. Note: since the alias block is the PRIMARY
   * reach mechanism for the Material adapter (not a backstop as
   * with Shoelace), skipping it means the adapter delivers almost
   * nothing.
   */
  skipTokenAliases?: boolean;
}

/**
 * Wire the Material adapter into a live @wasmos/styling runtime.
 *
 * Preconditions: a Vela theme has been registered AND applied via
 * @wasmos/styling (typically by `installCore({ theme })` from
 * @vela/components-core). Post-condition: every `<md-*>` component
 * on the page whose visual atoms are covered by the token-alias
 * block resolves through the active Vela theme instead of
 * Material's shipped defaults.
 */
export function installMaterialAdapter(
  opts: InstallMaterialAdapterOptions,
): void {
  const merged = mergeBundles(opts.bundles);
  const materialBundle = remapBundleForMaterial(merged);
  registerBundle(MATERIAL_BUNDLE_NAME, materialBundle);
  applyBundle(MATERIAL_BUNDLE_NAME, opts);

  if (!opts.skipTokenAliases) {
    const doc =
      opts.document ??
      (globalThis as { document?: Document }).document;
    if (doc) installMaterialTokenAliases(doc);
  }
}

/** Merge a list of bundles into one — concatenates styles. Uses the
 * first bundle's themeName as the merged themeName; the runtime
 * ignores this in favour of the currently-active theme anyway. */
function mergeBundles(bundles: ResolvedBundle[]): ResolvedBundle {
  const first = bundles[0];
  return {
    themeName: first?.themeName ?? "light",
    themeTokens: {},
    styles: bundles.flatMap((b) => b.styles),
  };
}
