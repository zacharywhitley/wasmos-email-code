# FC-0027 JWT-bridge conformance fixtures

This tree is the source of truth for FC-0027 §Reference crate
conformance. A second implementation of the JWT bridge (in Go, Python,
Java, TypeScript, …) claims wrap / unwrap / project conformance when
its output matches the fixtures below **byte-for-byte**.

The fixtures are content-addressed to the `fc-jwt-bridge` crate at
`runtime/crates/fc-jwt-bridge/`. If that crate emits different bytes
(algorithm swap, JSON key-order change, header shape shift), rerun
`bash generate.sh` and the diff will be visible in git.

## Determinism

- **Signer.** Every fixture is minted by an Ed25519 signer built from
  a fixed 32-byte seed (`0x77` repeated). Ed25519 signing is
  deterministic per RFC 8032 §5.1.6, so signature bytes are stable
  across implementations that use the same seed and canonical
  `signing_input`.
- **Principal.** Signer principal is `did:web:conformance.example`.
- **Timestamps.** `issued = 1_700_000_000`, `expires = 1_900_000_000`,
  verifier `now = 1_800_000_000`. All in POSIX seconds. No wall-clock
  enters the fixtures.
- **JSON.** `fc-jwt-bridge` writes the JWS header as
  `{"alg":"EdDSA","typ":"JWT"}` (in that key order) and serialises
  `JwtClaims` in struct-field order (`iss`, `sub`, `aud`, `iat`,
  `nbf`, `exp`, `jti`, then `custom` insertion-order). A second
  implementation matching byte-identity must serialise in the same
  order.

## Layout

- `signer.json` — the canonical signer (algorithm, seed, principal,
  public key hex). Every wrap / project fixture shares this signer.
- `verifier.json` — the constants a re-runner uses to reconstruct the
  same `Verification` a `project/*` fixture assumes (trusted signer
  key + verifier `now`).
- `wrap/`
  - `happy-path/` — canonical wrap flow: envelope → JWT.
  - `roundtrip-identity/` — `unwrap(wrap(envelope)) == envelope`.
- `project/`
  - `happy-path/` — single-interface static-grants projection.
  - `multi-interface/` — two interfaces; proves `scope` is
    space-separated and lexicographically sorted per FC-0027
    §Variant 2.
- `unwrap/`
  - `reject-non-canonical-base64/` — `fc-envelope` claim with `=`
    padding must reject.
  - `reject-missing-envelope/` — well-formed JWT without an
    `fc-envelope` claim must reject.

Every fixture directory carries:

- `input.md` — human description of what the fixture tests.
- `input.<ext>` — the actual input (envelope bytes `.fc`, JWT
  string `.jwt`, claims JSON `.claims.json`, verifier JSON `.json`).
- `expected.<ext>` — the reference output (JWT string `.jwt`,
  envelope bytes `.fc`, error variant name `.error`).

## Regenerating

```
bash generate.sh
```

The script is a thin wrapper over
`cargo run -p fc-jwt-bridge --example gen_fixtures` and MUST be
idempotent — running it twice produces no diff. If it does, the
generator has a nondeterminism bug (typically a signer that pulls
fresh randomness).

## Conformance test

The reference implementation's own conformance test lives at
`runtime/crates/fc-jwt-bridge/tests/conformance.rs`. It reads every
fixture in this tree and asserts byte-equality against the reference
`fc-jwt-bridge` output. Second implementations replicate that harness
in their own language.
