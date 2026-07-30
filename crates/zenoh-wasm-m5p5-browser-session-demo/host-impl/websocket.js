// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 5 — reference impl of zenoh:host/websocket for the
// COMPOSED session-component + ws-browser composition, transpiled via
// jco `--async-mode jspi` with `[method]socket.recv` marked as async.
//
// # Why this file exists alongside the Phase 2b-ws host-impl
//
// The Phase 2b-ws host-impl at
// `crates/zenoh-wasm-link-ws-browser-component/host-impl/websocket.js`
// implements `recv` synchronously — returns `undefined` (option::none)
// when the JS queue is empty, expecting the caller to yield via
// setTimeout in a JS driver loop. That shape works when a driver.js
// owns the outer read loop (as Phase 2b-ws does), but breaks the
// moment `recv` is called from inside a guest-owned `zenoh::open`
// (Init/Open handshake) — upstream Zenoh's `recv_batch` treats any
// Err(would-block) from the link as a transport failure and kills the
// connection before the peer's InitAck can even arrive.
//
// This impl is JSPI-aware: `recv()` returns a Promise that resolves
// when either (a) the JS queue has a message, or (b) the socket is
// closed (in which case it throws `{tag:'closed'}`). jco's
// --async-mode jspi transpile wraps the [method]socket.recv import in
// a `WebAssembly.Suspending` shim, so the guest's sync recv call
// suspends the wasm at the JSPI level until the promise resolves.
// The guest never sees would-block.
//
// # Preconnect contract preserved
//
// `Socket::connect(url)` still looks up a preregistered WebSocket
// keyed by the URL string. Callers preconnect a WS, await its
// onopen, then call `registerPreconnected(url, ws)` before invoking
// any guest code that reaches `link-network::connect(url)`.
//
// # Firefox JSPI requirement
//
// This impl requires JSPI-capable JavaScript in the host. Firefox
// enables JSPI via the pref
// `javascript.options.wasm_js_promise_integration=true` — set by
// the geckodriver capabilities in the m5p5 orchestrator. Chrome 137+
// enables it by default. See docs/milestone-5-p5-browser-session.md
// for the full JSPI adoption note (Phase 4 forewarning (c) resolution).

const preconnected = new Map();

export function registerPreconnected(url, ws) {
  preconnected.set(url, ws);
}

export function unregisterPreconnected(url) {
  preconnected.delete(url);
}

const READY_STATE = ['connecting', 'open', 'closing', 'closed'];

export class Socket {
  static connect(url) {
    const ws = preconnected.get(url);
    if (!ws) {
      throw {
        tag: 'invalid-state',
        val: `no preregistered websocket for ${url}; call registerPreconnected(url, ws) first`,
      };
    }
    preconnected.delete(url);
    return new Socket(ws, url);
  }

  constructor(ws, url) {
    this._ws = ws;
    this._url = url;
    this._queue = [];
    this._closedError = null;
    // Pending resolver for a `recv()` promise that's currently waiting
    // on data. At most one — recv is not re-entrantly awaited by the
    // guest (each read completes before the guest issues another).
    this._pendingResolve = null;
    this._pendingReject = null;

    this._ws.binaryType = 'arraybuffer';

    this._onMessage = (evt) => {
      const data = evt.data;
      let bytes = null;
      if (data instanceof ArrayBuffer) {
        bytes = new Uint8Array(data);
      } else if (ArrayBuffer.isView(data)) {
        bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      }
      if (!bytes) return; // silently drop non-binary frames
      // If someone is currently awaiting a recv(), hand the bytes
      // directly. Otherwise enqueue for the next recv() call.
      if (this._pendingResolve) {
        const r = this._pendingResolve;
        this._pendingResolve = null;
        this._pendingReject = null;
        r(bytes);
      } else {
        this._queue.push(bytes);
      }
    };

    this._onClose = (_evt) => {
      if (!this._closedError) {
        this._closedError = { tag: 'closed' };
      }
      // Fail any pending recv so the guest sees Err(closed) instead of
      // hanging forever on the JSPI suspend point.
      if (this._pendingReject) {
        const r = this._pendingReject;
        this._pendingReject = null;
        this._pendingResolve = null;
        r(this._closedError);
      }
    };

    this._onError = (_evt) => {
      if (!this._closedError) {
        this._closedError = {
          tag: 'io',
          val: `browser websocket error event on ${this._url}`,
        };
      }
      if (this._pendingReject) {
        const r = this._pendingReject;
        this._pendingReject = null;
        this._pendingResolve = null;
        r(this._closedError);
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
      // Copy the Uint8Array — jco hands us a view into the wasm linear
      // memory, and the WebSocket.send call may need to hold the bytes
      // past this JS stack frame. Copying avoids a memory-safety hazard
      // if the wasm mutates the underlying buffer before the send
      // completes on the wire.
      this._ws.send(new Uint8Array(payload));
    } catch (e) {
      throw { tag: 'io', val: `WebSocket.send failed: ${e}` };
    }
  }

  // JSPI-aware recv: returns a Promise that resolves to a Uint8Array
  // when data is available. If the queue already has data, returns
  // immediately. If the socket is already closed with no buffered
  // data, rejects with the terminal error.
  //
  // The transpiled binding wraps this call in WebAssembly.Suspending
  // (see js-out/session-browser.js `trampoline13`). The guest's
  // sync-shaped `Socket::recv() -> result<option<list<u8>>, ws-error>`
  // suspends the wasm until this promise resolves. The `option`
  // wrapping in the WIT is never `None` under this JSPI-aware impl —
  // we always suspend rather than return "no data yet". The guest
  // therefore never surfaces the "would-block" LinkError that would
  // otherwise kill the Zenoh Init/Open handshake.
  recv() {
    // Fast path: buffered data already present.
    if (this._queue.length > 0) {
      return this._queue.shift();
    }
    // Fast path: socket already closed. Reject.
    if (this._closedError) {
      throw this._closedError;
    }
    // Slow path: no data yet, socket still live. Install a resolver
    // that _onMessage/_onClose/_onError will invoke.
    return new Promise((resolve, reject) => {
      this._pendingResolve = resolve;
      this._pendingReject = reject;
    });
  }

  close() {
    try {
      this._ws.close(1000);
    } catch (e) {
      throw { tag: 'io', val: `WebSocket.close failed: ${e}` };
    }
    this._ws.removeEventListener('message', this._onMessage);
    this._ws.removeEventListener('close', this._onClose);
    this._ws.removeEventListener('error', this._onError);
    if (!this._closedError) {
      this._closedError = { tag: 'closed' };
    }
    if (this._pendingReject) {
      const r = this._pendingReject;
      this._pendingReject = null;
      this._pendingResolve = null;
      r(this._closedError);
    }
  }
}
