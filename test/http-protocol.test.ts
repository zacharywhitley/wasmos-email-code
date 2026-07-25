/**
 * Unit tests for the SAB wire format used by the sync HTTP bridge.
 * Exercises `encodeResponseSuccess`, `writeErrorInto`, and
 * `decodeResponse` in isolation — no worker threads, no HTTP server —
 * so failures point at the protocol code specifically rather than at
 * the transport around it (which the http-node.test.ts suite covers).
 */
import { describe, expect, test } from 'vitest'
import {
  CTRL_ERR_CODE,
  CTRL_ERR_MSG_LEN,
  CTRL_SLOTS,
  DATA_OFFSET,
  DEFAULT_BUFFER_BYTES,
  ERR_NETWORK,
  ERR_OK,
  ERR_TOO_LARGE,
  decodeResponse,
  encodeResponseSuccess,
  isHttpFetchRequestMessage,
  writeErrorInto,
} from '../src/http-protocol.js'

function newSab(bytes = DEFAULT_BUFFER_BYTES): SharedArrayBuffer {
  return new SharedArrayBuffer(bytes)
}

describe('http-protocol', () => {
  test('round-trips a simple success response', () => {
    const sab = newSab(64 * 1024)
    const bodyBytes = new TextEncoder().encode('hello world')
    const headers: [string, Uint8Array][] = [
      ['content-type', new TextEncoder().encode('text/plain')],
      ['x-custom', new Uint8Array([0xde, 0xad, 0xbe, 0xef])],
    ]
    const ok = encodeResponseSuccess(sab, 200, headers, bodyBytes)
    expect(ok).toBe(true)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_OK)

    const decoded = decodeResponse(sab)
    expect(decoded.status).toBe(200)
    expect(decoded.headers.length).toBe(2)
    expect(decoded.headers[0]![0]).toBe('content-type')
    expect(new TextDecoder().decode(decoded.headers[0]![1])).toBe('text/plain')
    expect(decoded.headers[1]![0]).toBe('x-custom')
    expect(Array.from(decoded.headers[1]![1])).toEqual([0xde, 0xad, 0xbe, 0xef])
    expect(new TextDecoder().decode(decoded.body)).toBe('hello world')
  })

  test('round-trips an empty body and zero headers', () => {
    const sab = newSab(1024)
    const ok = encodeResponseSuccess(sab, 204, [], new Uint8Array())
    expect(ok).toBe(true)
    const decoded = decodeResponse(sab)
    expect(decoded.status).toBe(204)
    expect(decoded.headers.length).toBe(0)
    expect(decoded.body.length).toBe(0)
  })

  test('returned bytes are independent copies (SAB is safe to reuse)', () => {
    const sab = newSab(1024)
    const body = new TextEncoder().encode('original')
    encodeResponseSuccess(sab, 200, [], body)
    const decoded = decodeResponse(sab)
    // Overwrite the SAB with garbage; decoded response must be intact.
    new Uint8Array(sab, DATA_OFFSET, decoded.body.length).fill(0xff)
    expect(new TextDecoder().decode(decoded.body)).toBe('original')
  })

  test('overflow signals ERR_TOO_LARGE and throws on decode', () => {
    const sab = newSab(128)
    // Body far bigger than the SAB.
    const body = new Uint8Array(1024)
    const ok = encodeResponseSuccess(sab, 200, [], body)
    expect(ok).toBe(false)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    expect(ctrl[CTRL_ERR_CODE]).toBe(ERR_TOO_LARGE)
    expect(ctrl[CTRL_ERR_MSG_LEN]).toBeGreaterThan(0)
    expect(() => decodeResponse(sab)).toThrow(/too large/i)
  })

  test('writeErrorInto lands a decodable error', () => {
    const sab = newSab(1024)
    writeErrorInto(sab, ERR_NETWORK, 'wasmos:host/http: network error: ECONNREFUSED')
    expect(() => decodeResponse(sab)).toThrow(/ECONNREFUSED/)
  })

  test('writeErrorInto truncates rather than overflowing', () => {
    const sab = newSab(DATA_OFFSET + 16)
    const long = 'x'.repeat(1000)
    writeErrorInto(sab, ERR_NETWORK, long)
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
    // Must not exceed the room after the control section.
    expect(ctrl[CTRL_ERR_MSG_LEN]!).toBeLessThanOrEqual(16)
    // decode still returns *an* error (truncated message).
    expect(() => decodeResponse(sab)).toThrow()
  })

  test('isHttpFetchRequestMessage discriminates', () => {
    expect(isHttpFetchRequestMessage(null)).toBe(false)
    expect(isHttpFetchRequestMessage({})).toBe(false)
    expect(isHttpFetchRequestMessage({ __wasmosHttp: 'other' })).toBe(false)
    expect(
      isHttpFetchRequestMessage({
        __wasmosHttp: 'fetch',
        sab: new SharedArrayBuffer(64),
        req: {} as unknown,
      }),
    ).toBe(true)
  })

  test('binary body with all byte values survives the round trip', () => {
    const sab = newSab(4096)
    const body = new Uint8Array(256)
    for (let i = 0; i < 256; i++) body[i] = i
    encodeResponseSuccess(sab, 200, [], body)
    const decoded = decodeResponse(sab)
    expect(decoded.body.length).toBe(256)
    for (let i = 0; i < 256; i++) expect(decoded.body[i]).toBe(i)
  })
})
