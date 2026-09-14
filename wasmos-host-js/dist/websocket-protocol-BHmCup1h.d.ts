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
type WsFrame = {
    readonly tag: 'text';
    readonly val: string;
} | {
    readonly tag: 'binary';
    readonly val: Uint8Array;
};
interface WebsocketCtor {
    new (url: string, protocols?: string | readonly string[], options?: {
        headers?: Record<string, string>;
    }): WebsocketInstance;
}
interface WebsocketInstance {
    binaryType: string;
    readyState: number;
    send(data: string | Uint8Array | ArrayBuffer): void;
    close(code?: number, reason?: string): void;
    addEventListener(type: 'open' | 'message' | 'close' | 'error', listener: (ev: unknown) => void): void;
    removeEventListener(type: 'open' | 'message' | 'close' | 'error', listener: (ev: unknown) => void): void;
}
/** The WsConnection class shape jco / callers see on the sync side. */
interface WsConnectionCls {
    open(url: string, subprotocols?: readonly string[], headers?: ReadonlyArray<readonly [string, Uint8Array]>): WsConnectionInstance;
}
interface WsConnectionInstance {
    send(frame: WsFrame): void;
    recv(): WsFrame;
    close(code?: number, reason?: string): void;
}
/** i32 offsets into the control section. */
declare const WS_CTRL_SIGNAL = 0;
declare const WS_CTRL_ERR_CODE = 1;
declare const WS_CTRL_RES_1 = 2;
declare const WS_CTRL_RES_2 = 3;
declare const WS_CTRL_RESERVED_A = 4;
declare const WS_CTRL_RESERVED_B = 5;
declare const WS_CTRL_ERR_MSG_LEN = 6;
declare const WS_CTRL_RESERVED_C = 7;
/** Number of i32 slots in the control section. */
declare const WS_CTRL_SLOTS = 8;
/** Byte offset where the data section starts. */
declare const WS_DATA_OFFSET: number;
/** Signal values written to WS_CTRL_SIGNAL. */
declare const WS_SIGNAL_PENDING = 0;
declare const WS_SIGNAL_READY = 1;
/** Frame kind values written to WS_CTRL_RES_1 by `recv` responses. */
declare const WS_FRAME_TEXT = 0;
declare const WS_FRAME_BINARY = 1;
/**
 * Error codes. Numeric taxonomy mirrors the WIT `error-category`
 * variants in `wasmos:runtime/types` — same as the HTTP protocol
 * (kept inline rather than shared so the two protocol modules stay
 * independently understandable).
 */
declare const WS_ERR_OK = 0;
declare const WS_ERR_TIMEOUT = 1;
declare const WS_ERR_NETWORK = 2;
declare const WS_ERR_INVALID_ARG = 3;
declare const WS_ERR_TOO_LARGE = 4;
declare const WS_ERR_UNSUPPORTED = 5;
declare const WS_ERR_CLOSED = 6;
declare const WS_ERR_OTHER = 99;
/**
 * Default SAB size — 4 MiB, matching the HTTP transport. Frames
 * larger than this trip WS_ERR_TOO_LARGE on the recv side; callers
 * with bigger-frame use cases bump `bufferBytes` at enable-time.
 */
declare const WS_DEFAULT_BUFFER_BYTES: number;
/** Minimum SAB size — control section + a token of data room. */
declare const WS_MIN_BUFFER_BYTES: number;
interface WsOpenRequestMessage {
    readonly __wasmosWs: 'open';
    readonly sab: SharedArrayBuffer;
    readonly url: string;
    readonly subprotocols?: readonly string[];
    readonly headers?: ReadonlyArray<readonly [string, Uint8Array]>;
}
interface WsSendRequestMessage {
    readonly __wasmosWs: 'send';
    readonly sab: SharedArrayBuffer;
    readonly connId: number;
    readonly frame: WsFrame;
}
interface WsRecvRequestMessage {
    readonly __wasmosWs: 'recv';
    readonly sab: SharedArrayBuffer;
    readonly connId: number;
}
interface WsCloseRequestMessage {
    readonly __wasmosWs: 'close';
    readonly sab: SharedArrayBuffer;
    readonly connId: number;
    readonly code?: number;
    readonly reason?: string;
}
type WsRequestMessage = WsOpenRequestMessage | WsSendRequestMessage | WsRecvRequestMessage | WsCloseRequestMessage;
declare function isWsRequestMessage(msg: unknown): msg is WsRequestMessage;
/**
 * Encode a successful `open` response into the SAB. Writes the
 * assigned connection id into RES_1. Never overflows (no data
 * section written) — always returns `true`.
 */
declare function encodeOpenSuccess(sab: SharedArrayBuffer, connId: number): true;
/**
 * Encode a successful `send` or `close` response. No data-section
 * payload; just flips ERR_CODE to OK.
 */
declare function encodeVoidSuccess(sab: SharedArrayBuffer): true;
/**
 * Encode a successful `recv` response. Frame kind goes in RES_1;
 * payload length goes in RES_2; UTF-8 bytes (text) or raw bytes
 * (binary) fill the data section. Returns `false` on overflow (and
 * has written WS_ERR_TOO_LARGE into the SAB).
 */
declare function encodeRecvSuccess(sab: SharedArrayBuffer, frame: WsFrame): boolean;
/** Write an error into the SAB. Does NOT flip the signal slot. */
declare function writeWsErrorInto(sab: SharedArrayBuffer, errCode: number, message: string): void;
/**
 * Decode an `open` response — returns the assigned connection id on
 * success, throws with a sentinel-carrying message on failure.
 */
declare function decodeOpenResponse(sab: SharedArrayBuffer): number;
/**
 * Decode a `send` or `close` response — returns nothing on success,
 * throws on failure.
 */
declare function decodeVoidResponse(sab: SharedArrayBuffer): void;
/**
 * Decode a `recv` response — returns the frame on success, throws on
 * failure. The returned Uint8Array (for binary frames) is a fresh
 * copy so the SAB is safe to reuse for the next op.
 */
declare function decodeRecvResponse(sab: SharedArrayBuffer): WsFrame;

export { type WsConnectionCls as A, type WsConnectionInstance as B, type WsFrame as C, type WsOpenRequestMessage as D, type WsRecvRequestMessage as E, type WsRequestMessage as F, type WsSendRequestMessage as G, decodeOpenResponse as H, decodeRecvResponse as I, decodeVoidResponse as J, encodeOpenSuccess as K, encodeRecvSuccess as L, encodeVoidSuccess as M, isWsRequestMessage as N, writeWsErrorInto as O, type WebsocketCtor as W, WS_CTRL_ERR_CODE as a, WS_CTRL_ERR_MSG_LEN as b, WS_CTRL_RESERVED_A as c, WS_CTRL_RESERVED_B as d, WS_CTRL_RESERVED_C as e, WS_CTRL_RES_1 as f, WS_CTRL_RES_2 as g, WS_CTRL_SIGNAL as h, WS_CTRL_SLOTS as i, WS_DATA_OFFSET as j, WS_DEFAULT_BUFFER_BYTES as k, WS_ERR_CLOSED as l, WS_ERR_INVALID_ARG as m, WS_ERR_NETWORK as n, WS_ERR_OK as o, WS_ERR_OTHER as p, WS_ERR_TIMEOUT as q, WS_ERR_TOO_LARGE as r, WS_ERR_UNSUPPORTED as s, WS_FRAME_BINARY as t, WS_FRAME_TEXT as u, WS_MIN_BUFFER_BYTES as v, WS_SIGNAL_PENDING as w, WS_SIGNAL_READY as x, type WebsocketInstance as y, type WsCloseRequestMessage as z };
