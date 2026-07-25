# project / happy-path

Exercises `project(&verification, None, signer)` on a `Verification`
built from a single-interface static-grant envelope.

**Inputs**

- `input.fc` — the signed FC envelope. Feed it through
  `Verifier::verify` (using the trusted-signer key at
  `../../verifier.json`) to obtain the `Verification` argument.
- `aud = None` (no `aud` claim in the projected JWT).
- The canonical signer at `../../signer.json` signs the projected JWT.

**Expected**

- `expected.jwt` — the exact JWT string `project` returns. The payload
  populates:
  - `iss` = `did:web:conformance.example`
  - `iat` = 1700000000
  - `exp` = 1900000000
  - `jti` = `sha256:<hex>` of the cookie id
  - `scope` = the sole interface's canonical form
    (`wasi:filesystem/types@0.2.3`)
  - `fc.grants` = a single-entry array with `interface`, `operations`
  - `fc.cookie-id` = same as `jti`
  - `fc.chain` = `[]` (root cookie)

Custom-claim insertion order is `scope`, `fc.grants`, `fc.cookie-id`,
`fc.chain` — a second implementation must preserve that order to hit
the byte-equality bar.
