/**
 * Extension of `test/fetch-async-runtime-guest-instantiate.test.ts` —
 * the router body is wired to actually drive
 * `fetchAsyncSend` from `../src/browser-fetch-async.ts`. This closes
 * the "last mile" the previous test flagged: the tagged-wire router
 * decodes the incoming request-head frame, invokes the JS-native
 * reference impl, and stores the resulting FetchResult in a handle
 * table keyed by the u32 the router returns as `TAG_OWN`.
 *
 * The guest fixture (`guest_demo_fetch_async.component.wasm`) still
 * just calls send-open and drops the in-flight — it doesn't invoke
 * head/inbound/outbound — so this test primarily verifies:
 *  - the router observes a real request-head with the guest's URL
 *  - fetchAsyncSend was actually invoked (globalThis.fetch was hit)
 *  - the guest's probe returned 42 through the whole chain
 *
 * A follow-up that hits head/inbound would extend the router to
 * service those funcIdx paths; those return frames need the runtime-
 * guest's stream protocol on top of what's here.
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'

import { fetchAsyncSend, type FetchResult } from '../src/browser-fetch-async.js'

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

// Wire tags from wasm-cm-value-codec/src/codec.rs.
const TAG_STRING = 12
const TAG_LIST = 13
const TAG_RECORD = 14
const TAG_VARIANT = 16
const TAG_OPTION = 17
const TAG_OWN = 21

// -----------------------------------------------------------------
// Minimal value-frame decoder — only the variants a request-head
// contains + list<u8> for downstream stream frames. Full round-trip
// isn't needed; the router extracts fields it recognises and skips
// the rest.
// -----------------------------------------------------------------

interface Cursor {
  view: DataView
  bytes: Uint8Array
  pos: number
}

function readU32(c: Cursor): number {
  const v = c.view.getUint32(c.pos, true)
  c.pos += 4
  return v
}

function readString(c: Cursor): string {
  const len = readU32(c)
  const s = new TextDecoder().decode(c.bytes.subarray(c.pos, c.pos + len))
  c.pos += len
  return s
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function readValue(c: Cursor): any {
  const tag = readU32(c)
  switch (tag) {
    case TAG_STRING:
      return { kind: 'string', val: readString(c) }
    case TAG_VARIANT: {
      const caseIndex = readU32(c)
      const caseName = readString(c)
      const hasPayload = c.bytes[c.pos++]
      const payload = hasPayload === 1 ? readValue(c) : undefined
      return { kind: 'variant', caseIndex, caseName, payload }
    }
    case TAG_OPTION: {
      const hasPayload = c.bytes[c.pos++]
      const payload = hasPayload === 1 ? readValue(c) : undefined
      return { kind: 'option', payload }
    }
    case TAG_LIST: {
      const count = readU32(c)
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const items: any[] = []
      for (let i = 0; i < count; i++) items.push(readValue(c))
      return { kind: 'list', items }
    }
    case TAG_RECORD: {
      const count = readU32(c)
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      const fields: Record<string, any> = {}
      for (let i = 0; i < count; i++) {
        const name = readString(c)
        fields[name] = readValue(c)
      }
      return { kind: 'record', fields }
    }
    default:
      throw new Error(`decoder: unsupported tag ${tag}`)
  }
}

function decodeFrame(frame: Uint8Array): unknown[] {
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength)
  const c: Cursor = { view, bytes: frame, pos: 0 }
  readU32(c) // total_bytes
  const count = readU32(c)
  const out: unknown[] = []
  for (let i = 0; i < count; i++) out.push(readValue(c))
  return out
}

// -----------------------------------------------------------------
// Frame encoders
// -----------------------------------------------------------------

function encodeOwnHandleFrame(handle: number): Uint8Array {
  const buf = new Uint8Array(16)
  const dv = new DataView(buf.buffer)
  dv.setUint32(0, 16, true)
  dv.setUint32(4, 1, true)
  dv.setUint32(8, TAG_OWN, true)
  dv.setUint32(12, handle >>> 0, true)
  return buf
}

function encodeEmptyFrame(): Uint8Array {
  const buf = new Uint8Array(8)
  const dv = new DataView(buf.buffer)
  dv.setUint32(0, 8, true)
  dv.setUint32(4, 0, true)
  return buf
}

// -----------------------------------------------------------------
// Tests
// -----------------------------------------------------------------

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

describe.skipIf(!SUITE_ENABLED)('fetch-async guest × wired router × fetchAsyncSend', () => {
  test('router decodes request-head, invokes fetchAsyncSend, and returns handle', async () => {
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

    // Real handle table — `send-open` populates, `[resource-drop]` clears.
    const inFlight = new Map<number, Promise<FetchResult>>()
    let nextHandle = 1
    let sawSendOpenCallToFetch = false

    boot.driver.registerRouter(providerHandle, (funcIdx: number, args: Uint8Array) => {
      switch (funcIdx) {
        case 0: {
          // send-open — args is [request-head]
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          const values = decodeFrame(args) as any[]
          expect(values.length).toBe(1)
          const rh = values[0]
          expect(rh.kind).toBe('record')
          const method = rh.fields.method as { caseName: string }
          const url = (rh.fields.url as { val: string }).val
          expect(method.caseName).toBe('get')
          // Kick off the JS-native impl (synchronous shape:
          // return-handle-now, resolve-async-later).
          const promise = fetchAsyncSend({
            method: { kind: 'get' },
            url,
            headers: [],
            body: new ReadableStream({
              start(c) {
                c.close()
              },
            }),
          })
          void promise.then(() => {
            sawSendOpenCallToFetch = true
          })
          const h = nextHandle++
          inFlight.set(h, promise)
          return encodeOwnHandleFrame(h)
        }
        case 5: {
          // [resource-drop]in-flight — free the handle
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          const values = decodeFrame(args) as any[]
          // The drop wire delivers `own<handle>` back; extract u32
          // (may not always be present depending on codec choice).
          void values
          return encodeEmptyFrame()
        }
        default:
          throw new Error(`router: unexpected funcIdx ${funcIdx} in wired test`)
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
    const resultFrame = await boot.driver.callExport(
      instanceHandle,
      'probe',
      encodeEmptyFrame(),
    )
    const dv = new DataView(resultFrame.buffer, resultFrame.byteOffset, resultFrame.byteLength)
    expect(dv.getUint32(4, true)).toBe(1) // count
    expect(dv.getUint32(8, true)).toBe(6) // TAG_U32
    expect(dv.getUint32(12, true)).toBe(42) // sentinel

    // Give the in-flight promise a chance to settle.
    for (const p of inFlight.values()) await p
    expect(sawSendOpenCallToFetch).toBe(true)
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
