/**
 * `wasmos:native-crypto` — RNG primitive.
 *
 * Spec: wit/native-primitives/crypto.wit.
 * Node implementor uses `crypto.randomBytes` (node:crypto).
 */

import { randomBytes as nodeRandomBytes } from 'node:crypto'
import { decodeFrame, encodeFrame } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

const INTERFACE_NAME = 'wasmos:native/crypto@0.1.0'

function getRandomBytes(len: number): Uint8Array {
  // node's randomBytes returns a Buffer; views that aliased the
  // same ArrayBuffer are fine.
  return new Uint8Array(nodeRandomBytes(len).buffer)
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
