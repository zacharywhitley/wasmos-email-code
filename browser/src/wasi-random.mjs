// wasi:random/{random,insecure,insecure-seed} — implementations that
// use the host's crypto RNG where possible and fall back to
// deterministic pseudo-random bytes otherwise.
//
// The axum component only imports `insecure-seed.insecure-seed`; the
// remaining functions are declared so future guests that need
// `random.get-random-bytes` etc. still link.

const gCrypto =
  (typeof globalThis !== "undefined" && globalThis.crypto) ||
  (typeof crypto !== "undefined" ? crypto : undefined);

function fillBytes(n) {
  const out = new Uint8Array(Number(n));
  if (gCrypto?.getRandomValues) {
    // getRandomValues has a 65536-byte cap per call — chunk if needed.
    for (let i = 0; i < out.length; i += 65536) {
      gCrypto.getRandomValues(out.subarray(i, Math.min(i + 65536, out.length)));
    }
  } else {
    // Deterministic fallback so tests don't crash on ancient hosts.
    let x = 0x9E3779B1;
    for (let i = 0; i < out.length; i++) {
      x = (x * 1103515245 + 12345) >>> 0;
      out[i] = (x >>> 16) & 0xff;
    }
  }
  return out;
}

function randomU64() {
  const b = fillBytes(8);
  const dv = new DataView(b.buffer, b.byteOffset, 8);
  return dv.getBigUint64(0, true);
}

export const random = {
  "get-random-bytes": (n) => fillBytes(n),
  "get-random-u64": () => randomU64(),
};

export const insecure = {
  "get-insecure-random-bytes": (n) => fillBytes(n),
  "get-insecure-random-u64": () => randomU64(),
};

export const insecureSeed = {
  // Returns a `tuple<u64, u64>` — used by wstd/std hashers to seed
  // a per-process RNG.
  "insecure-seed": () => [randomU64(), randomU64()],
};
