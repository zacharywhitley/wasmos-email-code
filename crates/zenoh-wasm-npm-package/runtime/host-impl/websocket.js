// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// @tegmentum/zenoh-wasm — vendored host-impl for zenoh:host/websocket.
//
// This file is a light adaptation of the JSPI-aware host-impl that
// shipped with M5 Phase 5 (browser) and M6 (Node.js). The behaviour is
// identical: Socket wraps a WHATWG-shaped WebSocket, `recv()` returns
// a Promise that resolves on the next inbound frame (JSPI wraps this
// in WebAssembly.Suspending on the guest side, so upstream Zenoh's
// sync-shaped recv suspends the wasm rather than returning would-block
// during the Init/Open handshake), and `Socket.connect(url)` looks up
// a preconnected WebSocket registered via `registerPreconnected(url,
// ws)`.
//
// The package's TypeScript wrapper (dist/session.js) is responsible
// for:
//   * Constructing the WebSocket via the appropriate binding (global
//     WebSocket for browsers / Node ≥ 22.4 / Deno; the `ws` npm
//     package for older Node — the wrapper polyfills globalThis.WebSocket
//     before this module is imported).
//   * Awaiting `open` on that WebSocket.
//   * Calling `registerPreconnected(url, ws)` BEFORE any guest code
//     touches `link-network::connect(url)` — the raw jco-transpiled
//     session module reaches this file via the `--map` flag we set at
//     transpile time; the guest calls `Socket.connect(url)` from inside
//     `zenoh::open`, which looks up the preregistered instance.
//
// The `WebSocket.OPEN` reference in `send()` uses the global constant.
// The `ws` npm package's `WebSocket` class exposes the same numeric
// value (1), and browsers / Node's undici implementation match WHATWG
// exactly, so this shape stays byte-compatible.
//
// See:
//   * docs/milestone-5-p5-browser-session.md §3 for the JSPI/would-block
//     analysis.
//   * docs/milestone-6-node-session.md §3 for the browser/Node parity
//     verification (this file was byte-identical across the two demos
//     via a symlink).
//   * docs/milestone-7-npm-package.md for how this file is shipped in
//     the npm package.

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
      if (!bytes) return;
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
          val: `websocket error event on ${this._url}`,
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
    // Look up OPEN via the WebSocket constructor exposed on the ws
    // instance itself (WHATWG makes the numeric constants available on
    // both the class and every instance). This avoids a hard dep on
    // globalThis.WebSocket — the `ws` npm package's WebSocket exposes
    // .OPEN just fine, and browsers / undici do too. Fallback to the
    // literal 1 for exotic implementations.
    const OPEN = (this._ws.constructor && this._ws.constructor.OPEN) ?? 1;
    if (this._ws.readyState !== OPEN) {
      throw {
        tag: 'invalid-state',
        val: `send on non-OPEN socket (readyState=${READY_STATE[this._ws.readyState]})`,
      };
    }
    try {
      // Copy the Uint8Array — jco hands us a view into the wasm linear
      // memory, and the WebSocket.send call may need to hold the bytes
      // past this JS stack frame.
      this._ws.send(new Uint8Array(payload));
    } catch (e) {
      throw { tag: 'io', val: `WebSocket.send failed: ${e}` };
    }
  }

  recv() {
    if (this._queue.length > 0) {
      return this._queue.shift();
    }
    if (this._closedError) {
      throw this._closedError;
    }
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
