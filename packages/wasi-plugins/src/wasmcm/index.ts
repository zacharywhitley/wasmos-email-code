/**
 * `@wasmos/wasi-plugins/wasmcm` — wasmcm wire-protocol surface.
 *
 * Companion to the canonical `getImports()` plugin API: adapts
 * plugin instances into `wasmcm_register_host_provider`-shaped
 * registrations.  Consumers that drive the wasmcm-runtime-guest
 * via `WasmosBrowserInvoker` (cognition/web, future wasmos hosts)
 * get a drop-in list of `{interfaceName, numFuncs, makeRouter}`
 * tuples that resolve wasi:* imports with the same real
 * implementations the runtime-guest-bridge consumes.
 *
 * # Current migration scope
 *
 * The CLI interfaces + clocks + random are migrated here.  Each
 * builds one plugin instance per host and binds it to the wasmcm
 * wire NAMES tables; the resulting registration is version-aliased
 * so a single plugin backs both @0.2.3 and @0.2.12 names (the
 * wasmcm dispatch key includes the full interface name including
 * version).
 *
 * io/streams, io/poll, io/error, filesystem, http stay in their
 * cognition-side locations for now — the stream resource-handle
 * table needs to be shared across cli/stdio ↔ io/streams, which
 * is a coupled migration best handled as a next slice.
 */

export type {
  WasmcmFuncCodec,
  WasmcmInterfaceSpec,
  WasmcmRegistration,
  WasmcmRouter,
} from './adapter.js'
export { createWasmcmRegistrations, makeWasmcmRouter } from './adapter.js'

export {
  STDIN_SPEC,
  STDOUT_SPEC,
  STDERR_SPEC,
  EXIT_SPEC,
  ENVIRONMENT_SPEC_2_SLOT,
  TERMINAL_MARKER_SPEC,
  TERMINAL_STDIO_SPEC,
} from './interfaces/cli.js'

export {
  MONOTONIC_CLOCK_SPEC_2_SLOT,
  MONOTONIC_CLOCK_SPEC_3_SLOT,
  WALL_CLOCK_SPEC,
} from './interfaces/clocks.js'

export { RANDOM_SPEC } from './interfaces/random.js'

import {
  defaultExitImplementation,
  virtualEnvironmentImplementation,
} from '../plugins/cli/index.js'
import { createWasmcmRegistrations, type WasmcmRegistration } from './adapter.js'
import {
  EXIT_SPEC,
  ENVIRONMENT_SPEC_2_SLOT,
  TERMINAL_MARKER_SPEC,
  TERMINAL_STDIO_SPEC,
} from './interfaces/cli.js'
import {
  MONOTONIC_CLOCK_SPEC_2_SLOT,
  MONOTONIC_CLOCK_SPEC_3_SLOT,
  WALL_CLOCK_SPEC,
} from './interfaces/clocks.js'
import { RANDOM_SPEC } from './interfaces/random.js'

export interface WasmcmWasiOptions {
  /**
   * Which WIT @0.2.x versions to serve.  Each listed version gets
   * its own registration entry pointing at the same plugin
   * instance; wasmcm dispatches by the fully-versioned name, so
   * `['0.2.3', '0.2.12']` lets a single pipeline host both older
   * and newer composed artifacts.
   *
   * Default: both common versions.
   */
  versions?: readonly string[]
  /**
   * Optional overrides.  When a composed artifact declares a
   * different slot count for an interface than our default (e.g.
   * `wasi:cli/environment` with the LTO-stripped `initial-cwd`
   * dropped vs. the full 3-slot variant), set the matching key to
   * change the spec used for that interface.
   */
  environmentSlots?: 2
  monotonicClockSlots?: 2 | 3
  /** Environment variables + args to expose through wasi:cli/environment. */
  env?: Record<string, string>
  args?: string[]
  /** Called when a component invokes `wasi:cli/exit`.  Throws by default. */
  onExit?: (status: { ok: boolean; code: number }) => void
}

/**
 * Build the full set of wasmcm registrations for the migrated WASI
 * interfaces.  Returns an array shaped as cognition's
 * `WasmosBrowserInvoker` `buildImportRouters()` expects.
 *
 * Not included (follow-up): wasi:cli/stdin + stdout + stderr (need
 * shared stream registry with wasi:io/streams), wasi:io/*,
 * wasi:filesystem/*, wasi:http/*.  Each will be a focused slice.
 */
export function createWasmcmWasiRegistrations(
  opts: WasmcmWasiOptions = {},
): WasmcmRegistration[] {
  const versions = opts.versions ?? ['0.2.3', '0.2.12']

  const registrations: WasmcmRegistration[] = []

  const push = (
    iface: string,
    spec: Parameters<typeof createWasmcmRegistrations>[0]['spec'],
    plugin: Parameters<typeof createWasmcmRegistrations>[0]['plugin'],
  ): void => {
    registrations.push(
      ...createWasmcmRegistrations({
        plugin,
        spec,
        interfaceNames: versions.map((v) => `${iface}@${v}`),
      }),
    )
  }

  // wasi:cli/exit
  const exitInstance = defaultExitImplementation.create({
    options: opts.onExit ? { onExit: opts.onExit } : {},
  })
  push('wasi:cli/exit', EXIT_SPEC, exitInstance)

  // wasi:cli/environment
  const envInstance = virtualEnvironmentImplementation.create({
    options: {
      env: opts.env ?? {},
      args: opts.args ?? [],
    },
  })
  push('wasi:cli/environment', ENVIRONMENT_SPEC_2_SLOT, envInstance)

  // wasi:cli/terminal-* — resource-marker interfaces with no funcs
  // + three accessor interfaces that always return option-none.
  const noTerminal: import('../core/types.js').PluginInstance = {
    getImports: () => ({ 'get-terminal': () => null }),
    destroy: () => {},
  }
  for (const base of [
    'wasi:cli/terminal-input',
    'wasi:cli/terminal-output',
  ]) {
    push(base, TERMINAL_MARKER_SPEC, { getImports: () => ({}), destroy: () => {} })
  }
  for (const base of [
    'wasi:cli/terminal-stdin',
    'wasi:cli/terminal-stdout',
    'wasi:cli/terminal-stderr',
  ]) {
    // Rename the exported fn so the spec's `get-terminal` key matches.
    const inst: import('../core/types.js').PluginInstance = {
      getImports: () => ({ 'get-terminal': () => null }),
      destroy: () => {},
    }
    void noTerminal
    push(base, TERMINAL_STDIO_SPEC, inst)
  }

  // wasi:clocks/monotonic-clock + wall-clock
  const monoInstance: import('../core/types.js').PluginInstance = {
    getImports: () => ({
      now: () => BigInt(Math.floor(performance.now() * 1_000_000)),
      resolution: () => 1_000_000n,  // 1 ms, honestly reports performance.now resolution
      'subscribe-instant': () => 0 >>> 0,  // bogus pollable; real impl needs io/poll
    }),
    destroy: () => {},
  }
  const wallInstance: import('../core/types.js').PluginInstance = {
    getImports: () => ({
      now: () => {
        const ms = Date.now()
        return {
          seconds: BigInt(Math.floor(ms / 1000)),
          nanoseconds: (ms % 1000) * 1_000_000,
        }
      },
      resolution: () => ({ seconds: 0n, nanoseconds: 1_000_000 }),
    }),
    destroy: () => {},
  }
  // Default to the 2-slot variant since the 3-slot subscribe-instant
  // would need io/poll pollable table coordination.  Callers whose
  // composed artifact declares 3 slots can pass
  // `monotonicClockSlots: 3` once io/poll lands here.
  const monoSpec =
    opts.monotonicClockSlots === 3
      ? MONOTONIC_CLOCK_SPEC_3_SLOT
      : MONOTONIC_CLOCK_SPEC_2_SLOT
  push('wasi:clocks/monotonic-clock', monoSpec, monoInstance)
  push('wasi:clocks/wall-clock', WALL_CLOCK_SPEC, wallInstance)

  // wasi:random/random — crypto.getRandomValues when available,
  // falls back to Math.random (not cryptographically strong, flagged
  // via the plugin's own policy layer in future).
  const getRandom =
    typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function'
      ? (len: number) => {
          const buf = new Uint8Array(len)
          crypto.getRandomValues(buf)
          return buf
        }
      : (len: number) => {
          const buf = new Uint8Array(len)
          for (let i = 0; i < len; i++) buf[i] = Math.floor(Math.random() * 256)
          return buf
        }
  const randomInstance: import('../core/types.js').PluginInstance = {
    getImports: () => ({
      'get-random-bytes': (len: number) => getRandom(Number(len)),
      'get-random-u64': () => {
        const bytes = getRandom(8)
        const dv = new DataView(bytes.buffer, bytes.byteOffset, 8)
        return dv.getBigUint64(0, true)
      },
    }),
    destroy: () => {},
  }
  push('wasi:random/random', RANDOM_SPEC, randomInstance)

  return registrations
}
