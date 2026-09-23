# sigstore-cookie

End-to-end demo of signing a FortuneCookie manifest with **sigstore's
keyless infrastructure** — an ephemeral Ed25519 keypair whose public
counterpart is attested by a short-lived Fulcio-issued X.509 cert,
plus an optional Rekor transparency-log inclusion proof — then
verifying the resulting envelope under a `did:key` trust list.

```
     OIDC token ──► Fulcio ──► ephemeral cert chain ──┐
                                                       ├─► SigstoreSigner ──► fc-issuer ──► .fc bytes
     manifest hash + sig ──► Rekor ──► inclusion proof ┘                                          │
                                                                                                  ▼
                                                                       fc-verify (did:key trust list)
```

Normative context:

- [`spec/notes/sigstore-integration.md`](../../spec/notes/sigstore-integration.md)
  — the design note whose "Item 1" this example demonstrates.
- [`spec/FC-0006-signature-and-evidence-model.md`](../../spec/FC-0006-signature-and-evidence-model.md)
  — the FC signature envelope and the reserved `x5chain` /
  `rekor-inclusion` evidence kinds.
- [`runtime/crates/fc-sign-sigstore/`](../../runtime/crates/fc-sign-sigstore/)
  — the library this example exercises.

## Run it

The default mode is **mocked** — both Fulcio and Rekor are
`mockito` loopback servers spawned in-process. No infrastructure,
no network:

```sh
cd examples/sigstore-cookie
cargo run
```

Skip the Rekor step (envelope carries only `x5chain` evidence):

```sh
cargo run -- --no-rekor
```

Run against a real sigstore deployment (see § Live mode below):

```sh
OIDC_TOKEN=$(cat token.jwt) cargo run -- --live \
  --fulcio-url https://fulcio.internal \
  --rekor-url  https://rekor.internal  \
  --oidc-subject me@example.com
```

## What the transcript prints

```
1. built minimal manifest (103 bytes canonical CBOR)
2. mocked sigstore (loopback Fulcio + Rekor)
3. bootstrapped SigstoreSigner
     ephemeral pubkey : <hex>
     did:key principal: did:key:z<multibase>
     kid              : <hex>
     cert chain length: 2
     rekor log entry  : logIndex=42000 time=1800000000
4. issued .fc envelope (604 bytes)
5. verified under Shape-1 did:key trust list
6. evidence surface:
     signature #0  alg=EdDSA  signer=did:key:z...
       - x5chain: 2-cert chain, sizes=[48, 48]
       - rekor-inclusion: logID=... logIndex=42000 inclusionProof=present
```

Each numbered step matches a function in `src/main.rs`:

1. `build_manifest()` — a minimal FC-0003 manifest with an issuer,
   issued/expires timestamps, and no embedded components.
2. `build_mocked_signer()` or `build_live_signer()` — brings up two
   HTTP endpoints (mock or real) and holds their guards for the
   run.
3. `SigstoreSigner::new()` — generates the ephemeral keypair,
   POSTs to Fulcio, POSTs to Rekor. The Fulcio cert chain and the
   Rekor inclusion proof are both fetched *before* `sign()` is
   called because they live in the FC-signature-covered protected
   header.
4. `fc_issuer::issue()` — assembles the RFC 9052 §4.4
   `Sig_structure`, stamps `x5chain` + `rekor-inclusion` on the
   `CoseSignature` protected header via
   `Signer::additional_protected_headers`, calls the signer, and
   emits an FC-0002 envelope.
5. `Verifier::builder().trusted_signer_key(...)` — a Shape-1
   verifier that trusts the `did:key:z<multibase>` principal of
   the ephemeral pubkey. Shape 2 (a `sigstore-oidc` principal
   scheme that binds Fulcio-attested identities) is a follow-on
   RFC — see the design note.
6. `SignatureTable::parse()` walks the FC signature and prints
   every evidence entry.

## Live mode

`--live` requires:

1. A running Fulcio + Rekor. The reference is
   [sigstore-scaffolding](https://github.com/sigstore/scaffolding).
   Quick docker-compose:

   ```sh
   git clone https://github.com/sigstore/scaffolding
   cd scaffolding/hack/compose
   docker compose up -d
   # fulcio at http://localhost:5555
   # rekor  at http://localhost:3000
   ```

2. An OIDC identity token that your Fulcio instance trusts. Common
   sources:

   * **CI workload identity** — GitHub Actions minting a workload
     JWT via `ACTIONS_ID_TOKEN_REQUEST_URL`; Google Cloud Run
     minting one via the metadata server; etc.
   * **Local dev** — `sigstore-oidc` (via `cosign login`) will
     mint a Dex-issued token from a browser flow against a local
     scaffolding stack.
   * **Corporate SSO** — any OIDC issuer your Fulcio's
     `--oidc-issuer` flag names.

3. The `--oidc-subject` you pass MUST match the JWT `sub` claim (or
   Fulcio-configured claim mapping). Fulcio uses the subject in the
   proof-of-possession check and stamps it into the cert
   SubjectAlternativeName.

Then:

```sh
OIDC_TOKEN=$(sigstore-oidc --issuer https://oauth2.local) \
cargo run -- --live \
  --fulcio-url http://localhost:5555 \
  --rekor-url  http://localhost:3000 \
  --oidc-subject you@example.com
```

The transcript looks identical to the mocked run, except:

- The `ephemeral pubkey` is fresh per run.
- The `cert chain length` is whatever your Fulcio issues (usually
  1 with scaffolding, 2 with the public sigstore.dev).
- The `rekor log entry` has a real `logIndex` from the live log.

## Shape 1 vs Shape 2

The example uses **Shape 1** from the design note: the verifier
trusts the ephemeral pubkey directly via a `did:key:z<multibase>`
principal. That works but pushes all identity binding to the caller
constructing the verifier — you're saying "trust this pubkey" not
"trust this OIDC identity."

**Shape 2** would register a `sigstore-oidc` scheme via FC-0021 and
ship a `SigstoreOidcResolver` that verifies the `x5chain` against
the Fulcio root and extracts the OIDC subject from the SAN. Then
your trust list is:

```rust
verifier
    .trusted_signer_key(
        Principal::from_scheme("sigstore-oidc",
            "https://token.actions.githubusercontent.com:repo:tegmentum/fortunecookie:ref:refs/heads/main"),
        FulcioRootKey,
    )
```

That's normal service-identity trust — you say "trust anything
signed by GitHub Actions in this repo on this branch." It requires
the FC-0021 registration + a resolver crate; see the
sigstore-integration note's Item 5.

## Determinism

Not byte-deterministic across runs. The ephemeral Ed25519 keypair
is generated from `OsRng`, so every field derived from it — the
pubkey, `kid`, `did:key` principal, signature, envelope bytes —
changes per run. That is faithful to the sigstore keyless model.

The manifest fields (issuer, issued, expires) are constants, so
`SHA-256(canonical CBOR manifest)` is stable — but that hash is
only used inside the Rekor submission, which lives on the mock
server. The FC-signature Sig_structure includes the fresh pubkey
and cert chain, so its signature is fresh per run.

Compare `examples/wasm-cookie/`, which IS byte-deterministic
because its Ed25519 seed is a compiled-in constant.

## Not exercised

- **No component execution.** The manifest declares no components,
  so `fc-runtime-wasmtime-v48` is not in the pipeline. See
  `wasm-cookie` for an end-to-end example that includes wasmtime
  execution — a sigstore-signed cookie with executable components
  is a straightforward composition of the two examples.
- **No Stage-2 verifier component.** The demo does host admission
  only — Verifier trusts the ephemeral pubkey directly. A real
  deployment shipping FortuneCookies would additionally run a
  Stage-2 verifier component that walks `x5chain` + `rekor-
  inclusion` against configured Fulcio + Rekor roots and enforces
  the OIDC identity policy. That component is Item 3 in the
  sigstore-integration note.
- **No revocation.** Fulcio short-lived certs (~10 min) make CRL /
  OCSP largely moot for the signing window, but a mature Stage-2
  verifier component would still check Rekor's inclusion time
  against the cert's `NotBefore` / `NotAfter` to catch replay of
  ancient signatures.
