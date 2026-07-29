// Browser bundle shim for `node:crypto`.
//
// The sibling reference `embedder-callbacks-impl.mjs` imports
// `randomFillSync` for a helper (`readRandom`) that is never invoked in
// the counter workload's flow — the runtime-guest routes all guest-side
// callbacks through `hostCall`, and the counter guest doesn't ask for
// random bytes. But the static import is enough to break bundling under
// `platform: 'browser'`, so `src/build.mjs` aliases `node:crypto` to
// this file.
//
// We back `randomFillSync` with the Web Crypto `getRandomValues`
// (available in Chromium's secure contexts and non-secure localhost
// alike) so, if the workload ever grows a random-consuming path, the
// browser demo keeps working without a code change here.

export function randomFillSync(buf, offset = 0, size) {
  if (!(buf instanceof Uint8Array)) {
    throw new TypeError(
      "browser-shim/crypto: randomFillSync expects a Uint8Array buffer",
    );
  }
  const view =
    size === undefined
      ? new Uint8Array(buf.buffer, buf.byteOffset + offset, buf.length - offset)
      : new Uint8Array(buf.buffer, buf.byteOffset + offset, size);
  // getRandomValues has a per-call 65_536-byte cap; chunk if the caller
  // hands us more (the counter workload never does, but keep the shim
  // honest so it can be reused).
  const CHUNK = 65_536;
  for (let i = 0; i < view.length; i += CHUNK) {
    crypto.getRandomValues(
      new Uint8Array(view.buffer, view.byteOffset + i, Math.min(CHUNK, view.length - i)),
    );
  }
  return buf;
}
