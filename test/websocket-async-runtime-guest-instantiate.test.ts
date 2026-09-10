/**
 * Sibling of `test/fetch-async-runtime-guest-instantiate.test.ts` for
 * `browser:websocket-async@0.3.0`. Loads
 * `guest_demo_websocket_async.component.wasm` via the wasmos-browser
 * runtime-guest scaffold, registers a stub router that returns
 * `result::ok(own<connection>=1)` from `connect`, and asserts
 * `probe()` returns 42 (the ok-arm sentinel).
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, test } from 'vitest'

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
  existsSync(LOADER_PATH) &&
  existsSync(RUNTIME_GUEST_PATH) &&
  existsSync(GUEST_FIXTURE)

describe.skipIf(!SUITE_ENABLED)('websocket-async guest × wasmos-browser runtime-guest', () => {
  test('callExport("probe") returns 42 through the tagged-wire pipeline', async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))

    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)
    // 6 imports: connect + 4 connection methods + resource-drop.
    const providerHandle = boot.driver.registerHostProvider(
      'browser:websocket-async/websocket-async@0.3.0',
      6,
    )

    // Wire tags from wasm-cm-value-codec/src/codec.rs.
    const TAG_RESULT = 18
    const TAG_OWN = 21

    // Encode result::ok(own<connection>=handle) as a single-value frame.
    // Frame:  [u32 total_bytes | u32 count=1 | value]
    // Value:  [u32 TAG_RESULT | u8 is_ok=1 | u8 has_payload=1 | value]
    // Ok payload: [u32 TAG_OWN | u32 handle]
    const encodeConnectOkFrame = (handle: number): Uint8Array => {
      // Payload = 4 (TAG_OWN) + 4 (handle) = 8 bytes
      // Value  = 4 (TAG_RESULT) + 1 (is_ok) + 1 (has_payload) + 8 = 14 bytes
      // Frame  = 4 (total) + 4 (count) + 14 = 22 bytes
      const buf = new Uint8Array(22)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, 22, true)
      dv.setUint32(4, 1, true)
      dv.setUint32(8, TAG_RESULT, true)
      buf[12] = 1 // is_ok
      buf[13] = 1 // has_payload
      dv.setUint32(14, TAG_OWN, true)
      dv.setUint32(18, handle >>> 0, true)
      return buf
    }
    const encodeEmptyFrame = (): Uint8Array => {
      const buf = new Uint8Array(8)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, 8, true)
      dv.setUint32(4, 0, true)
      return buf
    }

    let sawConnect = false
    // Table: 0=connect, 1..4=connection methods, 5=resource-drop.
    boot.driver.registerRouter(providerHandle, (funcIdx: number, _args: Uint8Array) => {
      switch (funcIdx) {
        case 0: // connect
          sawConnect = true
          return encodeConnectOkFrame(1)
        case 5: // [resource-drop]connection
          return encodeEmptyFrame()
        default:
          throw new Error(`router: unexpected funcIdx ${funcIdx}`)
      }
    })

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

    const emptyArgs = encodeEmptyFrame()
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'probe',
      emptyArgs,
    )
    expect(resultFrame).toBeInstanceOf(Uint8Array)
    const dv = new DataView(
      resultFrame.buffer,
      resultFrame.byteOffset,
      resultFrame.byteLength,
    )
    expect(dv.getUint32(4, true)).toBe(1) // count
    expect(dv.getUint32(8, true)).toBe(6) // TAG_U32
    expect(dv.getUint32(12, true)).toBe(42) // ok-arm sentinel
    expect(sawConnect).toBe(true)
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
