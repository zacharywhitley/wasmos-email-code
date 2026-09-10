/**
 * Integration test: wire the reusable `makeFetchAsyncTaggedWireRouter`
 * factory into a real wasmos-browser scaffold boot and verify the
 * pipeline works end-to-end with a cargo-built guest.
 *
 * The router body decodes the incoming request-head frame, invokes
 * fetchAsyncSend, tracks handles, and services all six `funcIdx`
 * paths. This test focuses on the send-open + resource-drop flow the
 * current guest fixture exercises; the head/error/inbound/outbound
 * paths are covered by the router's own unit tests in
 * `test/runtime-guest-router-fetch.test.ts`.
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import {
  makeFetchAsyncTaggedWireRouter,
} from '../src/runtime-guest-router-fetch.js'
import { emptyFrame } from '../src/tagged-wire-codec.js'

const LOADER_PATH = resolve(
  process.cwd(),
  '..',
  'wit-js-bindgen',
  'examples',
  'wasmos-browser',
  'src',
  'wasmcm-runtime-guest-loader.mjs',
)
const RUNTIME_GUEST_PATH = resolve(
  process.cwd(),
  '..',
  'wit-js-bindgen',
  'examples',
  'wasmos-browser',
  'runtime-guest',
  'wasmcm_runtime_guest.wasm',
)
const GUEST_FIXTURE = resolve(
  process.cwd(),
  'test/fixtures/guest_demo_fetch_async.component.wasm',
)

const SUITE_ENABLED =
  existsSync(LOADER_PATH) &&
  existsSync(RUNTIME_GUEST_PATH) &&
  existsSync(GUEST_FIXTURE)

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

describe.skipIf(!SUITE_ENABLED)('fetch-async guest × factory router × fetchAsyncSend', () => {
  test('probe returns 42 and the reusable router observes the expected URL', async () => {
    let seenUrl: string | undefined
    globalThis.fetch = (async (url: string) => {
      seenUrl = url
      return new Response(new Uint8Array([]), { status: 204 })
    }) as typeof fetch

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)

    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )
    // Empirically-discovered layout in this tree-shaken fixture:
    // resource-methods (alphabetical) → free-funcs → resource-drop.
    const router = makeFetchAsyncTaggedWireRouter({
      funcIdxMap: {
        0: '[method]in-flight.head',
        1: 'send-open',
        2: '[resource-drop]in-flight',
      },
    })
    boot.driver.registerRouter(providerHandle, router)

    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(
      componentHandle,
      [
        {
          interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
          providerHandle,
        },
      ],
    )
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'probe',
      emptyFrame(),
    )
    const dv = new DataView(resultFrame.buffer, resultFrame.byteOffset, resultFrame.byteLength)
    expect(dv.getUint32(4, true)).toBe(1) // count
    expect(dv.getUint32(8, true)).toBe(6) // TAG_U32
    expect(dv.getUint32(12, true)).toBe(42) // sentinel

    await router.awaitAll()
    expect(seenUrl).toBe('https://example.test/probe')
  })
})

describe('fetch-async-runtime-guest-wired preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[fetch-async-runtime-guest-wired] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
