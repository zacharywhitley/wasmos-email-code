/**
 * wasmcm wire spec for wasi:random/random.
 *
 *   get-random-bytes:  func(len: u64) -> list<u8>
 *   get-random-u64:    func() -> u64
 */

import type { WasmcmInterfaceSpec } from '../adapter.js'

const u64Arg = (v: unknown): bigint => {
  if (typeof v === 'bigint') return v
  if (typeof v === 'number') return BigInt(v)
  const inner = v && typeof v === 'object' && 'val' in v
    ? (v as { val: bigint | number }).val
    : v
  if (typeof inner === 'bigint') return inner
  return BigInt(Number(inner) || 0)
}

export const RANDOM_SPEC: WasmcmInterfaceSpec = {
  names: ['get-random-bytes', 'get-random-u64'],
  codecs: [
    {
      decode: (args) => [Number(u64Arg(args[0]))],
      encode: (bytes) => {
        const u8 = bytes instanceof Uint8Array
          ? bytes
          : new Uint8Array((bytes as number[]) ?? [])
        return [
          {
            tag: 'list',
            items: Array.from(u8, (b) => ({ tag: 'u8' as const, val: b })),
          },
        ]
      },
    },
    {
      decode: () => [],
      encode: (n) => [{ tag: 'u64', val: u64Arg(n) }],
    },
  ],
}
