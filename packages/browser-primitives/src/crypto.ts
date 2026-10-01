/**
 * `wasmos:browser-crypto` — RNG primitive.
 *
 * Spec: wit/browser-primitives/crypto.wit.
 *
 * WIT:
 *   random-bytes: func(len: u64) -> list<u8>
 */

import { decodeFrame, encodeFrame } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

const INTERFACE_NAME = 'wasmos:browser/crypto@0.1.0'

/**
 * crypto.getRandomValues caps each call at 65536 bytes.  Loop
 * for larger requests.  The WIT does not expose this cap.
 */
function getRandomBytes(len: number): Uint8Array {
  const out = new Uint8Array(len)
  for (let offset = 0; offset < len; offset += 65536) {
    const chunk = Math.min(65536, len - offset)
    crypto.getRandomValues(out.subarray(offset, offset + chunk))
  }
  return out
}

function extractU64(arg: unknown): bigint {
  if (typeof arg === 'bigint') return arg
  if (typeof arg === 'number') return BigInt(arg)
  if (arg && typeof arg === 'object' && 'val' in arg) {
    const v = (arg as { val: bigint | number }).val
    return typeof v === 'bigint' ? v : BigInt(v)
  }
  return 0n
}

export function createCryptoRegistration(): WasmcmRegistration {
  const router: WasmcmRouter = (funcIdx: number, argsFrame: Uint8Array): Uint8Array => {
    if (funcIdx !== 0) {
      throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (1 slot)`)
    }
    const args = decodeFrame(argsFrame)
    const len = Number(extractU64(args[0]))
    const bytes = getRandomBytes(len)
    return encodeFrame([
      {
        tag: 'list',
        items: Array.from(bytes, (b) => ({ tag: 'u8' as const, val: b })),
      },
    ])
  }
  return {
    interfaceName: INTERFACE_NAME,
    numFuncs: 1,
    makeRouter: () => router,
  }
}
