// @vela/shoelace — Shoelace adapter for the Vela Styling IR.
//
// Public surface:
//
//   - installShoelaceAdapter(opts) — one-call setup. Given Vela
//     bundles produced by e.g. @vela/components-core, produces the
//     mirrored Shoelace bundle, registers it with the runtime, and
//     injects the token-alias block. Idempotent.
//   - remapBundleForShoelace(bundle) — pure function; useful for
//     tests + advanced consumers that assemble their own runtime
//     wiring.
//   - SHOELACE_MAP — the mapping table; export lets consumers
//     inspect / extend / override.
//
// The design doc (docs/vela-styling-ir.md §"Third-party adapters",
// Phase 2 in Delivery phases) frames the adapter as the FIRST proof
// that third-party design systems plug into the same theme runtime as
// first-party Vela components. Shoelace was picked because it's a
// clean D-007 fit — real Shadow DOM parts, per-component variant
// attributes, no in-component fights with our custom-property
// cascade.
//
// The adapter does not vendor Shoelace itself; consumers pick a
// Shoelace version and register whichever components they use
// (`import "@shoelace-style/shoelace/dist/components/button/button.js"`).
// Peer dep in package.json — see @shoelace-style/shoelace in
// peerDependencies.

import {
  registerBundle,
  applyBundle,
  type StylingRuntimeOptions,
} from "@wasmos/styling";
import type { ResolvedBundle } from "@wasmos/styling-css";
import { remapBundleForShoelace } from "./adapter.js";
import { installShoelaceTokenAliases } from "./token-aliases.js";

export { remapBundleForShoelace } from "./adapter.js";
export {
  SHOELACE_TOKEN_ALIASES,
  installShoelaceTokenAliases,
} from "./token-aliases.js";
export { SHOELACE_MAP, type PartMap } from "./mapping.js";

/** The bundle name the adapter registers with `@wasmos/styling`.
 * Consumers can `applyBundle(SHOELACE_BUNDLE_NAME)` explicitly if
 * they need to re-emit against a new theme. */
export const SHOELACE_BUNDLE_NAME = "vela-shoelace-adapter";

export interface InstallShoelaceAdapterOptions extends StylingRuntimeOptions {
  /**
   * The Vela bundles to mirror onto Shoelace. Typically this is
   * `[velaButtonBundle]` from @vela/components-core; consumers who
   * ship their own Vela component bundles pass them here to have the
   * Shoelace adapter cover their components too.
   */
  bundles: ResolvedBundle[];
  /**
   * Skip injection of the token-alias block. Useful for tests that
   * only want to exercise the bundle-remap path, or for consumers
   * who prefer to author their own Shoelace tokens by hand.
   * Defaults to false.
   */
  skipTokenAliases?: boolean;
}

/**
 * Wire the Shoelace adapter into a live @wasmos/styling runtime.
 *
 * Preconditions: a Vela theme has been registered AND applied via
 * @wasmos/styling (typically by `installCore({ theme })` from
 * @vela/components-core). Post-condition: every `<sl-*>` component
 * on the page whose Vela peer has a mapping resolves through the
 * active theme instead of Shoelace's shipped defaults.
 */
export function installShoelaceAdapter(
  opts: InstallShoelaceAdapterOptions,
): void {
  const merged = mergeBundles(opts.bundles);
  const shoelaceBundle = remapBundleForShoelace(merged);
  registerBundle(SHOELACE_BUNDLE_NAME, shoelaceBundle);
  applyBundle(SHOELACE_BUNDLE_NAME, opts);

  if (!opts.skipTokenAliases) {
    const doc =
      opts.document ??
      (globalThis as { document?: Document }).document;
    if (doc) installShoelaceTokenAliases(doc);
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
