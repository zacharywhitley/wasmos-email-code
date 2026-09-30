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
export type DigestAlgo = "blake3" | "sha256";
export interface Digest {
    readonly algo: DigestAlgo;
    readonly bytes: Uint8Array;
    readonly wire: string;
}
export declare function parseDigest(wire: string): Digest;
/**
 * Verify `content` hashes to `digest`. Throws {@link ShimError}
 * with tag `configuration-invalid` on mismatch — the mismatch is
 * a delivery-layer integrity error, not a runtime error.
 */
export declare function verifyDigest(digest: Digest, content: ArrayBuffer | Uint8Array): Promise<void>;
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
export declare function computeDigest(algo: DigestAlgo, content: ArrayBuffer | Uint8Array): Promise<Digest>;
/**
 * Compute the hex digest of `content` for the given algorithm.
 * Convenience for callers that only need the hex string (e.g. to
 * key an OPFS cache entry by content sha256), not the full
 * `Digest` object.  For interop with a known digest use
 * {@link verifyDigest}; for building a Digest use
 * {@link computeDigest}.
 */
export declare function computeDigestHex(algo: DigestAlgo, content: ArrayBuffer | Uint8Array): Promise<string>;
