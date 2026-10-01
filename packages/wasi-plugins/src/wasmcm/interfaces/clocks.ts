/**
 * wasmcm wire specs for the wasi:clocks family (monotonic + wall).
 *
 * `wasi:clocks/monotonic-clock`:
 *   now:         func() -> u64
 *   resolution:  func() -> u64
 *   subscribe-instant:  func(when: u64) -> own<pollable>
 *   subscribe-duration: func(when: u64) -> own<pollable>
 *
 * `wasi:clocks/wall-clock`:
 *   now:        func() -> record { seconds: u64, nanoseconds: u32 }
 *   resolution: func() -> record { seconds: u64, nanoseconds: u32 }
 *
 * Composed artifacts commonly LTO-strip the pollable-based arms
 * when they're unused.  Build a spec with only the slots the
 * composed .wasm declares.
 */

import type { WasmcmInterfaceSpec } from '../adapter.js'

const bigintArg = (v: unknown): bigint => {
  if (typeof v === 'bigint') return v
  if (typeof v === 'number') return BigInt(v)
  return BigInt(Number(v) || 0)
}

/* wasi:clocks/monotonic-clock — 3 slots as typically imported
   (now, resolution, subscribe-instant).  Augment if the composed
   artifact exposes subscribe-duration too. */
export const MONOTONIC_CLOCK_SPEC_3_SLOT: WasmcmInterfaceSpec = {
  names: ['now', 'resolution', 'subscribe-instant'],
  codecs: [
    { decode: () => [], encode: (ns) => [{ tag: 'u64', val: bigintArg(ns) }] },
    { decode: () => [], encode: (ns) => [{ tag: 'u64', val: bigintArg(ns) }] },
    {
      decode: (args) => [bigintArg(args[0] && 'val' in args[0] ? args[0].val : args[0])],
      encode: (handle) => [{ tag: 'own', handle: Number(handle) >>> 0 }],
    },
  ],
}

/* 2-slot variant (now + resolution) for composed artifacts that LTO
   out subscribe-instant. */
export const MONOTONIC_CLOCK_SPEC_2_SLOT: WasmcmInterfaceSpec = {
  names: ['now', 'resolution'],
  codecs: [
    { decode: () => [], encode: (ns) => [{ tag: 'u64', val: bigintArg(ns) }] },
    { decode: () => [], encode: (ns) => [{ tag: 'u64', val: bigintArg(ns) }] },
  ],
}

/* wasi:clocks/wall-clock — 2 slots (now, resolution).  Returns a
   datetime record. */
export const WALL_CLOCK_SPEC: WasmcmInterfaceSpec = {
  names: ['now', 'resolution'],
  codecs: [
    {
      decode: () => [],
      encode: (dt) => {
        const d = (dt as { seconds: bigint | number; nanoseconds: number } | undefined) ?? {
          seconds: 0n,
          nanoseconds: 0,
        }
        return [
          {
            tag: 'record',
            fields: [
              { name: 'seconds', value: { tag: 'u64', val: bigintArg(d.seconds) } },
              { name: 'nanoseconds', value: { tag: 'u32', val: Number(d.nanoseconds) >>> 0 } },
            ],
          },
        ]
      },
    },
    {
      decode: () => [],
      encode: (dt) => {
        const d = (dt as { seconds: bigint | number; nanoseconds: number } | undefined) ?? {
          seconds: 0n,
          nanoseconds: 0,
        }
        return [
          {
            tag: 'record',
            fields: [
              { name: 'seconds', value: { tag: 'u64', val: bigintArg(d.seconds) } },
              { name: 'nanoseconds', value: { tag: 'u32', val: Number(d.nanoseconds) >>> 0 } },
            ],
          },
        ]
      },
    },
  ],
}
