// wasi:io adopt-lane provider — the peer follow-on that unblocks
// wasi-http-impl.js's incoming-body.stream() and
// future-incoming-response.subscribe() throws. See
// docs/xet-wasm-http-fetching-guest.md.
//
// # What this satisfies
//
// The cognition-model-component (from xet-wasm) imports:
//   - wasi:io/poll @ 0.2.3    — pollable.block (1 func)
//   - wasi:io/error @ 0.2.3   — resource-only, 0 funcs
//   - wasi:io/streams @ 0.2.3 — 7 funcs (see STREAMS_NAMES)
//
// Wire ordering was verified against
// `wasm-tools component wit target/wasm32-wasip1/release/cognition_model_component.wasm`
// on ~/git/xet-wasm — the composed component embeds ONLY the funcs it
// actually calls, in original WIT declaration order.
//
// # Registration helpers (called from wasi-http-impl.js)
//
//   registerInMemoryInputStream(bytes)  -> handle
//     Returns an input-stream handle whose `read` / `blocking-read`
//     yield chunks from an in-memory Uint8Array (buffered response
//     body). `subscribe` returns an always-ready pollable — the buffer
//     is always fully populated because sync XHR completed before the
//     future-incoming-response was minted.
//
//   registerReadyPollable() -> handle
//     Returns a no-op pollable handle. `block()` returns immediately;
//     there is nothing to wait on since our sync-XHR response is
//     already resident. This is the trivial case; a real polling
//     implementation would need wasi:io/poll's `poll` list-function
//     (not imported by cognition-model-component and therefore not
//     wired here).

import { decodeFrame, encodeFrame, val } from './codec.js';

// ── Wire ordering (from `wasm-tools component wit` on cognition_model_component.wasm) ──
//
// The composed component's WIT extract shows only the methods it
// actually calls. Wire slots follow that declaration order.

const POLL_NAMES = [
  '[method]pollable.block',
];
export const WASI_IO_POLL_NUM_FUNCS = POLL_NAMES.length; // 1

const ERROR_NAMES = [];
export const WASI_IO_ERROR_NUM_FUNCS = ERROR_NAMES.length; // 0

// Default STREAMS_NAMES order — historically pinned against
// cognition-model-component's declaration order (input-stream
// methods first). Callers with a different composed .wasm can
// hand a NAMES override to `makeWasiIoStreamsRouter` — e.g. the
// image-classify-litert row's composed .wasm declares
// output-stream methods first, then input-stream methods.
// Verified via `wasm-tools print` on the runtime.wasm.
const STREAMS_NAMES_DEFAULT = [
  '[method]input-stream.read',
  '[method]input-stream.blocking-read',
  '[method]input-stream.subscribe',
  '[method]output-stream.check-write',
  '[method]output-stream.write',
  '[method]output-stream.blocking-write-and-flush',
  '[method]output-stream.blocking-flush',
];
export const WASI_IO_STREAMS_NUM_FUNCS = STREAMS_NAMES_DEFAULT.length; // 7

// Composed-.wasm-specific override for image-classify-litert.
// Type 6 in the .wasm declares in this order:
//   0 output-stream.check-write
//   1 output-stream.write
//   2 output-stream.blocking-write-and-flush
//   3 output-stream.blocking-flush
//   4 input-stream.read
//   5 input-stream.blocking-read
//   6 input-stream.subscribe
export const STREAMS_NAMES_OUTPUT_FIRST = [
  '[method]output-stream.check-write',
  '[method]output-stream.write',
  '[method]output-stream.blocking-write-and-flush',
  '[method]output-stream.blocking-flush',
  '[method]input-stream.read',
  '[method]input-stream.blocking-read',
  '[method]input-stream.subscribe',
];

export const WASI_IO_POLL_INTERFACE = 'wasi:io/poll@0.2.3';
export const WASI_IO_ERROR_INTERFACE = 'wasi:io/error@0.2.3';
export const WASI_IO_STREAMS_INTERFACE = 'wasi:io/streams@0.2.3';

// ── Resource tables ──────────────────────────────────────────────────

let _nextHandle = 1;
function _mint() { return _nextHandle++; }

/**
 * input-stream table.
 * Entry shape: { kind: 'bytes', bytes: Uint8Array, cursor: number }
 */
const _inputStreams = new Map();

/**
 * output-stream table (unused today — cognition-model-component only
 * calls input-stream + pollable, but the interface has to satisfy
 * runtime typechecks so the constructor arm is registered).
 */
const _outputStreams = new Map();

/**
 * pollable table.
 * Entry shape: { kind: 'ready' }  (the only variety we hand out — our
 * XHR is always synchronous, so every subscribe-shaped call resolves
 * to an always-ready pollable).
 */
const _pollables = new Map();

// ── Registration helpers (called from wasi-http-impl.js) ────────────

/**
 * Register a bytes-backed input-stream and return its resource handle.
 * The guest can `read` / `blocking-read` off it until exhausted;
 * further reads return `stream-error::closed`.
 *
 * @param {Uint8Array|ArrayBufferLike|Iterable<number>} bytes
 * @returns {number} input-stream handle
 */
export function registerInMemoryInputStream(bytes) {
  const buf = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? []);
  const h = _mint();
  _inputStreams.set(h, { kind: 'bytes', bytes: buf, cursor: 0 });
  return h;
}

/**
 * Register an always-ready pollable and return its resource handle.
 * `block()` returns immediately.
 *
 * @returns {number} pollable handle
 */
export function registerReadyPollable() {
  const h = _mint();
  _pollables.set(h, { kind: 'ready' });
  return h;
}

// ── stream-error variant helpers ────────────────────────────────────
//
// wasi:io/streams stream-error is a 2-arm variant:
//   0: last-operation-failed(error)
//   1: closed
// We only ever emit `closed` from this scaffold — real underlying
// errors would need a wasi:io/error resource handle, which the
// error interface deliberately doesn't hand out.

function _streamErrClosed() {
  return val.variant('closed', 1, null);
}

// ── wasi:io/poll router ──────────────────────────────────────────────

export function makeWasiIoPollRouter() {
  return (funcIdx, argsFrame) => {
    const name = POLL_NAMES[funcIdx] || `<unknown ${funcIdx}>`;
    switch (name) {
      case '[method]pollable.block': {
        // No-op: our pollables are always ready by construction.
        return encodeFrame([]);
      }
      default:
        throw `wasi:io/poll: unknown func ${name} (idx=${funcIdx})`;
    }
  };
}

// ── wasi:io/error router ─────────────────────────────────────────────
//
// Zero methods — the wit exposes only the `error` resource type. The
// runtime-guest still expects an interface record so it can grant
// resource-type handles; a router with numFuncs=0 satisfies that
// without ever being called.

export function makeWasiIoErrorRouter() {
  return (funcIdx, _argsFrame) => {
    throw `wasi:io/error: has no methods (idx=${funcIdx})`;
  };
}

// ── wasi:io/streams router ───────────────────────────────────────────

export function makeWasiIoStreamsRouter(opts = {}) {
  const trace = process?.env?.WASI_FS_TRACE === '1';
  const names = Array.isArray(opts.names) ? opts.names : STREAMS_NAMES_DEFAULT;
  return (funcIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    const name = names[funcIdx] || `<unknown ${funcIdx}>`;
    if (trace) {
      // eslint-disable-next-line no-console
      console.error(`[wasi-io] ${name}(${JSON.stringify(args, (k, v) => typeof v === 'bigint' ? String(v) + 'n' : v).slice(0, 200)})`);
    }
    switch (name) {
      case '[method]input-stream.read':
      case '[method]input-stream.blocking-read': {
        const h = args[0]?.val >>> 0;
        const len = Number(args[1]?.val ?? 0n);
        const s = _inputStreams.get(h);
        if (!s || s.kind !== 'bytes') {
          return encodeFrame([val.err(_streamErrClosed())]);
        }
        const remaining = s.bytes.length - s.cursor;
        if (remaining <= 0) {
          // EOF — return err(closed). Some guests then call read
          // again; others (LiteRT bench) handle the close signal.
          return encodeFrame([val.err(_streamErrClosed())]);
        }
        const take = Math.min(len, remaining);
        const slice = s.bytes.subarray(s.cursor, s.cursor + take);
        s.cursor += take;
        return encodeFrame([val.ok(val.listU8(slice))]);
      }
      case '[method]input-stream.subscribe': {
        // Our bytes-backed streams are always ready — hand back a
        // pollable that no-ops on block(). Guest code that polls this
        // gets a synchronous ready signal.
        const ph = registerReadyPollable();
        return encodeFrame([val.own(ph)]);
      }
      case '[method]output-stream.check-write': {
        // Report a large writable budget — LiteRT's model-load log
        // writes a few KB and check-write returning 0 forces the
        // guest into a subscribe/retry loop that has produced
        // "payload missing" traps deep in the codec chain. A
        // saturated budget matches what a real wasi-cli/stdout
        // would report and gets the write through without polling.
        return encodeFrame([val.ok(val.u64(0x100000000n))]);
      }
      case '[method]output-stream.write':
      case '[method]output-stream.blocking-write-and-flush': {
        // Silently accept + discard. Return unit ok.
        return encodeFrame([val.ok(null)]);
      }
      case '[method]output-stream.blocking-flush': {
        return encodeFrame([val.ok(null)]);
      }
      default:
        throw `wasi:io/streams: unknown func ${name} (idx=${funcIdx})`;
    }
  };
}
