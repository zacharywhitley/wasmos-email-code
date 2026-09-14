# Sigstore integration: keyless signing under FC-0006

**Status:** Design note. Not an RFC. Documents how sigstore's keyless
infrastructure (Fulcio + Rekor) composes with FC-0006's COSE-based
signature envelope, what FC already reserves for this integration, and
what needs to be built.

**Date:** 2026-07-25 (item 1 landed 2026-08-04; items 2–5 landed 2026-08-05)

## Implementation status

- **Item 1 (`fc-sign-sigstore` crate) — landed.** See
  `runtime/crates/fc-sign-sigstore/`. Provides a `SigstoreSigner`
  that implements `fc_issuer::Signer`, a `FulcioClient`, a
  `RekorClient`, and a `fc-sign-sigstore` CLI binary. Ships with
  `x5chain` + `rekor-inclusion` evidence attachment through the
  `fc_issuer::Signer::additional_protected_headers` extension
  point (a default-impl method added to the `Signer` trait — all
  existing signers work unchanged). Round-trip is covered by
  `tests/roundtrip.rs`: SigstoreSigner → `fc_issuer::issue` →
  `fc_verify::Verifier` under a Shape-1 (`did:key`) trust list,
  with both evidence entries verified end-to-end using a mocked
  Fulcio + Rekor.
- **Item 2 (`examples/sigstore-cookie/`) — landed.** Runnable
  end-to-end demo of the full pipeline. Default mode uses
  `mockito` loopback servers so `cargo run` works with no
  infrastructure; `--live` mode hits configured Fulcio + Rekor
  URLs with an `OIDC_TOKEN` from the environment.
  `--no-rekor` skips the transparency-log submission (envelope
  carries only `x5chain` evidence). README documents the
  sigstore-scaffolding docker-compose recipe for local live runs
  and explains the Shape 1 (`did:key`) vs Shape 2
  (`sigstore-oidc`) trust decision.
- **Item 3 (`components/verifier-sigstore/`) — landed.** Reference
  Stage-2 WASM verifier component. Imports
  `fortunecookie:evidence/signatures@0.1.0`, exports
  `fortunecookie:core/verify@0.1.0`. `build.rs` reads
  `FC_SIGSTORE_FULCIO_ROOT_PEM_PATH`,
  `FC_SIGSTORE_REKOR_LOG_IDS`, and
  `FC_SIGSTORE_OIDC_ALLOWLIST_PATH` to bake configuration into
  the WASM at build time. MVP fully enforces: x5chain +
  rekor-inclusion CBOR decode, OIDC issuer + subject extraction
  from Fulcio v1/v2 extensions and rfc822Name / URI SAN,
  `(issuer, subject)` allowlist match, Rekor log-ID allowlist
  match. Stubbed (with in-code TODOs): full X.509 chain
  validation (currently a root-fingerprint check), Rekor Merkle
  proof cryptographic verification, cert
  `NotBefore`/`NotAfter` vs Rekor `integratedTime` cross-check.
  Ships with 21 native tests (19 unit + 2 integration); the
  released component is 32 KB unconfigured, ~317 KB with a
  Fulcio root PEM baked in.
- **Item 4 (`docs/guides/sigstore.md`) — landed.** Operator
  runbook covering the three deployment options
  (public sigstore.dev, self-hosted, full self-host with
  bundled OIDC), sigstore-scaffolding docker-compose recipe,
  OIDC-token sourcing for GitHub Actions / GCP / SSO, CLI +
  library signing paths, Shape 1 vs Shape 2 verification with
  Rust and TOML snippets, Stage 2 verifier component summary
  cross-referenced to `components/verifier-sigstore/`, rotation
  and revocation, common pitfalls.
- **Item 5 (FC-0021 `sigstore-oidc` scheme) — landed.**
  FC-0021 v0.6. Registers `sigstore-oidc` as a reserved scheme
  name for Fulcio-attested OIDC identities. Wire form is
  kebab-cased with value `<issuer-url>#<subject>[?<claim>=...]`.
  Ships a reference sketch of `SigstoreOidcResolver` (crate
  `fc-principal-resolver-sigstore` is a follow-on, following
  the `fc-principal-resolver-pkcs11` template). FC-0006 gets a
  single-span forward reference; the four historical schemes
  stay first-class in FC-0006's normative surface.

All five items are landed. Verifier hardening progress
(2026-08-05): the three MVP TODOs the shipped
`components/verifier-sigstore/` called out are all closed —
full X.509 path validation (leaf → intermediate → root ECDSA-P256
signature chaining + name chaining + EKU + basicConstraints),
Rekor Merkle-proof cryptographic verification (RFC 6962 §2.1.1),
and the cert-validity window cross-check against Rekor
`integratedTime` (with a configurable skew tolerance). Native
test count grew from 21 → 50; WASM component size held at 32 KB
because ECDSA-verify code is small.

Follow-on work still visible but out of scope for this note:

- Ship `fc-principal-resolver-sigstore` per the FC-0021 v0.6
  sketch, so verifiers can declare `sigstore-oidc` principals in
  their trust config and get Stage-1 identity binding without a
  separate Stage-2 component doing the same walk.
- Rekor `checkpoint` witness verification (the reconstructed
  root is currently anchored via the operator-configured
  `log_id` allowlist, not a signed checkpoint).
- Wider signature-algorithm support in the path validator
  (ECDSA-P384, RSA-PSS) — Fulcio issues P-256 universally today
  so this is deferred until a deployment actually needs it.
- Publish official pre-built `verifier-sigstore.wasm` bundles
  keyed to the public sigstore.dev trust roots, so downstream
  deployers can drop in a canned artifact rather than forking
  the component crate.

**Related:**
- FC-0006 §Registered evidence labels (reserves `x5chain` and
  `rekor-inclusion` kinds).
- FC-0006 §Open questions (transparency-log evidence schema).
- FC-0021 (principal-scheme registry — the extension seam for a
  sigstore-native principal shape).

## 1. Why this note exists

Sigstore is a common ambient assumption in modern supply-chain designs
("just sign it with cosign"), and readers of FC-0006 will reasonably
ask whether they can `cosign sign policy.wasm` and drop the result
into a FortuneCookie artifact. The short answer is: **not directly**,
but the pieces to make it work are already reserved in the normative
surface. This note spells out the integration shape so that (a) an
implementer can build it without a new RFC and (b) a future FC-0006
revision has a concrete design to reference if we decide to elevate
any of it to normative.

## 2. Where the envelopes disagree

| | Sigstore / cosign | FortuneCookie / FC-0006 |
| --- | --- | --- |
| Signature envelope | DSSE (or SimpleSigning) over a JSON payload | `COSE_Sign` over canonical CBOR of the manifest (RFC 9052) |
| Payload commitment | Digest of an OCI blob or attestation predicate | Digest of the canonical manifest, which transitively commits every referenced component |
| Envelope binding | Bundle carries payload + cert + Rekor entry | `external_aad` = 5-byte envelope header (magic ‖ version) |
| Identity model | Fulcio short-lived X.509 cert bound to OIDC subject | `(principal, public-key)` trust-list entries; principal is `did:*` / `spiffe` / `opaque` / extension |
| Transparency | Rekor inclusion is a first-class product feature | Rekor inclusion is `evidence-entry.kind = "rekor-inclusion"`, opaque `list<u8>` |

The important non-conflict: **both envelopes ultimately sign a digest
under an ephemeral private key whose public counterpart is bound to an
identity by a third party**. Sigstore binds via the Fulcio cert
chain; FC-0006 binds via a trust-list `(principal, public-key)` pair.
Bridging the two is a matter of transporting the Fulcio cert and
Rekor proof through the FC evidence surface, not a matter of changing
either envelope.

## 3. What FC-0006 already reserves

Two evidence kinds are named in FC-0006 §Registered evidence labels
specifically to carry sigstore-shaped material:

- **`x5chain`** (RFC 9360, COSE label `33`) — CBOR array of
  DER-encoded X.509 certificates, end-entity first. This is exactly
  the Fulcio-issued cert chain.
- **`rekor-inclusion`** (private COSE label `-65537` in the reference
  runtime) — opaque CBOR envelope carrying a Rekor inclusion proof.

Both are OPTIONAL per FC-0006. A runtime with no Rekor / Fulcio
integration simply does not populate them, and Stage 1 admission does
not depend on them. A Stage 2 verifier component **can** depend on
them — that is the point of the evidence surface.

## 4. The integration shape

### 4.1 Producing a sigstore-signed FortuneCookie

Nothing here requires `cosign` the binary. It requires ~200 LOC of
Rust that speaks Fulcio's REST API and Rekor's `HashedRekord` entry
format. Sketch:

1. Canonicalise the manifest per FC-0002 / FC-0003. Compute the
   `Sig_structure` bytes per FC-0006 §Canonical signed payload,
   including `external_aad = h'0066636301'`.
2. Fetch an OIDC identity token (workload identity, ambient GitHub
   OIDC, corporate SSO — whatever your Fulcio instance trusts).
3. Generate an ephemeral P-256 or Ed25519 keypair. POST the OIDC
   token + ephemeral public key to Fulcio. Receive a short-lived
   X.509 cert whose SubjectAlternativeName is your OIDC identity.
4. Sign the FC canonical `Sig_structure` with the ephemeral private
   key. Emit a `COSE_Signature` entry with:
   - `alg` = `EdDSA` (-8) or `ES256` (-7).
   - `kid` = digest of the ephemeral public key.
   - `fc.signer` = the principal spelling chosen in §5 below.
   - Optional `fc.issued-at`.
5. POST a Rekor `HashedRekord` entry containing the digest, ephemeral
   pubkey, and signature. Receive the log-entry UUID and inclusion
   proof.
6. Attach two evidence entries to the signature:
   - `kind = "x5chain"`, `data = <CBOR array of DER certs>`.
   - `kind = "rekor-inclusion"`, `data = <CBOR envelope of the Rekor
     proof>`.
7. Discard the ephemeral private key. Serialise the COSE_Sign
   structure and continue with normal FC-0002 envelope assembly.

The result is a FortuneCookie artifact whose signature was produced
under a key that briefly existed on one machine and was destroyed
before the artifact left it — sigstore's keylessness property,
inside FC's envelope.

### 4.2 Verifying at Stage 1 (host admission)

This is the load-bearing design decision. FC-0006 Stage 1 is a
`(principal, public-key)` trust-list check. Fulcio-issued ephemeral
pubkeys are unique per signature, so a naive trust list would need
one entry per signed artifact, which defeats the point. Three
options, ordered by how faithful they are to sigstore's model:

**Option A — pin the ephemeral pubkey per signature.**
Works today with no changes to FC-0006 or FC-0021. Pointless in
practice: you are pre-approving the artifact by pre-approving its
key.

**Option B — trust the Fulcio root as the sole Stage 1 anchor, defer
identity binding to Stage 2.**
Register a `PrincipalResolver` (FC-0021) that walks `x5chain`,
validates against the configured Fulcio root, extracts the ephemeral
pubkey from the end-entity cert, and returns it as the resolved
material for a synthetic `fc.signer` principal (e.g.
`did:web:fulcio.internal`). Stage 1 then treats every well-formed
Fulcio-signed artifact as admissible. Stage 2 does the real work:
matches the OIDC identity in the SAN against audience policy,
verifies the Rekor inclusion proof, enforces revocation.

This is the pragmatic path. Stage 1 stays audit-simple ("trust the
Fulcio root"); Stage 2 carries the operationally-important checks.

**Option C — register a `sigstore-oidc` principal scheme.**
Cleaner semantics, requires an FC-0021 extension. `fc.signer` would
carry a canonicalised OIDC identity such as
`sigstore-oidc:https://token.actions.githubusercontent.com:repo:tegmentum/fortunecookie:ref:refs/heads/main`.
A `SigstoreOidcResolver` walks the `x5chain`, verifies against the
configured Fulcio root, extracts the SAN, checks it against the
principal, and returns the end-entity pubkey. Stage 1 now does the
identity binding natively; Stage 2 only handles Rekor and
revocation. This is the shape most sigstore users will expect.

Option B is the smallest first step. Option C is the natural
follow-on once the shape is real-user-validated.

### 4.3 Stage 2 verifier component

A single WASM component under `components/verifier-sigstore/` that
imports `fortunecookie:evidence@0.1.0` and does:

- Walk the `x5chain` evidence, DER-decode, validate the chain against
  a configured Fulcio root embedded in the component (or fetched via
  a capability grant).
- Parse the end-entity cert's SubjectAlternativeName, extract the
  OIDC issuer + subject, compare against a per-audience allowlist.
- Parse the `rekor-inclusion` evidence, verify the Merkle proof
  against a configured Rekor log root.
- Optionally: check the cert's `NotBefore` / `NotAfter` window
  against `fc.issued-at` — Fulcio certs are ~10 minutes long so this
  catches replay of ancient signatures.
- Deny on any failure. Cannot un-deny a Stage 1 rejection per FC-0006
  §Stage 2.

This component is entirely additive. It ships as a reference
component; deployers that want different sigstore semantics fork it.

## 5. Principal-scheme choice

Two shapes are viable. See §4.2 for how each interacts with Stage 1.

**Shape 1 — reuse an existing scheme with a synthetic principal.**
Set `fc.signer` to `did:web:fulcio.example.com` (or `did:key:<hash of
Fulcio root pubkey>`). All Fulcio-signed artifacts share one
principal; identity binding is entirely a Stage 2 concern. No
FC-0021 work required. This is Option B from §4.2.

**Shape 2 — register a new scheme.**
Draft an FC-0021 registration for `sigstore-oidc` with a normalised
identity spelling. Ship a `SigstoreOidcResolver` in
`runtime/crates/fc-principal-resolver-sigstore` following the
existing `fc-principal-resolver-pkcs11` pattern. Stage 1 does
identity binding; Stage 2 handles Rekor + revocation. This is
Option C.

Recommendation: ship Shape 1 first as a reference integration
(`examples/sigstore-cookie/`), collect real-user experience, then
promote to Shape 2 with a proper FC-0021 registration once the
identity-spelling questions are settled.

## 6. What this note does NOT propose changing

- **FC-0006 normative surface.** No changes required. `x5chain` and
  `rekor-inclusion` are already reserved. COSE_Sign is unchanged.
  The trust-list `(principal, public-key)` model is unchanged.
- **FC-0002 envelope.** Unchanged. Fulcio-signed artifacts use the
  same envelope as any other FortuneCookie.
- **FC-0021 registry format.** The `sigstore-oidc` scheme (if
  registered) uses the existing registration mechanism; no new
  extension point.

The only normative surface that might eventually change is FC-0006
§Open questions — specifically the "attribute-carrying evidence"
question. If we ship a Stage 2 verifier component that depends on a
specific `rekor-inclusion` payload schema, promoting that schema from
"opaque CBOR" to a normative shape in FC-0006 would tighten the
cross-runtime contract. That is a follow-on RFC, not this note.

## 7. Concrete work items

Nothing here blocks any current RFC. If someone wants to build the
integration:

1. **`fc-sign-sigstore`** — new binary under `runtime/crates/`.
   Consumes an OIDC token + manifest, talks to Fulcio + Rekor, emits
   a signed FC envelope. ~200 LOC + tests.
2. **`examples/sigstore-cookie/`** — end-to-end example using a
   local Fulcio + Rekor (sigstore-scaffolding) and a synthetic OIDC
   identity. Follows the shape of `examples/wasm-cookie/`.
3. **`components/verifier-sigstore/`** — reference Stage 2
   component. Consumes `x5chain` + `rekor-inclusion` evidence,
   enforces Fulcio-root and Rekor-root trust, checks OIDC identity
   against a policy embedded at build time.
4. **`docs/guides/sigstore.md`** — deployer-facing guide covering
   self-hosted Fulcio + Rekor deployment, trust-root distribution,
   and the Shape 1 vs Shape 2 choice.
5. **FC-0021 registration for `sigstore-oidc`** (optional, follow-on
   after (1)-(4) have real-user validation) — adds a normative
   principal spelling for sigstore identities.

Order matters: (1) unblocks (2), (2) unblocks (3), (3) informs (4)
and (5). Nothing above requires a new RFC to start; (5) requires an
FC-0021 amendment.

## 8. Why this matters

FortuneCookie's value is portable executable authorization. Sigstore's
value is keylessness plus a public transparency log. Composing them
gives a deployer the ability to distribute authorization components
whose signatures require no long-lived signing keys and are publicly
auditable — the security posture the supply-chain community has
settled on for artifact distribution, applied to authorization
policy itself.

The composition is already possible under FC-0006 as written. This
note exists so that fact is discoverable without re-deriving it from
the evidence-label table.
