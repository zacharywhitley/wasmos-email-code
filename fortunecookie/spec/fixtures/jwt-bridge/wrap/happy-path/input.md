# wrap / happy-path

Exercises `wrap(envelope, JwtClaims::default(), signer)` on a signed FC
envelope declaring one static-grants entry
(`wasi:filesystem/types@0.2.6` with operations `[read, stat]`).

**Inputs**

- `input.fc` — the signed FC envelope bytes.
- `input.claims.json` — the `JwtClaims` value passed to `wrap`. For the
  happy path the entire structure is empty apart from an empty `custom`
  map; the bridge injects `fc-envelope` on the caller's behalf.
- The canonical signer at `../../signer.json` produces the outer JWT
  signature (deterministic Ed25519, RFC 8032).

**Expected**

- `expected.jwt` — the exact JWT string `wrap` returns. Byte-identical
  across implementations: JSON key order for the JWS header is
  `{"alg":"EdDSA","typ":"JWT"}`; the payload contains only the
  `fc-envelope` custom claim.

**Guarantee**

The reference implementation guarantees byte-equality
(`wrap(envelope, {}, signer) == expected.jwt`) across runs and
platforms. A second FC-0027 implementation claims wrap-mode conformance
when its output matches `expected.jwt` byte-for-byte.
