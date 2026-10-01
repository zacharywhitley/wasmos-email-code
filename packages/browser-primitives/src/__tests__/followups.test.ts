/**
 * Phase 4.1 + 4.2 — xterm.js stdio backend and IndexedDB opfs backend.
 *
 * xterm backend uses a fake Terminal-shaped stub.
 * IndexedDB backend is skipped unless `indexedDB` is on globalThis
 * (jsdom + happy-dom provide it; plain Node does not).
 */

import { describe, it, expect, vi } from 'vitest'

import {
  createXtermStdioBackend,
  createOpfsIdbBackend,
} from '../index.js'

describe('createXtermStdioBackend', () => {
  it('writes stdout and stderr to the terminal via writeStdoutRaw/writeStderrRaw', () => {
    const written: Uint8Array[] = []
    const onDataCbs: Array<(d: string) => void> = []
    const fakeTerm = {
      write: (data: string | Uint8Array) => {
        written.push(data instanceof Uint8Array ? data : new TextEncoder().encode(data))
      },
      onData: (cb: (data: string) => void) => {
        onDataCbs.push(cb)
        return { dispose: () => {} }
      },
    }

    const stdio = createXtermStdioBackend(fakeTerm)
    expect(stdio.writeStdoutRaw).toBeDefined()
    expect(stdio.writeStderrRaw).toBeDefined()
    expect(stdio.readStdin).toBeDefined()

    stdio.writeStdoutRaw!(new TextEncoder().encode('hello'))
    stdio.writeStderrRaw!(new TextEncoder().encode('world'))

    expect(written).toHaveLength(2)
    expect(new TextDecoder().decode(written[0])).toBe('hello')
    expect(new TextDecoder().decode(written[1])).toBe('world')
  })

  it('readStdin dequeues bytes delivered via the onData callback', () => {
    let onDataCb: ((d: string) => void) | null = null
    const fakeTerm = {
      write: vi.fn(),
      onData: (cb: (data: string) => void) => {
        onDataCb = cb
        return { dispose: () => {} }
      },
    }
    const stdio = createXtermStdioBackend(fakeTerm)

    // Nothing queued → empty.
    expect(stdio.readStdin!(16).length).toBe(0)

    onDataCb!('abc')
    onDataCb!('de')

    const got1 = stdio.readStdin!(2)
    expect(new TextDecoder().decode(got1)).toBe('ab')

    const got2 = stdio.readStdin!(99)
    expect(new TextDecoder().decode(got2)).toBe('cde')

    // Drained.
    expect(stdio.readStdin!(10).length).toBe(0)
  })
})

const hasIdb = typeof (globalThis as { indexedDB?: unknown }).indexedDB !== 'undefined'

describe.skipIf(!hasIdb)('createOpfsIdbBackend', () => {
  it('round-trips writes through IndexedDB', async () => {
    const dbName = `test-wasmos-idb-${Math.random().toString(36).slice(2)}`
    const backend = createOpfsIdbBackend({ preopens: ['/models'], dbName })

    expect(backend.listPreopens()).toEqual(['/models'])

    const file = await backend.open(0, 'weights.bin', true)
    await file.write(0n, new Uint8Array([1, 2, 3, 4]))
    const stat = await file.stat()
    expect(stat.size).toBe(4n)
    await file.close()

    // Fresh handle sees persisted bytes.
    const file2 = await backend.open(0, 'weights.bin', false)
    const got = await file2.read(0n, 10n)
    expect(Array.from(got)).toEqual([1, 2, 3, 4])
    await file2.close()
  })

  it('rejects open-for-read on a missing file', async () => {
    const dbName = `test-wasmos-idb-${Math.random().toString(36).slice(2)}`
    const backend = createOpfsIdbBackend({ preopens: ['/models'], dbName })
    await expect(backend.open(0, 'absent.bin', false)).rejects.toThrow('not found')
  })

  it('rejects an out-of-range preopen index', async () => {
    const dbName = `test-wasmos-idb-${Math.random().toString(36).slice(2)}`
    const backend = createOpfsIdbBackend({ preopens: ['/models'], dbName })
    await expect(backend.open(5, 'any.bin', true)).rejects.toThrow('out of range')
  })
})
