# Sigstore integration — deployer guide

**Audience:** operators standing up a FortuneCookie signing and
verification pipeline that uses sigstore's keyless infrastructure
(Fulcio + Rekor) instead of long-lived signing keys.

**Status:** Guide. Non-normative. Tracks the design in
[`spec/notes/sigstore-integration.md`](../../spec/notes/sigstore-integration.md)
and the implementation in
[`runtime/crates/fc-sign-sigstore/`](../../runtime/crates/fc-sign-sigstore/)
and [`examples/sigstore-cookie/`](../../examples/sigstore-cookie/).

**Related spec surface:**

- FC-0006 §Registered evidence labels — reserves `x5chain` and
  `rekor-inclusion` for the material this guide produces.
- FC-0006 §Two-stage verification — the Stage 1 / Stage 2 split this
  guide's verification section reasons about.
- FC-0021 — principal-scheme registry; relevant to the Shape 1 vs
  Shape 2 decision in § Verifying an artifact.

---

## 1. What this gets you

Sigstore replaces long-lived signing keys with short-lived (~10
minute) X.509 certificates issued by Fulcio in response to an OIDC
identity assertion. A per-artifact ephemeral keypair is generated on
the signing machine, the public half is bound to the OIDC subject by
Fulcio's cert, the signature is optionally anchored in the Rekor
transparency log, and the private key is destroyed. Nothing durable
exists for an attacker to steal after the signing window closes.

For a FortuneCookie deployment this means:

- No HSM, no KMS, no long-lived Ed25519 seed in a secret store to
  rotate, protect, and audit.
- Every published signature is discoverable in a public (or
  organisation-scoped) transparency log; retrospective auditing of
  "who signed what, when" is a log query rather than a
  filesystem-and-config-management archaeology exercise.
- Identity is bound to OIDC — CI workload identity, corporate SSO,
  or a self-hosted issuer — which is the same trust root the rest of
  your platform already uses for humans and workloads.

The tradeoff is a hard runtime dependency on the Fulcio and Rekor
endpoints at signing time. `fc-sign-sigstore` cannot produce an
envelope offline; a deployer with air-gapped signing requirements
should keep using the existing Ed25519 / PKCS#11 signers.

## 2. Deployment options

Three shapes, ordered least-to-most infrastructure.

### 2.1 Public sigstore.dev

Use the community-run Fulcio and Rekor operated by the Sigstore
project (`https://fulcio.sigstore.dev`, `https://rekor.sigstore.dev`).
Zero infrastructure to run; OIDC identities are accepted from the
issuers the public instance trusts (GitHub, GitLab, Google, Microsoft,
et al.).

Appropriate when:

- The signed artifacts are safe to enumerate in a public log. Rekor
  entries are permanent and world-readable; a signed FortuneCookie
  discloses at minimum its manifest hash and the OIDC subject that
  signed it.
- The OIDC identities you can produce (typically CI workload identity
  such as `repo:org/repo:ref:refs/heads/main`) are the identities you
  want verifiers to trust.

Not appropriate when the manifest hash, the issuer identity, or the
signing cadence is itself sensitive.

### 2.2 Self-hosted Fulcio + Rekor against an existing OIDC issuer

Run Fulcio and Rekor inside your infrastructure, but wire Fulcio's
`--oidc-issuer` to an OIDC issuer you already operate (corporate SSO,
Dex, Keycloak). Rekor's contents stay inside your network.

This is the **recommended default** for most FortuneCookie
deployments. It preserves sigstore's keylessness and transparency
properties, keeps the audit surface inside the trust boundary the
rest of the platform is already inside, and avoids the additional
compliance surface a public Rekor entry can drag in.

### 2.3 Full self-host, including a dedicated OIDC issuer

Run Fulcio, Rekor, and a dedicated OIDC issuer (typically Dex,
bundled with sigstore-scaffolding) that only signs assertions for the
signing pipeline. Appropriate when there is no other OIDC issuer to
reuse, or when the signing identities must be entirely orthogonal to
any human-facing SSO. Highest operational cost.

The rest of this guide targets option 2.2. The differences for
options 2.1 and 2.3 are called out inline where they matter.

## 3. Standing up self-hosted Fulcio + Rekor

The reference deployment is
[sigstore-scaffolding](https://github.com/sigstore/scaffolding), which
ships a `docker-compose` recipe suitable for a single-host trial and
Helm charts for a production Kubernetes deployment.

### 3.1 Single-host trial with docker-compose

```sh
git clone https://github.com/sigstore/scaffolding
cd scaffolding/hack/compose
docker compose up -d
# Fulcio available at http://localhost:5555
# Rekor  available at http://localhost:3000
# Dex    available at http://localhost:8888 (test OIDC issuer)
```

The compose stack includes a Dex instance configured to mint
short-lived JWTs against a static test user; that is the OIDC issuer
the pinned Fulcio instance trusts out of the box. Suitable for local
integration testing of `fc-sign-sigstore` against a real
Fulcio + Rekor pair; not suitable for anything else.

`examples/sigstore-cookie` documents the same recipe as a
copy-pasteable snippet for the demo's `--live` mode.

### 3.2 Production deployment

For production, use the sigstore-scaffolding Helm charts (see the
scaffolding repo's `charts/`). The load-bearing configuration:

- **Fulcio `--oidc-issuer`** — the URL(s) of the OIDC issuers this
  Fulcio instance will accept assertions from. In option 2.2 this is
  your corporate SSO issuer URL; in option 2.3 it is the Dex
  instance you also operate. Fulcio validates JWTs against the
  issuer's JWKS and stamps the subject into the SAN of every
  issued cert.
- **Fulcio's CA key.** Ephemeral certs are signed by a Fulcio CA
  key. The scaffolding chart's default is a soft-KMS key; a
  production deployment SHOULD back Fulcio's CA key with an HSM or
  cloud KMS. This key is the trust root every verifier will pin —
  it is the one long-lived key in the whole system, and rotating
  it is a coordinated event (see § Rotation and revocation).
- **Rekor's log key.** Similarly HSM-backed in production. Rekor
  signs its checkpoints with this key; verifiers pin its public
  half to verify inclusion proofs.
- **Storage.** Rekor's Merkle log is append-only and grows without
  bound. Back it with durable storage; plan for retention.

### 3.3 Trust-root distribution

Verifiers need two pieces of long-lived public material:

- **Fulcio's CA public key** — used to validate the `x5chain`
  evidence attached to every FortuneCookie signature.
- **Rekor's log public key** — used to validate `rekor-inclusion`
  Merkle proofs.

Publish both at a stable, HTTPS-served URL owned by the same
authority that operates Fulcio + Rekor. The sigstore project
convention is a `trust_root.json` file (sigstore-conformant TUF root)
served under a well-known path; a simpler alternative for a
single-tenant deployment is a bare PEM file per key at
`https://sigstore.example.com/fulcio-root.pem` and
`https://sigstore.example.com/rekor-log.pub`.

Whichever shape you pick, the invariant is:

- Verifiers MUST NOT fetch the trust root from a URL under the same
  DNS name as Fulcio itself without a separate trust anchor.
  Pinning `https://fulcio.example.com/root.pem` inside the verifier
  is bootstrapping trust from the thing being trusted.
- The trust root SHOULD be distributed via a channel with its own
  integrity guarantee — a signed release artifact, a TUF
  repository, or a configuration-management-owned file that ships
  with the verifier binary. Fetch-on-first-use of a bare HTTPS URL
  is acceptable for a trial; a production deployment needs a
  stronger channel.

## 4. Signing an artifact

Signing an FC artifact via sigstore is a three-input operation:

1. A canonical CBOR manifest (the exact bytes
   `fc_manifest::Manifest::write` produces — the `fc-cli` command
   `fc issue --output-manifest-only` emits these).
2. An OIDC identity token for a subject the target Fulcio trusts.
3. URLs for Fulcio and Rekor.

### 4.1 Obtaining an OIDC token

The token source depends on where the signing runs.

**GitHub Actions workload identity.** GitHub mints a JWT on demand
via the `ACTIONS_ID_TOKEN_REQUEST_URL` / `ACTIONS_ID_TOKEN_REQUEST_TOKEN`
environment variables that are present in any job requesting
`id-token: write` permission:

```yaml
permissions:
  id-token: write
  contents: read
```

Fetch the token:

```sh
OIDC_TOKEN=$(curl -sSL \
  -H "Authorization: Bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
  "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=sigstore" \
  | jq -r .value)
```

The `sub` claim on the resulting JWT is a canonical CI identity
such as `repo:tegmentum/fortunecookie:ref:refs/heads/main`, which is
what verifiers pin under Shape 2 (§ 5).

**Google Cloud workload identity.** `gcloud auth print-identity-token`
mints a JWT for the current gcloud identity; the metadata server
does the same for a workload running on GCE / GKE:

```sh
OIDC_TOKEN=$(curl -sS \
  "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/identity?audience=sigstore" \
  -H "Metadata-Flavor: Google")
```

**Corporate SSO / Dex / Keycloak.** Any OIDC issuer whose URL is
configured on the Fulcio side works. For interactive local signing,
`sigstore-oidc` (or the equivalent `oauth2-cli`) runs a browser
authorization-code flow and prints the resulting JWT.

The token is short-lived. `fc-sign-sigstore` uses it exactly once,
at the moment it POSTs to Fulcio.

### 4.2 Signing with the CLI

`fc-sign-sigstore` is the reference CLI (source:
[`runtime/crates/fc-sign-sigstore/src/bin/fc-sign-sigstore.rs`](../../runtime/crates/fc-sign-sigstore/src/bin/fc-sign-sigstore.rs)):

```
fc-sign-sigstore --manifest <PATH> --output <PATH>
                 [--fulcio-url <URL>] [--rekor-url <URL>]
                 [--no-rekor]
                 [--oidc-token <JWT>] [--oidc-subject <SUBJECT>]
```

Typical invocation:

```sh
# Produce canonical CBOR manifest bytes. Today the reliable path is a
# small Rust helper: construct an `fc_manifest::Manifest`, call
# `.write()`, and pipe the bytes into fc-sign-sigstore. See
# `examples/sigstore-cookie/src/main.rs` for a concrete builder. A
# future fc-cli subcommand to emit manifest-only canonical CBOR is
# in scope but not shipped.
OIDC_TOKEN=$(...as § 4.1...)                    # obtain a JWT
fc-sign-sigstore \
  --manifest manifest.cbor \
  --output   cookie.fc \
  --fulcio-url https://fulcio.internal \
  --rekor-url  https://rekor.internal
```

Flag notes:

- `--manifest -` reads canonical CBOR from stdin; `--output -` writes
  the envelope to stdout. Useful for pipelines.
- `--no-rekor` produces an envelope carrying only `x5chain` evidence
  (no transparency-log anchor). Appropriate for the "self-hosted
  Fulcio, no Rekor" subset of option 2.2, or during rollout before
  Rekor is available.
- `--oidc-token` may be omitted; the CLI reads `OIDC_TOKEN` from the
  environment.
- `--oidc-subject` may be omitted; the CLI decodes the `sub` claim
  from the JWT payload (unverified — Fulcio does the signature check).
  Pass it explicitly when Fulcio's subject-claim mapping is not
  `sub` (e.g. `email` for some SSO setups).
- Exit codes follow the sysexits.h convention `fc-cli` uses: 0
  success, 64 usage/framing, 65 config, 74 I/O, 76 protocol.

The CLI accepts only bare manifests. A manifest that references
embedded components must be signed through the library path so the
component bag can be supplied — see § 4.4.

### 4.3 Confirming the envelope carries the expected evidence

The CLI prints a one-line summary to stderr on success:

```
fc-sign-sigstore: signed 604 bytes, evidence=x5chain+rekor-inclusion
```

For a fuller inspection, use `fc-cli inspect` on the resulting `.fc`
file. The signature table should carry:

- A `signature-entry` with `alg = EdDSA` (`-8`), `fc.signer` a
  `did:key:z<multibase>` principal, and a `kid` equal to the digest
  of the ephemeral pubkey.
- An `evidence-entry` with `kind = "x5chain"` (COSE label `33`,
  RFC 9360) — a CBOR array of DER-encoded certs, end-entity first.
- An `evidence-entry` with `kind = "rekor-inclusion"` (private COSE
  label `-65537`) — an opaque CBOR envelope containing the Rekor
  inclusion proof.

An envelope missing `rekor-inclusion` when `--no-rekor` was not
passed indicates the Rekor POST failed silently; treat it as a
signing failure.

### 4.4 Library-integration path

For manifests with embedded components, or for wiring signing into an
existing service, use the library directly. `SigstoreSigner`
implements `fc_issuer::Signer`; the standard `fc_issuer::issue` call
composes it with a component bag:

```rust
use fc_sign_sigstore::{FulcioClient, RekorClient, SigstoreSigner};

let fulcio = FulcioClient::new("https://fulcio.internal");
let rekor  = Some(RekorClient::new("https://rekor.internal"));
let signer = SigstoreSigner::new(
    fulcio, rekor,
    &oidc_token, &oidc_subject,
    &canonical_manifest_bytes,
)?;

let envelope = fc_issuer::issue(&manifest, &component_bag, &signer)?;
```

The two network calls (Fulcio, then Rekor) happen inside
`SigstoreSigner::new`, before `sign()` is called; both cert chain and
inclusion proof live in the FC-signature-covered protected header, so
they must be settled up front. The ephemeral private key is dropped
when the signer is dropped — there is no export path.

## 5. Verifying an artifact

Verification is where the Shape 1 vs Shape 2 decision from the
[design note](../../spec/notes/sigstore-integration.md) becomes
operationally visible.

### 5.1 Shape 1 — trust a specific `did:key` per artifact

`SigstoreSigner` sets `fc.signer` to `did:key:z<multibase>`, where the
multibase encodes the ephemeral Ed25519 public key. Under Shape 1 the
verifier's trust list carries one entry per signed artifact:

```rust
let verifier = fc_verify::Verifier::builder()
    .now(now)
    .trusted_signer_key(
        Principal::did_key("z6Mk...multibase..."),
        ephemeral_public_key,
    )
    .build()?;
```

Or in a `fc-cli --trust-config` TOML file:

```toml
[[signer]]
principal = { type = "did:key", value = "z6Mk...multibase..." }
key       = "<hex ephemeral pubkey>"
```

**When Shape 1 is appropriate:**

- One-off signing where the verifier is configured out-of-band with
  the specific artifact it is about to run — a release pipeline that
  hands the signed cookie and its trust config to a downstream
  system as a unit.
- Bootstrapping / trial deployments before Shape 2 is available.
- The reference example in `examples/sigstore-cookie/` uses this
  shape end-to-end for the demo.

**When Shape 1 breaks down:**

- Any deployment that signs artifacts at a cadence higher than trust
  configuration is redistributed. The ephemeral pubkey is unique per
  signature; a naive Shape 1 rollout ends up with a growing pile of
  one-shot trust entries that pre-approve the artifacts they name,
  which defeats the point of transparency.

Shape 1 is the smallest first step. Ship it while Shape 2 is being
built out.

### 5.2 Shape 2 — trust an OIDC identity via a `sigstore-oidc` scheme

The natural long-term shape. A `sigstore-oidc` principal scheme (an
FC-0021 registration, see the design note § 5) carries a canonicalised
OIDC identity such as:

```
sigstore-oidc:https://token.actions.githubusercontent.com:repo:tegmentum/fortunecookie:ref:refs/heads/main
```

A `SigstoreOidcResolver` (`fc-principal-resolver-sigstore`, per the
design note § 4.2 Option C) walks the `x5chain`, validates it against
the configured Fulcio root, extracts the OIDC subject from the SAN,
compares it to the principal, and returns the end-entity pubkey.
The trust list becomes:

```rust
verifier
    .trusted_signer_key(
        // `sigstore-oidc` is a Shape-2 scheme registered via FC-0021;
        // Principal is an open (scheme, value) struct so any registered
        // scheme name can be constructed directly.
        Principal {
            scheme: "sigstore-oidc".to_string(),
            value:  "https://token.actions.githubusercontent.com:\
                     repo:tegmentum/fortunecookie:ref:refs/heads/main".to_string(),
        },
        fulcio_root_public_key,
    )
```

Or in TOML:

```toml
[[signer]]
principal = { type = "sigstore-oidc", value = "https://token.actions.githubusercontent.com:repo:tegmentum/fortunecookie:ref:refs/heads/main" }
key       = "<hex Fulcio root pubkey>"

[[principal_resolver]]
scheme = "sigstore-oidc"
type   = "sigstore-oidc"
fulcio_root = "/etc/fortunecookie/fulcio-root.pem"
```

**Status:** the `sigstore-oidc` scheme is not registered as of this
writing. It is Item 5 in the design note's work-items list, gated on
real-user validation of Shape 1. Deployers who need Shape 2 today
have two options: ship a private-scheme resolver of their own
(FC-0021 allows arbitrary scheme strings; nothing in the trust-store
requires the scheme name to be a registered default), or defer to
Shape 1 and drive the identity check from the Stage 2 verifier
component (§ 6).

**Tradeoff summary:**

| | Shape 1 (`did:key`) | Shape 2 (`sigstore-oidc`) |
| --- | --- | --- |
| Trust-list size | One entry per signature | One entry per identity |
| Identity binding | Verifier operator asserts it out-of-band | Bound by Fulcio cert + SAN check |
| FC-0021 dependency | None | New scheme registration |
| Redistribution cadence | Trust config changes per artifact | Trust config changes per identity |
| Available today | Yes | No (see status above) |

### 5.3 Two-stage verification recap

Per FC-0006 § Two-stage verification, both shapes above operate at
**Stage 1** — the host-admission decision "may this artifact execute
at all?" Stage 1 checks the signature entry against a
`(principal, public-key)` trust list; it does not do full X.509 path
validation, it does not verify the Rekor Merkle proof, and it does
not enforce an OIDC-identity allowlist. Those live in **Stage 2**
(§ 6).

The consequence: a Stage-1-only verifier under Shape 1 is
cryptographically sound (the FC signature verifies against the
ephemeral pubkey the trust list names), but it treats the `x5chain`
and `rekor-inclusion` evidence as opaque decoration. Deployers who
care about the sigstore trust story — not just the FC-envelope
integrity — SHOULD run the Stage 2 verifier component.

## 6. Stage 2 verifier component

The reference Stage 2 verifier for sigstore-signed FCs ships as a
WASM component at
[`components/verifier-sigstore/`](../../components/verifier-sigstore/)
— Item 3 in
[`spec/notes/sigstore-integration.md`](../../spec/notes/sigstore-integration.md).
Its README carries the authoritative usage detail; the summary below
covers what it enforces, how to configure it, and where the MVP
stops short of production-hardened.

The component imports `fortunecookie:evidence/signatures@0.1.0` and
exports `fortunecookie:core/verify@0.1.0`. Configuration is compiled
in via `build.rs` from three environment variables:

- `FC_SIGSTORE_FULCIO_ROOT_PEM_PATH` — path to the trusted Fulcio
  root cert (PEM). The component compares the presented root's
  SHA-256 fingerprint against this anchor.
- `FC_SIGSTORE_REKOR_LOG_IDS` — comma-separated list of trusted
  Rekor log IDs. Signatures anchored in an unlisted log fail
  closed.
- `FC_SIGSTORE_OIDC_ALLOWLIST_PATH` — path to a JSON file listing
  the `(issuer, subject)` pairs the deployer trusts.

A deployer forks the component, exports these three, rebuilds, and
distributes the resulting `.wasm` alongside their trust
configuration. Rebuilds are cheap (~10s cold, sub-second warm).

### What it enforces today

- CBOR decode of both `x5chain` and `rekor-inclusion` evidence
  entries; malformed evidence fails closed.
- OIDC issuer extraction from Fulcio's X.509 extensions (both
  v1 OID `1.3.6.1.4.1.57264.1.1` and v2 OID `.1.8` shapes) and
  subject extraction from rfc822Name / URI SAN.
- Exact `(issuer, subject)` allowlist match against the
  configured JSON list.
- Rekor log-ID allowlist match — envelopes anchored in an
  unlisted log fail closed.
- Fail-closed on any error, on unconfigured builds, and on any
  configuration read failure.

### What is stubbed for the MVP

The following checks are stubbed with in-code `TODO` markers, called
out in the component's README. A deployer targeting production
should extend them:

- Full X.509 path validation. The MVP compares the presented root's
  SHA-256 fingerprint against the configured anchor; a full
  validator would walk EKUs, path-length constraints, and NotBefore
  / NotAfter on every intermediate.
- Rekor Merkle-proof cryptographic verification — the MVP checks
  the log-ID allowlist; a hardened version would reconstruct the
  Merkle path against the configured Rekor log-root pubkey-signed
  checkpoint.
- Cert `NotBefore` / `NotAfter` vs Rekor `integratedTime` window
  cross-check. Fulcio certs are ~10 minutes long; a signature
  outside that window suggests replay of an ancient signing
  event.

### Wiring into the runtime

Declare the component in the verifier's component set the same way
any other Stage 2 component is wired. The runtime composes its
`deny` into the aggregate `verify` outcome; per FC-0006 §Stage 2 it
can only *deny*, never un-deny a Stage 1 rejection.

### Testing natively

The pure-Rust modules (x5chain / oidc / rekor decoders) have native
unit tests that don't require a WASM host. Run them with

```sh
cd components/verifier-sigstore
cargo test --target aarch64-apple-darwin   # or your host triple
```

The `.cargo/config.toml` pins `wasm32-unknown-unknown` for
`cargo build`, so native testing needs the explicit `--target` flag.

## 7. Rotation and revocation

Sigstore's shape changes what "rotation" and "revocation" mean
relative to a long-lived-key deployment.

### 7.1 Ephemeral signing keys

There is nothing to rotate. Every artifact is signed by a fresh
Ed25519 keypair that exists only for the duration of
`SigstoreSigner`'s lifetime — typically seconds — and is dropped
before the signed envelope leaves the process. Compromise of a
signing machine mid-signing exposes exactly the artifacts signed
during the compromise window; there is no persisted key material
to steal for future forgery.

CRL / OCSP for the ephemeral cert is largely moot for the same
reason. A cert that expired ten minutes after issuance does not
usefully appear on a CRL. The Stage 2 timing check (§ 6) is what
enforces the short window.

### 7.2 Fulcio root rotation

The one long-lived key in the system. Rotating it is a coordinated
event with three moving parts:

1. **Stand up the new root** alongside the old one. Configure Fulcio
   to sign new certs under the new root while continuing to serve
   the old root's cert chain for verifiers that need it. (In
   practice: Fulcio ships an intermediate cert issued by whichever
   root is currently active; the intermediate rotation is the
   mechanism.)
2. **Update the trust-root distribution channel** (§ 3.3) to publish
   both the old and new root pubkeys. Verifiers under Shape 2 that
   trust the Fulcio root by key material must accept either.
3. **Retire the old root** once all in-flight artifacts have expired
   (i.e. `fc.expires` in the past for every signed cookie a
   verifier might still see). At that point the old root can be
   removed from the trust-root distribution.

Shape 1 verifiers are unaffected by Fulcio root rotation — they
trust the per-artifact ephemeral pubkey directly.

### 7.3 Rekor log root rotation

Rare, and disruptive. A new Rekor log root means the historical log
either has to be re-signed under the new key or verifiers must pin
both. Follow the sigstore project's guidance for the specific Rekor
version deployed; the operational cost is high enough that in
practice a Rekor deployment picks its log key once and rotates the
Fulcio root and OIDC issuer around it.

### 7.4 Compromised signer identity

If an OIDC identity is compromised — a leaked SSO credential, a
misconfigured CI workflow — the response under Shape 2 is:

1. Revoke the OIDC credential at the issuer.
2. Remove the compromised identity from every verifier's trust list.
3. Query Rekor for every entry attributed to the compromised
   identity within the compromise window. Any FC artifact whose
   Rekor entry falls in that window is suspect; feed the list to
   FC-0013 revocation transport if the deployment uses it.

Shape 1 verifiers do not see the OIDC identity, so this response
degenerates to "remove every ephemeral pubkey signed by the
compromised identity" — which requires enumerating them via Rekor,
which is exactly the query above.

The Rekor log is append-only: entries cannot be removed. Compromise
response is subtractive on the verifier side, not the log side.

## 8. Common pitfalls

**Misconfigured trust root.** The Fulcio root PEM pinned in the
verifier does not match the CA that actually signed the artifact's
`x5chain`. Symptom: Stage 2 denies every artifact with a chain-
validation failure. Cause: the trust root was fetched from a stale
URL, or the Fulcio deployment rotated its intermediate without
updating the distribution channel. Fix: re-fetch and re-pin.

**Wrong OIDC issuer.** The JWT `iss` claim does not match any
`--oidc-issuer` Fulcio was configured with. Symptom:
`fc-sign-sigstore` fails at the Fulcio POST with a 4xx protocol
error (exit code 76). Cause: the CI job is minting tokens against
the wrong audience, or Fulcio was deployed with a typo in the
issuer URL. Fix: verify `jwt.io` decode of the token's `iss` against
Fulcio's `--oidc-issuer` flag.

**Subject-claim mismatch.** `fc-sign-sigstore` decodes the `sub`
claim from the JWT and passes it as the Fulcio subject; some
issuers put the canonical identity in `email` or a custom claim.
Symptom: Fulcio returns a proof-of-possession error. Fix: pass
`--oidc-subject` explicitly with the value Fulcio expects (typically
what the Fulcio deployment's claim mapping resolves the `sub` to).

**Network egress blocking Fulcio or Rekor.** Signing environments
often have restricted egress; the signing host must reach both
Fulcio and Rekor over HTTPS. Symptom: `fc-sign-sigstore` hangs or
fails with an I/O error (exit code 74) inside `SigstoreSigner::new`.
Fix: allowlist the Fulcio and Rekor hostnames in the signing
environment's egress policy. `--no-rekor` sidesteps the Rekor half
but not Fulcio.

**Clock skew.** Fulcio certs are valid for ~10 minutes. A signing
host with a clock more than a few minutes off from Fulcio produces
certs that a Stage 2 verifier's `NotBefore` / `NotAfter` check
rejects. Symptom: signing succeeds, verification fails at Stage 2
with a validity-window error. Fix: NTP on the signing host, and on
the verifying host if the verifier is time-comparing against
`fc.issued-at`.

**Rekor entry not yet visible.** Rekor's inclusion proof is
returned synchronously by the submission API, but log checkpoints
(the signed root a verifier checks against) advance on their own
cadence. A verifier that fetches the current checkpoint immediately
after signing may see a tree size smaller than the entry's log
index. Symptom: intermittent Stage 2 failure on freshly-signed
artifacts. Fix: the Stage 2 verifier should tolerate a bounded
staleness window (the sigstore convention is up to a few minutes),
or fetch a checkpoint at least as new as the entry's `logIndex + 1`.

**Signing an already-signed manifest.** `fc-sign-sigstore` operates
on the canonical CBOR manifest, not the enveloped `.fc` file. Passing
a `.fc` envelope to `--manifest` fails at the parse step (exit code
64) because the envelope framing is not canonical manifest CBOR.
Emit the manifest with `fc issue --output-manifest-only` first.

---

## References

- [`spec/notes/sigstore-integration.md`](../../spec/notes/sigstore-integration.md)
  — design note this guide operationalises.
- [`spec/FC-0006-signature-and-evidence-model.md`](../../spec/FC-0006-signature-and-evidence-model.md)
  — signature envelope, two-stage verification, registered evidence
  labels.
- [`spec/FC-0021-principal-scheme-registry.md`](../../spec/FC-0021-principal-scheme-registry.md)
  — principal-scheme registry; the seam a `sigstore-oidc` scheme
  (Shape 2) would register through.
- [`runtime/crates/fc-sign-sigstore/`](../../runtime/crates/fc-sign-sigstore/)
  — the signer crate and CLI this guide invokes.
- [`examples/sigstore-cookie/`](../../examples/sigstore-cookie/) — a
  runnable end-to-end demo, mocked by default with a `--live` flag.
- [sigstore-scaffolding](https://github.com/sigstore/scaffolding) —
  reference docker-compose and Helm deployments for Fulcio + Rekor.
