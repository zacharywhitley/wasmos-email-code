// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2b-ws — reference impl of zenoh:host/websocket
// for browsers. jco transpile emits ES modules that
//   import { Socket } from 'zenoh:host/websocket';
// which we resolve to this file via
//   jco transpile ... --map 'zenoh:host/websocket=./host-impl/websocket.js'
// See docs/milestone-5-p2b-ws-browser-component.md for the design record.
//
// Preconnect-by-URL contract (see wit/deps/host/websocket.wit): the
// driver constructs a `new WebSocket(url)`, awaits onopen, then calls
// `registerPreconnected(url, ws)` before invoking guest code that
// reaches Socket.connect(url). Socket.connect does NOT initiate a new
// handshake — that would need to block until onopen, which is
// impossible from a synchronous WIT import without JSPI.
//
// Error convention: methods that fail throw a plain object shaped like
// { tag: '<variant>', val?: '<msg>' }. jco's generated bindings
// forward these through getErrorPayload() into the guest's Result::Err.
// Throwing an Error subclass would trap the guest — reserve that for
// bugs, not for expected error paths.

// URL → live WebSocket registry. Cleared by unregisterPreconnected
// after the socket is adopted so the same URL isn't handed out twice.
const preconnected = new Map();

/**
 * Register an already-open WebSocket under a URL. Call from the
 * driver AFTER awaiting the socket's onopen event.
 */
export function registerPreconnected(url, ws) {
  preconnected.set(url, ws);
}

/**
 * Remove a preregistered socket without adopting it. Not typically
 * needed — Socket.connect removes on successful adoption — but useful
 * for teardown paths that want to release the URL slot.
 */
export function unregisterPreconnected(url) {
  preconnected.delete(url);
}

// Map WebSocket.readyState (0..3) → the WIT ready-state enum
// (matched case-by-case at the JS layer since jco represents enum
// values as strings in JS).
const READY_STATE = ['connecting', 'open', 'closing', 'closed'];

/**
 * Resource impl of zenoh:host/websocket.socket. jco expects the
 * class name to match the WIT resource name and the export to be
 * on `Socket` — the transpiled binding does an
 * `import { Socket } from 'zenoh:host/websocket'` and later checks
 * `Object.create(Socket.prototype)` at handle-lift time.
 */
export class Socket {
  // Private-by-convention. The JS class-fields proposal has landed
  // in Node 12+ so we could use `#ws`, but keeping the underscore
  // convention makes this file trivially inspectable from the browser
  // devtools console when debugging.

  /**
   * Look up a preregistered WebSocket by URL. Throws WsError shape
   * on failure — jco's transpiled binding maps thrown values into
   * result::err at the ABI level.
   */
  static connect(url) {
    const ws = preconnected.get(url);
    if (!ws) {
      throw {
        tag: 'invalid-state',
        val: `no preregistered websocket for ${url}; call registerPreconnected(url, ws) first`,
      };
    }
    // Consume the registration so the same URL can't be adopted twice.
    preconnected.delete(url);
    return new Socket(ws, url);
  }

  constructor(ws, url) {
    this._ws = ws;
    this._url = url;
    // Inbound message queue populated by onmessage. Producer is the
    // JS event loop; consumer is recv().
    this._queue = [];
    // Terminal state — once set, recv() returns Err(closed) after the
    // queue drains. Populated by onclose or onerror.
    this._closedError = null;

    // Force ArrayBuffer binaryType so onmessage.data is directly
    // slice-able. Safe to set after construction because
    // registerPreconnected is called only after the socket is open,
    // and by that time there are no pending data messages we could
    // mis-decode as Blob.
    this._ws.binaryType = 'arraybuffer';

    this._onMessage = (evt) => {
      const data = evt.data;
      if (data instanceof ArrayBuffer) {
        this._queue.push(new Uint8Array(data));
      } else if (ArrayBuffer.isView(data)) {
        // Guard for peers that (against spec) send TypedArray. Coerce
        // to a fresh Uint8Array so ownership is unambiguous.
        this._queue.push(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      }
      // Non-binary frames silently dropped — the guest speaks
      // Zenoh-style binary framing end-to-end.
    };

    this._onClose = (_evt) => {
      // Preserve the earliest terminal reason. The guest's recv()
      // will drain queued messages first, then see Err(closed).
      if (!this._closedError) {
        this._closedError = { tag: 'closed' };
      }
    };

    this._onError = (_evt) => {
      // Browsers deliberately hide the underlying network error for
      // privacy. Best we can do is note that an error event fired;
      // upstream operator debugging happens against the driver's
      // WebSocket devtools panel, not through this string.
      if (!this._closedError) {
        this._closedError = {
          tag: 'io',
          val: `browser websocket error event on ${this._url}`,
        };
      }
    };

    this._ws.addEventListener('message', this._onMessage);
    this._ws.addEventListener('close', this._onClose);
    this._ws.addEventListener('error', this._onError);
  }

  readyState() {
    return READY_STATE[this._ws.readyState] || 'closed';
  }

  send(payload) {
    if (this._ws.readyState !== WebSocket.OPEN) {
      throw {
        tag: 'invalid-state',
        val: `send on non-OPEN socket (readyState=${READY_STATE[this._ws.readyState]})`,
      };
    }
    try {
      // WebSocket.send accepts Uint8Array directly. jco hands us a
      // Uint8Array view into WASM linear memory — .send() copies it
      // into the WebSocket outbound buffer synchronously.
      this._ws.send(payload);
    } catch (e) {
      throw { tag: 'io', val: `WebSocket.send failed: ${e}` };
    }
  }

  recv() {
    // Fast path: something already queued. Pop and return.
    if (this._queue.length > 0) {
      return this._queue.shift();
    }
    // Terminal state: no more data will come. This matches the WIT
    // contract that Err(closed) is only returned once the queue is
    // drained.
    if (this._closedError) {
      throw this._closedError;
    }
    // No data, socket still live. Return undefined → maps to
    // option::none at the ABI. Guest surfaces this as
    // LinkError::Other("would-block") to its caller; the JS driver
    // then yields to the event loop and retries.
    return undefined;
  }

  close() {
    // Idempotent per WIT contract — WebSocket.close on an already-
    // closed socket is a no-op per the WHATWG spec.
    try {
      // 1000 = "Normal Closure" (RFC 6455 §7.4.1). Matches the M4c
      // BrowserWsLink and upstream Zenoh's WS link.
      this._ws.close(1000);
    } catch (e) {
      throw { tag: 'io', val: `WebSocket.close failed: ${e}` };
    }
    // Detach listeners so a stray late-fire doesn't push into a
    // queue nothing will drain. onclose will still fire after this
    // synchronous close call returns, but we've already unhooked our
    // handler.
    this._ws.removeEventListener('message', this._onMessage);
    this._ws.removeEventListener('close', this._onClose);
    this._ws.removeEventListener('error', this._onError);

    // Ensure recv() surfaces Err(closed) even if onclose was
    // suppressed by the listener detach above.
    if (!this._closedError) {
      this._closedError = { tag: 'closed' };
    }
  }
}
