// wasi:clocks/monotonic-clock stub.
//
// wstd uses this interface when a future needs to sleep or set a
// timeout. In the JS host we don't actually park — every duration
// subscription resolves to an always-ready Pollable, so the awaiting
// future completes on its next poll.
//
// The world the axum component imports only names
// `subscribe-duration`; `now`/`resolution`/`subscribe-instant` are
// declared here so future guests that pull them in still link.

import { Pollable } from "./wasi-io.mjs";

const START = performance.now?.() ?? Date.now();

function nowNanos() {
  const ms = (performance.now?.() ?? Date.now()) - START;
  // Return BigInt nanoseconds — WASI monotonic-clock has ns resolution.
  return BigInt(Math.floor(ms * 1_000_000));
}

export const monotonicClock = {
  now: () => nowNanos(),
  resolution: () => 1_000_000n, // 1ms resolution
  "subscribe-duration": (_nanos) => new Pollable(),
  "subscribe-instant": (_instant) => new Pollable(),
};
