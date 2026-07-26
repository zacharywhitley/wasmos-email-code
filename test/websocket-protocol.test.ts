/**
 * Unit tests for the SAB wire format used by the sync WebSocket
 * bridge. Exercises `encodeOpenSuccess`, `encodeVoidSuccess`,
 * `encodeRecvSuccess`, `writeWsErrorInto`, and the matching decoders
 * in isolation — no worker threads, no real WebSocket — so failures
 * point at the protocol code specifically rather than at the
 * transport around it (which the transport-specific suites cover).
 *
 * Structure mirrors http-protocol.test.ts.
 */
import { describe, expect, test } from 'vitest'
import {
  WS_CTRL_ERR_CODE,
  WS_CTRL_ERR_MSG_LEN,
  WS_CTRL_RES_1,
  WS_CTRL_RES_2,
  WS_CTRL_SLOTS,
  WS_DATA_OFFSET,
  WS_DEFAULT_BUFFER_BYTES,
  WS_ERR_NETWORK,
  WS_ERR_OK,
  WS_ERR_TOO_LARGE,
  WS_FRAME_BINARY,
  WS_FRAME_TEXT,
  decodeOpenResponse,
  decodeRecvResponse,
  decodeVoidResponse,
  encodeOpenSuccess,
  encodeRecvSuccess,
  encodeVoidSuccess,
  isWsRequestMessage,
  writeWsErrorInto,
} from '../src/websocket-protocol.js'

function newSab(bytes = WS_DEFAULT_BUFFER_BYTES): SharedArrayBuffer {
  return new SharedArrayBuffer(bytes)
}

describe('websocket-protocol', () => {
  test('round-trips an open success with a connection id', () => {
    const sab = newSab(256)
    encodeOpenSuccess(sab, 42)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_OK)
    expect(ctrl[WS_CTRL_RES_1]).toBe(42)
    expect(decodeOpenResponse(sab)).toBe(42)
  })

  test('round-trips a send/close success (void response)', () => {
    const sab = newSab(256)
    encodeVoidSuccess(sab)
    expect(() => decodeVoidResponse(sab)).not.toThrow()
  })

  test('round-trips a text frame', () => {
    const sab = newSab(4096)
    const frame = { tag: 'text', val: 'hello, world' } as const
    const ok = encodeRecvSuccess(sab, frame)
    expect(ok).toBe(true)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_OK)
    expect(ctrl[WS_CTRL_RES_1]).toBe(WS_FRAME_TEXT)
    expect(ctrl[WS_CTRL_RES_2]).toBe(12) // ASCII → 12 UTF-8 bytes
    const decoded = decodeRecvResponse(sab)
    expect(decoded.tag).toBe('text')
    if (decoded.tag === 'text') expect(decoded.val).toBe('hello, world')
  })

  test('round-trips a binary frame with every byte value', () => {
    const sab = newSab(4096)
    const bytes = new Uint8Array(256)
    for (let i = 0; i < 256; i++) bytes[i] = i
    encodeRecvSuccess(sab, { tag: 'binary', val: bytes })
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_RES_1]).toBe(WS_FRAME_BINARY)
    expect(ctrl[WS_CTRL_RES_2]).toBe(256)
    const decoded = decodeRecvResponse(sab)
    expect(decoded.tag).toBe('binary')
    if (decoded.tag === 'binary') {
      expect(decoded.val.length).toBe(256)
      for (let i = 0; i < 256; i++) expect(decoded.val[i]).toBe(i)
    }
  })

  test('round-trips a UTF-8 text frame with multi-byte chars', () => {
    const sab = newSab(4096)
    const val = 'héllo → 世界 🚀'
    encodeRecvSuccess(sab, { tag: 'text', val })
    const decoded = decodeRecvResponse(sab)
    if (decoded.tag === 'text') expect(decoded.val).toBe(val)
    else throw new Error('expected text frame')
  })

  test('recv payload independent of SAB after decode', () => {
    const sab = newSab(1024)
    const bytes = new Uint8Array([1, 2, 3, 4, 5])
    encodeRecvSuccess(sab, { tag: 'binary', val: bytes })
    const decoded = decodeRecvResponse(sab)
    if (decoded.tag !== 'binary') throw new Error('expected binary')
    // Overwrite the SAB payload; decoded bytes must still be intact.
    new Uint8Array(sab, WS_DATA_OFFSET, 5).fill(0xff)
    expect(Array.from(decoded.val)).toEqual([1, 2, 3, 4, 5])
  })

  test('recv overflow signals ERR_TOO_LARGE and throws on decode', () => {
    const sab = newSab(128)
    // Payload far bigger than the SAB.
    const bytes = new Uint8Array(1024)
    const ok = encodeRecvSuccess(sab, { tag: 'binary', val: bytes })
    expect(ok).toBe(false)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_CODE]).toBe(WS_ERR_TOO_LARGE)
    expect(ctrl[WS_CTRL_ERR_MSG_LEN]).toBeGreaterThan(0)
    expect(() => decodeRecvResponse(sab)).toThrow(/too large/i)
  })

  test('writeWsErrorInto lands a decodable error on the open path', () => {
    const sab = newSab(1024)
    writeWsErrorInto(
      sab,
      WS_ERR_NETWORK,
      'wasmos:host/websocket: network error: ECONNREFUSED',
    )
    expect(() => decodeOpenResponse(sab)).toThrow(/ECONNREFUSED/)
  })

  test('writeWsErrorInto truncates rather than overflowing', () => {
    const sab = newSab(WS_DATA_OFFSET + 16)
    const long = 'x'.repeat(1000)
    writeWsErrorInto(sab, WS_ERR_NETWORK, long)
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
    expect(ctrl[WS_CTRL_ERR_MSG_LEN]!).toBeLessThanOrEqual(16)
    expect(() => decodeVoidResponse(sab)).toThrow()
  })

  test('isWsRequestMessage discriminates', () => {
    expect(isWsRequestMessage(null)).toBe(false)
    expect(isWsRequestMessage({})).toBe(false)
    expect(isWsRequestMessage({ __wasmosWs: 'unknown' })).toBe(false)
    expect(isWsRequestMessage({ __wasmosWs: 'open' })).toBe(true)
    expect(isWsRequestMessage({ __wasmosWs: 'send' })).toBe(true)
    expect(isWsRequestMessage({ __wasmosWs: 'recv' })).toBe(true)
    expect(isWsRequestMessage({ __wasmosWs: 'close' })).toBe(true)
  })
})
