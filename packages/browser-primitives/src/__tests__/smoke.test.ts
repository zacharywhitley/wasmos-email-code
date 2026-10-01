/**
 * Byte-frame round-trip smoke tests for every wasmos:browser-*
 * registration.  Drives each router with manually-encoded argument
 * frames and verifies the result decodes to the expected shape.
 *
 * No wasm, no DOM — pure JS test of the WIT-wire ↔ host-impl
 * contract.  Browser-platform APIs (console, OPFS, fetch, crypto,
 * performance.now, Date.now) are either real (if available in the
 * vitest Node env) or stubbed per-test.
 */

import { describe, it, expect, vi } from 'vitest'
import { encodeFrame, decodeFrame } from '@wasmos/codec'
import type { ComponentValue } from '@wasmos/codec'

import {
  createEnvRegistration,
  createConsoleRegistration,
  createClockRegistration,
  createCryptoRegistration,
  createOpfsRegistration,
  createOpfsMemoryBackend,
  createBrowserPrimitivesRegistrations,
} from '../index.js'

async function callRouter(
  reg: ReturnType<typeof createEnvRegistration>,
  funcIdx: number,
  args: ComponentValue[],
): Promise<ComponentValue[]> {
  const router = reg.makeRouter()
  const result = await router(funcIdx, encodeFrame(args))
  return decodeFrame(result)
}

describe('wasmos:browser-env', () => {
  it('get-env returns the configured pairs', async () => {
    const reg = createEnvRegistration({ env: { FOO: 'bar', HOME: '/tmp' } })
    const out = await callRouter(reg, 0, [])  // get-env
    expect(out).toHaveLength(1)
    expect(out[0].tag).toBe('list')
    const items = (out[0] as { items: ComponentValue[] }).items
    expect(items).toHaveLength(2)
  })

  it('get-args returns the configured arguments', async () => {
    const reg = createEnvRegistration({ args: ['prog', 'arg1', 'arg2'] })
    const out = await callRouter(reg, 1, [])
    const items = (out[0] as { items: ComponentValue[] }).items
    expect(items).toHaveLength(3)
    expect((items[0] as { val: string }).val).toBe('prog')
  })

  it('throws on invalid funcIdx', async () => {
    const reg = createEnvRegistration()
    await expect(callRouter(reg, 99, [])).rejects.toThrow('out of range')
  })
})

describe('wasmos:browser-console', () => {
  it('write-stdout routes line-level to onStdoutLine', async () => {
    const lines: string[] = []
    const reg = createConsoleRegistration({ onStdoutLine: (l) => lines.push(l) })
    await callRouter(reg, 0, [{
      tag: 'list',
      items: Array.from('hello\n', (c) => ({ tag: 'u8', val: c.charCodeAt(0) })),
    }])
    expect(lines).toEqual(['hello'])
  })

  it('write-stderr routes to onStderrLine', async () => {
    const lines: string[] = []
    const reg = createConsoleRegistration({ onStderrLine: (l) => lines.push(l) })
    await callRouter(reg, 1, [{
      tag: 'list',
      items: Array.from('err\n', (c) => ({ tag: 'u8', val: c.charCodeAt(0) })),
    }])
    expect(lines).toEqual(['err'])
  })

  it('read-stdin default returns EOF', async () => {
    const reg = createConsoleRegistration()
    const out = await callRouter(reg, 2, [{ tag: 'u64', val: 100n }])
    expect((out[0] as { items: ComponentValue[] }).items).toHaveLength(0)
  })
})

describe('wasmos:browser-clock', () => {
  it('wall-now-ns is close to Date.now * 1_000_000', async () => {
    const reg = createClockRegistration()
    const before = BigInt(Date.now()) * 1_000_000n
    const out = await callRouter(reg, 0, [])  // wall-now-ns
    const got = (out[0] as { val: bigint }).val
    const after = BigInt(Date.now()) * 1_000_000n
    expect(got >= before && got <= after + 1_000_000_000n).toBe(true)
  })

  it('monotonic-now-ns is monotonically non-decreasing', async () => {
    const reg = createClockRegistration()
    const a = (await callRouter(reg, 1, []))[0] as { val: bigint }
    const b = (await callRouter(reg, 1, []))[0] as { val: bigint }
    expect(b.val >= a.val).toBe(true)
  })

  it('monotonic-resolution-ns reports 1ms', async () => {
    const reg = createClockRegistration()
    const out = await callRouter(reg, 2, [])
    expect((out[0] as { val: bigint }).val).toBe(1_000_000n)
  })
})

describe('wasmos:browser-crypto', () => {
  it('random-bytes returns the requested length', async () => {
    const reg = createCryptoRegistration()
    const out = await callRouter(reg, 0, [{ tag: 'u64', val: 16n }])
    const items = (out[0] as { items: ComponentValue[] }).items
    expect(items).toHaveLength(16)
  })

  it('random-bytes returns different bytes on repeat', async () => {
    const reg = createCryptoRegistration()
    const a = await callRouter(reg, 0, [{ tag: 'u64', val: 32n }])
    const b = await callRouter(reg, 0, [{ tag: 'u64', val: 32n }])
    const bytesA = (a[0] as { items: Array<{ val: number }> }).items.map((it) => it.val)
    const bytesB = (b[0] as { items: Array<{ val: number }> }).items.map((it) => it.val)
    // Chance of coincidence over 32 bytes is 2^-256; test is deterministic.
    expect(bytesA).not.toEqual(bytesB)
  })
})

describe('wasmos:browser-opfs (in-memory backend)', () => {
  it('list-preopens returns the configured labels', async () => {
    const backend = createOpfsMemoryBackend({
      preopens: [
        { label: '/models', files: {} },
        { label: '/inputs', files: {} },
      ],
    })
    const reg = createOpfsRegistration({ backend })
    const out = await callRouter(reg, 2, [])  // list-preopens
    const items = (out[0] as { items: Array<{ val: string }> }).items
    expect(items.map((it) => it.val)).toEqual(['/models', '/inputs'])
  })

  it('open + read roundtrips a stored file', async () => {
    const backend = createOpfsMemoryBackend({
      preopens: [
        { label: '/data', files: { 'hello.txt': new TextEncoder().encode('hi!') } },
      ],
    })
    const reg = createOpfsRegistration({ backend })
    const router = reg.makeRouter()

    // open(0, "hello.txt", write=false)
    const openOut = decodeFrame(await router(0, encodeFrame([
      { tag: 'u32', val: 0 },
      { tag: 'string', val: 'hello.txt' },
      { tag: 'bool', val: false },
    ])))
    const openResult = openOut[0] as { ok: boolean; payload: { tag: 'own'; handle: number } }
    expect(openResult.ok).toBe(true)
    const handle = openResult.payload.handle

    // read(handle, offset=0, max=10)
    const readOut = decodeFrame(await router(3, encodeFrame([
      { tag: 'own', handle },
      { tag: 'u64', val: 0n },
      { tag: 'u64', val: 10n },
    ])))
    const readResult = readOut[0] as {
      ok: boolean
      payload: { items: Array<{ val: number }> }
    }
    expect(readResult.ok).toBe(true)
    const bytes = readResult.payload.items.map((it) => it.val)
    expect(new TextDecoder().decode(new Uint8Array(bytes))).toBe('hi!')
  })

  it('open on missing file returns not-found', async () => {
    const backend = createOpfsMemoryBackend({ preopens: [{ label: '/x', files: {} }] })
    const reg = createOpfsRegistration({ backend })
    const router = reg.makeRouter()
    const out = decodeFrame(await router(0, encodeFrame([
      { tag: 'u32', val: 0 },
      { tag: 'string', val: 'missing.txt' },
      { tag: 'bool', val: false },
    ])))
    const result = out[0] as {
      ok: boolean
      payload: { tag: 'variant'; caseName: string }
    }
    expect(result.ok).toBe(false)
    expect(result.payload.caseName).toBe('not-found')
  })
})

describe('createBrowserPrimitivesRegistrations', () => {
  it('returns one registration per interface', () => {
    const regs = createBrowserPrimitivesRegistrations({ includeFetch: true })
    const names = regs.map((r) => r.interfaceName)
    expect(names).toEqual([
      'wasmos:browser/env@0.1.0',
      'wasmos:browser/console@0.1.0',
      'wasmos:browser/clock@0.1.0',
      'wasmos:browser/crypto@0.1.0',
      'wasmos:browser/opfs@0.1.0',
      'wasmos:browser/fetch@0.1.0',
    ])
  })

  it('skips fetch when includeFetch is false', () => {
    const regs = createBrowserPrimitivesRegistrations({ includeFetch: false })
    expect(regs.map((r) => r.interfaceName)).not.toContain('wasmos:browser/fetch@0.1.0')
  })
})
