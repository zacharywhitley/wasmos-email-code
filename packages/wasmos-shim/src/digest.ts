/**
 * Digest parsing and verification, mirroring the Rust
 * `wasmos-artifact-cache::digest` module. Wire format is
 * `"<algo>:<hex>"` — the same shape `wasmos:manifest` records use
 * and the same shape `host:artifact-fetch/fetch` accepts.
 *
 * Uses the platform SubtleCrypto for sha256. blake3 has no
 * SubtleCrypto counterpart; the shim expects the manifest to name
 * artifacts by sha256 for D1, or ships a small WebAssembly blake3
 * hasher alongside itself in D2. A blake3 digest fed to `verify()`
 * throws until the hasher lands.
 */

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
  // blake3: SubtleCrypto has no implementation. D2 ships a small
  // wasm blake3 hasher; until then, callers must use sha256 or
  // provide the hasher through an injection point (out of D1 scope).
  throw new ShimError(
    "configuration-invalid",
    "blake3 verification not yet available in the shim; use sha256 for D1",
  );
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
