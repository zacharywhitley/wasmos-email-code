# `tests/conformance/`

Cross-language test vectors both codec implementations verify against.
The vectors are the single source of truth — if a hand-authored fixture
in a language's own tests contradicts one of these files, the file
wins and the fixture is wrong.

Every case is exercised by BOTH the Rust drivers (in
`crates/wasmos-manifest-codec` and `crates/wasmos-artifact-cache`) and
the TypeScript drivers (in `packages/wasmos-shim`). Where a case
can't run on one side, the vector documents why in its
`description` field and the driver skips with a visible reason
rather than pretending to pass.

## Files

| file                    | covers                                                             | Rust driver                                                                | JS driver                                        |
| ----------------------- | ------------------------------------------------------------------ | -------------------------------------------------------------------------- | ------------------------------------------------ |
| `manifest-signing.json` | D2 detached-JWS envelope verify (Ed25519, RFC 7797 unencoded)      | `wasmos-manifest-codec::signature::tests::conformance_vectors`             | `packages/wasmos-shim/src/signature.test.ts`     |
| `manifest-parse.json`   | deployment-manifest JSON parse + roundtrip                         | `wasmos-manifest-codec::types::tests::conformance::manifest_parse_vectors` | `packages/wasmos-shim/src/manifest.test.ts`      |
| `digest-parse.json`     | `"<algo>:<hex>"` parse + content verify (sha256, blake3)           | `wasmos-artifact-cache::digest::tests::conformance::*`                     | `packages/wasmos-shim/src/digest.test.ts`        |
| `manifest-walk.json`    | `walk_digests()` fetch-order + dedup                               | `wasmos-manifest-codec::walk::tests::conformance::walk_vectors`            | `packages/wasmos-shim/src/manifest.test.ts`      |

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

## `manifest-parse.json`

Deployment-manifest JSON parse. Each case is either a valid input
that must parse (and, for `roundtrip: true`, survive a serialize +
re-parse) or a shape violation that must reject under
`configuration-invalid`. Case shape:

```json
{
  "name": "valid_full",
  "description": "…",
  "input": "<JSON string>",
  "expected":
    { "parse": "ok", "roundtrip": true }
    | { "parse": "reject", "tag": "configuration-invalid" }
}
```

Both codecs map every parse failure to a single tag
(`configuration-invalid` on the JS shim, `CodecError::Json` on the
Rust codec); the case name says which arm was exercised
(`missing_control_plane`, `wrong_type_target`, `empty_object`,
`not_object`, …).

Round-trip: valid cases assert `parse(serialize(parse(input)))` is
structurally equal to `parse(input)`. Comparison is per-language
(`PartialEq` in Rust, deep equality in vitest). The intermediate
byte form is not required to equal `input` — Rust adds
`skip_serializing_if`-absent defaults on serialize, so it drifts;
codec self-consistency is what matters.

## `digest-parse.json`

`"<algo>:<hex>"` wire format. Two arrays:

- `parse` — string → parse outcome. Every rejection surfaces under
  one tag (`invalid-digest`) because
  `FetchError::InvalidArgument` / `ShimError("configuration-invalid")`
  carries no per-cause structure on the wire.
- `verify` — declared digest + base64 content → verify outcome
  (`ok` or `mismatch`).

The `uppercase_hex` case pins current cross-codec behavior: both
Rust `hex::decode` and JS `Number.parseInt(_, 16)` are
case-insensitive on input, so `blake3:AAAA…` parses. Wire-form
normalization to lowercase is a serialization concern (both codecs
lowercase on emit), not a parse one.

`skipJs` is currently `false` on every verify case: the JS shim
delegates blake3 to `@noble/hashes/blake3.js` (see
`packages/wasmos-shim/src/digest.ts`) so both algorithms run in
both codecs. The flag is retained on the schema so a future
Rust-only case can flip back to `true` and surface a visible skip
reason in the vitest report.

## `manifest-walk.json`

`walk_digests()` — enumerate every content-addressed digest a
manifest references, in resolver-fetch order, deduplicated by first
occurrence. Case shape:

```json
{
  "name": "full_ordering",
  "description": "…",
  "manifest": { "control-plane": {…}, … },
  "expected": ["blake3:…", "blake3:…", …]
}
```

The `manifest` field is embedded as a JSON object (not a string) —
each driver feeds it through its own `parseManifest` / `parse`
first, then calls `walkDigests` / `walk_digests`. Order under test
(documented in `crates/wasmos-manifest-codec/src/walk.rs`):
control-plane, controller, target, components (in manifest order),
composition (plug / socket / output per step), workloads.

## Regenerating

Signatures are deterministic (fixed Ed25519 seed), so is every hash
in-file (blake3, sha256), so are every pinned input. Re-running the
generator MUST produce byte-identical output. Any diff means either
a codec changed or the pinned inputs changed — say which in the
commit.

```sh
cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors
# or:
just regen-conformance-vectors
```

The generator emits all four files in one pass.

Both drivers pick the files up automatically on the next test run —
Rust via `env!("CARGO_MANIFEST_DIR")` popped to the workspace root,
TypeScript via a relative `../../../tests/conformance/…` path from
`packages/wasmos-shim/src/`.
