# hello-cookie

An end-to-end walkthrough of the FortuneCookie stack, driven from a single
Rust binary. Reading this example is the fastest way to see how the pieces
in `runtime/crates/*` connect:

```
ManifestBuilder ──► Manifest ──► build_signed_envelope ──► .fc bytes
                                                              │
                                                              ▼
                                           Envelope::parse ── Verifier::verify
```

FortuneCookie is a capability-based authorization system built on the
WebAssembly Component Model — the whole architecture is summarised in
[`spec/FC-0001-architecture.md`](../../spec/FC-0001-architecture.md).
Instead of *interpreting* policy as data, a FortuneCookie ships policy as
signed WebAssembly components inside a `.fc` envelope, and a verifier
*executes* those components against standardised WIT interfaces. This
demo builds the smallest possible such artifact — one embedded `verify`
component — and pushes it through the full pipeline.

## Run it

```sh
cd examples/hello-cookie
cargo run
```

The example lives outside the `runtime/` workspace on purpose (so the
`crates/*` glob does not pick it up), and it depends on the reference
crates by `path`. No network access, no test vectors — everything is
built in-memory from deterministic fixtures.

## What each step does

The binary prints one heading per step. Numbers below match the console
output.

1. **Build manifest.** `fc_testing::ManifestBuilder` assembles a valid
   FC-0003 manifest with a `did:web` issuer, `issued = 0`, an `expires`
   in the year 2100, and one embedded component with role `Verify`. The
   embedded bytes are a short byte-string placeholder — a real component
   would be a compiled `.wasm`.

2. **Compute cookie id.** `Manifest::cookie_id` is `SHA-256` over the
   canonical CBOR encoding of the manifest (FC-0003 § Cookie identity).
   The demo prints it as hex.

3. **Issue signed envelope.** `fc_testing::build_signed_envelope` (thin
   wrapper over `fc_issuer::issue`) canonically-encodes the manifest,
   builds the `COSE_Sign_Tagged` structure with the stub signer's
   `alg`, `kid`, and `fc.signer` headers, and packs the whole thing —
   header + COSE + component bag — into a `.fc` byte string. The
   returned `cookie_id` is byte-equal to the one from step 2 (the
   assertion is in the binary).

4. **Parse envelope framing.** `fc_artifact::Envelope::parse` frames
   the 5-byte magic (`0x00 f c 0x01`) + version header, extracts the
   raw COSE bytes, and checks that every component-bag entry hashes
   to its declared id. The demo prints the version byte and the
   component-bag size.

5. **Verify (trusted signer).** `fc_verify::Verifier::builder` is
   configured with the stub signer's principal as the sole trusted
   signer and a `now` that satisfies the `issued ≤ now + skew` and
   `now < expires` bounds. `verify` runs FC-0005 phases 1–5: envelope
   parse, signature-table parse, canonical-parse manifest, timing
   check, trust filter, component resolution, graph build. The demo
   prints the cookie id, the trusted-signature count, the number of
   resolved components, and the graph's node count and verify-order
   length.

5b. **Verify with REAL cryptographic signature.** The demo swaps the
   `StubSigner` for `fc_signer_software::Ed25519Signer::from_seed` —
   a genuine RFC 8032 Ed25519 signer built from a fixed 32-byte
   seed. The manifest is re-issued via `fc_issuer::issue` under this
   signer, and the verifier is rebuilt with
   `.trusted_signer_key(principal, signer.public_key())`. That
   keyed-trust entry opts the whole run into cryptographic mode
   (FC-0006 / RFC 9052 §4.4): `fc_verify` reconstructs the
   `Sig_structure`, calls into `fc-signature`, and rejects any entry
   whose 64-byte Ed25519 signature does not verify against the
   configured public key. The demo asserts
   `verification.verified_signatures.len() == 1` and prints the
   crypto-verified banner. Because the seed is a compile-time
   constant, the derived key and the resulting signature bytes are
   byte-stable — this step contributes to the deterministic
   transcript below.

6. **Rejected: untrusted signer.** The verifier is rebuilt with an
   unrelated principal as the sole trusted signer. `verify` returns
   `VerifierError::NoTrustedSignature { total: 1 }` — the trust
   filter matched zero of the one signature on the envelope.

7. **Rejected: tampered bytes.** A single byte in the middle of the
   envelope is flipped. The verifier rejects the result. In this
   particular demo the flip lands inside the manifest's CBOR text
   string for the `Verify` role, so the schema layer surfaces
   `unknown component role`. Depending on which byte you happen to
   flip you might instead see an `ArtifactError` (framing), a
   `SignatureError` (COSE table), or a `NonCanonicalManifest` (strict
   CBOR) — all four are legitimate outcomes. The message on the
   console is the `Display` of whichever `VerifierError` triggered.

8. **Execute Phase 6 via `fc-runtime`.** Steps 5 and 5b stop at the
   end of FC-0005 Phase 5 — `fc-verify` builds the plan (parsed
   manifest, resolved components, batched graph, framing metadata)
   but does not execute anything. This step takes the
   `Verification` produced by step 5b (with the real Ed25519 signer)
   and hands it to `fc_runtime::Executor` alongside a
   `ComponentRegistry` that maps the embedded verify component's
   content-addressed id to a Rust closure returning
   `Decision::Allow`. The executor walks Kahn batches (Phase 6),
   aggregates the resulting decisions (Phase 7), and returns a
   `RuntimeResult`. The demo prints the decision, the grant count
   (0 — no `authorize` component in the manifest), the size of the
   flat `attributes` bag (0 — always empty post wave-13; framing
   reaches guests through the runtime-supplied `ctx`, not through
   the runtime result), the size of `produced_attributes` (0 — no
   `produce` component), and the explanation (`None` — no `explain`
   component), then asserts the decision is `Allow`.

## Expected output

```text
hello-cookie — an end-to-end FortuneCookie demo
================================================

## 1. Build manifest
  issuer         = DidWeb("hello.example.com")
  issued         = 0
  expires        = Some(4102444800)
  components     = 1

## 2. Compute cookie id
  cookie_id      = 0065eda00cc23fb29cca2877063c684a2e2d6b984408f3bd9140f8426b33524c

## 3. Issue signed envelope
  envelope bytes = 384
  cookie_id      = 0065eda00cc23fb29cca2877063c684a2e2d6b984408f3bd9140f8426b33524c

## 4. Parse envelope framing
  envelope.version    = 0x01
  component_bag size  = 1 entry
  cose_sign_bytes len = 322

## 5. Verify with trusted signer
  cookie_id            = 0065eda00cc23fb29cca2877063c684a2e2d6b984408f3bd9140f8426b33524c
  trusted signatures   = 1 of 1
  resolved components  = 1
  graph node count     = 1
  verify_order length  = 1

## 5b. Verify with REAL cryptographic signature
  envelope bytes         = 416
  trusted signatures     = 1 of 1
  verified signatures    = 1
  crypto verified: 1 signature (Ed25519, real)

## 6. Verify with UNTRUSTED signer (must fail)
  rejected as expected: NoTrustedSignature (total = 1)

## 7. Tampered envelope bytes (must fail)
  rejected as expected: manifest: unknown component role `verigy`

## 8. Execute Phase 6 via fc-runtime
  decision            = Allow
  grants              = 0
  attributes          = 0
  produced_attributes = 0
  explanation         = (none)

All steps completed — hello-cookie demo done.
```

The `cookie_id`, `envelope bytes`, and `cose_sign_bytes len` values are
byte-deterministic given the inputs in `src/main.rs`; they will be
identical on every run and on every host with the same `fc-*` crate
versions checked in. Step 5b's numbers are also stable because the
Ed25519 seed is a compile-time constant (`ED25519_SEED_5B = [7; 32]`)
and RFC 8032 signatures are deterministic — same seed + same
`Sig_structure` bytes ⇒ same 64-byte signature ⇒ same envelope.

## Caveats

- **`StubSigner` is still on stage — but only for framing.** Steps 3-5
  use `fc_testing::StubSigner`, which writes `SHA-256(Sig_structure)`
  as its "signature" bytes. That is enough to exercise every FC-0006
  header, the `Sig_structure` canonicalisation, and the structural
  trust filter, but it is **not** a real cryptographic signature. The
  real crypto path is exercised by **step 5b**, which drives
  `fc_signer_software::Ed25519Signer::from_seed` — a genuine RFC 8032
  Ed25519 signer — through `fc_issuer::issue` and verifies the result
  with `fc_verify`'s keyed-trust path (`trusted_signer_key`), which
  runs the RFC 9052 §4.4 `Sig_structure` reconstruction and the
  `fc-signature` verification pipeline.
- **Phase 6 execution is native Rust, not wasmtime.** `fc-runtime`
  (step 8) walks the Kahn batches and dispatches per-role closures
  registered under each component's SHA-256 id. The behaviour of
  Phases 6-7 is exercised end-to-end (attribute-bag seeding,
  decision aggregation, grant integration, explain-pass ordering);
  the missing piece is instantiating the embedded component bytes
  under `wasmtime` against the FC-0004 WIT world. That step is a
  follow-on crate; when it lands, the same `ComponentRegistry`
  interface will hand back wasm-hosted behaviours instead of Rust
  closures.
- **`now` is a fixture, not a wall clock.** Real callers pass
  `SystemTime::now().duration_since(UNIX_EPOCH).as_secs() as i64`; the
  demo hard-codes `NOW = 1_800_000_000` (Jan 2027) so the output is
  stable.
- **The example is outside the runtime workspace on purpose.** It has
  its own `Cargo.toml` and pulls the `fc-*` crates in by `path`. Do
  not add it to `runtime/Cargo.toml`'s `members`; the `crates/*` glob
  is reserved for reference-runtime crates.

This demo now exercises the full FortuneCookie pipeline in Rust:
issue via `fc-signer-software`, verify cryptographically via
`fc-verify`, execute via `fc-runtime`. The only missing piece is
wasmtime-backed component instantiation (Phase 6 currently uses
Rust closures).
