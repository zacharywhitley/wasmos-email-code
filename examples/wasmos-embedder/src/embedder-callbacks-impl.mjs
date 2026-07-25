// Node-lane implementation of `wasmos:host/embedder-callbacks@0.1.0`.
//
// jco transpiles the componentized runtime-guest so that
// `embedder-callbacks.host-call` — the guest-driven callback dispatch
// used when a wasmos world's host imports fire — resolves to this
// module. Parallels
// `~/git/wasm-cm/hosts/rust-cm/tests/sandwich.rs` (SandwichCallbacks)
// and `WasmcmFullSandwichTest.RoutingCallbacks` on the JVM lane.
//
// # Wire
//
// `host-call(provider: u32, func: u32, args: list<u8>) -> result<list<u8>, string>`
//
// jco hands us the lifted `Uint8Array` and expects a `Uint8Array` back
// on success or a thrown string (or `Error`) on failure. `getErrorPayload`
// in the transpiled shim returns anything non-`Error` verbatim; strings
// therefore lower as the WIT `string` error branch.
//
// # Registry
//
// Router callbacks are keyed on `providerHandle`. The harness binds
// them before it drives `RuntimeInstance.instantiate`. If a call
// arrives before its provider is bound we surface a string error.

import { randomFillSync } from "node:crypto";

const HOST_VT_U64 = 8; // `codec` frame tag for u64 — matches
// wasmcm-runtime-guest's `codec::TAG_U64`. Distinct from the value-frame
// tags in transport-impl.mjs (which use HOST_VT_I64=1); the codec speaks
// its own tagged wire that mirrors ComponentValue::U64.

const routers = new Map();

/**
 * Register a router for a provider handle. Callback signature:
 *   (funcIdx: number, args: Uint8Array) => Uint8Array | throws string
 */
export function registerRouter(providerHandle, router) {
  routers.set(providerHandle >>> 0, router);
}

export function clearRouters() {
  routers.clear();
}

export function hostCall(providerHandle, funcIdx, args) {
  const router = routers.get(providerHandle >>> 0);
  if (!router) {
    // Match the Rust CM lane's `no ProviderRouter registered` message.
    throw `no ProviderRouter registered for providerHandle=${providerHandle}`;
  }
  return router(funcIdx >>> 0, args instanceof Uint8Array ? args : new Uint8Array(args));
}

/**
 * Encode `[u32 total_bytes | u32 count | u32 tag | u64 payload]` = 20 bytes.
 * Matches `wasmcm_runtime_guest::codec::encode_frame` for a single u64.
 */
export function encodeSingleU64Frame(value) {
  const buf = new Uint8Array(20);
  const dv = new DataView(buf.buffer);
  dv.setUint32(0, 20, true);
  dv.setUint32(4, 1, true);
  dv.setUint32(8, HOST_VT_U64, true);
  dv.setBigUint64(12, BigInt.asUintN(64, BigInt(value)), true);
  return buf;
}

export function nowMonotonicNs() {
  return process.hrtime.bigint();
}

export function readRandom(len) {
  const buf = new Uint8Array(len >>> 0);
  if (buf.length > 0) randomFillSync(buf);
  return buf;
}

export const NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG =
  "NODE_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED";
