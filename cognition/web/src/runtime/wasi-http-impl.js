// wasi:http adopt-lane provider — cognition-model-component (from
// xet-wasm) imports wasi:http/types + wasi:http/outgoing-handler so
// its guest-side resolve path can HTTP-fetch when the local CAS
// misses. This module supplies the JS-side impl.
//
// # Status
//
// **Live end-to-end.** handle() fires a real fetch, the response
// bytes flow back to the guest as a wasi:io/streams input-stream,
// and future-incoming-response.subscribe returns a ready pollable.
// The two former throws are gone — wasi:io/streams + wasi:io/poll
// are satisfied by web/src/runtime/wasi-io-impl.js's
// registerInMemoryInputStream / registerReadyPollable helpers.
//
// What works end-to-end:
//   - Interface + numFuncs registration for wasi:http/types +
//     wasi:http/outgoing-handler + wasi:io/{poll,error,streams}.
//   - fields.constructor / outgoing-request.constructor + all 4
//     outgoing-request setters.
//   - outgoing-handler.handle() — sync XMLHttpRequest, stashes raw
//     response bytes as a Uint8Array on the future.
//   - incoming-response.status / consume — hand the bytes off to a
//     bytes-backed incoming-body.
//   - incoming-body.stream — returns a wasi:io/streams input-stream
//     handle registered on the wasi:io satisfier.
//   - future-incoming-response.subscribe — returns a ready pollable.
//   - future-incoming-response.get — settled in a single shot.
//
// # Compromise
//
// Sync XMLHttpRequest blocks the main thread for the duration of the
// fetch. This is deliberate: cognition-model-component's `resolve`
// path is synchronous (it doesn't `.await`), so the JS-side impl of
// wasi:http/outgoing-handler needs a synchronous fetch. Async fetch
// + JSPI suspension would work but requires the composed component
// to import an async-flavoured hostcall bridge, which xet-wasm does
// not currently emit.

import { decodeFrame, encodeFrame, val } from './codec.js';
import {
  registerInMemoryInputStream,
  registerReadyPollable,
} from './wasi-io-impl.js';

// ── Wire ordering (from `wasm-tools component wit` on cognition_model_component.wasm) ──

const HTTP_TYPES_NAMES = [
  '[constructor]fields',
  '[constructor]outgoing-request',
  '[method]outgoing-request.set-method',
  '[method]outgoing-request.set-path-with-query',
  '[method]outgoing-request.set-scheme',
  '[method]outgoing-request.set-authority',
  '[method]incoming-response.status',
  '[method]incoming-response.consume',
  '[method]incoming-body.stream',
  '[method]future-incoming-response.subscribe',
  '[method]future-incoming-response.get',
];
export const HTTP_TYPES_NUM_FUNCS = HTTP_TYPES_NAMES.length; // 11

const HTTP_OUTGOING_HANDLER_NAMES = ['handle'];
export const HTTP_OUTGOING_HANDLER_NUM_FUNCS = HTTP_OUTGOING_HANDLER_NAMES.length; // 1

export const HTTP_TYPES_INTERFACE = 'wasi:http/types@0.2.3';
export const HTTP_OUTGOING_HANDLER_INTERFACE = 'wasi:http/outgoing-handler@0.2.3';

// ── Resource tables ──────────────────────────────────────────────────

let _nextHandle = 1;
const _fields = new Map();
const _outgoingRequests = new Map();
const _incomingResponses = new Map();
const _futures = new Map();

function _mint() { return _nextHandle++; }

// Helper: u16 encoder (val.u16 doesn't ship as a factory).
function _u16(v) { return { tag: 'u16', val: v & 0xffff }; }

// ── Types router ─────────────────────────────────────────────────────

export function makeHttpTypesRouter() {
  return (funcIdx, argsFrame) => {
    const args = decodeFrame(argsFrame);
    const name = HTTP_TYPES_NAMES[funcIdx] || `<unknown ${funcIdx}>`;
    switch (name) {
      case '[constructor]fields': {
        const h = _mint();
        _fields.set(h, { entries: [] });
        return encodeFrame([val.own(h)]);
      }
      case '[constructor]outgoing-request': {
        const fieldsHandle = args[0]?.val >>> 0;
        const h = _mint();
        _outgoingRequests.set(h, {
          method: 'GET',
          pathWithQuery: '/',
          scheme: 'https',
          authority: '',
          fields: fieldsHandle,
        });
        return encodeFrame([val.own(h)]);
      }
      case '[method]outgoing-request.set-method': {
        // args[1] = {tag:'variant', val:{case:'get',...}} — take the
        // inner .val.case (the encoded variant's ComponentValue).
        const self = _outgoingRequests.get(args[0]?.val >>> 0);
        const variantVal = args[1]?.val; // {case, caseIndex, payload}
        if (self) self.method = (variantVal?.case || 'get').toUpperCase();
        return encodeFrame([val.ok(null)]);
      }
      case '[method]outgoing-request.set-path-with-query': {
        // args[1] = {tag:'option', val: {tag:'string', val:'/path'} | null}
        // The option wrapper's .val is either the inner ComponentValue
        // wrapper OR null. Unwrap the inner .val to get the raw string.
        const self = _outgoingRequests.get(args[0]?.val >>> 0);
        const inner = args[1]?.val; // {tag:'string', val:'/path'} or null
        const s = inner != null ? inner.val : '/';
        if (self) self.pathWithQuery = s;
        return encodeFrame([val.ok(null)]);
      }
      case '[method]outgoing-request.set-scheme': {
        // args[1] = {tag:'option', val: {tag:'variant', val:{case,...}} | null}
        // scheme is a variant {http, https, other(string)}. Unwrap the
        // option wrapper (args[1].val), then the variant wrapper's .val.
        const self = _outgoingRequests.get(args[0]?.val >>> 0);
        const inner = args[1]?.val; // {tag:'variant', val:{...}} or null
        if (self && inner) {
          const v = inner.val; // {case, caseIndex, payload}
          if (v.case === 'other' && v.payload != null) {
            // payload is a ComponentValue wrapper — unwrap .val for the raw string
            self.scheme = String(v.payload.val || '').toLowerCase();
          } else {
            self.scheme = (v.case || 'https').toLowerCase();
          }
        }
        return encodeFrame([val.ok(null)]);
      }
      case '[method]outgoing-request.set-authority': {
        // args[1] = {tag:'option', val: {tag:'string', val:'host:port'} | null}
        const self = _outgoingRequests.get(args[0]?.val >>> 0);
        const inner = args[1]?.val; // {tag:'string', val:'host'} or null
        const s = inner != null ? inner.val : '';
        if (self) self.authority = s;
        return encodeFrame([val.ok(null)]);
      }
      case '[method]incoming-response.status': {
        const resp = _incomingResponses.get(args[0]?.val >>> 0);
        return encodeFrame([_u16(resp?.status || 0)]);
      }
      case '[method]incoming-response.consume': {
        const resp = _incomingResponses.get(args[0]?.val >>> 0);
        if (!resp) return encodeFrame([val.err(null)]);
        const bh = _mint();
        _incomingResponses.set(bh, { ...resp, isBody: true });
        return encodeFrame([val.ok(val.own(bh))]);
      }
      case '[method]incoming-body.stream': {
        // Hand off the buffered response bytes to the wasi:io/streams
        // satisfier as a bytes-backed input-stream. The guest reads it
        // via wasi:io/streams `input-stream.read` / `blocking-read`.
        const body = _incomingResponses.get(args[0]?.val >>> 0);
        if (!body || !body.bytes) return encodeFrame([val.err(null)]);
        const sh = registerInMemoryInputStream(body.bytes);
        return encodeFrame([val.ok(val.own(sh))]);
      }
      case '[method]future-incoming-response.subscribe': {
        // Our sync XHR is always resolved by the time the guest
        // subscribes — hand back an always-ready pollable.
        const ph = registerReadyPollable();
        return encodeFrame([val.own(ph)]);
      }
      case '[method]future-incoming-response.get': {
        const fh = args[0]?.val >>> 0;
        const fut = _futures.get(fh);
        if (!fut || fut.consumed) return encodeFrame([val.none()]);
        fut.consumed = true;
        if (fut.error) {
          throw `wasi:http/types.future-incoming-response.get: error-code encoding for ${fut.error} — 41-variant error-code encoder not implemented in scaffold`;
        }
        const rh = _mint();
        _incomingResponses.set(rh, fut.response);
        // Wire: Some(Ok(Ok(handle)))
        return encodeFrame([
          val.some(val.ok(val.ok(val.own(rh)))),
        ]);
      }
      default:
        throw `wasi:http/types: unknown func ${name} (idx=${funcIdx})`;
    }
  };
}

// ── outgoing-handler router ──────────────────────────────────────────

export function makeHttpOutgoingHandlerRouter() {
  return (funcIdx, argsFrame) => {
    if (funcIdx !== 0) throw `wasi:http/outgoing-handler: unknown func idx=${funcIdx}`;
    const args = decodeFrame(argsFrame);
    const reqHandle = args[0]?.val >>> 0;
    const req = _outgoingRequests.get(reqHandle);
    if (!req) return encodeFrame([val.err(_errorCodeInternal('unknown request handle'))]);
    const url = `${req.scheme}://${req.authority}${req.pathWithQuery}`;
    console.info(`[wasi:http] fetch ${req.method} ${url} (sync XHR — blocks main thread)`);
    let response;
    try {
      const xhr = new XMLHttpRequest();
      xhr.open(req.method, url, false); // sync
      // Sync XHR on the main thread can't use `arraybuffer` responseType
      // (workers only). The canonical binary-safe workaround is
      // overrideMimeType('text/plain; charset=x-user-defined'), which
      // makes responseText return each raw byte in the low 8 bits of a
      // UTF-16 code unit — losslessly recoverable as `code & 0xff`.
      if (typeof xhr.overrideMimeType === 'function') {
        xhr.overrideMimeType('text/plain; charset=x-user-defined');
      }
      xhr.send();
      const text = xhr.responseText;
      const bytes = new Uint8Array(text.length);
      for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i) & 0xff;
      response = { status: xhr.status, bytes };
    } catch (e) {
      return encodeFrame([val.err(_errorCodeInternal(String(e)))]);
    }
    const fh = _mint();
    _futures.set(fh, { consumed: false, error: null, response });
    return encodeFrame([val.ok(val.own(fh))]);
  };
}

// error-code is a 41-variant enum. Scaffold returns internal-error
// (Some(msg)) — variant index 40 in the wire order per the WIT.
function _errorCodeInternal(msg) {
  return val.variant('internal-error', 40, val.some(val.string(msg)));
}
