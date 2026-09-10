/**
 * Integration: wire `makeWebsocketAsyncTaggedWireRouter` into a real
 * wasmos-browser scaffold boot and call the cargo-built
 * guest-demo-websocket-async's `probe()` export end-to-end.
 *
 * The router body decodes the connect args, kicks off
 * websocketConnect (backed by a stubbed globalThis.WebSocket), and
 * returns result::ok(own<connection>) with a real handle-table entry.
 * The guest's probe drops the connection immediately and returns 42;
 * the isolated unit tests in
 * `test/runtime-guest-router-websocket.test.ts` cover the close /
 * close-info / stream stub / resource-drop paths.
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { makeWebsocketAsyncTaggedWireRouter } from '../src/runtime-guest-router-websocket.js'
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
  'test/fixtures/guest_demo_websocket_async.component.wasm',
)

const SUITE_ENABLED =
  existsSync(LOADER_PATH) && existsSync(RUNTIME_GUEST_PATH) && existsSync(GUEST_FIXTURE)

// Stub WebSocket that auto-opens on construction.
const OPEN = 1
const CLOSED = 3
class StubWS {
  static OPEN = OPEN
  static CLOSED = CLOSED
  readyState = 0
  binaryType: 'blob' | 'arraybuffer' = 'blob'
  protocol = ''
  onopen: (() => void) | null = null
  onmessage: ((ev: { data: unknown }) => void) | null = null
  onerror: ((ev: unknown) => void) | null = null
  onclose: ((ev: { code: number; reason: string }) => void) | null = null
  constructor() {
    queueMicrotask(() => {
      this.readyState = OPEN
      if (this.onopen) this.onopen()
    })
  }
  send(): void {}
  close(): void {
    this.readyState = CLOSED
  }
}

const realWs = (globalThis as { WebSocket?: unknown }).WebSocket
afterEach(() => {
  ;(globalThis as { WebSocket?: unknown }).WebSocket = realWs
})

describe.skipIf(!SUITE_ENABLED)('websocket-async guest × factory router', () => {
  test('probe returns 42 through the wired router', async () => {
    ;(globalThis as { WebSocket?: unknown }).WebSocket = StubWS

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)

    const providerHandle = boot.driver.registerHostProvider(
      'browser:websocket-async/websocket-async@0.3.0',
      6,
    )
    // Tree-shaken import order for guest_demo_websocket_async — just
    // connect + resource-drop are actually imported by probe().
    const router = makeWebsocketAsyncTaggedWireRouter({
      funcIdxMap: {
        0: 'connect',
        1: '[resource-drop]connection',
      },
    })
    boot.driver.registerRouter(providerHandle, router)

    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(
      componentHandle,
      [
        {
          interfaceName: 'browser:websocket-async/websocket-async@0.3.0',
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
    expect(dv.getUint32(12, true)).toBe(42) // ok-arm sentinel

    await router.awaitAll()
  })
})

describe('websocket-async-runtime-guest-instantiate preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[websocket-async-runtime-guest-instantiate] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
