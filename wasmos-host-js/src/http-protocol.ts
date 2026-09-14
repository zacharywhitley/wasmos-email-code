/**
 * Wire format for the SharedArrayBuffer-based sync HTTP bridge.
 *
 * The wasm→JS boundary is synchronous (jco emits sync bindings), but
 * every real HTTP stack on JS is async. We bridge the two by running
 * wasm in a worker (thread A) and doing the async `fetch()` on a
 * separate thread (thread B — Node main, or a dedicated fetch worker
 * in browsers). Thread A serializes the request, hands it to B via
 * `postMessage`, then `Atomics.wait`s on a signal slot in a SAB. B
 * performs the fetch, writes the response into the SAB, and
 * `Atomics.notify`s A back to life.
 *
 * This module is the runtime-agnostic half — it defines the SAB
 * layout and the encode/decode routines. The Node-specific transport
 * (which thread is A / B, how to postMessage, how to detect worker
 * context) lives in `http-node.ts`. A future browser transport would
 * import the same encode/decode from here.
 *
 * ## SAB layout
 *
 * The control section is a fixed 8-slot Int32Array at the start:
 *
 *   slot 0: signal            — 0 = pending, 1 = ready. Atomics.wait target.
 *   slot 1: status            — HTTP status code (0..65535) on success.
 *   slot 2: error code        — 0 = ok, otherwise one of ERR_* (see below).
 *   slot 3: num headers       — number of response headers on success.
 *   slot 4: headers section   — bytes of the headers section on success.
 *   slot 5: body length       — bytes of the response body on success.
 *   slot 6: error msg length  — bytes of the UTF-8 error message on failure.
 *   slot 7: reserved          — for future growth.
 *
 * Data section starts at `DATA_OFFSET` (32 bytes = 8 × i32) and holds
 * either the headers-then-body payload (on success) or the UTF-8
 * error message (on failure).
 *
 * Header encoding — repeated `num-headers` times:
 *
 *   u32 LE name-len
 *   name-len bytes UTF-8 header name
 *   u32 LE value-len
 *   value-len bytes raw header value (WIT is `list<u8>`)
 *
 * Body: `body-length` raw bytes.
 *
 * ## Error codes
 *
 * The response-writer chooses a numeric category so the adapter
 * doesn't have to pattern-match the error message on the happy path.
 * Every category also produces a message with a matching sentinel
 * phrase so adapter-wasm-cm's Layer-2 error mapper (which classifies
 * by string) still lands on the right `error-category` variant.
 */

import type { WasmosHostHttpRequest, WasmosHostHttpResponse } from './http-types.js'
export type { WasmosHostHttpRequest, WasmosHostHttpResponse } from './http-types.js'

/** i32 offsets into the control section. */
export const CTRL_SIGNAL = 0
export const CTRL_STATUS = 1
export const CTRL_ERR_CODE = 2
export const CTRL_NUM_HEADERS = 3
export const CTRL_HEADERS_LEN = 4
export const CTRL_BODY_LEN = 5
export const CTRL_ERR_MSG_LEN = 6
export const CTRL_RESERVED = 7

/** Number of i32 slots in the control section. */
export const CTRL_SLOTS = 8
/** Byte offset where the data section starts. */
export const DATA_OFFSET = CTRL_SLOTS * 4

/** Signal values written to CTRL_SIGNAL. */
export const SIGNAL_PENDING = 0
export const SIGNAL_READY = 1

/**
 * Error codes written to CTRL_ERR_CODE. Numeric taxonomy mirrors the
 * WIT `error-category` variants in `wasmos:runtime/types`. Kept
 * inline here rather than pulled from a shared enum because this
 * module is intentionally standalone.
 */
export const ERR_OK = 0
export const ERR_TIMEOUT = 1
export const ERR_NETWORK = 2
export const ERR_INVALID_ARG = 3
export const ERR_TOO_LARGE = 4
export const ERR_UNSUPPORTED = 5
export const ERR_OTHER = 99

/** Default SAB size — 4 MiB. Enough for typical API responses; the
 *  writer signals `ERR_TOO_LARGE` if a response wouldn't fit. */
export const DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024

/** Minimum SAB size — control section + a token bit of data. */
export const MIN_BUFFER_BYTES = DATA_OFFSET + 64

/**
 * The message envelope thread A sends to thread B. Structured-clone-
 * safe: primitives, arrays, Uint8Array, and SharedArrayBuffer all
 * round-trip cleanly across a MessagePort.
 *
 * The discriminator field is namespaced so the parent's shared
 * `'message'` handler can distinguish these from other traffic
 * (e.g. test-orchestration messages).
 */
export interface HttpFetchRequestMessage {
  readonly __wasmosHttp: 'fetch'
  readonly sab: SharedArrayBuffer
  readonly req: WasmosHostHttpRequest
}

export function isHttpFetchRequestMessage(msg: unknown): msg is HttpFetchRequestMessage {
  return (
    typeof msg === 'object' &&
    msg !== null &&
    (msg as { __wasmosHttp?: unknown }).__wasmosHttp === 'fetch'
  )
}

const _enc = new TextEncoder()
const _dec = new TextDecoder()

/**
 * Encode a successful response into the SAB. Returns `true` if the
 * payload fits; `false` (with the SAB left in an ERR_TOO_LARGE state)
 * otherwise.
 *
 * Layout: control section is written first (status, err=0, header
 * count, section lengths), then the data section. The signal slot is
 * flipped by the caller AFTER this returns so a racing waiter never
 * sees a half-written buffer.
 */
export function encodeResponseSuccess(
  sab: SharedArrayBuffer,
  status: number,
  headers: ReadonlyArray<readonly [string, Uint8Array]>,
  body: Uint8Array,
): boolean {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)

  // Precompute header section size — worth the double pass because
  // we can bail early with ERR_TOO_LARGE without touching the SAB.
  let headersLen = 0
  const encodedNames: Uint8Array[] = new Array(headers.length)
  for (let i = 0; i < headers.length; i++) {
    const [name, value] = headers[i]!
    const encName = _enc.encode(name)
    encodedNames[i] = encName
    headersLen += 4 + encName.length + 4 + value.length
  }
  const totalDataLen = headersLen + body.length
  if (DATA_OFFSET + totalDataLen > sab.byteLength) {
    writeErrorInto(
      sab,
      ERR_TOO_LARGE,
      `wasmos:host/http: response too large (${totalDataLen} bytes payload) ` +
        `for shared buffer (${sab.byteLength} bytes total). ` +
        `Increase the client's bufferBytes option or shrink the response.`,
    )
    return false
  }

  const data = new Uint8Array(sab, DATA_OFFSET, totalDataLen)
  const view = new DataView(sab, DATA_OFFSET, totalDataLen)
  let off = 0
  for (let i = 0; i < headers.length; i++) {
    const [, value] = headers[i]!
    const name = encodedNames[i]!
    view.setUint32(off, name.length, true)
    off += 4
    data.set(name, off)
    off += name.length
    view.setUint32(off, value.length, true)
    off += 4
    data.set(value, off)
    off += value.length
  }
  data.set(body, off)

  ctrl[CTRL_STATUS] = status & 0xffff
  ctrl[CTRL_ERR_CODE] = ERR_OK
  ctrl[CTRL_NUM_HEADERS] = headers.length
  ctrl[CTRL_HEADERS_LEN] = headersLen
  ctrl[CTRL_BODY_LEN] = body.length
  ctrl[CTRL_ERR_MSG_LEN] = 0
  return true
}

/** Write an error into the SAB. Does NOT flip the signal slot. */
export function writeErrorInto(
  sab: SharedArrayBuffer,
  errCode: number,
  message: string,
): void {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
  const encoded = _enc.encode(message)
  // Truncate if the message itself doesn't fit — a truncated diagnostic
  // beats a hang. The category code carries the essential information.
  const maxLen = sab.byteLength - DATA_OFFSET
  const finalLen = Math.min(encoded.length, maxLen)
  new Uint8Array(sab, DATA_OFFSET, finalLen).set(encoded.subarray(0, finalLen))
  ctrl[CTRL_STATUS] = 0
  ctrl[CTRL_ERR_CODE] = errCode
  ctrl[CTRL_NUM_HEADERS] = 0
  ctrl[CTRL_HEADERS_LEN] = 0
  ctrl[CTRL_BODY_LEN] = 0
  ctrl[CTRL_ERR_MSG_LEN] = finalLen
}

/**
 * Decode whatever the SAB currently holds. On success returns the
 * response record; on error throws with a sentinel-carrying message
 * so adapter-wasm-cm's Layer-2 mapper classifies the throw correctly.
 *
 * The signal slot is NOT read here — the caller has already
 * observed it (via Atomics.wait) before calling.
 */
export function decodeResponse(sab: SharedArrayBuffer): WasmosHostHttpResponse {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS)
  const errCode = ctrl[CTRL_ERR_CODE]!
  if (errCode !== ERR_OK) {
    const msgLen = ctrl[CTRL_ERR_MSG_LEN]!
    const msg =
      msgLen > 0
        ? _dec.decode(new Uint8Array(sab, DATA_OFFSET, msgLen))
        : `wasmos:host/http: error code ${errCode}`
    throw new Error(msg)
  }

  const status = ctrl[CTRL_STATUS]! & 0xffff
  const numHeaders = ctrl[CTRL_NUM_HEADERS]!
  const headersLen = ctrl[CTRL_HEADERS_LEN]!
  const bodyLen = ctrl[CTRL_BODY_LEN]!

  const data = new Uint8Array(sab, DATA_OFFSET, headersLen + bodyLen)
  const view = new DataView(sab, DATA_OFFSET, headersLen + bodyLen)
  const headers: [string, Uint8Array][] = new Array(numHeaders)
  let off = 0
  for (let i = 0; i < numHeaders; i++) {
    const nameLen = view.getUint32(off, true)
    off += 4
    const name = _dec.decode(data.subarray(off, off + nameLen))
    off += nameLen
    const valueLen = view.getUint32(off, true)
    off += 4
    // Copy so the returned Uint8Array is independent of the SAB —
    // the SAB is about to be reused for the next request.
    const value = new Uint8Array(valueLen)
    value.set(data.subarray(off, off + valueLen))
    off += valueLen
    headers[i] = [name, value]
  }
  const body = new Uint8Array(bodyLen)
  body.set(data.subarray(headersLen, headersLen + bodyLen))
  return { status, headers, body }
}
