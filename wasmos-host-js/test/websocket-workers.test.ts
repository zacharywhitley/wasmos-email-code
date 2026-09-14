/**
 * Tests for the Cloudflare Workers transport for
 * `wasmos:host/websocket`.
 *
 * Shape-only coverage using a fake WebSocket — mirrors the pattern
 * in `websocket-jspi.test.ts`, since the Workers transport is a thin
 * wrapper over the JSPI transport. The Workers-specific value-adds
 * covered here:
 *
 *   1. `enableWebsocketForJspiWorkers` returns a full
 *      `makeHostJsImports`-shaped bundle with a Suspending-friendly
 *      async `open`.
 *   2. `onOutgoingSubrequest` fires exactly once per successful open,
 *      AFTER URL parsing + `rejectOpen` guard admits the URL.
 *   3. Hook that throws maps to `invalid-argument`.
 *   4. `enableWebsocketForDurableObject` stashes the DO `state` on
 *      the bundle under the `DO_STATE_SLOT` symbol, non-enumerably.
 *   5. `makeWorkersWebsocketOpen` bare accessor returns the same
 *      hooked open.
 *
 * A live Miniflare / wrangler-dev suite would exercise the real
 * workerd JSPI stack switch end-to-end, but Miniflare's JSPI support
 * currently requires the same V8 flag surface workerd exposes and
 * pulling wrangler + Miniflare into devDeps is heavier than shape
 * tests warrant here — see README §"wasmos:host/websocket" for the
 * manual `wrangler dev` recipe.
 */

import { describe, expect, test } from 'vitest'
import {
  DO_STATE_SLOT,
  enableWebsocketForDurableObject,
  enableWebsocketForJspiWorkers,
  makeWorkersWebsocketOpen,
  type DurableObjectStateLike,
} from '../src/websocket-workers.js'

// -----------------------------------------------------------------------------
// Fake WebSocket — same shape as the JSPI suite's fake, duplicated
// so this suite doesn't cross-depend.
// -----------------------------------------------------------------------------

class FakeWebSocket {
  binaryType = ''
  readyState = 0
  sent: Array<string | Uint8Array | ArrayBuffer> = []
  closed: { code?: number; reason?: string } | null = null
  private listeners = new Map<string, Array<(ev: unknown) => void>>()

  constructor(public url: string, public protocols?: string | readonly string[]) {
    setTimeout(() => this.dispatch('open', {}), 0)
  }
  send(data: string | Uint8Array | ArrayBuffer): void {
    this.sent.push(data)
  }
  close(code?: number, reason?: string): void {
    this.closed = { code, reason }
    setTimeout(
      () => this.dispatch('close', { code: code ?? 1000, reason: reason ?? '' }),
      0,
    )
  }
  addEventListener(type: string, listener: (ev: unknown) => void): void {
    let arr = this.listeners.get(type)
    if (!arr) {
      arr = []
      this.listeners.set(type, arr)
    }
    arr.push(listener)
  }
  removeEventListener(type: string, listener: (ev: unknown) => void): void {
    const arr = this.listeners.get(type)
    if (!arr) return
    const i = arr.indexOf(listener)
    if (i >= 0) arr.splice(i, 1)
  }
  private dispatch(type: string, ev: unknown): void {
    const arr = this.listeners.get(type)
    if (!arr) return
    for (const l of arr.slice()) l(ev)
  }
}

function makeCtor(): {
  ctor: unknown
  latest: () => FakeWebSocket | undefined
  all: () => FakeWebSocket[]
} {
  const created: FakeWebSocket[] = []
  const ctor = function (
    this: unknown,
    url: string,
    protocols?: string | readonly string[],
  ) {
    const ws = new FakeWebSocket(url, protocols)
    created.push(ws)
    return ws
  }
  return {
    ctor,
    latest: () => created[created.length - 1],
    all: () => created,
  }
}

// -----------------------------------------------------------------------------
// Shape tests
// -----------------------------------------------------------------------------

describe('enableWebsocketForJspiWorkers (shape)', () => {
  test('returns a full makeHostJsImports-shaped bundle', () => {
    const { ctor } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = enableWebsocketForJspiWorkers({ WebSocket: ctor as any })
    expect(bundle['host:js/component']).toBeDefined()
    expect(bundle['host:js/engine']).toBeDefined()
    expect(bundle['wasmos:host/websocket']).toBeDefined()
    const ws = bundle['wasmos:host/websocket'] as { open?: unknown }
    expect(typeof ws.open).toBe('function')
  })

  test('open resolves to a Suspending-friendly connection', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = enableWebsocketForJspiWorkers({ WebSocket: ctor as any })
    const ws = bundle['wasmos:host/websocket'] as {
      open: (url: string) => Promise<{
        send: (f: unknown) => Promise<void>
        recv: () => Promise<unknown>
        close: (code?: number, reason?: string) => Promise<void>
      }>
    }
    const conn = await ws.open('wss://example.test/x')
    expect(typeof conn.send).toBe('function')
    expect(typeof conn.recv).toBe('function')
    expect(typeof conn.close).toBe('function')
    expect(latest()!.url).toBe('wss://example.test/x')
  })
})

describe('onOutgoingSubrequest', () => {
  test('fires exactly once per successful open', async () => {
    const { ctor } = makeCtor()
    const seen: string[] = []
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      onOutgoingSubrequest: (u) => seen.push(u),
    })
    await open('wss://example.test/a')
    await open('wss://example.test/b')
    expect(seen).toEqual(['wss://example.test/a', 'wss://example.test/b'])
  })

  test('does not fire when rejectOpen refuses the URL', async () => {
    const { ctor } = makeCtor()
    const seen: string[] = []
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      onOutgoingSubrequest: (u) => seen.push(u),
      rejectOpen: (u) => (u.startsWith('wss://blocked/') ? 'nope' : null),
    })
    await expect(open('wss://blocked/x')).rejects.toThrow(
      /invalid-argument|nope/,
    )
    expect(seen).toEqual([])
  })

  test('does not fire when URL parsing fails', async () => {
    const { ctor } = makeCtor()
    const seen: string[] = []
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      onOutgoingSubrequest: (u) => seen.push(u),
    })
    await expect(open('::::not a url::::')).rejects.toThrow()
    expect(seen).toEqual([])
  })

  test('does not fire on non-ws scheme', async () => {
    const { ctor } = makeCtor()
    const seen: string[] = []
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      onOutgoingSubrequest: (u) => seen.push(u),
    })
    await expect(open('http://example.test/x')).rejects.toThrow(/ws:|wss:/i)
    expect(seen).toEqual([])
  })

  test('throwing from the hook maps to invalid-argument', async () => {
    const { ctor, all } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
      onOutgoingSubrequest: () => {
        throw new Error('budget exhausted')
      },
    })
    await expect(open('wss://example.test/x')).rejects.toThrow(
      /invalid-argument.*budget exhausted/,
    )
    // No WebSocket should have been constructed — the hook fires
    // BEFORE construction.
    expect(all().length).toBe(0)
  })
})

describe('enableWebsocketForDurableObject', () => {
  test('stashes the DO state under DO_STATE_SLOT non-enumerably', () => {
    const { ctor } = makeCtor()
    const state: DurableObjectStateLike = {
      acceptWebSocket: () => {
        /* v1 unused */
      },
    }
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = enableWebsocketForDurableObject(state, {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
    })
    const ws = bundle['wasmos:host/websocket'] as Record<
      string | symbol,
      unknown
    >
    expect(ws[DO_STATE_SLOT]).toBe(state)
    // Non-enumerable — should not appear in Object.keys or spread.
    expect(Object.keys(ws)).not.toContain(DO_STATE_SLOT.toString())
    const spread = { ...ws }
    expect((spread as Record<symbol, unknown>)[DO_STATE_SLOT]).toBeUndefined()
  })

  test('same open shape as the plain Workers variant', async () => {
    const { ctor, latest } = makeCtor()
    const state: DurableObjectStateLike = {}
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const bundle = enableWebsocketForDurableObject(state, {
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      WebSocket: ctor as any,
    })
    const ws = bundle['wasmos:host/websocket'] as {
      open: (url: string) => Promise<{ send: (f: unknown) => Promise<void> }>
    }
    const conn = await ws.open('wss://example.test/do')
    expect(typeof conn.send).toBe('function')
    expect(latest()!.url).toBe('wss://example.test/do')
  })
})

describe('makeWorkersWebsocketOpen', () => {
  test('returns a bare async function when no hook is set', async () => {
    const { ctor, latest } = makeCtor()
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const open = makeWorkersWebsocketOpen({ WebSocket: ctor as any })
    const conn = await open('wss://example.test/x')
    expect(typeof conn.send).toBe('function')
    expect(latest()!.url).toBe('wss://example.test/x')
  })
})
