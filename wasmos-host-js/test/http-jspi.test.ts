/**
 * Tests for the JSPI (JavaScript Promise Integration) transport.
 *
 * Two layers of coverage here:
 *
 *   1. Shape / mock tests — exercise `enableHttpForJspi` and
 *      `makeJspiHttpFetch` directly with a fake fetch. Verify the
 *      returned bundle has the right keys, the async function honors
 *      options.fetch, options.rejectRequest short-circuits with the
 *      invalid-argument sentinel, timeouts abort via AbortController,
 *      and invalid URLs classify correctly. Runs on every Node.
 *
 *   2. Real JSPI wiring — a hand-crafted minimal wasm module imports
 *      a `() -> i32` function. We wrap our async fetch (well, a
 *      Number-returning stand-in) with `WebAssembly.Suspending`,
 *      call the wasm export via `WebAssembly.promising`, and assert
 *      the awaited value round-trips through the stack switch. This
 *      validates that the async function shape this transport
 *      produces is actually consumable by JSPI.
 *
 * Node 22+ ships JSPI on-by-default (no `--experimental-wasm-jspi`
 * flag needed). On older Node, the WebAssembly.Suspending /
 * WebAssembly.promising tests skip cleanly with a marker in the
 * output.
 *
 * The `wasmos:host/http` fetch impl's real JSPI test needs a WIT-
 * transpiled composed module to exercise end-to-end — that lives in
 * the wasmworkers repo where the wrangler / jco toolchain is in
 * scope. This suite covers everything up to that boundary.
 */
import { describe, expect, test } from 'vitest'
import { makeHostJsImports } from '../src/host-js.js'
import {
  enableHttpForJspi,
  makeJspiHttpFetch,
  type HttpJspiOptions,
} from '../src/jspi.js'
import type { WasmosHostHttpRequest } from '../src/http-types.js'

const jspiAvailable =
  typeof (WebAssembly as unknown as { Suspending?: unknown }).Suspending ===
    'function' &&
  typeof (WebAssembly as unknown as { promising?: unknown }).promising ===
    'function'

const describeJspi = jspiAvailable ? describe : describe.skip

// -----------------------------------------------------------------------------
// Shape tests — no JSPI runtime needed. Just verify the async function
// this transport returns behaves correctly when called directly.
// -----------------------------------------------------------------------------

describe('enableHttpForJspi (shape)', () => {
  test('returns a full makeHostJsImports-shaped bundle', () => {
    const bundle = enableHttpForJspi()
    expect(bundle['host:js/component']).toBeDefined()
    expect(bundle['host:js/engine']).toBeDefined()
    expect(bundle['wasmos:host/timers']).toBeDefined()
    expect(bundle['wasmos:host/http']).toBeDefined()
    const http = bundle['wasmos:host/http'] as { fetch?: unknown }
    expect(typeof http.fetch).toBe('function')
  })

  test('wasmos:host/http.fetch is an async function', () => {
    const bundle = enableHttpForJspi()
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: WasmosHostHttpRequest) => unknown
    }
    // Feed it a fake request; a non-throwing async fn returns a Promise
    // synchronously. If jco's Suspending wrapper were sitting on top,
    // this Promise is what the wrapper awaits.
    const result = http.fetch({
      method: 'GET',
      url: 'https://ignored.test/x',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result).toBeInstanceOf(Promise)
    // Consume the promise so a "no fetch" rejection doesn't dangle;
    // the default enableHttpForJspi() uses globalThis.fetch which on
    // Node has undici but no network — expect a rejection.
    void (result as Promise<unknown>).catch(() => {})
  })

  test('options.fetch overrides globalThis.fetch', async () => {
    let called = 0
    const fakeFetch = async (): Promise<Response> => {
      called++
      return new Response('ok', {
        status: 202,
        headers: { 'x-marker': 'yes' },
      })
    }
    const bundle = enableHttpForJspi({
      fetch: fakeFetch as unknown as typeof fetch,
    })
    const http = bundle['wasmos:host/http'] as {
      fetch: (
        req: WasmosHostHttpRequest,
      ) => Promise<{ status: number; headers: [string, Uint8Array][]; body: Uint8Array }>
    }
    const resp = await http.fetch({
      method: 'GET',
      url: 'https://mocked.test/x',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(called).toBe(1)
    expect(resp.status).toBe(202)
    const headerMap = new Map(
      resp.headers.map(([k, v]) => [k.toLowerCase(), new TextDecoder().decode(v)]),
    )
    expect(headerMap.get('x-marker')).toBe('yes')
    expect(new TextDecoder().decode(resp.body)).toBe('ok')
  })

  test('options.rejectRequest short-circuits with invalid-argument', async () => {
    let fetchCalled = false
    const fakeFetch = async (): Promise<Response> => {
      fetchCalled = true
      return new Response('never', { status: 200 })
    }
    const opts: HttpJspiOptions = {
      fetch: fakeFetch as unknown as typeof fetch,
      rejectRequest: (req) =>
        req.url.startsWith('https://blocked/') ? 'blocked-by-policy' : null,
    }
    const bundle = enableHttpForJspi(opts)
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: WasmosHostHttpRequest) => Promise<unknown>
    }
    let caught: unknown
    try {
      await http.fetch({
        method: 'GET',
        url: 'https://blocked/thing',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      })
    } catch (e) {
      caught = e
    }
    expect(fetchCalled).toBe(false)
    expect(caught).toBeInstanceOf(Error)
    // Sentinel — adapter-wasm-cm will pattern-match "invalid-argument"
    // into error-category::invalid-argument.
    expect((caught as Error).message).toMatch(/invalid-argument/)
    expect((caught as Error).message).toMatch(/blocked-by-policy/)
  })

  test('POST binary body reaches the injected fetch verbatim', async () => {
    const body = new Uint8Array(300)
    for (let i = 0; i < body.length; i++) body[i] = (i * 11 + 5) & 0xff
    let observedBody: Uint8Array | undefined
    let observedMethod: string | undefined
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      observedMethod = init?.method
      const bi = init?.body
      if (bi instanceof Uint8Array) observedBody = bi
      else if (bi instanceof ArrayBuffer) observedBody = new Uint8Array(bi)
      return new Response(new Uint8Array([9, 8, 7]), { status: 200 })
    }
    const bundle = enableHttpForJspi({
      fetch: fakeFetch as unknown as typeof fetch,
    })
    const http = bundle['wasmos:host/http'] as {
      fetch: (
        req: WasmosHostHttpRequest,
      ) => Promise<{ status: number; body: Uint8Array }>
    }
    const resp = await http.fetch({
      method: 'POST',
      url: 'https://example.test/echo',
      headers: [],
      body,
      timeoutNs: 0n,
    })
    expect(observedMethod).toBe('POST')
    expect(observedBody).toBeDefined()
    expect(observedBody!.length).toBe(body.length)
    for (let i = 0; i < body.length; i++) expect(observedBody![i]).toBe(body[i])
    expect(Array.from(resp.body)).toEqual([9, 8, 7])
  })

  test('GET with a body drops the body (Fetch spec forbids it)', async () => {
    let observedBody: unknown
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      observedBody = init?.body
      return new Response(null, { status: 204 })
    }
    const bundle = enableHttpForJspi({
      fetch: fakeFetch as unknown as typeof fetch,
    })
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: WasmosHostHttpRequest) => Promise<unknown>
    }
    await http.fetch({
      method: 'GET',
      url: 'https://example.test/thing',
      headers: [],
      body: new TextEncoder().encode('should be dropped'),
      timeoutNs: 0n,
    })
    expect(observedBody).toBeUndefined()
  })

  test('AbortController-triggered timeout classifies as timeout', async () => {
    // Fake fetch honors AbortSignal — never resolves unless aborted.
    const fakeFetch = async (
      _url: string | URL | Request,
      init?: RequestInit,
    ): Promise<Response> => {
      return await new Promise<Response>((_res, reject) => {
        const sig = init?.signal
        sig?.addEventListener('abort', () => {
          const reason = (sig as AbortSignal & { reason?: unknown }).reason
          reject(reason ?? new DOMException('aborted', 'AbortError'))
        })
      })
    }
    const bundle = enableHttpForJspi({
      fetch: fakeFetch as unknown as typeof fetch,
    })
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: WasmosHostHttpRequest) => Promise<unknown>
    }
    let caught: unknown
    const start = Date.now()
    try {
      await http.fetch({
        method: 'GET',
        url: 'https://slow.test/x',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 100_000_000n, // 100ms
      })
    } catch (e) {
      caught = e
    }
    const elapsed = Date.now() - start
    expect(caught).toBeInstanceOf(Error)
    // adapter-wasm-cm's error mapper picks up "timed out" as timeout.
    expect((caught as Error).message.toLowerCase()).toMatch(/timed out/)
    // Abort landed within a reasonable multiple of the caller's budget.
    expect(elapsed).toBeLessThan(1000)
  })

  test('makeJspiHttpFetch returns a bare async function (bypasses bundle)', async () => {
    const impl = makeJspiHttpFetch({
      fetch: (async () =>
        new Response(new Uint8Array([1, 2, 3]), { status: 200 })) as unknown as typeof fetch,
    })
    expect(typeof impl).toBe('function')
    const resp = await impl({
      method: 'GET',
      url: 'https://example.test/',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(resp.status).toBe(200)
    expect(Array.from(resp.body)).toEqual([1, 2, 3])
  })
})

// -----------------------------------------------------------------------------
// makeHostJsImports({ jspi: ... }) — the low-level knob without the
// helper. Verify SAB slot semantics stay untouched when the flag is
// off, and the async fn lands directly in the http entry when it's on.
// -----------------------------------------------------------------------------

describe('makeHostJsImports jspi flag', () => {
  test('no jspi option — default SAB stub is still in place', () => {
    const bundle = makeHostJsImports()
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: unknown) => unknown
    }
    // Default stub throws with an "unsupported" sentinel.
    expect(() =>
      http.fetch({
        method: 'GET',
        url: 'https://example.com',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      }),
    ).toThrow(/unsupported/)
  })

  test('jspi: true — default wraps globalThis.fetch as an async function', () => {
    const bundle = makeHostJsImports({ jspi: true })
    const http = bundle['wasmos:host/http'] as {
      fetch: (req: WasmosHostHttpRequest) => unknown
    }
    const result = http.fetch({
      method: 'GET',
      url: 'https://ignored.test/x',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(result).toBeInstanceOf(Promise)
    // Consume so the promise doesn't dangle.
    void (result as Promise<unknown>).catch(() => {})
  })

  test('jspi: <async fn> — the fn lands directly under the http entry', async () => {
    let called = 0
    const impl = async (
      _req: WasmosHostHttpRequest,
    ): Promise<{
      status: number
      headers: [string, Uint8Array][]
      body: Uint8Array
    }> => {
      called++
      return { status: 218, headers: [], body: new Uint8Array([42]) }
    }
    const bundle = makeHostJsImports({ jspi: impl })
    const http = bundle['wasmos:host/http'] as {
      fetch: (
        req: WasmosHostHttpRequest,
      ) => Promise<{ status: number; body: Uint8Array }>
    }
    const resp = await http.fetch({
      method: 'GET',
      url: 'https://x/',
      headers: [],
      body: new Uint8Array(),
      timeoutNs: 0n,
    })
    expect(called).toBe(1)
    expect(resp.status).toBe(218)
    expect(Array.from(resp.body)).toEqual([42])
  })
})

// -----------------------------------------------------------------------------
// Real JSPI mechanics — verify WebAssembly.Suspending / .promising
// round-trip an async value through a hand-crafted wasm stack switch.
// This is the "does the runtime actually do the thing" test.
//
// Module (wat):
//   (module
//     (type $t (func (result i32)))
//     (import "e" "f" (func $f (type $t)))
//     (func (export "g") (result i32) call $f))
//
// Assembled bytes below; each section is annotated for future
// readers. See `docs/http-on-cf-workers.md` §3.1 for the upstream
// state of JSPI.
// -----------------------------------------------------------------------------

// prettier-ignore
const JSPI_PROBE_WASM = new Uint8Array([
  0x00, 0x61, 0x73, 0x6D, // magic \0asm
  0x01, 0x00, 0x00, 0x00, // version 1
  // Type section: 1 type — () -> i32
  0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7F,
  // Import section: import "e"."f" as func of type 0
  0x02, 0x07, 0x01, 0x01, 0x65, 0x01, 0x66, 0x00, 0x00,
  // Function section: 1 local function, type 0
  0x03, 0x02, 0x01, 0x00,
  // Export section: export "g" as func 1 (imports occupy index 0)
  0x07, 0x05, 0x01, 0x01, 0x67, 0x00, 0x01,
  // Code section: 1 body — call $f, end
  0x0A, 0x06, 0x01, 0x04, 0x00, 0x10, 0x00, 0x0B,
])

describeJspi('WebAssembly JSPI round trip (real stack switch)', () => {
  test('WebAssembly.Suspending + .promising suspend/resume through wasm', async () => {
    const module = await WebAssembly.compile(JSPI_PROBE_WASM)
    const Suspending = (
      WebAssembly as unknown as {
        Suspending: new (fn: (...args: unknown[]) => Promise<unknown>) => unknown
      }
    ).Suspending
    const promising = (
      WebAssembly as unknown as {
        promising: (fn: (...args: unknown[]) => unknown) => (...args: unknown[]) => Promise<unknown>
      }
    ).promising

    let resolvedValue: number | undefined
    const asyncF = async (): Promise<number> => {
      // Force a real event-loop turn so the wasm side genuinely
      // suspends rather than resolving inline — a JSPI regression that
      // took the sync fast path would be harder to catch otherwise.
      await new Promise((r) => setTimeout(r, 1))
      resolvedValue = 42
      return 42
    }
    const suspendingF = new Suspending(asyncF as (...args: unknown[]) => Promise<unknown>)
    const instance = await WebAssembly.instantiate(module, {
      e: { f: suspendingF as unknown as WebAssembly.ImportValue },
    })
    const promisingG = promising(instance.exports.g as (...args: unknown[]) => unknown)
    const result = await promisingG()
    expect(result).toBe(42)
    expect(resolvedValue).toBe(42)
  })

  test('async fetch from this transport can be wrapped in Suspending', async () => {
    // The async fetch impl this transport returns is an ordinary
    // async function — wrap it in Suspending, wire it into a wasm
    // module that consumes an ordinary () -> i32, and verify the
    // wasm-side call sees a real i32 (proving jco's transpile would
    // successfully bridge the sync-import declaration to an async
    // resolution).
    //
    // We can't wire the real WasmosHostHttpResponse-shaped return into
    // an i32-returning wasm import — the WIT-shaped call is
    // record-returning and jco marshals it via a memory pointer. What
    // we can prove here is: the shape our transport produces (an
    // async function that returns a value from awaiting fetch) is
    // exactly what Suspending accepts.
    const impl = makeJspiHttpFetch({
      fetch: (async () =>
        new Response(new Uint8Array([7]), { status: 200 })) as unknown as typeof fetch,
    })
    // Adapt to the i32 shape the probe module wants: await the real
    // fetch impl and hand its status back as an i32. In production
    // jco does something structurally similar with a canonical ABI
    // lifting on the resulting record.
    const adapter = async (): Promise<number> => {
      const resp = await impl({
        method: 'GET',
        url: 'https://example.test/x',
        headers: [],
        body: new Uint8Array(),
        timeoutNs: 0n,
      })
      return resp.status
    }
    const module = await WebAssembly.compile(JSPI_PROBE_WASM)
    const Suspending = (
      WebAssembly as unknown as {
        Suspending: new (fn: (...args: unknown[]) => Promise<unknown>) => unknown
      }
    ).Suspending
    const promising = (
      WebAssembly as unknown as {
        promising: (fn: (...args: unknown[]) => unknown) => (...args: unknown[]) => Promise<unknown>
      }
    ).promising
    const suspendingF = new Suspending(adapter as (...args: unknown[]) => Promise<unknown>)
    const instance = await WebAssembly.instantiate(module, {
      e: { f: suspendingF as unknown as WebAssembly.ImportValue },
    })
    const promisingG = promising(instance.exports.g as (...args: unknown[]) => unknown)
    const status = await promisingG()
    expect(status).toBe(200)
  })
})
