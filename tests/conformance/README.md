# `tests/conformance/`

Cross-language test vectors both codec implementations verify against.
The vectors are the single source of truth — if a hand-authored fixture
in a language's own tests contradicts one of these files, the file
wins and the fixture is wrong.

## `manifest-signing.json`

D2 signature envelope (RFC 7797 detached JWS, unencoded payload,
Ed25519). Each element of the array covers exactly one code path in
`crates/wasmos-manifest-codec/src/signature.rs`, mirrored one-for-one
in `packages/wasmos-shim/src/signature.ts`.

Case shape:

```json
{
  "name": "sign-then-verify-roundtrip",
  "description": "…",
  "publicKeyHex": "<64-char hex of the 32-byte Ed25519 public key>",
  "kid": "<key id the driver registers under>",
  "manifestBytesUtf8": "<the detached payload the envelope covers>",
  "envelope": { "protected": "<b64u>", "signature": "<b64u>" },
  "expected": "ok" | { "rejection": "<taxonomy tag>" }
}
```

Rejection taxonomy (codec-neutral tags; each driver maps them to its
own error class):

| tag                | when                                              |
| ------------------ | ------------------------------------------------- |
| `signature-invalid`| Ed25519 verify returned false                     |
| `unknown-kid`      | envelope's `kid` isn't in the trust root          |
| `unsupported-alg`  | header's `alg` isn't `EdDSA`                      |
| `invalid-b64`      | header's `b64` isn't `false` (RFC 7797)           |
| `invalid-crit`     | header's `crit` doesn't include `"b64"`           |

## Regenerating

The signing key is derived from a fixed seed (`[42u8; 32]`) and Ed25519
signatures are deterministic, so re-running the generator produces
byte-identical output. Any diff means either the codec changed or the
pinned inputs changed — say which in the commit.

```sh
cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors
# or:
just regen-conformance-vectors
```

Both drivers pick the file up automatically on the next test run —
Rust via `env!("CARGO_MANIFEST_DIR")`, TypeScript via a relative
`../../tests/conformance/manifest-signing.json` path.
