/**
 * Shared WASI plumbing for both loader flavors (browser + workerd).
 *
 * Prior art: both loaders duplicated the same wiring — the same
 * 10-entry baseline interface list, the same plugin registration,
 * the same `forInterfaces` → strip-version → bare import-bundle
 * helper. This module consolidates all of that so the loaders only
 * have to differ where they actually need to (browser fetches core
 * modules; worker imports them via wrangler).
 *
 * ## WASI source
 *
 * Backed by `@wasmos/wasi-plugins` — the in-repo WASI Preview 2
 * implementation ported verbatim from `@tegmentum/wasi-polyfill`
 * (MIT). Retiring the external dep collapses the runtime footprint
 * (no jco resource-class bridge, no dynamic jco import shims in
 * downstream builds) and gives us the same plumbing under a
 * wasmos-owned surface. See `packages/wasi-plugins/ATTRIBUTION.md`.
 *
 * ## camelCase note
 *
 * We call `camelCaseMembers` unconditionally on every returned
 * interface. wit-js-bindgen (and formerly jco) emit camelCase
 * destructures (`getEnvironment`); wasi-plugins emits kebab-case
 * per the WIT source-of-truth. Applying the rewrite everywhere is
 * the correct default; passing kebab-case through would break the
 * moment a guest actually called a `get-environment` or
 * `write-via-stream`.
 */

import {
  createPolyfill,
  AllowAllPolicy,
  createCliPlugin,
  createClocksPlugin,
  createFilesystemPlugin,
  createIoPlugin,
  createRandomPlugin,
  type Policy,
  type Polyfill,
} from '@wasmos/wasi-plugins'

export type { Polyfill }

/**
 * The baseline set of `wasi:*` interfaces the outer composed
 * component (adapter-js + a wasmos control plane) needs at
 * instantiation time.
 *
 * Rust std pulls in cli/environment + io + clocks + filesystem
 * transitively even when the guest never calls them; the polyfill
 * has to provide bindings for all of them or `WebAssembly.instantiate`
 * fails on missing imports.
 *
 * wasi:random/random is included so nested guests that receive a
 * `wasi` cap can find `getRandomU64`.
 */
export const DEFAULT_WASI_INTERFACES: readonly string[] = [
  'wasi:cli/environment@0.2.0',
  'wasi:cli/exit@0.2.0',
  'wasi:cli/stdin@0.2.0',
  'wasi:cli/stdout@0.2.0',
  'wasi:cli/stderr@0.2.0',
  'wasi:io/error@0.2.0',
  'wasi:io/streams@0.2.0',
  'wasi:filesystem/types@0.2.0',
  'wasi:filesystem/preopens@0.2.0',
  'wasi:random/random@0.2.0',
]

/**
 * Register the plugins from a `PluginBundle` onto a polyfill.
 * wasi-plugins ships its plugins as factory bundles (each bundle
 * carries a `.plugins` array plus an optional `policyConfig` fragment
 * the runtime-guest bridge merges); this crate composes a bundle by
 * registering each `plugins` entry directly onto a shared Polyfill.
 */
function registerBundle(
  polyfill: Polyfill,
  bundle: { plugins: readonly unknown[] },
): void {
  // `plugins` is `WasiPlugin[]` — the type is elided here so we can
  // register in one loop without threading the plugin type all the way
  // through this file's public surface (which is intentionally
  // polyfill-implementation-agnostic).
  for (const plugin of bundle.plugins) {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    polyfill.registerPlugin(plugin as any)
  }
}

/**
 * Build a Polyfill wired with the plugins the composed component
 * needs. `'dev'` uses an allow-all policy (fine for MVP demos where
 * the guest doesn't actually exercise WASI); `'safe'` denies by
 * default and the caller registers what it needs.
 */
export function buildDefaultPolyfill(mode: 'dev' | 'safe'): Polyfill {
  const policy: Policy | undefined =
    mode === 'dev' ? new AllowAllPolicy() : undefined
  const polyfill = createPolyfill(policy ? { policy } : undefined)
  registerBundle(polyfill, createRandomPlugin())
  registerBundle(polyfill, createClocksPlugin())
  registerBundle(polyfill, createIoPlugin())
  registerBundle(polyfill, createCliPlugin())
  registerBundle(polyfill, createFilesystemPlugin())
  return polyfill
}

/**
 * Build a fresh WASI import bundle for one wasm consumer (outer or
 * one nested). Each call yields a NEW polyfill instance — that's
 * the isolation boundary: resource tables (open FDs, stream handles)
 * are per-polyfill, so nested consumers don't see outer state and
 * don't collide with each other.
 *
 * `interfaces` — the exact list to request. For the outer, pass
 * `DEFAULT_WASI_INTERFACES`; for a nested, pass only what that
 * nested actually imports (defense in depth).
 *
 * `polyfillOrMode` — either a pre-built Polyfill (full control), or
 * `'dev'`/`'safe'` to build a default one on the fly. Defaults to
 * `'dev'`.
 */
export async function buildFreshWasi(
  interfaces: readonly string[],
  polyfillOrMode: Polyfill | 'dev' | 'safe' = 'dev',
): Promise<Record<string, Record<string, unknown>>> {
  if (interfaces.length === 0) return {}
  const p =
    typeof polyfillOrMode === 'string'
      ? buildDefaultPolyfill(polyfillOrMode)
      : polyfillOrMode
  const { imports: raw } = await p.forInterfaces([...interfaces])
  const bare: Record<string, Record<string, unknown>> = {}
  for (const [key, value] of Object.entries(
    raw as Record<string, Record<string, unknown>>,
  )) {
    bare[key.replace(/@[\d.]+$/, '')] = camelCaseMembers(value)
  }
  return bare
}

/**
 * Convert an interface's members from kebab-case (`get-environment`)
 * to camelCase (`getEnvironment`), preserving PascalCase entries
 * (resource class exports like `Descriptor`) unchanged.
 *
 * wit-js-bindgen (and, formerly, jco) destructure with camelCase
 * names; wasi-plugins emits kebab-case per the WIT source-of-truth.
 * Applied unconditionally in this shared helper.
 */
export function camelCaseMembers(iface: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(iface)) {
    // PascalCase entries (class exports) are already in the right
    // shape — resource type names like `Descriptor` / `InputStream`
    // stay unchanged.
    if (/^[A-Z]/.test(key)) {
      out[key] = value
      continue
    }
    const camel = key.replace(/-([a-z0-9])/g, (_, ch: string) => ch.toUpperCase())
    out[camel] = value
  }
  return out
}
