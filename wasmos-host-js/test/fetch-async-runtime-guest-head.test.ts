/**
 * End-to-end proof that the tagged-wire router's
 * `[method]in-flight.head` path reaches a real cargo-built guest
 * and its return value drives the guest's Rust `match` on
 * `Option<ResponseHead>`.
 *
 * The guest's `probe-head` export calls `send-open` then `head()`
 * on the returned in-flight, returning `head.status as u32` when
 * some, or 999 when none.
 *
 * funcIdx layout in the tree-shaken guest_demo_fetch_async
 * componentized wasm:
 *   0. send-open
 *   1. [method]in-flight.head
 *   2. [resource-drop]in-flight
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, test } from 'vitest'
import { emptyFrame, encodeFrame, type Value } from '../src/tagged-wire-codec.js'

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

async function bootWithRouter(
  router: (funcIdx: number, args: Uint8Array) => Uint8Array,
): Promise<{
  boot: {
    driver: {
      callExport: (i: number, name: string, args: Uint8Array) => Promise<Uint8Array>
    }
  }
  instanceHandle: number
}> {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const loader: any = await import(LOADER_PATH)
  const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
  const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
  const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)
  const providerHandle = boot.driver.registerHostProvider(
    'browser:fetch-async/fetch-async@0.3.0',
    6,
  )
  boot.driver.registerRouter(providerHandle, router)
  const componentHandle = boot.driver.parseComponent(componentBytes)
  const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
    {
      interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
      providerHandle,
    },
  ])
  return { boot, instanceHandle }
}

function ownHandleFrame(handle: number): Uint8Array {
  return encodeFrame([{ kind: 'own', handle }])
}

function decodeU32ResultFrame(frame: Uint8Array): number {
  const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength)
  return dv.getUint32(12, true)
}

function headSomeFrame(status: number): Uint8Array {
  return encodeFrame([
    {
      kind: 'option',
      payload: {
        kind: 'record',
        fields: {
          status: { kind: 'u16', val: status },
          headers: { kind: 'list', items: [] },
        },
      },
    },
  ])
}

describe.skipIf(!SUITE_ENABLED)('fetch-async guest × head() end-to-end', () => {
  // Empirically-discovered funcIdx layout for the tree-shaken
  // guest_demo_fetch_async componentized wasm — resource methods
  // first (alphabetical), then free functions, then resource-drop:
  //   0. [method]in-flight.head
  //   1. send-open
  //   2. [resource-drop]in-flight
  test('router returning option::some(status=200) makes probe-head return 200', async () => {
    let sawHead = false
    const router = (funcIdx: number, _args: Uint8Array): Uint8Array => {
      switch (funcIdx) {
        case 0: // head
          sawHead = true
          return headSomeFrame(200)
        case 1: // send-open
          return ownHandleFrame(1)
        case 2: // drop
          return emptyFrame()
        default:
          throw new Error(`unexpected funcIdx ${funcIdx}`)
      }
    }
    const { boot, instanceHandle } = await bootWithRouter(router)
    const result = await boot.driver.callExport(instanceHandle, 'probe-head', emptyFrame())
    expect(decodeU32ResultFrame(result)).toBe(200)
    expect(sawHead).toBe(true)
  })

  test('router returning option::none makes probe-head return 999', async () => {
    const router = (funcIdx: number, _args: Uint8Array): Uint8Array => {
      switch (funcIdx) {
        case 0: // head → option::none
          return encodeFrame([{ kind: 'option' } as Value])
        case 1: // send-open
          return ownHandleFrame(1)
        case 2: // drop
          return emptyFrame()
        default:
          throw new Error(`unexpected funcIdx ${funcIdx}`)
      }
    }
    const { boot, instanceHandle } = await bootWithRouter(router)
    const result = await boot.driver.callExport(instanceHandle, 'probe-head', emptyFrame())
    expect(decodeU32ResultFrame(result)).toBe(999)
  })

  test('unchanged probe still returns 42 with the extended fixture', async () => {
    const router = (funcIdx: number, _args: Uint8Array): Uint8Array => {
      switch (funcIdx) {
        case 1: // send-open
          return ownHandleFrame(1)
        case 2: // drop
          return emptyFrame()
        default:
          throw new Error(`unexpected funcIdx ${funcIdx}`)
      }
    }
    const { boot, instanceHandle } = await bootWithRouter(router)
    const result = await boot.driver.callExport(instanceHandle, 'probe', emptyFrame())
    expect(decodeU32ResultFrame(result)).toBe(42)
  })
})

describe('fetch-async-runtime-guest-head preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[fetch-async-runtime-guest-head] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
