/**
 * `wasmos:native-env` — static environment + CLI args.
 *
 * Spec: wit/native-primitives/env.wit.
 * Node implementor hands back `process.env` + `process.argv` by
 * default; callers may pass scoped views at construction.
 */

import { encodeFrame } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

export interface EnvOptions {
  /** Env map.  Defaults to `process.env` (string values only). */
  env?: Record<string, string>
  /** CLI args.  Defaults to `process.argv.slice(2)`. */
  args?: string[]
}

const INTERFACE_NAME = 'wasmos:native/env@0.1.0'

export function createEnvRegistration(opts: EnvOptions = {}): WasmcmRegistration {
  const envSource: Record<string, string> =
    opts.env ??
    (Object.fromEntries(
      Object.entries(process.env).filter(
        ([, v]) => typeof v === 'string',
      ) as [string, string][],
    ) as Record<string, string>)
  const envPairs = Object.entries(envSource)
  const args = opts.args ?? process.argv.slice(2)
  const router: WasmcmRouter = (funcIdx: number): Uint8Array => {
    switch (funcIdx) {
      case 0:  // get-env
        return encodeFrame([
          {
            tag: 'list',
            items: envPairs.map(([k, v]) => ({
              tag: 'tuple',
              items: [
                { tag: 'string', val: k },
                { tag: 'string', val: v },
              ],
            })),
          },
        ])
      case 1:  // get-args
        return encodeFrame([
          {
            tag: 'list',
            items: args.map((a) => ({ tag: 'string', val: a })),
          },
        ])
      default:
        throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (2 slots)`)
    }
  }
  return {
    interfaceName: INTERFACE_NAME,
    numFuncs: 2,
    makeRouter: () => router,
  }
}
