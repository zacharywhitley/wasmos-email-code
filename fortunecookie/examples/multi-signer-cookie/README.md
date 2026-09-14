# multi-signer-cookie

A single, tightly-scoped demo of the shape FC-0006 formalises as
`Multi-signer trust — worked example`: a FortuneCookie verifier trusts
a **set** of `(principal, public-key)` pairs, never a singleton. The
same primitive covers signer rotation — two entries with the same
principal and different keys accept either signature.

Read the spec first:

- [`spec/FC-0006-signature-and-evidence-model.md`][fc-0006] — the
  `Multi-signer trust — worked example` subsection carries the same
  Rust snippet this binary drives.
- [`spec/notes/webmachine-integration.md`][webmachine] § 4.1 —
  WebMachine's original ask ("no doc or code path may assume one
  signer per verifier"), which motivated both this example and the
  spec addition.

The example lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up) and pulls the reference crates in
by `path`.

## Run it

```sh
cd examples/multi-signer-cookie
cargo run
```

No network access, no test vectors — every seed is a compile-time
constant, so every Ed25519 signature is bit-identical across runs
(RFC 8032 §5.1.6).

## What each step does

The binary prints one heading per step. Numbers below match the
console output.

1. **Build three Ed25519 signers with fixed seeds.**
   `fc_signer_software::Ed25519Signer::from_seed` mints deterministic
   keypairs for three distinct `did:web` principals — `root`, `scoped`,
   `peer`. The three roles line up with WebMachine's § 4.1 trust-set
   use cases (root controld key, per-cell scoped ephemeral signer,
   peer-execd co-signer).

2. **Build manifest.** `fc_testing::ManifestBuilder` produces the
   smallest FC-0003-valid manifest — no components — because the
   trust-set semantics we exercise here are entirely a property of the
   signature layer.

3. **Sign three separate envelopes.** `fc_issuer::issue` is called
   once per signer. All three envelopes cover the same manifest bytes;
   only the COSE_Sign signature and its `fc.signer` protected header
   differ.

4. **Build one verifier trusting all three signers.**
   `Verifier::builder().trusted_signer_key(...).trusted_signer_key(...).trusted_signer_key(...)`
   — three peer entries, no primary, no fallback.

5. **Verify each envelope.** Each verification succeeds. The demo
   asserts `verification.verified_signatures.len() == 1` for every
   envelope: `verified_signatures` is the SUBSET of trusted signers
   that *also* cryptographically verified, and each envelope carries
   exactly one signature.

6. **Rotation subvariant.** A fourth `Ed25519Signer` is built with the
   **same** principal as `root` but a different seed. The verifier is
   rebuilt with `.trusted_signer_key(root_principal, root_key_old)` and
   `.trusted_signer_key(root_principal, root_key_new)` chained. Both
   the K_new envelope (freshly signed) and the K_old envelope (from
   step 3) verify — this is the standard signer-rotation shape and
   fc-verify supports it out of the box because the trust list is a
   `Vec<(Principal, PublicKey)>`, not a `HashMap<Principal, PublicKey>`.

7. **Reject path.** An attacker with a valid Ed25519 keypair but a
   principal *not* in the trust list is refused. The error is
   `NoTrustedSignature`, distinct from `NoVerifiedSignature` (which
   means "principal matched but the key did not") — the structural
   filter fails before the cryptographic filter is even reached.

## Expected output

```text
multi-signer-cookie — trust a SET, not a singleton
===================================================

## 1. Build three Ed25519 signers with fixed seeds
  root:   principal = DidWeb("root.example.com")
          pub_key   = d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737
  scoped: principal = DidWeb("scoped.example.com")
          pub_key   = a09aa5f47a6759802ff955f8dc2d2a14a5c99d23be97f864127ff9383455a4f0
  peer:   principal = DidWeb("peer.example.com")
          pub_key   = 17cb79fb2b4120f2b1ec65e4198d6e08b28e813feb01e4a400839b85e18080ce

## 2. Build manifest (no components)
  issuer     = DidWeb("issuer.example.com")
  issued     = 0
  expires    = Some(4102444800)
  components = 0
  cookie_id  = 43d713f4f7e962a990b7801d82a83e30f9fd0b21da9adc48b33bdec0d60c4937

## 3. Sign three separate envelopes
  root envelope   bytes = 232
  scoped envelope bytes = 236
  peer envelope   bytes = 232

## 4. Build ONE verifier trusting all three signers
  trusted set size = 3
    - DidWeb("root.example.com")
    - DidWeb("scoped.example.com")
    - DidWeb("peer.example.com")

## 5. Verify each envelope
  root   envelope: trusted=1 verified=1 accepted_principal=DidWeb("root.example.com")
  scoped envelope: trusted=1 verified=1 accepted_principal=DidWeb("scoped.example.com")
  peer   envelope: trusted=1 verified=1 accepted_principal=DidWeb("peer.example.com")

## 6. Rotation subvariant — root.example.com with two keys
  root_new: pub_key = 64c30815ff26d5c4aff8e11274a38ed6dd0553049da4c10372a9575b7a776909
  rotated envelope verifies under K_new: kid = Some("root-k1")
  legacy envelope verifies under K_old: kid = Some("root-k0")

## 7. Reject path — signer NOT in the trust list
  rejected as expected: NoTrustedSignature (total = 1)

All steps completed — multi-signer-cookie demo done.
```

Every `pub_key`, envelope-byte count, and `cookie_id` above is
byte-deterministic given the seeds in `src/main.rs`. Two consecutive
`cargo run` invocations produce identical transcripts.

## Caveats

- **Three envelopes, not one co-signed envelope.** The demo signs the
  same manifest with three signers in three separate envelopes. A
  single envelope that carries three co-signatures is a different
  shape — `CoseSignBuilder::add_created_signature` supports it, and
  `fc-signer-software`'s `all_three_signers_can_share_one_cose_sign`
  test exercises it end-to-end. Co-signed envelopes are the natural
  fit for AND / m-of-n trust policies (FC-0006 §Multi-signer
  semantics); the trust-set-with-three-peers shape this demo
  emphasises is orthogonal, and both compose.
- **`now` is a fixture, not a wall clock.** The demo hard-codes
  `NOW = 1_800_000_000` (Jan 2027) so the trust filter runs against a
  stable clock and the transcript is stable. Real callers pass
  `SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64`.
- **The example is outside the runtime workspace on purpose.** It has
  its own `Cargo.toml` and pulls the `fc-*` crates in by `path`. Do
  not add it to `runtime/Cargo.toml`'s `members`; the `crates/*` glob
  is reserved for reference-runtime crates.

[fc-0006]: ../../spec/FC-0006-signature-and-evidence-model.md
[webmachine]: ../../spec/notes/webmachine-integration.md
