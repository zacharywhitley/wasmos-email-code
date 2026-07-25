/**
 * wasmos:host/http — synchronous HTTP client (Layer 1, stub in this MVP).
 *
 * Layer-1 primitive per ADR-0004. adapter-wasm-cm's Layer-2 wasm
 * `HttpGuest` will consume this binding to marshal
 * `wasi:http/outgoing-handler`-shaped calls once we ship a real
 * sync-fetch impl. Until then the impl is an unsupported stub —
 * the wasm→JS boundary is sync but `fetch()` is async everywhere,
 * so a real answer needs a SharedArrayBuffer + worker-proxy pipeline
 * (see the `makeHttpImports` comment in host-js.ts).
 *
 * These tests verify the current stub contract:
 *   - the impl is exposed under the WIT-shaped binding name (`fetch`);
 *   - calling `fetch` throws with a message that contains a sentinel
 *     phrase adapter-wasm-cm pattern-matches into
 *     `error-category::unsupported`;
 *   - the top-level `makeHostJsImports()` mounts it under the
 *     WIT-derived key `wasmos:host/http`.
 *
 * When the real sync-fetch impl lands (worker + SAB + Atomics.wait),
 * these tests become the "unsupported here specifically" cases and
 * new tests exercise the happy path.
 */
import { describe, expect, test } from 'vitest'
import { makeHostJsImports, makeHttpImports } from '../src/host-js.js'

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
})
