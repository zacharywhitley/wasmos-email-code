// Browser-lane continuity client — Phase 2c of
// docs/spec/cognition-inference-continuity.md.
//
// The browser side of the mid-flight handoff story: a panel
// that runs an in-tab wasm-cm inference component wants to move
// the in-flight session to a backend server. This module owns
// the wire — sealing / POSTing / receiving the ack — but does
// NOT own the substrate or the engine. That plumbing lives in
// the guest wasm (via `wasm-continuity-engine-browser`) and is
// invoked through the panel's existing runtime-guest driver.
//
// # Full handoff flow (documentation)
//
//   1. Panel's driver has a live session generating tokens.
//   2. User clicks "Move to backend" (or a background policy
//      fires — battery, backgroundedness, etc.).
//   3. Driver calls a guest-exported `snapshot() -> Uint8Array`
//      that returns the engine-scoped bytes.
//   4. Driver wraps them in a CognitionSessionState projection
//      (see cognition-continuity's state.rs) and hands the
//      shape to `sealEnvelopeInGuest()` — a guest export that
//      calls `Substrate::freeze_and_commit` on the wasm side.
//   5. The guest returns a `ContinuityEnvelope` as JSON bytes.
//   6. This module's `sendEnvelope()` POSTs those bytes to
//      the backend's `/handoff` endpoint.
//   7. The backend replies with a `HandoffAck`. On
//      `Activated`, the panel stops driving its own decode and
//      starts consuming a stream (websocket / SSE) the backend
//      emits from the resumed session. On `Rejected`, the
//      panel keeps decoding locally.
//
// This module ships steps 6 + 7 as a small class. Steps 3-5 live
// on the guest side and are not yet wired for any panel — the
// engine-scoped `snapshot()` export is Phase 3 work.

/**
 * @typedef {Object} ContinuityHandoffAck
 * @property {'activated' | 'rejected'} ack
 * @property {number} [activated_generation]
 *     Present on ack='activated' — the destination's new
 *     authoritative generation.
 * @property {string} [reason]
 *     Present on ack='rejected' — human-readable diagnostic.
 */

/**
 * @typedef {Object} SendEnvelopeOptions
 * @property {number} [timeoutMs=60000]
 *     Request timeout. Envelopes carry KV blobs and can be
 *     several MB; default 60s.
 * @property {AbortSignal} [signal]
 *     User-supplied abort — panel cancel button, page unload.
 * @property {Record<string, string>} [extraHeaders]
 *     Additional request headers (tenant tag, auth token, ...).
 */

/**
 * POST a sealed `ContinuityEnvelope` (as JSON bytes) to
 * `endpoint`, block for the ack.
 *
 * The endpoint must match `wasm-continuity-transport-http`'s
 * wire shape:
 *   request  — POST `/handoff` with body
 *              `{ "envelope": <ContinuityEnvelope> }`
 *   response — 200 with body
 *              `{ "ack": "activated", "activated_generation": N }`
 *              or `{ "ack": "rejected", "reason": "..." }`
 *
 * The envelope MAY be either the pre-canonicalized JSON bytes a
 * guest freeze path returned OR the deserialized JS object (in
 * which case we re-stringify). Passing bytes verbatim preserves
 * the integrity digest — pass bytes.
 *
 * @param {string} endpoint
 *     Absolute URL of the destination handoff endpoint —
 *     e.g. `https://backend.example/handoff`.
 * @param {Uint8Array | object} envelope
 *     The sealed envelope. Uint8Array is the safe path (bytes
 *     match the source's canonical form); an object shape is
 *     accepted for callers who haven't gone through the guest
 *     seal yet, mostly for tests.
 * @param {SendEnvelopeOptions} [options]
 * @returns {Promise<ContinuityHandoffAck>}
 */
export async function sendEnvelope(endpoint, envelope, options = {}) {
  const {
    timeoutMs = 60_000,
    signal: userSignal,
    extraHeaders = {},
  } = options;

  // Compose the wire body. The transport crate wraps in
  // `{ envelope: <...> }` on the request side; we mirror that.
  const bodyObject = { envelope: bytesToObject(envelope) };
  const body = JSON.stringify(bodyObject);

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(new Error('handoff timeout')), timeoutMs);
  // Compose the caller's abort signal if they supplied one.
  const abortListener = () => controller.abort(userSignal?.reason);
  if (userSignal) {
    if (userSignal.aborted) {
      clearTimeout(timer);
      throw userSignal.reason ?? new Error('handoff aborted');
    }
    userSignal.addEventListener('abort', abortListener);
  }

  let response;
  try {
    response = await fetch(endpoint, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...extraHeaders,
      },
      body,
      signal: controller.signal,
    });
  } finally {
    clearTimeout(timer);
    if (userSignal) userSignal.removeEventListener('abort', abortListener);
  }

  if (response.status === 413) {
    return {
      ack: 'rejected',
      reason: 'payload too large — bump the destination\'s max-body-bytes',
    };
  }
  if (!response.ok) {
    return {
      ack: 'rejected',
      reason: `http ${response.status} ${response.statusText}`,
    };
  }

  const wire = await response.json();
  // The transport crate's response body is
  //   `{ "ack": "activated", "activated_generation": <u64> }`
  // OR
  //   `{ "ack": "rejected", "reason": <string> }`.
  if (wire?.ack === 'activated' && typeof wire.activated_generation === 'number') {
    return {
      ack: 'activated',
      activated_generation: wire.activated_generation,
    };
  }
  if (wire?.ack === 'rejected' && typeof wire.reason === 'string') {
    return { ack: 'rejected', reason: wire.reason };
  }
  return { ack: 'rejected', reason: `unknown ack shape: ${JSON.stringify(wire)}` };
}

/**
 * @param {Uint8Array | object} envelope
 */
function bytesToObject(envelope) {
  if (envelope instanceof Uint8Array) {
    return JSON.parse(new TextDecoder().decode(envelope));
  }
  return envelope;
}

/**
 * Convenience wrapper — attach a "Move to backend" affordance
 * to a button element. Wires the click event; the caller
 * supplies the envelope factory (the panel's driver) and the
 * result callback (usually swaps the panel over to consuming a
 * streamed response from the backend).
 *
 * The affordance is intentionally UI-agnostic: give it any
 * `HTMLElement` (button, div, custom element) and it wires
 * click/keydown. No React, no framework coupling.
 *
 * @param {HTMLElement} element
 * @param {Object} config
 * @param {string} config.endpoint
 * @param {() => Promise<Uint8Array>} config.freezeEnvelope
 *     Async: run the panel's driver freeze path and return the
 *     sealed envelope bytes.
 * @param {(ack: ContinuityHandoffAck) => void} config.onAck
 * @param {(err: Error) => void} [config.onError]
 * @param {SendEnvelopeOptions} [config.sendOptions]
 * @returns {() => void} unsubscribe function
 */
export function wireHandoffButton(element, config) {
  const { endpoint, freezeEnvelope, onAck, onError, sendOptions } = config;
  let inFlight = false;
  const handler = async (event) => {
    event.preventDefault();
    if (inFlight) return;
    inFlight = true;
    element.setAttribute('data-continuity-inflight', 'true');
    try {
      const envelope = await freezeEnvelope();
      const ack = await sendEnvelope(endpoint, envelope, sendOptions);
      onAck(ack);
    } catch (err) {
      if (onError) onError(err instanceof Error ? err : new Error(String(err)));
      else console.error('[continuity] handoff failed:', err);
    } finally {
      inFlight = false;
      element.removeAttribute('data-continuity-inflight');
    }
  };
  element.addEventListener('click', handler);
  return () => element.removeEventListener('click', handler);
}
