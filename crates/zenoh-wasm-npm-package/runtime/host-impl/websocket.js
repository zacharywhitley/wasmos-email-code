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
// M15 wake injection — M16-c polish revision.
//
// Background (M15): under JSPI (Node ≥ 22.4 + jco --async-mode jspi),
// the wasm guest's `zenoh:host/websocket.recv` call is wrapped in
// WebAssembly.Suspending — the guest task stack suspends until the
// Promise this class returns from `recv()` resolves. During that
// suspension, tokio's current-thread scheduler cannot poll its timer
// wheel; wall-clock advances but wheel entries do NOT fire until
// the recv resolves. See docs/milestone-15-verify-h8.md.
//
// M15 fix: periodically resolve any pending recv Promise with
// `undefined` — the guest's WIT signature is
// `recv() -> result<option<list<u8>>, ws-error>`, so `undefined`
// marshals as `Ok(None)`, and the ws-browser-component turns that
// into a `LinkError::Other("would-block")` on the guest side. The
// M15 PortableLink adapter (crates/zenoh-wasm-link-external) catches
// that would-block, calls `tokio::task::yield_now().await`, and
// retries. The yield is what actually gives the scheduler a poll
// window; the wake is what triggers the yield to happen.
//
// M15 shipped a per-Socket setInterval at a fixed 800ms interval.
// M16-c refactors that into two coordinated changes:
//
//   (a) Shared wake dispatcher — one module-level setInterval walks
//       a live-Socket registry every WAKE_TICK_MS and pokes each
//       socket whose deadline has arrived. For N sockets, this
//       collapses N timer-heap entries to 1. Zero-cost when the
//       registry is empty (dispatcher stops).
//
//   (b) Adaptive per-Socket interval — starts at 800ms (M15 default),
//       bounded [WAKE_MIN_MS, WAKE_MAX_MS] = [200, 2000]. Extends on
//       consecutive would-blocks (quiescent link, safe to wake less
//       often; the router's 10s KeepAlive lease is the hard ceiling
//       and 2000ms << 10000ms with 5x headroom). Shrinks on real
//       message arrival (traffic is flowing; probe more aggressively
//       so the next stall unsticks quickly).
//
//       Consumer can pin the interval to a fixed value via
//       `Session.open({ wakeInterval: 500 })` or the module-level
//       `setFixedWakeIntervalMs(500)` export. A pinned interval
//       disables adaptation; the socket wakes at exactly that
//       cadence.
//
// See docs/milestone-15-verify-wake.md for the wake+yield empirical
// results (5084ms → 1687ms marker) and docs/milestone-16c-wake-polish.md
// for the M16-c adaptive-tuning + shared-dispatcher rationale.
// -------------------------------------------------------------------

// Bounds for adaptive tuning. Not user-configurable — the router's
// 10s KeepAlive lease is the hard upper ceiling and 2000ms bounds the
// worst-case first-sample latency to ~2 wake windows = ~4000ms, still
// well below lease-expiry.
const WAKE_MIN_MS = 200;
const WAKE_MAX_MS = 2000;
// Dispatcher tick — the minimum granularity at which we can poke a
// socket. Matches WAKE_MIN_MS so a socket in the tightest adaptive
// setting still wakes at ~its target cadence (with up to one tick of
// jitter).
const WAKE_TICK_MS = WAKE_MIN_MS;
// Consecutive would-block waking threshold. After this many wakes
// without an intervening real message, we extend the interval to
// probe less often (link is quiet; likely only KeepAlives flowing).
const WAKE_EXTEND_AFTER = 3;

// Module-level defaults. These are the STARTING interval for a new
// Socket; adaptation then diverges each socket's interval based on
// its own traffic. `WAKE_FIXED_MS`, when non-null, pins every new
// socket to that interval and disables adaptation.
let WAKE_INITIAL_MS = (() => {
  try {
    const v = globalThis?.process?.env?.ZENOH_WAKE_INTERVAL_MS;
    if (v) {
      const n = parseInt(v, 10);
      if (Number.isFinite(n) && n > 0) return n;
    }
  } catch (_e) { /* browsers without process.env */ }
  return 800;
})();
let WAKE_FIXED_MS = null;

/**
 * Set the initial wake interval for subsequently-constructed Sockets.
 * Adaptive tuning remains active; the value is the starting point
 * from which each Socket's interval diverges.
 *
 * @deprecated Prefer `Session.open({ wakeInterval: ms })` for pinning
 * or leave the default 800ms in place — adaptive tuning tracks traffic
 * shape automatically.
 */
export function setWakeIntervalMs(ms) {
  if (!Number.isFinite(ms) || ms <= 0) {
    throw new Error(`setWakeIntervalMs: bad interval ${ms}`);
  }
  WAKE_INITIAL_MS = ms;
}

/**
 * Pin the wake interval to a fixed value. Disables adaptive tuning
 * for all subsequently-constructed Sockets. Pass `null` to re-enable
 * adaptation with the module-level `WAKE_INITIAL_MS` starting point.
 */
export function setFixedWakeIntervalMs(ms) {
  if (ms === null) {
    WAKE_FIXED_MS = null;
    return;
  }
  if (!Number.isFinite(ms) || ms <= 0) {
    throw new Error(`setFixedWakeIntervalMs: bad interval ${ms}`);
  }
  WAKE_FIXED_MS = ms;
}

/**
 * Return the current default initial interval. Reflects env var,
 * `setWakeIntervalMs`, and adaptive starting point. Note this is
 * only the STARTING interval — each Socket's actual interval is
 * per-instance and may have adapted.
 */
export function getWakeIntervalMs() {
  return WAKE_FIXED_MS ?? WAKE_INITIAL_MS;
}

// -------------------------------------------------------------------
// Shared wake dispatcher.
//
// A single module-level setInterval at WAKE_TICK_MS walks the live
// Socket registry and pokes each socket whose per-instance deadline
// has arrived. The dispatcher starts on first socket registration
// and stops when the registry drains — so an idle process has no
// timer running at all.
//
// Trade-off vs per-Socket timers (M15's shape): one setInterval
// callback per tick instead of N. For consumers with a handful of
// sockets this is invisible; for a heavy fan-out (multiple sessions
// each with multiple ext/ endpoints) it collapses O(N) timer-heap
// entries to 1. The dispatcher's per-tick work is a `Set.forEach`
// over live sockets — cheap even at N=100.
// -------------------------------------------------------------------

const liveSockets = new Set();
let dispatcherHandle = null;

function startDispatcher() {
  if (dispatcherHandle !== null) return;
  dispatcherHandle = setInterval(dispatcherTick, WAKE_TICK_MS);
  // In Node, unref() the timer so it doesn't keep the process alive
  // when the app is otherwise idle. Browsers don't have unref();
  // guard for that.
  if (dispatcherHandle && typeof dispatcherHandle.unref === 'function') {
    dispatcherHandle.unref();
  }
}

function stopDispatcher() {
  if (dispatcherHandle === null) return;
  clearInterval(dispatcherHandle);
  dispatcherHandle = null;
}

function dispatcherTick() {
  // Snapshot Date.now() once per tick — a socket's wake decision
  // doesn't need finer resolution than the tick itself.
  const now = Date.now();
  for (const sock of liveSockets) {
    if (now < sock._nextWakeAt) continue;
    // Advance the deadline whether or not there's a pending recv;
    // otherwise a socket that spent a long time with no pending recv
    // (real messages arriving via _onMessage) would wake on every
    // subsequent tick until it caught up.
    sock._nextWakeAt = now + sock._wakeIntervalMs;
    if (sock._pendingResolve) {
      const r = sock._pendingResolve;
      sock._pendingResolve = null;
      sock._pendingReject = null;
      // Adaptive: this wake resolved a pending recv without real data.
      // Extend the interval after WAKE_EXTEND_AFTER consecutive wakes
      // (unless the interval is pinned).
      sock._consecutiveWakes += 1;
      if (
        sock._wakeFixed === false
        && sock._consecutiveWakes >= WAKE_EXTEND_AFTER
        && sock._wakeIntervalMs < WAKE_MAX_MS
      ) {
        // Grow geometrically (×1.5) so we settle onto WAKE_MAX_MS in
        // a handful of extensions rather than crawling one MIN step
        // at a time; still bounded by MAX.
        const next = Math.min(
          WAKE_MAX_MS,
          Math.max(sock._wakeIntervalMs + WAKE_MIN_MS, Math.floor(sock._wakeIntervalMs * 3 / 2)),
        );
        sock._wakeIntervalMs = next;
        sock._consecutiveWakes = 0;
      }
      r(undefined); // WIT None → guest's ws-browser-component → LinkError::Other("would-block")
    }
  }
}

// -------------------------------------------------------------------
// Socket
// -------------------------------------------------------------------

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

    // Wake state — per-Socket so each link can adapt to its own
    // traffic shape (multiplexed router sends push a heavy link
    // toward WAKE_MIN_MS; a quiescent link drifts toward WAKE_MAX_MS).
    this._wakeFixed = WAKE_FIXED_MS !== null;
    this._wakeIntervalMs = this._wakeFixed ? WAKE_FIXED_MS : WAKE_INITIAL_MS;
    this._consecutiveWakes = 0;
    // First wake fires ~one interval from now (matches M15 behaviour
    // where `setInterval` also waited one full interval before its
    // first callback).
    this._nextWakeAt = Date.now() + this._wakeIntervalMs;

    this._ws.binaryType = 'arraybuffer';

    // Register with the shared dispatcher.
    liveSockets.add(this);
    startDispatcher();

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
        // Real data arrived. Adaptive: shrink the interval back
        // toward WAKE_MIN_MS so the next stall unsticks quickly.
        // Reset the consecutive-wake counter first — this is the
        // "traffic is flowing" signal that undoes the "quiet, extend"
        // rule. Pinned sockets skip adaptation.
        this._consecutiveWakes = 0;
        if (!this._wakeFixed && this._wakeIntervalMs > WAKE_MIN_MS) {
          const next = Math.max(
            WAKE_MIN_MS,
            Math.floor(this._wakeIntervalMs * 3 / 4),
          );
          this._wakeIntervalMs = next;
          // Recompute next wake against the new interval so a slow
          // socket that just saw a message doesn't sit idle waiting
          // for the old (long) deadline.
          this._nextWakeAt = Date.now() + this._wakeIntervalMs;
        }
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
      this._unregisterFromDispatcher();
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
      this._unregisterFromDispatcher();
    };

    this._ws.addEventListener('message', this._onMessage);
    this._ws.addEventListener('close', this._onClose);
    this._ws.addEventListener('error', this._onError);
  }

  /**
   * @internal — remove this Socket from the shared wake dispatcher
   * and stop the dispatcher if no live sockets remain. Idempotent.
   */
  _unregisterFromDispatcher() {
    if (liveSockets.delete(this) && liveSockets.size === 0) {
      stopDispatcher();
    }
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
    this._unregisterFromDispatcher();
  }
}

// -------------------------------------------------------------------
// M16-c diagnostic hooks.
//
// Exposed for tests / observability; NOT part of the stable public
// API. Consumers should treat these as debug-only.
// -------------------------------------------------------------------

/** @internal — number of live Sockets currently registered. */
export function _wakeRegistrySize() {
  return liveSockets.size;
}

/** @internal — true if the shared dispatcher timer is currently active. */
export function _dispatcherRunning() {
  return dispatcherHandle !== null;
}

/**
 * @internal — snapshot of per-Socket adaptive state. Used by unit
 * tests to assert the tuning algorithm converges as documented.
 */
export function _wakeSnapshot() {
  const out = [];
  for (const s of liveSockets) {
    out.push({
      url: s._url,
      intervalMs: s._wakeIntervalMs,
      consecutiveWakes: s._consecutiveWakes,
      fixed: s._wakeFixed,
      pending: s._pendingResolve !== null,
    });
  }
  return out;
}
