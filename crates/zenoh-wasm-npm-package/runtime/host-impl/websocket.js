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

// -------------------------------------------------------------------
// M15 wake injection.
//
// Background: under JSPI (Node ≥ 22.4 + jco --async-mode jspi), the
// wasm guest's `zenoh:host/websocket.recv` call is wrapped in
// WebAssembly.Suspending — the guest task stack suspends until the
// Promise this class returns from `recv()` resolves. During that
// suspension, tokio's current-thread scheduler cannot poll its timer
// wheel; wall-clock advances but wheel entries do NOT fire until
// the recv resolves. See docs/milestone-15-verify-h8.md for the
// isolated H8 reproduction (`sleep(500ms)` registered before a 5s
// suspending recv fires at recv-return time, not the 530ms deadline).
//
// The wake fix: this file periodically resolves any pending recv
// Promise with `undefined` — the guest's WIT signature is
// `recv() -> result<option<list<u8>>, ws-error>`, so `undefined`
// marshals as `Ok(None)`, and the ws-browser-component turns that
// into a `LinkError::Other("would-block")` on the guest side. The
// M15 PortableLink adapter (crates/zenoh-wasm-link-external) catches
// that would-block, calls `tokio::task::yield_now().await`, and
// retries. The yield is what actually gives the scheduler a poll
// window; the wake is what triggers the yield to happen.
//
// See docs/milestone-15-verify-wake.md for the empirical results
// (wake alone: no effect; wake + yield_now: 5084ms → 1687ms marker).
//
// Interval: 800ms default. Bounds the maximum stall to ~2 × 800ms
// = 1600ms (empirically observed in the reproducer) — comfortably
// below the router's 10-second KeepAlive lease expiry. Overridable
// via env `ZENOH_WAKE_INTERVAL_MS` for tuning; the wrapper also
// exposes `setWakeIntervalMs(n)` should the consumer prefer that.
// -------------------------------------------------------------------

let WAKE_INTERVAL_MS = (() => {
  try {
    const v = globalThis?.process?.env?.ZENOH_WAKE_INTERVAL_MS;
    if (v) {
      const n = parseInt(v, 10);
      if (Number.isFinite(n) && n > 0) return n;
    }
  } catch (_e) { /* browsers without process.env */ }
  return 800;
})();

export function setWakeIntervalMs(ms) {
  if (!Number.isFinite(ms) || ms <= 0) {
    throw new Error(`setWakeIntervalMs: bad interval ${ms}`);
  }
  WAKE_INTERVAL_MS = ms;
}

export function getWakeIntervalMs() {
  return WAKE_INTERVAL_MS;
}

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

    // M15 wake injection: every WAKE_INTERVAL_MS, if a recv Promise
    // is pending (guest task is JSPI-suspended on it), resolve it
    // with `undefined` so the guest's WIT recv returns Ok(None) and
    // the ws-browser-component surfaces would-block. The PortableLink
    // adapter absorbs would-block with yield_now, giving tokio's
    // wheel a poll cycle.
    //
    // If NO recv is pending (queue has data, or guest is doing
    // something else), the tick is a no-op — no synthetic frame
    // reaches the guest.
    //
    // Cleared on _onClose and close(); no leak on socket teardown.
    this._wakeInterval = setInterval(() => {
      if (this._pendingResolve) {
        const r = this._pendingResolve;
        this._pendingResolve = null;
        this._pendingReject = null;
        r(undefined); // WIT None → guest's ws-browser-component → LinkError::Other("would-block")
      }
    }, WAKE_INTERVAL_MS);

    // In Node, unref() the timer so it doesn't keep the process alive.
    // Browsers don't have unref(); guard against it.
    if (this._wakeInterval && typeof this._wakeInterval.unref === 'function') {
      this._wakeInterval.unref();
    }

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
      // M15: stop wake injection on socket close.
      if (this._wakeInterval) {
        clearInterval(this._wakeInterval);
        this._wakeInterval = null;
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
      // M15: stop wake injection on socket error too — the socket is
      // effectively dead, no point waking a corpse.
      if (this._wakeInterval) {
        clearInterval(this._wakeInterval);
        this._wakeInterval = null;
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
    // M15: explicit close path — also stop wake injection. The
    // _onClose handler above covers the peer-close and browser-
    // triggered paths; this covers guest-initiated close.
    if (this._wakeInterval) {
      clearInterval(this._wakeInterval);
      this._wakeInterval = null;
    }
  }
}
