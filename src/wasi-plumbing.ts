/**
 * Shared WASI plumbing for both loader flavors (browser + workerd).
 *
 * Prior art: both loaders duplicated the same wasi-polyfill wiring —
 * the same 10-entry baseline interface list, the same 13-plugin
 * default polyfill, the same `forInterfaces` → strip-version → bare
 * import-bundle helper. This module consolidates all of that so the
 * loaders only have to differ where they actually need to
 * (browser fetches core modules; worker imports them via wrangler).
 *
 * ## camelCase note
 *
 * We call `camelCaseMembers` unconditionally on every returned
 * interface. wasmbrowsers did this; wasmworkers did not — the
 * asymmetry was latent since our demo only hits WASI transitively
 * through Rust's std, which never destructures these members. jco
 * always emits camelCase destructures, so applying the rewrite
 * everywhere is the correct default; passing kebab-case through
 * would break the moment a guest actually called a `get-environment`
 * or `write-via-stream`.
 */

import {
  createPolyfill,
  createDevPolyfill,
  type Polyfill,
} from '@tegmentum/wasi-polyfill/wasip2'
import { randomPlugin } from '@tegmentum/wasi-polyfill/wasip2/plugins/random'
import {
  monotonicClockPlugin,
  wallClockPlugin,
} from '@tegmentum/wasi-polyfill/wasip2/plugins/clocks'
import {
  pollPlugin,
  streamsPlugin,
  errorPlugin,
} from '@tegmentum/wasi-polyfill/wasip2/plugins/io'
import {
  environmentPlugin,
  exitPlugin,
  stdinPlugin,
  stdoutPlugin,
  stderrPlugin,
} from '@tegmentum/wasi-polyfill/wasip2/plugins/cli'
import {
  filesystemTypesPlugin,
  filesystemPreopensPlugin,
} from '@tegmentum/wasi-polyfill/wasip2/plugins/filesystem'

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
 * Build a wasi-polyfill Polyfill wired with the plugins the composed
 * component needs. `'dev'` enables everything (fine for MVP demos
 * where the guest doesn't actually exercise WASI); `'safe'` denies
 * by default and the caller registers what it needs.
 */
export function buildDefaultPolyfill(mode: 'dev' | 'safe'): Polyfill {
  const polyfill = mode === 'dev' ? createDevPolyfill() : createPolyfill()
  polyfill.registerPlugin(randomPlugin)
  polyfill.registerPlugin(monotonicClockPlugin)
  polyfill.registerPlugin(wallClockPlugin)
  polyfill.registerPlugin(errorPlugin)
  polyfill.registerPlugin(pollPlugin)
  polyfill.registerPlugin(streamsPlugin)
  polyfill.registerPlugin(environmentPlugin)
  polyfill.registerPlugin(exitPlugin)
  polyfill.registerPlugin(stdinPlugin)
  polyfill.registerPlugin(stdoutPlugin)
  polyfill.registerPlugin(stderrPlugin)
  polyfill.registerPlugin(filesystemTypesPlugin)
  polyfill.registerPlugin(filesystemPreopensPlugin)
  return polyfill
}

/**
 * Build a fresh WASI import bundle for one wasm consumer (outer or
 * one nested). Each call yields a NEW wasi-polyfill instance — that's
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
  const { imports: raw } = await p.forInterfaces([...interfaces], {
    // jcoCompat rekeys the flat bindgen shape (`[method]descriptor.
    // read`) to jco's class shape (`Descriptor.prototype.read`).
    jcoCompat: true,
  })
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
 * jco's transpiled code destructures with camelCase names; wasi-
 * polyfill emits kebab-case per the WIT source-of-truth. Applied
 * unconditionally in this shared helper — see the file header for
 * why the workers path was previously (incorrectly) skipping it.
 */
export function camelCaseMembers(iface: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(iface)) {
    // PascalCase entries (class exports) are already in the right
    // shape — jco emits `Descriptor` / `InputStream` unchanged.
    if (/^[A-Z]/.test(key)) {
      out[key] = value
      continue
    }
    const camel = key.replace(/-([a-z0-9])/g, (_, ch: string) => ch.toUpperCase())
    out[camel] = value
  }
  return out
}
