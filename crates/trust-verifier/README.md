# trust-verifier

A `compose:dynlink` provider that verifies Ed25519 signatures over
target-provider `.wasm` digests via libsodium.

Any adapter that implements `compose:dynlink/linker` (native
satisfier, wasm-guest adapter — the pattern that will land in
`crates/compose-dynlink-adapter/`) can invoke this provider to gate
`resolve_by_id` / `resolve_by_digest` on cryptographic trust instead
of a byte-equality allowlist.

The verifier is itself a `compose:dynlink` provider, so bootstrapping
it uses the same substrate as everything else — the adapter pins the
verifier's own SHA-256 as a root digest so it can load without
signature-checking itself. Every other provider is signature-checked
by asking this verifier.

## Wire protocol

```
handle("verify", cbor) → ok (empty bytes) / error
  cbor = { public_key: bytes (32),
           digest:     bytes (32),
           signature:  bytes (64) }
```

`public_key` and `signature` are Ed25519 (libsodium
`crypto_sign_ed25519_verify_detached`). `digest` is the SHA-256 of
the target `.wasm` being trust-checked — the adapter computes it
after reading the file, passes it here as the "message" that was
signed.

## Build + compose

The Rust crate compiles to `trust_verifier.wasm`, which imports
`tegmentum:crypto/signatures`. wac-plug it with
[libsodium-wasm](../../../libsodium-wasm)'s
`crypto.composed.wasm` to close every crypto import — the resulting
`trust_verifier.composed.wasm` has only WASI + type-only imports
remaining and can be registered as-is on any compose:dynlink adapter.

```sh
cargo component build --release --target wasm32-wasip1 \
    --package trust-verifier

wac plug \
    target/wasm32-wasip1/release/trust_verifier.wasm \
    --plug ../libsodium-wasm/build/crypto.composed.wasm \
    -o target/wasm32-wasip1/release/trust_verifier.composed.wasm
```

The composed artifact is ~600 KB (trust-verifier's ~130 KB +
libsodium's ~460 KB), a one-time cost paid at deploy time.

## Signing tool

`scripts/sign_providers.py` — pynacl-based Ed25519 signer. Reads a
compose:dynlink providers manifest (`{id: wasm_path}`), hashes each
registered `.wasm`, signs each digest with the given seed, emits a
per-digest signature manifest at the output path:

```json
{
  "<sha256_hex>": {
    "public_key": "<hex>",
    "signature":  "<hex>",
    "id":         "<optional label>"
  },
  ...
}
```

```sh
python3 scripts/sign_providers.py \
    --providers <adapter-providers-manifest>.json \
    --seed-hex 0000...0001 \
    --skip trust-verifier \
    --out <signatures-manifest>.json
```

`--skip trust-verifier` (or whatever id the verifier is registered
under) — the verifier itself boots via a pinned root digest, not a
signature. Every other provider is signed here.

## Bootstrap invariant

An adapter that uses this verifier operates under one non-negotiable
rule:

> **The verifier's own `.wasm` digest must be pinned in the adapter's
> configuration (`COMPOSE_ROOT_DIGEST` or equivalent).** The adapter
> verifies that the registered trust-verifier's actual digest matches
> the pinned value before invoking it. Otherwise a swap in
> `dynlink-providers.json` would silently substitute a
> "trust-everything" verifier.

This is defense-in-depth against a compromised registry file.
Signatures are for the leaves; the root is set once by the operator.

## Prior art / cross-references

This crate landed in wasmos after being explored in
[itk-wasm](https://github.com/tegmentum/itk-wasm) as the trust layer
for the `compose:dynlink` substrate exploration (M7 cognition compose
tree). See `m7-cognition-compose/dynlink-substrate.md` in that repo
for the full arc: byte-passing substrate → multi-backend swap → CBOR
envelope → digest-based caching → trust boundary.

Not yet upstream: keying / rotation / revocation. A follow-on
would extend the CBOR envelope with a signed manifest carrying
issued-at + expires-at fields, verified against
`wasi:clocks/wall-clock`. Same crate; same wac-plug composition.
