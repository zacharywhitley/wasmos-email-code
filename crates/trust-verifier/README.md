# trust-verifier

A `compose:dynlink` provider that verifies Ed25519 signatures over
target-provider `.wasm` digests via libsodium, anchored in an
installed keyring of trusted verification keys.

Any adapter that implements `compose:dynlink/linker` (native
satisfier, wasm-guest adapter — the pattern in
`crates/compose-dynlink-adapter/`) can invoke this provider to gate
`resolve_by_id` / `resolve_by_digest` on cryptographic trust instead
of a byte-equality allowlist.

The verifier is itself a `compose:dynlink` provider, so bootstrapping
it uses the same substrate as everything else — the adapter pins the
verifier's own SHA-256 as a root digest so it can load without
signature-checking itself. Every other provider is signature-checked
by asking this verifier.

## Wire protocol (v0.3)

Two methods on `endpoint#handle(method, payload)`:

```
handle("set_keyring", cbor) → ok (empty bytes) / error
  cbor = { keys: [ KeyEntry, ... ] }
  KeyEntry = { key_id:      u32,        // operator-chosen identifier
               public_key:  bytes (32), // Ed25519 verification key
               valid_from:  u64,        // Unix seconds
               valid_until: u64,        // Unix seconds
               status:      text }      // "active" | "revoked"

handle("verify", cbor) → ok (empty bytes) / error
  cbor = { key_id:      u32,           // references installed entry
           digest:      bytes (32),    // SHA-256 of target .wasm
           signature:   bytes (64),    // Ed25519 detached
           issued_at:   u64,
           expires_at:  u64 }
```

`public_key` and `signature` are Ed25519 (libsodium
`crypto_sign_ed25519_verify_detached`). `digest` is the SHA-256 of
the target `.wasm` being trust-checked — the adapter computes it
after reading the file, passes it here as the "message" that was
signed alongside the window + key_id.

The signature covers a fixed **52-byte pre-image**:

```
digest (32) || issued_at.to_le_bytes(8) || expires_at.to_le_bytes(8)
                                        || key_id.to_le_bytes(4)
```

`key_id` is in the pre-image so a signature commits to which keyring
entry was intended to verify it (domain separation against future
protocol variants). Any signer targeting v0.3 must produce this
layout byte-for-byte — a mismatch shows up as an opaque
`AuthenticationFailed`, not a decode error, so keep the layout crisp.

**Verification order** (fails at the first failing check):

1. Envelope shape: `signature` = 64 B, `digest` = 32 B;
   `issued_at < expires_at`.
2. `wall_clock.now().seconds ∈ [issued_at, expires_at)` — reject
   not-yet-valid or expired signatures. Wall-clock is read via
   `wasi:clocks/wall-clock@0.2.0`.
3. Keyring installed (via a prior `set_keyring` call).
4. Keyring entry for `key_id` exists.
5. `entry.status == "active"`.
6. `wall_clock.now().seconds ∈ [entry.valid_from, entry.valid_until)`
   — the KEY itself has its own validity window, independent of the
   per-signature window in the envelope.
7. `Ed25519_verify(entry.public_key, pre_image, signature)` —
   libsodium detached verify.

**v0.2 → v0.3**: the earlier envelope carried an inline `public_key`
that the verifier trusted directly; the only anchor was the pinned
root digest of the verifier's own `.wasm`. v0.3 moves the trust
anchor into an installed keyring: every signature references a
keyring entry by `key_id`, the entry names the trusted public key,
and its own validity window + status control rotation and
revocation. Pre-image also grows 48 → 52 bytes (appended
`key_id LE`). Signers built for v0.2 produce signatures v0.3 rejects
with `AuthenticationFailed`; envelopes without `key_id` fail CBOR
decode.

## Keyring lifecycle

**Install**: adapter calls `set_keyring(cbor)` once at startup with
the current keyring. Replaces any previously-installed keyring — a
subsequent call is the mechanism for hot-swap (e.g. reload after
operator edits the keyring JSON).

**Rotation**: operator mints a new key entry (fresh `key_id`,
fresh seed → fresh `public_key`), re-signs providers under it, and
either flips the old entry's `status` to `"revoked"` or lets its
`valid_until` pass. Both act on the next `set_keyring` call —
revocation is immediate at that point, not deferred.

**Revocation**: as above — flip status, call `set_keyring`. Since
`status != "active"` fails verification at step 5 (before the
Ed25519 verify), revoked keys can't sign anything even if the
attacker has the private key material.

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

## Signing tools

Two scripts under `scripts/`:

**`mint_keyring.py`** — pynacl-based Ed25519 keyring entry minter.
Emits one entry at a time; operators compose entries into a full
keyring:

```sh
python3 scripts/mint_keyring.py \
    --key-id 42 \
    --seed-hex 0000000000000000000000000000000000000000000000000000000000000001 \
    --valid-for-days 30 \
    --status active \
    --out entry-42.json

# Compose entries into a keyring:
jq -s '{ keys: . }' entry-42.json entry-43.json > keyring.json
```

The driver then reads `keyring.json`, converts it to CBOR, and calls
`set_keyring` on the verifier at startup.

**`sign_providers.py`** — pynacl-based Ed25519 signer. Reads a
compose:dynlink providers manifest (`{id: wasm_path}`), hashes each
registered `.wasm`, signs each digest **plus a time window plus
key_id** with the given seed, emits a per-digest signature manifest:

```json
{
  "<sha256_hex>": {
    "key_id":      42,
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
    --key-id 42 \
    --seed-hex 0000...0001 \
    --valid-for-hours 24 \
    --skip trust-verifier \
    --out <signatures-manifest>.json
```

The `--seed-hex` MUST match the seed used to mint `--key-id`'s
entry — otherwise the pubkey the verifier resolves (from the
keyring) won't match the one that signed, and verify rejects.

Defaults: `issued_at = now`, `expires_at = issued_at + 24 h`.
Override with `--issued-at <unix-seconds>` and `--valid-for-hours
<float>`.

`--skip trust-verifier` (or whatever id the verifier is registered
under) — the verifier itself boots via a pinned root digest, not a
signature. Every other provider is signed here.

**Signature rotation**: re-run `sign_providers.py` with a fresh
window. The adapter reloads its signatures manifest on startup; a
live-reload path is adapter-specific and out of scope for this
crate.

**Signature revocation**: remove the entry (or replace with an
already-expired window). The verifier rejects on time-window check
before the signature is even parsed, so this is a JSON edit +
adapter reload — cheap.

**Key rotation** (vs. signature rotation): mint a new keyring entry
with `mint_keyring.py`, re-sign providers under the new `key_id`,
flip the old entry's `status` to `"revoked"` in the keyring, and
call `set_keyring` on the verifier again. This rotates the trust
anchor itself — a signature-rotation only rotates the timestamp on
the same key.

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

The keyring is a second trust root — one the operator can rotate
without touching the verifier's own `.wasm`. Its own integrity
depends on the adapter reading it from a trusted path and
serializing it correctly to CBOR before calling `set_keyring`.

## Prior art / cross-references

This crate landed in wasmos after being explored in
[itk-wasm](https://github.com/tegmentum/itk-wasm) as the trust layer
for the `compose:dynlink` substrate exploration (M7 cognition compose
tree). See `m7-cognition-compose/dynlink-substrate.md` in that repo
for the full arc: byte-passing substrate → multi-backend swap → CBOR
envelope → digest-based caching → trust boundary.

- **v0.1** — CBOR envelope with `{public_key, digest, signature}`,
  signature covered digest alone. No expiry, no rotation story.
- **v0.2** — added `issued_at` / `expires_at`, signature covered
  digest + window, wall-clock gated. Signature rotation via re-run
  of signer; revocation via JSON edit. Still trusted whatever
  public_key the payload named — the only anchor was the pinned
  verifier digest.
- **v0.3** (this) — trust anchored in an installed keyring.
  Envelope drops inline `public_key`, adds `key_id`; verifier
  resolves the entry, checks its status + window, then verifies
  under the entry's `public_key`. Key rotation is now a first-class
  operation independent of signature rotation.

Deferred: a proper manifest-of-signed-fields (CBOR-wrapped so
signers can add fields without breaking the pre-image layout), plus
a certificate chain so a producer's signing key can be delegated
under an operator's root key.
