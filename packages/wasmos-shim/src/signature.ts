/**
 * D2 signature envelope verification, symmetric with the Rust
 * `wasmos-manifest-codec::signature` module. RFC 7797 detached JWS
 * with unencoded payload, RFC 8037 EdDSA (Ed25519).
 *
 * Envelope shape on the wire (`wasmos.manifest.json.sig`):
 *
 * ```json
 * {
 *   "protected": "<base64url of protected header JSON>",
 *   "signature": "<base64url of Ed25519 signature>"
 * }
 * ```
 *
 * Protected header:
 *
 * ```json
 * {
 *   "alg":  "EdDSA",
 *   "kid":  "<key id>",
 *   "b64":  false,
 *   "crit": ["b64"]
 * }
 * ```
 *
 * Signing input the verifier reconstructs:
 *
 * ```text
 * ASCII(envelope.protected) || 0x2E || manifest_bytes
 * ```
 *
 * Uses the platform SubtleCrypto Ed25519 implementation. Available
 * in Node ≥ 18.17, Chrome ≥ 133, Safari ≥ 17, Firefox ≥ 129.
 * Environments without it throw `runtime-unavailable` with an
 * actionable message.
 *
 * ## Cross-language test vector
 *
 * The Rust side pins this vector via
 * `emit_js_test_vector` (`--ignored --nocapture`). Regenerate on
 * any codec change and update this block:
 *
 * ```text
 * kid              = "primary"
 * seed             = [42u8; 32]  (Ed25519 SigningKey)
 * public_key_hex   = 197f6b23e16c8532c6abc838facd5ea789be0c76b2920334039bfa8b3d368d61
 * manifest_bytes   = {"control-plane":{"digest":"blake3:aa"}}
 * envelope.protected = eyJhbGciOiJFZERTQSIsImtpZCI6InByaW1hcnkiLCJiNjQiOmZhbHNlLCJjcml0IjpbImI2NCJdfQ
 * envelope.signature = ggzHxFPyr0G1yJYy0sEFonBkst3DVgRNnHJoaWITseA73abaiKgM7JV51RXbJ6DPoCoun52EYJ1aJjs3uR89Dw
 * ```
 */

import { ShimError } from "./errors.js";

/** RFC 7797 detached JWS envelope. */
export interface SignatureEnvelope {
  readonly protected: string; // base64url of ProtectedHeader JSON
  readonly signature: string; // base64url of Ed25519 signature
}

/** Decoded protected header. */
interface ProtectedHeader {
  readonly alg: string;
  readonly kid: string;
  readonly b64?: boolean;
  readonly crit?: readonly string[];
}

/**
 * Ed25519 public keys the verifier accepts, keyed by `kid`. Callers
 * supply raw 32-byte keys; the module imports each via SubtleCrypto
 * on demand. Rotation happens by re-instantiating the trust root
 * with the new key set.
 */
export class TrustRoot {
  readonly #rawKeys = new Map<string, Uint8Array>();
  readonly #importCache = new Map<string, Promise<CryptoKey>>();

  /**
   * Register a raw 32-byte Ed25519 public key under `kid`.
   */
  insert(kid: string, publicKey: Uint8Array): this {
    if (publicKey.length !== 32) {
      throw new ShimError(
        "configuration-invalid",
        `Ed25519 public key must be 32 bytes; got ${publicKey.length}`,
      );
    }
    this.#rawKeys.set(kid, new Uint8Array(publicKey));
    this.#importCache.delete(kid);
    return this;
  }

  has(kid: string): boolean {
    return this.#rawKeys.has(kid);
  }

  get size(): number {
    return this.#rawKeys.size;
  }

  /** Internal: import (and cache) the SubtleCrypto CryptoKey for `kid`. */
  async _importKey(kid: string): Promise<CryptoKey> {
    let cached = this.#importCache.get(kid);
    if (cached) return cached;
    const raw = this.#rawKeys.get(kid);
    if (!raw) {
      throw new ShimError(
        "policy-denied",
        `unknown key id \`${kid}\` — not in trust root`,
      );
    }
    cached = crypto.subtle.importKey(
      "raw",
      raw as BufferSource,
      { name: "Ed25519" } as AlgorithmIdentifier,
      false,
      ["verify"],
    );
    this.#importCache.set(kid, cached);
    return cached;
  }
}

function base64UrlDecode(input: string): Uint8Array {
  // Convert base64url to base64.
  const b64 = input.replace(/-/g, "+").replace(/_/g, "/");
  const pad = b64.length % 4;
  const padded = pad === 0 ? b64 : b64 + "=".repeat(4 - pad);
  const binary = atob(padded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

function bytesConcat(a: Uint8Array, sep: number, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + 1 + b.length);
  out.set(a, 0);
  out[a.length] = sep;
  out.set(b, a.length + 1);
  return out;
}

/**
 * Verify `envelope` was produced by the private key matching some
 * `kid` in `trustRoot` over `manifestBytes`. Returns the `kid` the
 * signature verified against.
 *
 * @throws {@link ShimError} on any failure. The tag reflects the
 *   failure class per the bootstrap.wit error taxonomy:
 *
 *   - `configuration-invalid` — envelope shape, header shape,
 *     unsupported alg, `b64`/`crit` violation, malformed base64
 *   - `policy-denied` — signature does not verify OR unknown kid
 *   - `runtime-unavailable` — SubtleCrypto Ed25519 unavailable
 */
export async function verifyManifestSignature(
  envelope: SignatureEnvelope,
  manifestBytes: Uint8Array,
  trustRoot: TrustRoot,
): Promise<string> {
  if (typeof crypto === "undefined" || !crypto.subtle) {
    throw new ShimError(
      "runtime-unavailable",
      "crypto.subtle unavailable; cannot verify Ed25519 signatures",
    );
  }
  if (typeof envelope?.protected !== "string" || typeof envelope?.signature !== "string") {
    throw new ShimError(
      "configuration-invalid",
      "envelope must have `protected` and `signature` string fields",
    );
  }

  let header: ProtectedHeader;
  try {
    const headerBytes = base64UrlDecode(envelope.protected);
    header = JSON.parse(new TextDecoder("utf-8").decode(headerBytes)) as ProtectedHeader;
  } catch (err) {
    throw new ShimError(
      "configuration-invalid",
      `protected header decode failed: ${(err as Error).message}`,
    );
  }

  if (header.alg !== "EdDSA") {
    throw new ShimError(
      "configuration-invalid",
      `unsupported alg \`${header.alg}\`; only \`EdDSA\` supported at D2`,
    );
  }
  if (header.b64 !== false) {
    throw new ShimError(
      "configuration-invalid",
      `protected header MUST set \`b64:false\` (RFC 7797); got ${header.b64}`,
    );
  }
  if (!header.crit || !header.crit.includes("b64")) {
    throw new ShimError(
      "configuration-invalid",
      `protected header MUST include \`b64\` in \`crit\` (RFC 7797); got ${JSON.stringify(header.crit)}`,
    );
  }
  if (typeof header.kid !== "string" || header.kid.length === 0) {
    throw new ShimError("configuration-invalid", "protected header `kid` must be a non-empty string");
  }

  if (!trustRoot.has(header.kid)) {
    throw new ShimError(
      "policy-denied",
      `unknown key id \`${header.kid}\` — not in trust root`,
    );
  }

  let sigBytes: Uint8Array;
  try {
    sigBytes = base64UrlDecode(envelope.signature);
  } catch (err) {
    throw new ShimError(
      "configuration-invalid",
      `signature base64url decode failed: ${(err as Error).message}`,
    );
  }
  if (sigBytes.length !== 64) {
    throw new ShimError(
      "configuration-invalid",
      `Ed25519 signature must be 64 bytes; got ${sigBytes.length}`,
    );
  }

  const protectedBytes = new TextEncoder().encode(envelope.protected);
  const signingInput = bytesConcat(protectedBytes, 0x2e /* '.' */, manifestBytes);

  const key = await trustRoot._importKey(header.kid);
  const ok = await crypto.subtle.verify(
    { name: "Ed25519" } as AlgorithmIdentifier,
    key,
    sigBytes as BufferSource,
    signingInput as BufferSource,
  );
  if (!ok) {
    throw new ShimError(
      "policy-denied",
      `signature does not verify against public key for kid \`${header.kid}\``,
    );
  }
  return header.kid;
}
