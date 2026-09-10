/**
 * Smoke test for the new wasm-cm runtime-guest host-produced stream
 * API — `wasmcm_stream_new_pair_host` + `wasmcm_stream_write_host_bytes`
 * + `wasmcm_stream_close_writer_host`.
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
  existsSync(LOADER_PATH) && existsSync(RUNTIME_GUEST_PATH) && existsSync(GUEST_FIXTURE)

describe.skipIf(!SUITE_ENABLED)('runtime-guest host-produced streams', () => {
  test('exports are present on the bundled runtime-guest', async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const bytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const boot = await loader.bootRuntimeGuest(bytes)
    expect(typeof boot.ex.wasmcm_stream_new_pair_host).toBe('function')
    expect(typeof boot.ex.wasmcm_stream_write_host_bytes).toBe('function')
    expect(typeof boot.ex.wasmcm_stream_close_writer_host).toBe('function')
  })

  test('alloc → write → host-read round-trips bytes through the ring buffer', async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const loader: any = await import(LOADER_PATH)
    const bytes = new Uint8Array(readFileSync(RUNTIME_GUEST_PATH))
    const boot = await loader.bootRuntimeGuest(bytes)

    const componentBytes = new Uint8Array(readFileSync(GUEST_FIXTURE))
    const providerHandle = boot.driver.registerHostProvider(
      'browser:fetch-async/fetch-async@0.3.0',
      6,
    )
    boot.driver.registerRouter(providerHandle, () => new Uint8Array(8))
    const componentHandle = boot.driver.parseComponent(componentBytes)
    const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
      {
        interfaceName: 'browser:fetch-async/fetch-async@0.3.0',
        providerHandle,
      },
    ])

    // Allocate a stream<u8> pair. First-ever allocation yields
    // (reader=0, writer=1) — reader is the even end.
    const { writerHandle, readerHandle } = boot.driver.streamNewPairHost(instanceHandle)
    expect(writerHandle & 1).toBe(1) // writer end has bit 0 set
    expect(readerHandle & 1).toBe(0) // reader end has bit 0 clear
    expect(writerHandle).not.toBe(readerHandle)

    // Push "hi" onto the writer.
    const accepted = boot.driver.streamWriteHostBytes(
      instanceHandle,
      writerHandle,
      new Uint8Array([0x68, 0x69]),
    )
    expect(accepted).toBe(2)

    // Host reads back via the pre-existing streamRead.
    const frame = boot.driver.streamRead(instanceHandle, readerHandle, 16)
    expect(frame).toBeInstanceOf(Uint8Array)
    const dv = new DataView(frame.buffer, frame.byteOffset, frame.byteLength)
    // Frame layout: [total | count | values...]. Two bytes pushed →
    // count of 2 items (each item is a U8).
    expect(dv.getUint32(4, true)).toBe(2)

    // Close writer + drain → is_closed becomes true.
    boot.driver.streamCloseWriterHost(instanceHandle, writerHandle)
    boot.driver.streamRead(instanceHandle, readerHandle, 16)
    expect(boot.driver.streamIsClosed(instanceHandle, readerHandle)).toBe(true)
  })
})

describe('runtime-guest-host-stream preflight', () => {
  test('reports enablement state', () => {
    if (!SUITE_ENABLED) {
      // eslint-disable-next-line no-console
      console.info(
        `[runtime-guest-host-stream] skipped — loader=${existsSync(LOADER_PATH)} runtime-guest=${existsSync(RUNTIME_GUEST_PATH)} fixture=${existsSync(GUEST_FIXTURE)}`,
      )
    }
    expect(typeof SUITE_ENABLED).toBe('boolean')
  })
})
