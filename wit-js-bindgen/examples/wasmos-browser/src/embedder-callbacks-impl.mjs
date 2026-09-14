// Browser-lane implementation of `wasmos:host/embedder-callbacks@0.1.0`.
//
// Sibling to `examples/wasmos-embedder/src/embedder-callbacks-impl.mjs`
// (Node lane). The only differences from the Node file are the two
// helpers at the bottom:
//
//   * `nowMonotonicNs()` — Node uses `process.hrtime.bigint()`, we
//     synthesise the same "nanoseconds since some fixed origin"
//     bigint from `performance.now()`. Accuracy is millisecond-level
//     on most browsers (with sub-ms via `performance.timeOrigin` +
//     high-res timer permission); the important property is
//     monotonicity, which `performance.now()` provides.
//
//   * `readRandom(len)` — Node uses `crypto.randomFillSync`; we use
//     the Web Crypto API `crypto.getRandomValues`. Same guarantees
//     (CSPRNG), same output shape (`Uint8Array` of `len` bytes).
//
// Everything else — the router registry, the `hostCall` dispatch, the
// `encodeSingleU64Frame` codec — is byte-for-byte identical to the
// Node lane. Keep the two files in sync when you touch either.
//
// # Registry
//
// Router callbacks are keyed on `providerHandle`. The harness binds
// them before it drives `RuntimeInstance.instantiate`. If a call
// arrives before its provider is bound we surface a string error.
//
// Per-boot isolation: `createRouterRegistry()` returns a fresh
// `{ registerRouter, hostCall, clearRouters }` triple bound to a
// private Map. `bootRuntimeGuest` allocates one per boot and
// wires it into the transport's embedder-callbacks bag, so two
// concurrent boots never share a router lookup table -- prior
// behaviour let one boot's `registerRouter(handle=1, ...)` clobber
// another boot's handler at the same numeric id (each runtime-
// guest instance mints its own handle space starting at 1).
//
// The module-scope re-exports below keep the pre-factory API
// alive for callers that binds `registerRouter` directly (not via
// `driver.registerRouter`). Those callers accept the shared-map
// semantics they were already living with; new callers should
// prefer `driver.registerRouter` which routes through the
// per-boot registry.

const HOST_VT_U64 = 8; // `codec` frame tag for u64 — matches
// wasmcm-runtime-guest's `codec::TAG_U64`. Distinct from the value-frame
// tags in transport-impl.mjs (which use HOST_VT_I64=1); the codec speaks
// its own tagged wire that mirrors ComponentValue::U64.

/**
 * Build a fresh `{ registerRouter, hostCall, clearRouters }`
 * triple over a private `Map<providerHandle, router>`. Each
 * `bootRuntimeGuest` allocates one; the returned `hostCall` is
 * wired into that boot's `embedderCallbacks["host-call"]` slot so
 * incoming host-calls only see providers this boot registered.
 *
 * Callers that want isolation without going through the driver
 * (edge case: registering routers on a specific transport but
 * from code that already has a direct handle to the transport)
 * can construct one directly and pass its `hostCall` to
 * `createTransport({ hostCall })` (once transport-impl gains that
 * knob) or hand its `registerRouter` to their own registration
 * layer.
 */
export function createRouterRegistry() {
  const routers = new Map();
  return {
    registerRouter(providerHandle, router) {
      routers.set(providerHandle >>> 0, router);
    },
    clearRouters() {
      routers.clear();
    },
    hostCall(providerHandle, funcIdx, args) {
      const router = routers.get(providerHandle >>> 0);
      if (!router) {
        throw `no ProviderRouter registered for providerHandle=${providerHandle}`;
      }
      return router(funcIdx >>> 0, args instanceof Uint8Array ? args : new Uint8Array(args));
    },
  };
}

// Back-compat: the pre-factory module-scope registry stays exported
// verbatim so existing callers keep working. New consumers should
// prefer `driver.registerRouter` (per-boot isolation) or hold their
// own `createRouterRegistry()` return value.
const _defaultRegistry = createRouterRegistry();
export const registerRouter = _defaultRegistry.registerRouter;
export const clearRouters   = _defaultRegistry.clearRouters;
export const hostCall       = _defaultRegistry.hostCall;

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

// Browser high-res monotonic clock. `performance.now()` returns
// milliseconds-since-timeOrigin as a double; multiply by 1e6 and
// convert to bigint for nanosecond wire compatibility. Monotonic per
// HR-TIME §5. Accuracy is capped at 100 µs in most browsers unless
// COOP+COEP grant sub-ms; the sandwich test only asserts elapsed > 0
// so the reduction is fine here.
export function nowMonotonicNs() {
  return BigInt(Math.round(performance.now() * 1_000_000));
}

// Web Crypto CSPRNG. Available in Window, Worker, and modern Node
// (via globalThis.crypto since v19). Same output shape as the Node
// randomFillSync fill.
export function readRandom(len) {
  const buf = new Uint8Array(len >>> 0);
  if (buf.length > 0) crypto.getRandomValues(buf);
  return buf;
}

export const BROWSER_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED_TAG =
  "BROWSER_EMBEDDER_CALLBACKS_NOT_IMPLEMENTED";
