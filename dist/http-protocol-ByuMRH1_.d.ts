import { W as WasmosHostHttpRequest, a as WasmosHostHttpResponse } from './http-types-B3ypCV_8.js';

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

/** i32 offsets into the control section. */
declare const CTRL_SIGNAL = 0;
declare const CTRL_STATUS = 1;
declare const CTRL_ERR_CODE = 2;
declare const CTRL_NUM_HEADERS = 3;
declare const CTRL_HEADERS_LEN = 4;
declare const CTRL_BODY_LEN = 5;
declare const CTRL_ERR_MSG_LEN = 6;
declare const CTRL_RESERVED = 7;
/** Number of i32 slots in the control section. */
declare const CTRL_SLOTS = 8;
/** Byte offset where the data section starts. */
declare const DATA_OFFSET: number;
/** Signal values written to CTRL_SIGNAL. */
declare const SIGNAL_PENDING = 0;
declare const SIGNAL_READY = 1;
/**
 * Error codes written to CTRL_ERR_CODE. Numeric taxonomy mirrors the
 * WIT `error-category` variants in `wasmos:runtime/types`. Kept
 * inline here rather than pulled from a shared enum because this
 * module is intentionally standalone.
 */
declare const ERR_OK = 0;
declare const ERR_TIMEOUT = 1;
declare const ERR_NETWORK = 2;
declare const ERR_INVALID_ARG = 3;
declare const ERR_TOO_LARGE = 4;
declare const ERR_UNSUPPORTED = 5;
declare const ERR_OTHER = 99;
/** Default SAB size — 4 MiB. Enough for typical API responses; the
 *  writer signals `ERR_TOO_LARGE` if a response wouldn't fit. */
declare const DEFAULT_BUFFER_BYTES: number;
/** Minimum SAB size — control section + a token bit of data. */
declare const MIN_BUFFER_BYTES: number;
/**
 * The message envelope thread A sends to thread B. Structured-clone-
 * safe: primitives, arrays, Uint8Array, and SharedArrayBuffer all
 * round-trip cleanly across a MessagePort.
 *
 * The discriminator field is namespaced so the parent's shared
 * `'message'` handler can distinguish these from other traffic
 * (e.g. test-orchestration messages).
 */
interface HttpFetchRequestMessage {
    readonly __wasmosHttp: 'fetch';
    readonly sab: SharedArrayBuffer;
    readonly req: WasmosHostHttpRequest;
}
declare function isHttpFetchRequestMessage(msg: unknown): msg is HttpFetchRequestMessage;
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
declare function encodeResponseSuccess(sab: SharedArrayBuffer, status: number, headers: ReadonlyArray<readonly [string, Uint8Array]>, body: Uint8Array): boolean;
/** Write an error into the SAB. Does NOT flip the signal slot. */
declare function writeErrorInto(sab: SharedArrayBuffer, errCode: number, message: string): void;
/**
 * Decode whatever the SAB currently holds. On success returns the
 * response record; on error throws with a sentinel-carrying message
 * so adapter-wasm-cm's Layer-2 mapper classifies the throw correctly.
 *
 * The signal slot is NOT read here — the caller has already
 * observed it (via Atomics.wait) before calling.
 */
declare function decodeResponse(sab: SharedArrayBuffer): WasmosHostHttpResponse;

export { CTRL_BODY_LEN as C, DATA_OFFSET as D, ERR_INVALID_ARG as E, type HttpFetchRequestMessage as H, MIN_BUFFER_BYTES as M, SIGNAL_PENDING as S, CTRL_ERR_CODE as a, CTRL_ERR_MSG_LEN as b, CTRL_HEADERS_LEN as c, CTRL_NUM_HEADERS as d, CTRL_RESERVED as e, CTRL_SIGNAL as f, CTRL_SLOTS as g, CTRL_STATUS as h, DEFAULT_BUFFER_BYTES as i, ERR_NETWORK as j, ERR_OK as k, ERR_OTHER as l, ERR_TIMEOUT as m, ERR_TOO_LARGE as n, ERR_UNSUPPORTED as o, SIGNAL_READY as p, decodeResponse as q, encodeResponseSuccess as r, isHttpFetchRequestMessage as s, writeErrorInto as w };
