/**
 * Digest parsing and verification, mirroring the Rust
 * `wasmos-artifact-cache::digest` module. Wire format is
 * `"<algo>:<hex>"` — the same shape `wasmos:manifest` records use
 * and the same shape `host:artifact-fetch/fetch` accepts.
 *
 * Uses the platform SubtleCrypto for sha256. blake3 has no
 * SubtleCrypto counterpart; the shim delegates to `@noble/hashes`'
 * pure-JS blake3 via the `blake3.js` subpath export. Pure JS was
 * picked over a bundled wasm hasher (e.g. `hash-wasm`) to keep the
 * shipped bundle small enough for the Service Worker's tight size
 * budget — inlining a wasm blob as base64 would blow the SW budget
 * on its own. `@noble/hashes` runs identically in Node (for vitest)
 * and in the browser / Service Worker.
 */

import { blake3 as nobleBlake3 } from "@noble/hashes/blake3.js";

import { ShimError } from "./errors.js";

export type DigestAlgo = "blake3" | "sha256";

export interface Digest {
  readonly algo: DigestAlgo;
  readonly bytes: Uint8Array;
  readonly wire: string; // "<algo>:<hex>"
}

const HEX_LEN: Record<DigestAlgo, number> = {
  blake3: 64,
  sha256: 64,
};

function isDigestAlgo(scheme: string): scheme is DigestAlgo {
  return scheme === "blake3" || scheme === "sha256";
}

function hexDecode(hex: string): Uint8Array {
  if (hex.length % 2 !== 0) {
    throw new ShimError(
      "configuration-invalid",
      `digest hex length ${hex.length} is odd`,
    );
  }
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    const byte = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
    if (Number.isNaN(byte)) {
      throw new ShimError(
        "configuration-invalid",
        `digest hex decode failed at offset ${i * 2}`,
      );
    }
    bytes[i] = byte;
  }
  return bytes;
}

function hexEncode(bytes: Uint8Array): string {
  let out = "";
  for (const b of bytes) {
    out += b.toString(16).padStart(2, "0");
  }
  return out;
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= (a[i] ?? 0) ^ (b[i] ?? 0);
  }
  return diff === 0;
}

export function parseDigest(wire: string): Digest {
  const idx = wire.indexOf(":");
  if (idx < 0) {
    throw new ShimError(
      "configuration-invalid",
      `digest missing ':' separator: ${wire}`,
    );
  }
  const scheme = wire.slice(0, idx);
  const hex = wire.slice(idx + 1);
  if (!isDigestAlgo(scheme)) {
    throw new ShimError(
      "configuration-invalid",
      `unsupported digest scheme: ${scheme}`,
    );
  }
  if (hex.length !== HEX_LEN[scheme]) {
    throw new ShimError(
      "configuration-invalid",
      `digest hex length ${hex.length} does not match ${scheme} expected ${HEX_LEN[scheme]}`,
    );
  }
  return {
    algo: scheme,
    bytes: hexDecode(hex),
    wire: `${scheme}:${hex.toLowerCase()}`,
  };
}

async function computeHash(
  algo: DigestAlgo,
  content: ArrayBuffer | Uint8Array,
): Promise<Uint8Array> {
  // Copy into a fresh Uint8Array whose backing store is a plain
  // ArrayBuffer. Under TS 5.7+, `Uint8Array.prototype.buffer` is
  // `ArrayBufferLike` (potentially `SharedArrayBuffer`), which no
  // longer satisfies the `BufferSource` position on
  // `crypto.subtle.digest`. Copying also normalizes any
  // byteOffset/byteLength view. `new Uint8Array(uint8Array)` copies
  // elements into a fresh buffer.
  const view = content instanceof Uint8Array
    ? new Uint8Array(content)
    : new Uint8Array(content);
  if (algo === "sha256") {
    const hash = await crypto.subtle.digest("SHA-256", view);
    return new Uint8Array(hash);
  }
  // blake3: SubtleCrypto has no implementation. Delegate to
  // `@noble/hashes` blake3 (pure JS, synchronous). The wrapping
  // `Promise` on `computeHash` is preserved so the sha256 path can
  // keep using SubtleCrypto's async API without a shape divergence.
  return nobleBlake3(view);
}

/**
 * Verify `content` hashes to `digest`. Throws {@link ShimError}
 * with tag `configuration-invalid` on mismatch — the mismatch is
 * a delivery-layer integrity error, not a runtime error.
 */
export async function verifyDigest(
  digest: Digest,
  content: ArrayBuffer | Uint8Array,
): Promise<void> {
  const computed = await computeHash(digest.algo, content);
  if (!bytesEqual(computed, digest.bytes)) {
    throw new ShimError(
      "configuration-invalid",
      `digest mismatch: expected ${digest.wire} got ${digest.algo}:${hexEncode(computed)}`,
    );
  }
}

/**
 * Compute a fresh digest of `content` using the given algorithm.
 * Convenience for callers that need to build a `Digest` from raw
 * bytes without first parsing a wire string — e.g. HuggingFace's
 * non-LFS files where the `oid` is a git-blob SHA (not a content
 * hash), so cognition hashes the bytes locally to get the real
 * sha256 for the manifest.
 *
 * Both algorithms are supported: `sha256` via `crypto.subtle` (all
 * modern JS runtimes), `blake3` via `@noble/hashes` (pure JS).
 * Returns a `Digest` with the wire form
 * `"<algo>:<lowercase-hex>"` — the same shape `parseDigest` accepts.
 */
export async function computeDigest(
  algo: DigestAlgo,
  content: ArrayBuffer | Uint8Array,
): Promise<Digest> {
  const bytes = await computeHash(algo, content);
  const hex = hexEncode(bytes);
  return {
    algo,
    bytes,
    wire: `${algo}:${hex}`,
  };
}

/**
 * Compute the hex digest of `content` for the given algorithm.
 * Convenience for callers that only need the hex string (e.g. to
 * key an OPFS cache entry by content sha256), not the full
 * `Digest` object.  For interop with a known digest use
 * {@link verifyDigest}; for building a Digest use
 * {@link computeDigest}.
 */
export async function computeDigestHex(
  algo: DigestAlgo,
  content: ArrayBuffer | Uint8Array,
): Promise<string> {
  return hexEncode(await computeHash(algo, content));
}
