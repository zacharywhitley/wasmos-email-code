// Stub implementation of `wasmos:host/embedder-callbacks@0.1.0`.
//
// jco transpiles the componentized runtime-guest to statically import
// `hostCall` from this interface (dispatch of host-provider callbacks
// during a running `runtime-instance.call-export`). The Node lane
// doesn't drive an end-to-end sandwich yet — the transport stub trips
// first (see `transport-stub.mjs`) — so the callbacks path is
// unreachable today. Kept as an ESM-resolvable stub so the module
// graph loads.

import { randomFillSync } from "node:crypto";

const TAG = "NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED";

export function hostCall(providerHandle, funcIdx, args) {
  throw new Error(
    `${TAG}: wasmos:host/embedder-callbacks.host-call(provider=${providerHandle}, func=${funcIdx}, args.len=${args?.length ?? "?"}) — Node lane embedder-callback dispatch not implemented yet`,
  );
}

export function nowMonotonicNs() {
  // Runtime guest uses this for deadline tracking / handle
  // randomization — a safe live value is fine. process.hrtime.bigint()
  // returns nanoseconds since an arbitrary Node-process-local epoch,
  // which satisfies the WIT-documented "unspecified monotonic epoch"
  // contract without leaking wall time.
  return process.hrtime.bigint();
}

export function readRandom(len) {
  // Same reasoning as nowMonotonicNs: safe and cheap; runtime uses
  // this for resource-handle randomization only. If we surface an
  // empty list the guest falls back to deterministic seeding, which
  // is also fine — pick whichever a test wants to pin.
  const buf = new Uint8Array(len >>> 0);
  if (buf.length > 0) {
    randomFillSync(buf);
  }
  return buf;
}

export const NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG = TAG;
