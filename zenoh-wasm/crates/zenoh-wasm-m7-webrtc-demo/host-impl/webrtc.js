// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 7 — reference impl of zenoh:host/webrtc for the browser
// (and any host with the WHATWG WebRTC surface: browsers, Node via
// the `wrtc` npm package). jco transpile emits ES modules that
//   import { DataChannel } from 'zenoh:host/webrtc';
// which we resolve to this file via
//   jco transpile ... --map 'zenoh:host/webrtc=./host-impl/webrtc.js'
// See docs/milestone-7-webrtc-transport.md for the design record and
// crates/zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js
// for the JSPI-aware sibling this file mirrors.
//
// # Preconnect-by-token contract (see wit/deps/host/webrtc.wit)
//
// The driver runs the whole signalling + ICE + DTLS+SCTP handshake
// itself (see harness/driver.js §"WebRTC pairing helper"). Once the
// RTCDataChannel `open` event fires, the driver calls
// `registerPreconnected(token, dataChannel)` and only THEN invokes
// guest code that reaches `DataChannel.connect(token)`. This impl's
// `connect` is a synchronous lookup — never a handshake initiator.
//
// # JSPI-aware recv
//
// `recv()` returns a Promise that resolves when either:
//   (a) the JS queue has a message (from `onmessage` handler), or
//   (b) the channel closes (from `onclose` / `onerror`), in which
//       case the promise rejects with the terminal error object
//       shape jco expects: `{tag: 'closed'}` etc.
//
// Under `jco transpile --async-mode jspi --async-imports 'zenoh:host/
// webrtc@0.1.0#[method]data-channel.recv'`, the transpiled binding
// wraps this call in `new WebAssembly.Suspending(...)`. The guest's
// sync-shaped `DataChannel::recv() -> result<option<list<u8>>,
// rtc-error>` suspends the wasm at the JSPI level until the promise
// resolves. The guest never sees `None`; the `option` wrapping in
// the WIT is a compatibility hedge for a shape-(b) polling caller
// (the M5-P2b-ws pattern), which this impl does not exercise.
//
// # Firefox JSPI requirement
//
// Same requirement as M5 P5's websocket.js: Firefox needs
// `javascript.options.wasm_js_promise_integration=true` for the
// `WebAssembly.Suspending` constructor to exist. The M7 orchestrator
// sets this pref via `moz:firefoxOptions.prefs`. Chrome 137+ enables
// JSPI by default.
//
// # Error convention
//
// Methods that fail throw a plain object shaped like
// `{ tag: '<variant>', val?: '<msg>' }`. jco's generated bindings
// forward these through getErrorPayload() into the guest's
// Result::Err. Throwing an Error subclass would trap the guest —
// reserve that for bugs, not for expected error paths.

// -------------------------------------------------------------------
// M16-b wake injection (mirrors M15 host-impl/websocket.js).
//
// Under JSPI (Chrome 137+ / Node ≥ 22.4 with jco --async-mode jspi),
// the wasm guest's `zenoh:host/webrtc.data-channel.recv` is wrapped in
// `WebAssembly.Suspending` — the wasm task stack suspends until this
// class's `recv()` Promise resolves. During that suspension tokio's
// current-thread scheduler cannot poll its timer wheel; wall-clock
// advances but wheel entries do NOT fire until recv resolves. This is
// the same H8 blocker that stalled cross-session pub/sub on WebSocket
// until M15 landed.
//
// Wake fix: every WAKE_INTERVAL_MS, if a recv Promise is pending
// (guest task is JSPI-suspended on it), resolve the Promise with
// `undefined`. jco marshals `undefined` → WIT `None` for the
// `option<list<u8>>` return; the webrtc-component's `GuestLink::read`
// maps `Ok(None)` to `LinkError::Other("would-block")`; the M15
// `PortableLink::read` (crates/zenoh-wasm-link-external) catches that
// magic string, calls `tokio::task::yield_now().await` to give the
// scheduler a poll window, and retries. The yield is what actually
// unfreezes the scheduler; the wake is what triggers the yield.
//
// Interval: 800 ms default — bounds max stall to ~2 × 800 ms
// (empirically observed in M15's isolated H8 reproducer) which is
// comfortably below the 10 s router-lease expiry. Overridable via
// `ZENOH_WAKE_INTERVAL_MS` env; also `setWakeIntervalMs(n)` export.
//
// See:
//   * docs/milestone-15-net-zruntime-distributed-pubsub.md — the
//     original wake+yield design, initially applied to WebSocket.
//   * docs/milestone-15-verify-h8.md — isolated H8 reproducer.
//   * docs/milestone-16b-webrtc-session-in-browser.md — this file's
//     wake-injection extension and the router-in-browser landing.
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

// Token → live RTCDataChannel registry entry. Cleared by
// unregisterPreconnected after the channel is adopted so the same
// token isn't handed out twice.
//
// Each entry: { dc, buffer, listener, overflowed }.
//   * dc:         the RTCDataChannel.
//   * buffer:     Array of `MessageEvent.data` values received in the
//                 window between DC-open (registerPreconnected call)
//                 and the wasm-side session's DataChannel constructor
//                 attaching its own `message` listener. Bounded at
//                 PRECONNECT_BUFFER_LIMIT to avoid unbounded growth
//                 if a session never adopts the token.
//   * listener:   the temporary buffering listener. Removed by the
//                 DataChannel constructor once ownership transfers.
//   * overflowed: true once the buffer has dropped at least one
//                 message due to the bound; used to warn exactly
//                 once per token.
const preconnected = new Map();

// M24 — bound the pre-adoption message buffer. The DC-open →
// session.open window is normally sub-millisecond, so 4096 messages
// is comfortably above any plausible burst. Set at compile time
// rather than made configurable to keep the failure mode obvious.
const PRECONNECT_BUFFER_LIMIT = 4096;

/**
 * Register an already-open RTCDataChannel under a token. Call from
 * the driver AFTER awaiting the data channel's `open` event.
 *
 * # M24 message-loss fix
 *
 * RTCDataChannel dispatches `message` events synchronously — messages
 * that arrive before any listener is attached are dropped on the
 * floor (there's no implicit backing queue on the WHATWG spec side).
 * Prior to M24, the wasm-side `DataChannel` constructor was the only
 * listener attachment site, and any SCTP frame arriving between the
 * driver's `open` event and the wasm session's
 * `link-network::connect(token)` invocation was lost. In the sequential
 * single-session-per-pair topology (M22 and earlier), the offerer
 * often started publishing while the answerer was still initialising
 * its session — losing the first InitAck / OpenAck of the Zenoh FSM
 * and hanging the pair.
 *
 * This impl attaches a buffering listener at registration time; the
 * DataChannel constructor drains it into `_queue` and detaches the
 * listener as it takes ownership. The buffer is bounded — see
 * PRECONNECT_BUFFER_LIMIT — with a single warn log per token when
 * exceeded, so runaway backlog (e.g. a session that never adopts
 * the token) is visible without spamming the console.
 */
export function registerPreconnected(token, dataChannel) {
    // Idempotency guard: re-registering the same token would leak the
    // previous entry's listener. Detach and drop.
    const prev = preconnected.get(token);
    if (prev && prev.listener) {
        try {
            prev.dc.removeEventListener('message', prev.listener);
        } catch (_e) { /* dc may have been torn down */ }
    }
    // Force ArrayBuffer binaryType so the buffered `MessageEvent.data`
    // and the DataChannel-constructor `_onMessage` handler see the
    // same value shape. Some browsers default to 'blob'; setting
    // explicitly is defensive and matches the DataChannel constructor.
    dataChannel.binaryType = 'arraybuffer';
    const entry = { dc: dataChannel, buffer: [], listener: null, overflowed: false };
    entry.listener = (evt) => {
        if (entry.buffer.length >= PRECONNECT_BUFFER_LIMIT) {
            if (!entry.overflowed) {
                entry.overflowed = true;
                console.warn(
                    `registerPreconnected(${token}): pre-adoption buffer exceeded ` +
                    `${PRECONNECT_BUFFER_LIMIT} messages; dropping subsequent frames ` +
                    `until DataChannel.connect(token) is called`,
                );
            }
            return;
        }
        entry.buffer.push(evt.data);
    };
    dataChannel.addEventListener('message', entry.listener);
    preconnected.set(token, entry);
}

/**
 * Remove a preregistered data channel without adopting it. Not
 * typically needed — DataChannel.connect removes on successful
 * adoption — but useful for teardown paths that want to release the
 * token slot.
 */
export function unregisterPreconnected(token) {
    const entry = preconnected.get(token);
    if (entry && entry.listener) {
        try {
            entry.dc.removeEventListener('message', entry.listener);
        } catch (_e) { /* dc may have been torn down */ }
    }
    preconnected.delete(token);
}

// Map RTCDataChannel.readyState (a string in the WHATWG spec) →
// the WIT rtc-state enum. jco represents enum values as strings in
// JS, and the spec strings happen to already match our enum labels,
// but keep an explicit table so a spec-string of `undefined` (which
// some non-conformant runtimes emit briefly during teardown) maps
// to `closed` rather than throwing on lookup.
const RTC_STATE = {
    connecting: 'connecting',
    open: 'open',
    closing: 'closing',
    closed: 'closed',
};

/**
 * Resource impl of zenoh:host/webrtc.data-channel. jco expects the
 * class name to match the WIT resource name (kebab-cased to
 * PascalCase: `data-channel` → `DataChannel`) and the export to be
 * on `DataChannel` — the transpiled binding does an
 * `import { DataChannel } from 'zenoh:host/webrtc'` and later checks
 * `Object.create(DataChannel.prototype)` at handle-lift time.
 */
export class DataChannel {
    /**
     * Look up a preregistered RTCDataChannel by token. Throws
     * RtcError shape on failure — jco's transpiled binding maps
     * thrown values into result::err at the ABI level.
     *
     * # M24 buffer handoff
     *
     * `registerPreconnected` attaches a temporary buffering listener
     * to catch messages that arrive before the wasm session opens.
     * We hand that buffer plus the buffering-listener handle to the
     * DataChannel constructor, which drains the buffer into `_queue`
     * and detaches the buffering listener as it takes ownership.
     */
    static connect(token) {
        const entry = preconnected.get(token);
        if (!entry) {
            throw {
                tag: 'invalid-state',
                val: `no preregistered data-channel for ${token}; call registerPreconnected(token, dc) first`,
            };
        }
        // Consume the registration so the same token can't be adopted twice.
        preconnected.delete(token);
        return new DataChannel(entry.dc, token, entry.buffer, entry.listener);
    }

    // `preBuffer` and `preListener` (M24) are the M24 pre-adoption
    // buffer + the buffering listener that captured it — see
    // `registerPreconnected`. Callers that construct a DataChannel
    // without going through `preconnected` can omit them (they
    // default to an empty buffer / no listener to detach).
    constructor(dc, token, preBuffer = null, preListener = null) {
        this._dc = dc;
        this._token = token;
        // Inbound message queue populated by onmessage. Producer is
        // the JS event loop; consumer is recv().
        this._queue = [];
        // Terminal state — once set, recv() rejects the pending
        // Promise (if any) and future recv() calls throw the
        // terminal error object after the queue drains.
        this._closedError = null;
        // At most one pending recv() awaiter — the guest reads
        // serially, no re-entrant reads.
        this._pendingResolve = null;
        this._pendingReject = null;

        // Force ArrayBuffer binaryType so onmessage.data is directly
        // slice-able. Some browsers default to 'blob' for backwards
        // compat; setting explicitly is defensive.
        this._dc.binaryType = 'arraybuffer';

        // M16-b wake injection: every WAKE_INTERVAL_MS, if a recv
        // Promise is pending (guest is JSPI-suspended on it), resolve
        // it with `undefined` so the WIT recv returns Ok(None) and
        // the webrtc-component surfaces LinkError::Other("would-block").
        // PortableLink absorbs would-block with tokio::task::yield_now,
        // giving tokio's timer wheel a poll cycle. See file header.
        //
        // If NO recv is pending (queue has data, or the guest is doing
        // something else) the tick is a no-op — no synthetic frame
        // reaches the guest.
        //
        // Cleared on _onClose, _onError, and close(); no leak on
        // channel teardown.
        this._wakeInterval = setInterval(() => {
            if (this._pendingResolve) {
                const r = this._pendingResolve;
                this._pendingResolve = null;
                this._pendingReject = null;
                r(undefined); // WIT None → webrtc-component → LinkError::Other("would-block")
            }
        }, WAKE_INTERVAL_MS);

        // In Node, unref() the timer so it doesn't keep the process
        // alive. Browsers don't have unref(); guard against it.
        if (this._wakeInterval && typeof this._wakeInterval.unref === 'function') {
            this._wakeInterval.unref();
        }

        this._onMessage = (evt) => {
            const data = evt.data;
            let bytes = null;
            if (data instanceof ArrayBuffer) {
                bytes = new Uint8Array(data);
            } else if (ArrayBuffer.isView(data)) {
                // Guard for peers that (against SCTP-message spec)
                // send TypedArray. Coerce to a fresh Uint8Array so
                // ownership is unambiguous.
                bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
            }
            if (!bytes) return; // silently drop non-binary frames
            // If someone is currently awaiting a recv(), hand the
            // bytes directly. Otherwise enqueue for the next recv()
            // call.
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
            // Fail any pending recv so the guest sees Err(closed)
            // instead of hanging forever on the JSPI suspend point.
            if (this._pendingReject) {
                const r = this._pendingReject;
                this._pendingReject = null;
                this._pendingResolve = null;
                r(this._closedError);
            }
            // M16-b: stop wake injection on channel close.
            if (this._wakeInterval) {
                clearInterval(this._wakeInterval);
                this._wakeInterval = null;
            }
        };

        this._onError = (evt) => {
            if (!this._closedError) {
                // RTCDataChannel.onerror gets an RTCErrorEvent with
                // an `error` property (RTCError). Best-effort
                // stringify — the SCTP-level error codes are useful
                // in devtools but not semantically actionable at the
                // guest level.
                const detail =
                    (evt && evt.error && (evt.error.message || evt.error.errorDetail))
                    || (evt && evt.message)
                    || 'unknown';
                this._closedError = {
                    tag: 'other',
                    val: `RTCDataChannel error on token ${this._token}: ${detail}`,
                };
            }
            if (this._pendingReject) {
                const r = this._pendingReject;
                this._pendingReject = null;
                this._pendingResolve = null;
                r(this._closedError);
            }
            // M16-b: stop wake injection on channel error too — the
            // channel is effectively dead, no point waking a corpse.
            if (this._wakeInterval) {
                clearInterval(this._wakeInterval);
                this._wakeInterval = null;
            }
        };

        // M24 pre-adoption buffer drain. Detach the temporary
        // buffering listener FIRST so no message is delivered to both
        // it and `_onMessage`. Then drain the captured buffer into
        // `_queue` (converted to the same Uint8Array shape `_onMessage`
        // produces so `recv()` sees uniform values). All of this runs
        // synchronously within `DataChannel.connect(token)`'s call
        // stack — no `message` event can interleave between detach and
        // real-listener attach, so no window is opened.
        if (preListener) {
            try {
                this._dc.removeEventListener('message', preListener);
            } catch (_e) { /* dc may have been torn down */ }
        }
        if (preBuffer && preBuffer.length > 0) {
            for (const data of preBuffer) {
                let bytes = null;
                if (data instanceof ArrayBuffer) {
                    bytes = new Uint8Array(data);
                } else if (ArrayBuffer.isView(data)) {
                    bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
                }
                if (bytes) this._queue.push(bytes);
                // silently drop non-binary frames — matches `_onMessage`
            }
        }

        this._dc.addEventListener('message', this._onMessage);
        this._dc.addEventListener('close', this._onClose);
        this._dc.addEventListener('error', this._onError);
    }

    state() {
        return RTC_STATE[this._dc.readyState] || 'closed';
    }

    send(payload) {
        if (this._dc.readyState !== 'open') {
            throw {
                tag: 'invalid-state',
                val: `send on non-OPEN data-channel (state=${this._dc.readyState})`,
            };
        }
        try {
            // Copy the Uint8Array — jco hands us a view into wasm
            // linear memory, and RTCDataChannel.send may need to
            // hold the bytes past this JS stack frame (SCTP buffers
            // internally). Copying avoids a memory-safety hazard if
            // the wasm mutates the underlying buffer before the send
            // is flushed to the wire. Same defense M5 P5's
            // websocket.js applies to WebSocket.send.
            this._dc.send(new Uint8Array(payload));
        } catch (e) {
            throw { tag: 'other', val: `RTCDataChannel.send failed: ${e}` };
        }
    }

    // JSPI-aware recv: returns a Promise that resolves to a
    // Uint8Array when data is available. If the queue already has
    // data, returns immediately. If the channel is already closed
    // with no buffered data, throws the terminal error object.
    //
    // The transpiled binding wraps this call in
    // `WebAssembly.Suspending`. The guest's sync-shaped
    // `DataChannel::recv() -> result<option<list<u8>>, rtc-error>`
    // suspends the wasm until this promise resolves. The `option`
    // wrapping in the WIT is never `None` under this JSPI-aware
    // impl — we always suspend rather than return "no data yet".
    // Same shape as M5 P5's websocket.js recv().
    recv() {
        // Fast path: buffered data already present.
        if (this._queue.length > 0) {
            return this._queue.shift();
        }
        // Fast path: channel already closed. Throw so jco surfaces
        // Err at the guest.
        if (this._closedError) {
            throw this._closedError;
        }
        // Slow path: no data yet, channel still live. Install a
        // resolver that _onMessage/_onClose/_onError will invoke.
        return new Promise((resolve, reject) => {
            this._pendingResolve = resolve;
            this._pendingReject = reject;
        });
    }

    close() {
        // Idempotent per WIT contract — RTCDataChannel.close on an
        // already-closed channel is a no-op per the WHATWG spec.
        try {
            this._dc.close();
        } catch (e) {
            throw { tag: 'other', val: `RTCDataChannel.close failed: ${e}` };
        }
        // Detach listeners so a stray late-fire doesn't push into a
        // queue nothing will drain. onclose will still fire after
        // this synchronous close call returns, but we've already
        // unhooked our handler.
        this._dc.removeEventListener('message', this._onMessage);
        this._dc.removeEventListener('close', this._onClose);
        this._dc.removeEventListener('error', this._onError);

        // Ensure recv() surfaces Err(closed) even if onclose was
        // suppressed by the listener detach above.
        if (!this._closedError) {
            this._closedError = { tag: 'closed' };
        }
        if (this._pendingReject) {
            const r = this._pendingReject;
            this._pendingReject = null;
            this._pendingResolve = null;
            r(this._closedError);
        }
        // M16-b: explicit close path — also stop wake injection. The
        // _onClose handler above covers peer-close and browser-
        // triggered paths; this covers guest-initiated close.
        if (this._wakeInterval) {
            clearInterval(this._wakeInterval);
            this._wakeInterval = null;
        }
    }
}
