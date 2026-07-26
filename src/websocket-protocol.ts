/**
 * Wire format for the SharedArrayBuffer-based sync WebSocket bridge.
 *
 * Sibling to `http-protocol.ts`. Same shape — control section of
 * fixed i32 slots followed by a data section, one SAB per wasm-side
 * call, Atomics.wait signalling — but the WebSocket surface is
 * multi-op (open, send, recv, close) and connection-scoped rather
 * than one-shot like HTTP fetch.
 *
 * ## The bidirectional-buffer challenge
 *
 * WebSocket is push-driven on the network side (the peer sends frames
 * whenever it wants) but pull-driven on the wasm side (the wasm calls
 * `recv` when ready). Frames that arrive before the wasm calls `recv`
 * MUST be buffered by the async-side driver — they can't be dropped
 * without breaking application semantics. Frames that arrive after
 * the wasm's `recv` SAB is registered wake the waiter immediately.
 *
 * That buffering lives in the transport module (`websocket-node.ts`
 * / `websocket-browser.ts`), keyed by connection id — this protocol
 * file only defines the on-wire shape each op uses.
 *
 * ## SAB layout (shared across all 4 ops)
 *
 * The control section is a fixed 8-slot Int32Array at the start:
 *
 *   slot 0: signal            — 0 = pending, 1 = ready. Atomics.wait target.
 *   slot 1: error code        — 0 = ok, otherwise one of ERR_* (see below).
 *   slot 2: result-1          — op-specific:
 *                                open: connection id (u32)
 *                                recv: frame kind (0=text, 1=binary)
 *                                send/close: 0
 *   slot 3: result-2          — op-specific:
 *                                recv: payload byte length
 *                                open/send/close: 0
 *   slot 4: reserved
 *   slot 5: reserved
 *   slot 6: error msg length  — bytes of UTF-8 error message on failure.
 *   slot 7: reserved          — for future growth.
 *
 * Data section starts at DATA_OFFSET (32 bytes = 8 × i32) and holds
 * either the recv payload (on success) or the UTF-8 error message
 * (on failure). Open / send / close have no data-section payload.
 *
 * ## Frame kinds
 *
 * WebSocket frames carry a text/binary tag. Text frames' payloads are
 * validated UTF-8; binary frames are opaque bytes. In the SAB we
 * always write raw bytes (UTF-8-encoded on the text path) and the
 * receiver decodes based on the FRAME_KIND slot.
 *
 * ## Error codes
 *
 * Reused verbatim from `http-protocol.ts` so adapter-wasm-cm's
 * Layer-2 error classifier lands on the same `error-category`
 * variants. Every category also emits a sentinel-carrying message so
 * the string-based mapper still classifies on the throw side.
 */

/** Frame variant emitted / consumed by the sync-side Connection API. */
export type WsFrame =
  | { readonly tag: 'text'; readonly val: string }
  | { readonly tag: 'binary'; readonly val: Uint8Array }

// -----------------------------------------------------------------------------
// Duck-typed WebSocket ctor / instance shapes and the sync-side
// Connection class contract. Kept here (rather than in each transport
// module) so browser / jspi don't have to reach across to websocket-
// node.ts — which imports `node:worker_threads` — just to name a type.
// -----------------------------------------------------------------------------

export interface WebsocketCtor {
  new (
    url: string,
    protocols?: string | readonly string[],
    // The `ws` npm package accepts a third options arg for headers;
    // browser `WebSocket` doesn't. Passing it is harmless in browsers
    // (extra arg is ignored) so backends that support it always forward.
    options?: { headers?: Record<string, string> },
  ): WebsocketInstance
}

export interface WebsocketInstance {
  binaryType: string
  readyState: number
  send(data: string | Uint8Array | ArrayBuffer): void
  close(code?: number, reason?: string): void
  addEventListener(
    type: 'open' | 'message' | 'close' | 'error',
    listener: (ev: unknown) => void,
  ): void
  removeEventListener(
    type: 'open' | 'message' | 'close' | 'error',
    listener: (ev: unknown) => void,
  ): void
}

/** The WsConnection class shape jco / callers see on the sync side. */
export interface WsConnectionCls {
  open(
    url: string,
    subprotocols?: readonly string[],
    headers?: ReadonlyArray<readonly [string, Uint8Array]>,
  ): WsConnectionInstance
}

export interface WsConnectionInstance {
  send(frame: WsFrame): void
  recv(): WsFrame
  close(code?: number, reason?: string): void
}

/** i32 offsets into the control section. */
export const WS_CTRL_SIGNAL = 0
export const WS_CTRL_ERR_CODE = 1
export const WS_CTRL_RES_1 = 2
export const WS_CTRL_RES_2 = 3
export const WS_CTRL_RESERVED_A = 4
export const WS_CTRL_RESERVED_B = 5
export const WS_CTRL_ERR_MSG_LEN = 6
export const WS_CTRL_RESERVED_C = 7

/** Number of i32 slots in the control section. */
export const WS_CTRL_SLOTS = 8
/** Byte offset where the data section starts. */
export const WS_DATA_OFFSET = WS_CTRL_SLOTS * 4

/** Signal values written to WS_CTRL_SIGNAL. */
export const WS_SIGNAL_PENDING = 0
export const WS_SIGNAL_READY = 1

/** Frame kind values written to WS_CTRL_RES_1 by `recv` responses. */
export const WS_FRAME_TEXT = 0
export const WS_FRAME_BINARY = 1

/**
 * Error codes. Numeric taxonomy mirrors the WIT `error-category`
 * variants in `wasmos:runtime/types` — same as the HTTP protocol
 * (kept inline rather than shared so the two protocol modules stay
 * independently understandable).
 */
export const WS_ERR_OK = 0
export const WS_ERR_TIMEOUT = 1
export const WS_ERR_NETWORK = 2
export const WS_ERR_INVALID_ARG = 3
export const WS_ERR_TOO_LARGE = 4
export const WS_ERR_UNSUPPORTED = 5
export const WS_ERR_CLOSED = 6
export const WS_ERR_OTHER = 99

/**
 * Default SAB size — 4 MiB, matching the HTTP transport. Frames
 * larger than this trip WS_ERR_TOO_LARGE on the recv side; callers
 * with bigger-frame use cases bump `bufferBytes` at enable-time.
 */
export const WS_DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024

/** Minimum SAB size — control section + a token of data room. */
export const WS_MIN_BUFFER_BYTES = WS_DATA_OFFSET + 64

// -----------------------------------------------------------------------------
// Message envelopes — thread-A → thread-B request shapes. All
// structured-clone-safe (primitives + typed arrays + SharedArrayBuffer).
// The discriminator field is namespaced so the parent's shared
// `'message'` listener can distinguish these from HTTP traffic.
// -----------------------------------------------------------------------------

export interface WsOpenRequestMessage {
  readonly __wasmosWs: 'open'
  readonly sab: SharedArrayBuffer
  readonly url: string
  readonly subprotocols?: readonly string[]
  readonly headers?: ReadonlyArray<readonly [string, Uint8Array]>
}

export interface WsSendRequestMessage {
  readonly __wasmosWs: 'send'
  readonly sab: SharedArrayBuffer
  readonly connId: number
  readonly frame: WsFrame
}

export interface WsRecvRequestMessage {
  readonly __wasmosWs: 'recv'
  readonly sab: SharedArrayBuffer
  readonly connId: number
}

export interface WsCloseRequestMessage {
  readonly __wasmosWs: 'close'
  readonly sab: SharedArrayBuffer
  readonly connId: number
  readonly code?: number
  readonly reason?: string
}

export type WsRequestMessage =
  | WsOpenRequestMessage
  | WsSendRequestMessage
  | WsRecvRequestMessage
  | WsCloseRequestMessage

export function isWsRequestMessage(msg: unknown): msg is WsRequestMessage {
  if (typeof msg !== 'object' || msg === null) return false
  const tag = (msg as { __wasmosWs?: unknown }).__wasmosWs
  return tag === 'open' || tag === 'send' || tag === 'recv' || tag === 'close'
}

const _enc = new TextEncoder()
const _dec = new TextDecoder()

/**
 * Encode a successful `open` response into the SAB. Writes the
 * assigned connection id into RES_1. Never overflows (no data
 * section written) — always returns `true`.
 */
export function encodeOpenSuccess(sab: SharedArrayBuffer, connId: number): true {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK
  ctrl[WS_CTRL_RES_1] = connId | 0
  ctrl[WS_CTRL_RES_2] = 0
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0
  return true
}

/**
 * Encode a successful `send` or `close` response. No data-section
 * payload; just flips ERR_CODE to OK.
 */
export function encodeVoidSuccess(sab: SharedArrayBuffer): true {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK
  ctrl[WS_CTRL_RES_1] = 0
  ctrl[WS_CTRL_RES_2] = 0
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0
  return true
}

/**
 * Encode a successful `recv` response. Frame kind goes in RES_1;
 * payload length goes in RES_2; UTF-8 bytes (text) or raw bytes
 * (binary) fill the data section. Returns `false` on overflow (and
 * has written WS_ERR_TOO_LARGE into the SAB).
 */
export function encodeRecvSuccess(sab: SharedArrayBuffer, frame: WsFrame): boolean {
  const payload = frame.tag === 'text' ? _enc.encode(frame.val) : frame.val
  if (WS_DATA_OFFSET + payload.length > sab.byteLength) {
    writeWsErrorInto(
      sab,
      WS_ERR_TOO_LARGE,
      `wasmos:host/websocket: recv frame too large (${payload.length} bytes) ` +
        `for shared buffer (${sab.byteLength} bytes total). ` +
        `Increase the client's bufferBytes option.`,
    )
    return false
  }
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  new Uint8Array(sab, WS_DATA_OFFSET, payload.length).set(payload)
  ctrl[WS_CTRL_ERR_CODE] = WS_ERR_OK
  ctrl[WS_CTRL_RES_1] = frame.tag === 'text' ? WS_FRAME_TEXT : WS_FRAME_BINARY
  ctrl[WS_CTRL_RES_2] = payload.length
  ctrl[WS_CTRL_ERR_MSG_LEN] = 0
  return true
}

/** Write an error into the SAB. Does NOT flip the signal slot. */
export function writeWsErrorInto(
  sab: SharedArrayBuffer,
  errCode: number,
  message: string,
): void {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  const encoded = _enc.encode(message)
  const maxLen = sab.byteLength - WS_DATA_OFFSET
  const finalLen = Math.min(encoded.length, maxLen)
  new Uint8Array(sab, WS_DATA_OFFSET, finalLen).set(encoded.subarray(0, finalLen))
  ctrl[WS_CTRL_ERR_CODE] = errCode
  ctrl[WS_CTRL_RES_1] = 0
  ctrl[WS_CTRL_RES_2] = 0
  ctrl[WS_CTRL_ERR_MSG_LEN] = finalLen
}

/**
 * Decode an `open` response — returns the assigned connection id on
 * success, throws with a sentinel-carrying message on failure.
 */
export function decodeOpenResponse(sab: SharedArrayBuffer): number {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  const errCode = ctrl[WS_CTRL_ERR_CODE]!
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode)
  return ctrl[WS_CTRL_RES_1]! >>> 0
}

/**
 * Decode a `send` or `close` response — returns nothing on success,
 * throws on failure.
 */
export function decodeVoidResponse(sab: SharedArrayBuffer): void {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  const errCode = ctrl[WS_CTRL_ERR_CODE]!
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode)
}

/**
 * Decode a `recv` response — returns the frame on success, throws on
 * failure. The returned Uint8Array (for binary frames) is a fresh
 * copy so the SAB is safe to reuse for the next op.
 */
export function decodeRecvResponse(sab: SharedArrayBuffer): WsFrame {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  const errCode = ctrl[WS_CTRL_ERR_CODE]!
  if (errCode !== WS_ERR_OK) throw decodeErrorFrom(sab, errCode)
  const kind = ctrl[WS_CTRL_RES_1]!
  const len = ctrl[WS_CTRL_RES_2]!
  const bytes = new Uint8Array(len)
  bytes.set(new Uint8Array(sab, WS_DATA_OFFSET, len))
  if (kind === WS_FRAME_TEXT) {
    return { tag: 'text', val: _dec.decode(bytes) }
  }
  return { tag: 'binary', val: bytes }
}

function decodeErrorFrom(sab: SharedArrayBuffer, errCode: number): Error {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS)
  const msgLen = ctrl[WS_CTRL_ERR_MSG_LEN]!
  const msg =
    msgLen > 0
      ? _dec.decode(new Uint8Array(sab, WS_DATA_OFFSET, msgLen))
      : `wasmos:host/websocket: error code ${errCode}`
  return new Error(msg)
}
