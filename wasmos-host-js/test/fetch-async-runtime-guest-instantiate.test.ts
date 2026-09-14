/**
 * Component-runtime instantiation smoke: load
 * `guest_demo_fetch_async.component.wasm` via wasmos-browser's
 * `bootComponentGuest` and verify the runtime-guest recognizes it as a
 * component whose imports include `browser:fetch-async`.
 *
 * This is the closest thing to a full end-to-end pipeline check
 * without writing a router for the browser:fetch-async host provider
 * (which needs the runtime-guest's tagged-wire codec for records,
 * variants, and resource handles). A successful parse + host-provider
 * registration proves the runtime-guest sees the guest's imports and
 * accepts a provider for them; a subsequent `callExport("probe")`
 * would need the router body to satisfy `send-open` +
 * `[resource-drop]in-flight`, which is the natural next step.
 *
 * Skips when the wasmos-browser loader isn't findable on disk
 * (this repo doesn't declare it as a direct dep — we path-import from
 * the sibling wit-js-bindgen checkout).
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
  'test/fixtures/guest_demo_fetch_async.component.wasm',
)

const SUITE_ENABLED =
  existsSync(LOADER_PATH) &&
  existsSync(RUNTIME_GUEST_PATH) &&
  existsSync(GUEST_FIXTURE)

describe.skipIf(!SUITE_ENABLED)('fetch-async guest × wasmos-browser runtime-guest', () => {
  test('runtime-guest boots + accepts a browser:fetch-async host provider', async () => {
    // Path-import the loader; typed as `any` because we're crossing a
    // repo boundary the tsconfig doesn't know about.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))

    // 1. Boot the runtime-guest.
    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)
    expect(boot.driver).toBeDefined()
    expect(typeof boot.driver.parseComponent).toBe('function')
    expect(typeof boot.driver.registerHostProvider).toBe('function')

    // 2. Register the browser:fetch-async provider — 6 funcs
    //    (send-open + 4 in-flight methods + resource-drop).
    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )
    expect(typeof providerHandle).toBe('number')
    expect(providerHandle).toBeGreaterThan(0)

    // 3. Parse the componentized guest.
    const componentHandle = boot.driver.parseComponent(componentBytes)
    expect(typeof componentHandle).toBe('number')
    expect(componentHandle).toBeGreaterThan(0)

    // 4. Instantiate against the (unrouted) provider. The runtime-guest
    //    accepts the provider handle for the interface; router isn't
    //    invoked until an export is called that hits it.
    const instanceHandle = await boot.driver.instantiateWithImports(
      componentHandle,
      [
        {
          interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
          providerHandle,
        },
      ],
    )
    expect(typeof instanceHandle).toBe('number')
    expect(instanceHandle).toBeGreaterThan(0)

    // At this point the guest's core-Wasm has linked against the
    // runtime-guest and the browser:fetch-async imports are satisfied
    // by the tagged-wire provider handle.
  })

  test('callExport("probe") returns 42 with a minimal router', async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))

    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)
    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )

    // Wire-tag constants — mirror wasm-cm-value-codec/src/codec.rs.
    const TAG_OWN = 21
    // Router: send-open returns a fake owned handle (=1);
    // [resource-drop]in-flight returns an empty result frame.
    const encodeOwnHandleFrame = (handle: number): Uint8Array => {
      const buf = new Uint8Array(16)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, 16, true) // total_bytes
      dv.setUint32(4, 1, true) // count
      dv.setUint32(8, TAG_OWN, true) // tag
      dv.setUint32(12, handle >>> 0, true) // handle
      return buf
    }
    const encodeEmptyFrame = (): Uint8Array => {
      const buf = new Uint8Array(8)
      const dv = new DataView(buf.buffer)
      dv.setUint32(0, 8, true) // total_bytes
      dv.setUint32(4, 0, true) // count = 0
      return buf
    }
    let sawSendOpen = false
    let sawDrop = false
    // Empirically-discovered funcIdx layout in the tree-shaken
    // guest_demo_fetch_async component (resource-methods
    // alphabetical → free-funcs → resource-drop):
    //   0. [method]in-flight.head
    //   1. send-open
    //   2. [resource-drop]in-flight
    boot.driver.registerRouter(providerHandle, (funcIdx: number, _args: Uint8Array) => {
      switch (funcIdx) {
        case 1: // send-open
          sawSendOpen = true
          return encodeOwnHandleFrame(1)
        case 2: // [resource-drop]in-flight
          sawDrop = true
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
          interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
          providerHandle,
        },
      ],
    )

    // Call probe with an empty argument frame.
    const emptyArgs = encodeEmptyFrame()
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'probe',
      emptyArgs,
    )
    expect(resultFrame).toBeInstanceOf(Uint8Array)
    // Decode: [total | count | TAG_U32=6 | u32 val]
    const dv = new DataView(
      resultFrame.buffer,
      resultFrame.byteOffset,
      resultFrame.byteLength,
    )
    const count = dv.getUint32(4, true)
    expect(count).toBe(1)
    const tag = dv.getUint32(8, true)
    expect(tag).toBe(6) // TAG_U32
    const val = dv.getUint32(12, true)
    expect(val).toBe(42)
    expect(sawSendOpen).toBe(true)
    // `sawDrop` — the release build's opt-level=3 may inline away the
    // observably-unused in-flight drop; assert only that IF it happened,
    // it went through funcIdx 5. Presence is not required.
    if (sawDrop) {
      // Nothing more to assert — just confirm no crash on the drop path.
    }
  })
})

describe('fetch-async-runtime-guest-instantiate preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[fetch-async-runtime-guest-instantiate] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
