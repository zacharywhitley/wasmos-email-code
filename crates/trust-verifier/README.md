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

## Wire protocol (v0.2)

```
handle("verify", cbor) → ok (empty bytes) / error
  cbor = { public_key:  bytes (32),
           digest:      bytes (32),
           signature:   bytes (64),
           issued_at:   u64,          // Unix seconds
           expires_at:  u64 }         // Unix seconds
```

`public_key` and `signature` are Ed25519 (libsodium
`crypto_sign_ed25519_verify_detached`). `digest` is the SHA-256 of
the target `.wasm` being trust-checked — the adapter computes it
after reading the file, passes it here as the "message" that was
signed alongside the window.

The signature covers a fixed **48-byte pre-image**:

```
digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
```

so the timestamp fields can't be replayed independently of the
digest they were signed alongside. Any signer targeting v0.2 must
produce this layout byte-for-byte — a mismatch shows up as an
opaque `AuthenticationFailed`, not a decode error, so keep the
layout crisp.

**Verification order** (fails at the first failing check):

1. `issued_at < expires_at` — reject inverted / empty windows.
2. `wall_clock.now().seconds ∈ [issued_at, expires_at)` — reject
   not-yet-valid or expired signatures. Wall-clock is read via
   `wasi:clocks/wall-clock@0.2.0`.
3. `Ed25519_verify(public_key, pre_image, signature)` — libsodium
   detached verify.

**v0.1 → v0.2**: the earlier envelope had only `{public_key,
digest, signature}` and signed the digest alone. v0.2 folds the
window into the signed material AND requires wall-clock time to sit
inside it. Signers built for v0.1 produce signatures v0.2 rejects
with `AuthenticationFailed`.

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
registered `.wasm`, signs each digest **plus a time window** with
the given seed, emits a per-digest signature manifest:

```json
{
  "<sha256_hex>": {
    "public_key":  "<hex>",
    "signature":   "<hex>",
    "issued_at":   1723507200,
    "expires_at":  1723593600,
    "id":          "<optional label>"
  },
  ...
}
```

```sh
python3 scripts/sign_providers.py \
    --providers <adapter-providers-manifest>.json \
    --seed-hex 0000...0001 \
    --valid-for-hours 24 \
    --skip trust-verifier \
    --out <signatures-manifest>.json
```

Defaults: `issued_at = now`, `expires_at = issued_at + 24 h`.
Override with `--issued-at <unix-seconds>` and `--valid-for-hours
<float>`.

`--skip trust-verifier` (or whatever id the verifier is registered
under) — the verifier itself boots via a pinned root digest, not a
signature. Every other provider is signed here.

**Rotation**: to re-issue signatures with a fresh window (e.g. once
a day), re-run this script. The adapter reloads its
`COMPOSE_SIGNATURES_JSON` on startup; a live-reload path is
adapter-specific and out of scope for this crate.

**Revocation**: remove the entry (or replace with an already-expired
window). The verifier rejects on time-window check before the
signature is even parsed, so revocation is a JSON edit + adapter
reload — no cryptographic key rotation required.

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

v0.2 landed with issued-at / expires-at fields verified against
`wasi:clocks/wall-clock` — signature rotation is a re-run of the
signing script; revocation is a JSON edit. Deferred: a proper
manifest-of-signed-fields (CBOR-wrapped so signers can add fields
without breaking the pre-image layout), plus a certificate chain
so a producer's signing key can be delegated + revoked
independently of the trust root.
