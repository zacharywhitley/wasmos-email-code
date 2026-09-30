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
 * ## Cross-language test vectors
 *
 * Verified against `tests/conformance/manifest-signing.json` at the
 * workspace root — a byte-for-byte shared fixture the Rust codec
 * emits and both `wasmos-manifest-codec::signature::tests` and
 * `packages/wasmos-deployment-boot/src/signature.test.ts` iterate. See
 * `tests/conformance/README.md` for the case shape, taxonomy, and
 * regeneration recipe. Do not pin vectors here — the shared file
 * wins on any drift.
 */
/** RFC 7797 detached JWS envelope. */
export interface SignatureEnvelope {
    readonly protected: string;
    readonly signature: string;
}
/**
 * Ed25519 public keys the verifier accepts, keyed by `kid`. Callers
 * supply raw 32-byte keys; the module imports each via SubtleCrypto
 * on demand. Rotation happens by re-instantiating the trust root
 * with the new key set.
 */
export declare class TrustRoot {
    #private;
    /**
     * Register a raw 32-byte Ed25519 public key under `kid`.
     */
    insert(kid: string, publicKey: Uint8Array): this;
    has(kid: string): boolean;
    get size(): number;
    /** Internal: import (and cache) the SubtleCrypto CryptoKey for `kid`. */
    _importKey(kid: string): Promise<CryptoKey>;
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
export declare function verifyManifestSignature(envelope: SignatureEnvelope, manifestBytes: Uint8Array, trustRoot: TrustRoot): Promise<string>;
