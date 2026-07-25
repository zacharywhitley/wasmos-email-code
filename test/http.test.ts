/**
 * wasmos:host/http — synchronous HTTP client, default (stub) impl.
 *
 * Layer-1 primitive per ADR-0004. adapter-wasm-cm's Layer-2 wasm
 * `HttpGuest` consumes this binding. The DEFAULT impl throws an
 * "unsupported" error — every JS backend starts here, and each
 * backend opts into a real transport if one exists:
 *
 *   - Node worker: `enableHttpForNodeWorker()` from
 *     `@tegmentum/wasmos-host-js/node` — see `test/http-node.test.ts`
 *     for the e2e round trip.
 *   - Browsers (cross-origin isolated) and Cloudflare Workers: no
 *     transport today; stay on the stub.
 *
 * These tests cover the DEFAULT-stub contract:
 *   - the impl is exposed under the WIT-shaped binding name (`fetch`);
 *   - calling `fetch` throws with a message that contains a sentinel
 *     phrase adapter-wasm-cm pattern-matches into
 *     `error-category::unsupported`;
 *   - the top-level `makeHostJsImports()` mounts it under the
 *     WIT-derived key `wasmos:host/http`;
 *   - `setHttpFetchImpl` swaps the impl and resets on undefined.
 */
import { afterEach, describe, expect, test } from 'vitest'
import { makeHostJsImports, makeHttpImports, setHttpFetchImpl } from '../src/host-js.js'

const SENTINELS = [
  'SharedArrayBuffer',
  'unsupported',
  'fetch',
  'http',
  'cannot block',
]

describe('wasmos:host/http', () => {
  test('makeHttpImports exposes the WIT-shaped binding', () => {
    const h = makeHttpImports()
    expect(typeof h.fetch).toBe('function')
  })

  test('fetch throws with an unsupported-classifiable message', () => {
    const { fetch } = makeHttpImports() as {
      fetch: (req: unknown) => unknown
    }
    let caught: unknown
    try {
      fetch({
        method: 'GET',
        url: 'https://example.com',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      })
    } catch (e) {
      caught = e
    }
    expect(caught).toBeInstanceOf(Error)
    const msg = (caught as Error).message
    // At least one sentinel must be present — adapter-wasm-cm's
    // error mapper will lift any of these to
    // `error-category::unsupported`.
    const matched = SENTINELS.some((s) => msg.includes(s))
    expect(
      matched,
      `expected message to contain one of ${SENTINELS.join(', ')}; got ${JSON.stringify(msg)}`,
    ).toBe(true)
  })

  test('makeHostJsImports mounts http under the WIT-derived key', () => {
    const bundle = makeHostJsImports()
    expect(bundle['wasmos:host/http']).toBeDefined()
    const http = bundle['wasmos:host/http'] as { fetch?: unknown }
    expect(typeof http.fetch).toBe('function')
  })

  describe('setHttpFetchImpl', () => {
    afterEach(() => {
      // Reset to the default stub so other tests aren't affected.
      setHttpFetchImpl(undefined)
    })

    test('swaps the impl the makeHttpImports closure calls', () => {
      const stub = () => ({
        status: 200,
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array([1, 2, 3]),
      })
      setHttpFetchImpl(stub)
      const { fetch } = makeHttpImports() as {
        fetch: (req: unknown) => { status: number; body: Uint8Array }
      }
      const out = fetch({
        method: 'GET',
        url: 'https://example.com',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      })
      expect(out.status).toBe(200)
      expect(Array.from(out.body)).toEqual([1, 2, 3])
    })

    test('undefined resets to the default unsupported stub', () => {
      setHttpFetchImpl(() => ({
        status: 204,
        headers: [] as [string, Uint8Array][],
        body: new Uint8Array(),
      }))
      setHttpFetchImpl(undefined)
      const { fetch } = makeHttpImports() as {
        fetch: (req: unknown) => unknown
      }
      expect(() =>
        fetch({
          method: 'GET',
          url: 'https://example.com',
          headers: [],
          body: new Uint8Array(),
          timeoutNs: 0n,
        }),
      ).toThrow(/unsupported/)
    })
  })
})
