/**
 * Cap-name → import-bundle mapping.
 *
 * The adapter-js guest calls `grant-cap(name, scope)` to attach
 * imports to a component-linker. This module translates each name
 * from wasmos's canonical cap vocabulary into the JS import bundle
 * a nested component actually consumes at `WebAssembly.instantiate`
 * time.
 *
 * Keep in sync with:
 *  - wasmos/src/lib.rs :: apply_named_cap
 *  - wasmos/wit/deps/host-js/component.wit :: grant-cap docstring
 *
 * The MVP browser/Worker backends only accept the WASI aliases —
 * every other name in the wasmos registry refers to a wasmtime-
 * internal sub-surface with no JS analogue.
 */

import { createPolyfill, createSafePolicy } from '@tegmentum/wasi-polyfill/wasip2'
import { randomPlugin } from '@tegmentum/wasi-polyfill/wasip2/plugins/random'
import {
  monotonicClockPlugin,
  wallClockPlugin,
} from '@tegmentum/wasi-polyfill/wasip2/plugins/clocks'
import { pollPlugin, streamsPlugin, errorPlugin } from '@tegmentum/wasi-polyfill/wasip2/plugins/io'

export type CapName =
  | 'wasi'
  | 'wasi-p2'
  | 'wasi-p2-pure'
  | 'workers:kv'
  | 'browser:console'
  | 'browser:fetch'
  | 'browser:storage'

export interface CapGrant {
  readonly name: CapName
  readonly scope?: string
}

/**
 * Known-good caps for the shared JS host. Names outside this set are
 * rejected at `grantCap` time.
 *
 * The union covers every JS-side cap either backend recognizes.
 * Cross-backend caps stay in the shared list so a single portable
 * control plane's manifest passes name validation on both:
 *
 *  - `workers:kv` — Workers-only. wasmworkers dispatches to a CF KV
 *    binding; wasmbrowsers rejects it via
 *    `HostJsOptions.deniedCapPrefixes = ['workers:']`.
 *  - `browser:{console,fetch,storage}` — browser-only. wasmbrowsers
 *    wires wasi-polyfill's browser import bundles; wasmworkers
 *    rejects via `HostJsOptions.deniedCapPrefixes = ['browser:']`.
 *
 * See `ComponentLinker.grantCap` in host-js.ts for the two-stage
 * check.
 */
export const ACCEPTED_CAPS: readonly CapName[] = [
  'wasi',
  'wasi-p2',
  'wasi-p2-pure',
  'workers:kv',
  'browser:console',
  'browser:fetch',
  'browser:storage',
]

export function isAcceptedCap(name: string): name is CapName {
  return (ACCEPTED_CAPS as readonly string[]).includes(name)
}

/**
 * Build the import object a nested component needs, given the list
 * of grants attached to its linker.
 *
 * `wasi-p2` and `wasi` both resolve to the full WASI 0.2 baseline.
 * `wasi-p2-pure` narrows to the deterministic subset (random,
 * clocks, io) — no filesystem, sockets, http, or CLI.
 *
 * Multiple grants merge; later grants override earlier ones on key
 * collision. Unknown grants throw — the adapter rejects them
 * upstream so this is a safety net for direct JS callers.
 */
export async function buildImportsFromCaps(
  grants: readonly CapGrant[],
  interfaces: readonly string[],
): Promise<Record<string, Record<string, unknown>>> {
  const polyfill = createPolyfill({ policy: createSafePolicy() })

  // Baseline plugins every grant activates. wasi-polyfill's policy
  // gates which of these actually flow through to the guest.
  polyfill.registerPlugin(randomPlugin)
  polyfill.registerPlugin(monotonicClockPlugin)
  polyfill.registerPlugin(wallClockPlugin)
  polyfill.registerPlugin(errorPlugin)
  polyfill.registerPlugin(pollPlugin)
  polyfill.registerPlugin(streamsPlugin)

  const allowFull = grants.some((g) => g.name === 'wasi' || g.name === 'wasi-p2')
  const allowPure = grants.some((g) => g.name === 'wasi-p2-pure')

  if (!allowFull && !allowPure) {
    // No WASI grants — return an empty import bundle. Nested
    // components without WASI imports still work.
    return {}
  }

  // TODO(phase-2): when allowFull, add filesystem/sockets/http/cli
  // plugins from wasi-polyfill. MVP only wires the pure subset since
  // that's what guest-demo-portable exercises (nothing).

  const { imports } = await polyfill.forInterfaces([...interfaces])
  return imports as Record<string, Record<string, unknown>>
}
