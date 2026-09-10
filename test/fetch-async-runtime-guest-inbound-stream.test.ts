/**
 * Integration: bind the fetch-async router's `StreamContext` to a
 * real runtime-guest driver and prove `[method]in-flight.inbound`
 * allocates a host-produced stream pair, pipes `fetchAsyncSend`'s
 * response body onto the writer, and hands the reader handle back.
 *
 * The guest fixture (`guest_demo_fetch_async.component.wasm`) doesn't
 * itself call `inbound()`, so we drive the router directly with a
 * synthetic funcIdx-3 call after send-open and verify the resulting
 * host-produced stream is drainable via `driver.streamRead`.
 *
 * This closes the "host produces streams for guest to consume" loop
 * end-to-end.
 */
import { existsSync, readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, describe, expect, test } from 'vitest'
import { makeFetchAsyncTaggedWireRouter } from '../src/runtime-guest-router-fetch.js'
import { decodeFrame, encodeFrame, type Value } from '../src/tagged-wire-codec.js'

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
  existsSync(LOADER_PATH) && existsSync(RUNTIME_GUEST_PATH) && existsSync(GUEST_FIXTURE)

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

function requestHeadFrame(url: string): Uint8Array {
  const rh: Value = {
    kind: 'record',
    fields: {
      method: { kind: 'variant', caseIndex: 0, caseName: 'get' },
      url: { kind: 'string', val: url },
      headers: { kind: 'list', items: [] },
      'timeout-ns': { kind: 'option' },
    },
  }
  return encodeFrame([rh])
}

describe.skipIf(!SUITE_ENABLED)('fetch-async router × driver-bridged streams', () => {
  test('inbound returns a real reader handle whose stream drains the fetch body', async () => {
    globalThis.fetch = (async () =>
      new Response(new Uint8Array([0xaa, 0xbb, 0xcc, 0xdd]))) as typeof fetch

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)

    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
      {
        interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
        providerHandle,
      },
    ])

    // Bridge the router's StreamContext to the driver's host-stream API.
    const router = makeFetchAsyncTaggedWireRouter({
      funcIdxMap: {
        // Full six-slot layout for direct router invocation (we
        // don't route through the guest here).
        0: 'send-open',
        1: '[method]in-flight.error',
        2: '[method]in-flight.head',
        3: '[method]in-flight.inbound',
        4: '[method]in-flight.outbound',
        5: '[resource-drop]in-flight',
      },
      streams: {
        newPair: () => boot.driver.streamNewPairHost(instanceHandle),
        writeBytes: (writerHandle, bytes) =>
          boot.driver.streamWriteHostBytes(instanceHandle, writerHandle, bytes),
        closeWriter: (writerHandle) =>
          boot.driver.streamCloseWriterHost(instanceHandle, writerHandle),
      },
    })

    // Directly drive the router: send-open + inbound.
    router(0, requestHeadFrame('https://example.test/probe'))
    const inboundFrame = router(3, encodeFrame([{ kind: 'own', handle: 1 }]))
    const inboundVals = decodeFrame(inboundFrame)
    expect(inboundVals[0]?.kind).toBe('stream')
    if (inboundVals[0]?.kind !== 'stream') throw new Error('expected stream')
    const readerHandle = inboundVals[0].handle

    // Wait for the body pump to finish.
    await router.awaitAll()

    // Read the buffered items back via the driver's streamRead. Each
    // byte was pushed as one U8 item; expect count=4 in the frame.
    const readFrame = boot.driver.streamRead(instanceHandle, readerHandle, 64)
    expect(readFrame).toBeInstanceOf(Uint8Array)
    const dv = new DataView(readFrame.buffer, readFrame.byteOffset, readFrame.byteLength)
    expect(dv.getUint32(4, true)).toBe(4) // count

    // After the pump finished and we drained, is_closed becomes true.
    expect(boot.driver.streamIsClosed(instanceHandle, readerHandle)).toBe(true)
  })
})

describe.skipIf(!SUITE_ENABLED)('fetch-async router × outbound-body → fetchAsyncSend', () => {
  test('POST body written by guest reaches globalThis.fetch as the request body', async () => {
    let receivedBody: unknown = undefined
    globalThis.fetch = (async (_url: string, init?: RequestInit) => {
      receivedBody = init?.body
      return new Response(new Uint8Array([]))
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
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
      {
        interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
        providerHandle,
      },
    ])

    const router = makeFetchAsyncTaggedWireRouter({
      funcIdxMap: {
        0: 'send-open',
        1: '[method]in-flight.error',
        2: '[method]in-flight.head',
        3: '[method]in-flight.inbound',
        4: '[method]in-flight.outbound',
        5: '[resource-drop]in-flight',
      },
      streams: {
        newPair: () => boot.driver.streamNewPairHost(instanceHandle),
        writeBytes: (w, b) => boot.driver.streamWriteHostBytes(instanceHandle, w, b),
        closeWriter: (w) => boot.driver.streamCloseWriterHost(instanceHandle, w),
        readItemsFrame: (r, max) => boot.driver.streamRead(instanceHandle, r, max),
        isClosed: (r) => boot.driver.streamIsClosed(instanceHandle, r),
      },
    })

    // POST with pre-allocated outbound body-stream. send-open kicks
    // off fetchAsyncSend with a ReadableStream that pulls from the
    // outbound reader end.
    const postFrame = encodeFrame([
      {
        kind: 'record',
        fields: {
          method: { kind: 'variant', caseIndex: 2, caseName: 'post' },
          url: { kind: 'string', val: 'https://example.test/post' },
          headers: { kind: 'list', items: [] },
          'timeout-ns': { kind: 'option' },
        },
      },
    ])
    router(0, postFrame)
    // The router pre-allocated a pair — retrieve the writer handle.
    // outbound() returns it (idempotent).
    const outboundFrame = router(4, encodeFrame([{ kind: 'own', handle: 1 }]))
    const oVals = decodeFrame(outboundFrame)
    if (oVals[0]?.kind !== 'stream') throw new Error('expected stream')
    const writerHandle = oVals[0].handle

    // Simulate guest writing "OK" onto the outbound stream + closing.
    boot.driver.streamWriteHostBytes(
      instanceHandle,
      writerHandle,
      new Uint8Array([0x4f, 0x4b]),
    )
    boot.driver.streamCloseWriterHost(instanceHandle, writerHandle)

    // Wait for fetchAsyncSend to consume the body (its buffered
    // path drains the ReadableStream fully before invoking
    // globalThis.fetch).
    await router.awaitAll()

    // The body arrived at globalThis.fetch. In Node with duplex-fetch
    // support the body is a ReadableStream; in buffered mode it's a
    // Uint8Array. Handle both.
    let received: number[]
    if (receivedBody instanceof Uint8Array) {
      received = Array.from(receivedBody)
    } else if (receivedBody && typeof (receivedBody as ReadableStream).getReader === 'function') {
      const rs = receivedBody as ReadableStream<Uint8Array>
      const rreader = rs.getReader()
      const chunks: number[] = []
      for (;;) {
        const { done, value } = await rreader.read()
        if (done) break
        if (value) chunks.push(...value)
      }
      received = chunks
    } else {
      throw new Error(`unexpected body shape: ${typeof receivedBody}`)
    }
    expect(received).toEqual([0x4f, 0x4b])
  })
})

describe.skipIf(!SUITE_ENABLED)('fetch-async router × outbound direction (raw handle)', () => {
  test('outbound returns a real writer handle whose stream can be drained via the reader', async () => {
    globalThis.fetch = (async () => new Response(new Uint8Array([]))) as typeof fetch

    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const runtimeGuestBytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
    const boot = await loader.bootRuntimeGuest(runtimeGuestBytes)

    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
      {
        interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
        providerHandle,
      },
    ])

    const router = makeFetchAsyncTaggedWireRouter({
      funcIdxMap: {
        0: 'send-open',
        1: '[method]in-flight.error',
        2: '[method]in-flight.head',
        3: '[method]in-flight.inbound',
        4: '[method]in-flight.outbound',
        5: '[resource-drop]in-flight',
      },
      streams: {
        newPair: () => boot.driver.streamNewPairHost(instanceHandle),
        writeBytes: (w, b) => boot.driver.streamWriteHostBytes(instanceHandle, w, b),
        closeWriter: (w) => boot.driver.streamCloseWriterHost(instanceHandle, w),
      },
    })

    // send-open + outbound to allocate the outbound pair.
    router(0, requestHeadFrame('https://example.test/post'))
    const outboundFrame = router(4, encodeFrame([{ kind: 'own', handle: 1 }]))
    const outboundVals = decodeFrame(outboundFrame)
    expect(outboundVals[0]?.kind).toBe('stream')
    if (outboundVals[0]?.kind !== 'stream') throw new Error('expected stream')
    const writerHandle = outboundVals[0].handle
    const readerHandle = router.outboundReaderHandle(1)
    expect(typeof readerHandle).toBe('number')

    // Simulate the guest writing to the outbound stream: push bytes
    // onto the writer handle. The reader (held by the host) drains
    // them back — proving the same ring-buffer machinery works in
    // both directions.
    boot.driver.streamWriteHostBytes(
      instanceHandle,
      writerHandle,
      new Uint8Array([0xde, 0xad, 0xbe, 0xef]),
    )
    boot.driver.streamCloseWriterHost(instanceHandle, writerHandle)
    const readFrame = boot.driver.streamRead(instanceHandle, readerHandle!, 64)
    const dv = new DataView(readFrame.buffer, readFrame.byteOffset, readFrame.byteLength)
    expect(dv.getUint32(4, true)).toBe(4)
    expect(boot.driver.streamIsClosed(instanceHandle, readerHandle!)).toBe(true)
  })
})

describe('fetch-async-runtime-guest-inbound-stream preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[fetch-async-runtime-guest-inbound-stream] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
