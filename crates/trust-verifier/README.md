# trust-verifier

A `compose:dynlink` provider that verifies Ed25519 signatures over
target-provider `.wasm` digests via libsodium, anchored in an
installed keyring of trusted verification keys, with optional
certificate-chain delegation so producers can sign under keys the
operator root has delegated to.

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

## Wire protocol (v0.4)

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
  cbor = { key_id:      u32,           // chain root; a keyring entry
           cert_chain:  [Cert, ...],   // optional, defaults []
           digest:      bytes (32),    // SHA-256 of target .wasm
           signature:   bytes (64),    // Ed25519 detached, by LEAF
           issued_at:   u64,
           expires_at:  u64 }
  Cert   = { subject_public_key: bytes (32),
             valid_from:         u64,
             valid_until:        u64,
             cert_signature:     bytes (64) }  // by ISSUER
```

`digest` is the SHA-256 of the target `.wasm` being trust-checked
— the adapter computes it after reading the file, passes it here
as the "message" that was signed alongside the window + key_id.

### Pre-images

**Cert** (80 bytes) — signed by ISSUER (previous key in chain):

```
subject_public_key (32) || valid_from LE (8) || valid_until LE (8)
                                             || issuer_public_key (32)
```

The issuer pubkey comes from the running verifier context (either
the keyring entry, or the previous cert's subject) — never from
cert data. This binds each cert to a specific issuer: an attacker
cannot rewrap a cert into a different chain.

**Message** (52 bytes, unchanged from v0.3) — signed by LEAF (end
of chain or `entry.public_key` if chain is empty):

```
digest (32) || issued_at LE (8) || expires_at LE (8) || key_id LE (4)
```

Any signer targeting v0.4 must produce both layouts byte-for-byte
— a mismatch shows up as an opaque `AuthenticationFailed`, not a
decode error, so keep them crisp.

### Verification order

Fails at the first failing check; each error names the tripped step
(cert index if in the chain walk).

1. Envelope shape: `signature` = 64 B, `digest` = 32 B;
   `issued_at < expires_at`.
2. `wall_clock.now().seconds ∈ [issued_at, expires_at)` — reject
   not-yet-valid or expired signatures. Wall-clock is read via
   `wasi:clocks/wall-clock@0.2.0`.
3. `cert_chain.len() ≤ 8` — DoS bound. Deep enough for realistic
   org/team/producer/service hierarchies, shallow enough to keep
   verify times bounded.
4. Keyring installed (via a prior `set_keyring` call).
5. Keyring entry for `key_id`: exists, `status == "active"`,
   `now ∈ [entry.valid_from, entry.valid_until)`.
6. `current_key := entry.public_key`. For each cert in chain:
   - shape (subject=32B, cert_signature=64B; valid_from < valid_until)
   - `now ∈ [cert.valid_from, cert.valid_until)`
   - build cert pre-image using `current_key` as ISSUER
   - `Ed25519_verify(current_key, cert_preimage, cert.cert_signature)`
   - `current_key := cert.subject_public_key`
7. `Ed25519_verify(current_key, message_preimage, envelope.signature)`.

### Delegation model

The operator root (a keyring entry) issues a cert to a producer
key with `scripts/sign_cert.py`. Producers rotate their own keys
by minting new certs — the keyring never has to change.

- **Revoke one signature** — remove from the signature manifest
  (or let it expire).
- **Revoke a producer** — flip the operator root's keyring status
  to `"revoked"` and reissue under a fresh root; every producer
  under that root loses trust in one `set_keyring` call.
- **Rotate a producer key** — issue a new cert with the same
  operator root; old and new can coexist during grace.

### v0.3 → v0.4 (non-breaking)

Empty (or absent) `cert_chain` reduces to v0.3 direct signing —
`current_key` stays at `entry.public_key` through step 6, and step 7
verifies exactly as v0.3 did. v0.3 envelopes (no cert_chain field)
deserialize cleanly with `cert_chain` defaulting to `[]`. Signatures
minted under v0.3 continue to verify under v0.4 unchanged.

### v0.2 → v0.3 (historical, breaking)

v0.2's envelope carried an inline `public_key` that the verifier
trusted directly; the only anchor was the pinned root digest of
the verifier's own `.wasm`. v0.3 moved the trust anchor into an
installed keyring: every signature references a keyring entry by
`key_id`, the entry names the trusted public key, and its own
validity window + status control rotation and revocation.
Pre-image grew 48 → 52 bytes (appended `key_id LE`).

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

Three scripts under `scripts/`:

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

**`sign_cert.py`** — issues a v0.4 delegation cert. Signs an
80-byte cert pre-image (subject || valid_from LE || valid_until LE
|| issuer) under the issuer's Ed25519 seed:

```sh
# Operator root delegates to a producer key for 90 days.
python3 scripts/sign_cert.py \
    --issuer-seed-hex 0000...0001 \
    --subject-seed-hex 0000...0002 \
    --valid-for-days 90 \
    --out producer-cert.json

# Or with a raw subject pubkey (production: producer holds their own
# seed, hands you only the pubkey).
python3 scripts/sign_cert.py \
    --issuer-seed-hex 0000...0001 \
    --subject-public-key-hex 4cb5abf6ad79...ba29 \
    --valid-for-days 90 \
    --out producer-cert.json
```

Chain deeper by issuing again — the subject of one cert becomes
the issuer of the next.

**`sign_providers.py`** — pynacl-based Ed25519 signer. Reads a
compose:dynlink providers manifest (`{id: wasm_path}`), hashes each
registered `.wasm`, signs each digest **plus a time window plus
key_id** with the given seed, emits a per-digest signature manifest:

```json
{
  "<sha256_hex>": {
    "key_id":      42,
    "cert_chain":  [ { "subject_public_key": "...",
                       "valid_from": ..., "valid_until": ...,
                       "cert_signature": "..." } ],  // optional
    "signature":   "<hex>",
    "issued_at":   1723507200,
    "expires_at":  1723593600,
    "id":          "<optional label>"
  },
  ...
}
```

**Direct mode** (v0.3-compat, no delegation) — `--seed-hex` MUST
match the seed of `--key-id`'s keyring entry:

```sh
python3 scripts/sign_providers.py \
    --providers <adapter-providers-manifest>.json \
    --key-id 42 \
    --seed-hex 0000...0001 \
    --valid-for-hours 24 \
    --skip trust-verifier \
    --out <signatures-manifest>.json
```

**Delegated mode** (v0.4) — `--seed-hex` is the LEAF signer's seed
(final key in the chain), and `--cert-chain` lists cert JSONs from
the operator root down to the LEAF's issuer:

```sh
python3 scripts/sign_providers.py \
    --providers <adapter-providers-manifest>.json \
    --key-id 42 \
    --cert-chain producer-cert.json \
    --seed-hex 0000...0002 \
    --valid-for-hours 24 \
    --skip trust-verifier \
    --out <signatures-manifest>.json
```

The script sanity-checks that the LEAF seed's derived pubkey matches
the final cert's `subject_public_key` — a mismatch is caught at
sign time rather than as opaque `AuthenticationFailed` at verify.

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

**Producer key rotation** (v0.4, without touching the keyring):
issue a fresh cert with `sign_cert.py` for the new producer key,
re-sign providers under it. The keyring is unchanged; the operator
root's signature over the new cert is what grants trust. Old
signatures continue to verify until their cert (or their envelope)
expires.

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
- **v0.3** — trust anchored in an installed keyring. Envelope drops
  inline `public_key`, adds `key_id`; verifier resolves the entry,
  checks its status + window, then verifies under the entry's
  `public_key`. Key rotation is now a first-class operation
  independent of signature rotation.
- **v0.4** (this) — optional cert-chain delegation. Envelope gains
  an optional `cert_chain: [Cert, ...]` field; verifier walks it
  hop-by-hop from the keyring entry to the leaf signer, then
  verifies the message under the leaf. Non-breaking wire — v0.3
  envelopes (no `cert_chain` field) verify unchanged. Producers
  can rotate their own keys under an operator root without
  touching the keyring.

Deferred: a proper manifest-of-signed-fields (CBOR-wrapped so
signers can add fields without breaking the pre-image layout), and
per-cert scope/usage constraints (e.g. "this cert may not further
delegate").
