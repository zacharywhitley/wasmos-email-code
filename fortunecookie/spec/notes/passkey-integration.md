# Passkey integration: WebAuthn under FC-0006 and adjacent bootstrap flows

**Status:** Design note. Not an RFC. Documents how the standalone
[`passkey-server`](https://github.com/tegmentum/passkey-server) crate composes
with FC-0006's COSE-based signature envelope, with an FC-issuer HTTP
surface, and with the webmachine bootstrap flow that `headscale-wasm`
currently exposes as `POST /api/v1/spec-token`. Enumerates three
distinct integration shapes, why each exists, and which one is the
smallest useful first step.

**Date:** 2026-08-06

## Implementation status

Shape B items 1 and 2 landed 2026-08-06. Items 3, 4-8, and 9-11
remain.

- **Shape B item 1 (`fc-issuer-server` crate) — landed.** See
  [`runtime/crates/fc-issuer-server/`](../../runtime/crates/fc-issuer-server/).
  Axum service mounting passkey-server's four ceremony routes
  under `/passkey/*` plus a passkey-authed `POST /sign` that
  accepts a canonical CBOR manifest and returns the base64-
  encoded `.fc` envelope. Signer is Ed25519 via
  `fc-signer-software`, seed from TOML config
  (`seed_hex` / `seed_path`). 8 unit + 7 integration tests, all
  passing. Ships with a `fc-issuer-server --config <PATH>`
  binary and a graceful-shutdown loop.
- **Shape B item 2 (deployer guide) — landed.** See
  [`docs/guides/passkey-issuer.md`](../../docs/guides/passkey-issuer.md).
  Covers RP config, TLS termination, session TTL, seed rotation,
  the "Shape B binds to request, not artifact" trust caveat, and
  common pitfalls.
- **Shape B item 3 (end-to-end example) — not yet built.**
- **Shape A items 4-8 — not yet built.**
- **Shape C items 9-11 — not yet built.**

## 1. Why this note exists

Passkeys are the ambient answer to "how do I authenticate a human to a
service without a password", and readers of FC-0006 will reasonably ask
whether they can sign a FortuneCookie with a passkey the same way they
already sign email or SSH into a workstation. Separately, readers of
the reference runtime will ask whether an operator's passkey can gate
the FC issuance API, and headscale-wasm operators will ask whether the
spec-token bootstrap can be closed against a passkey-authenticated
session rather than a shared bearer token.

Those three questions are three different integrations. They share the
`passkey-server` dependency and share nothing else. Bundling them under
one heading — "passkey support" — has historically produced designs
that quietly mix authentication (who kicked off signing?) with
attestation (who signed the artifact?), which are separate concerns
that need separate wire formats. This note keeps them apart on purpose.

The short answers:
- **Shape A** (passkey signs the FC artifact) is the closest analogue
  to the sigstore integration and is novel. It works but has real
  ergonomic constraints: signing requires an interactive ceremony.
- **Shape B** (passkey gates an FC issuer HTTP service) is boring and
  requires no FC-side changes. It's the smallest useful first step.
- **Shape C** (passkey gates the headscale-wasm spec-token endpoint)
  is well-scoped webmachine work that doesn't touch FC at all.

## 2. What `passkey-server` provides

Enough context to read the shape sections. Detail is in the crate's
[README](../../../passkey-server/README.md). Four axum routes for
WebAuthn registration + assertion (`/register/begin`, `/register/finish`,
`/assert/begin`, `/assert/finish`), an `AuthedPrincipal(Principal)`
extractor that gates handlers on `Authorization: Bearer <session_token>`,
and a pluggable `SessionBackend` trait. The crate knows nothing about
FortuneCookie, COSE, evidence, or trust policies — that is what makes
it composable in three different directions.

## 3. The three integration shapes

| Shape | Passkey role | FC-side change | Novelty |
| --- | --- | --- | --- |
| A — signed FC evidence | Signs the artifact | New evidence-kind `webauthn-ceremony`; new signer crate; new verifier component | High |
| B — auth gate for FC issuer | Authenticates the human who kicks off signing | None. Middleware around an existing issuer HTTP service. | Low |
| C — auth gate for webmachine bootstrap | Authenticates the operator minting a spec-token | None on the FC side. Webmachine wires it into `hs-server`. | Low |

Shapes B and C are variations on the same pattern (passkey gates an
axum handler) applied to different services. Shape A is a distinct
design.

## 4. Shape A — Passkey-signed FC evidence

Author-side signing where a WebAuthn ceremony produces a real
signature over the FC canonical `Sig_structure`. The ceremony
transcript (`authenticatorData` + `clientDataJSON` + WebAuthn
signature) rides inside the FC signature entry as evidence.
A verifier reconstructs the WebAuthn-signed message and re-verifies
against the credential's public key.

This is the closest peer to the sigstore integration
([`spec/notes/sigstore-integration.md`](sigstore-integration.md))
and the same non-conflict applies:
**both envelopes ultimately sign a digest under a key whose public
counterpart is bound to an identity by a third party**. For sigstore
that third party is Fulcio; for WebAuthn it is the authenticator
itself, which vouches for the credential public key at registration
time. Bridging the two is a matter of transporting the ceremony
transcript through the FC evidence surface, not a matter of changing
either envelope.

### 4.1 Does this actually work semantically?

WebAuthn is challenge-response, not offline — the signing party must
be present at the moment of ceremony. But the FC **artifact** is
offline-verifiable even though the **signing act** was interactive:
the verifier validates a captured transcript rather than re-running
the ceremony. Same story as sigstore, where the OIDC exchange is
interactive but the resulting Fulcio cert + Rekor proof are
offline-verifiable.

### 4.2 Ceremony bootstrapping

The core question: how does the caller get an authenticator to sign
over FC bytes when those bytes aren't known yet? A WebAuthn ceremony
requires the challenge to be chosen server-side and communicated to
the authenticator; the authenticator has no way to compute
`SHA-256(Sig_structure)` on its own.

Answer: the FC `Sig_structure` (RFC 9052 §4.4) does not include the
signature bytes. It includes only the two protected headers, the
`external_aad` (5-byte envelope header per FC-0006 §Envelope binding),
and the canonical CBOR payload. All four are known before signing.
The producer can therefore:

1. Assemble `body_protected` and `sign_protected` (the per-signature
   protected header carrying `alg = ES256`, `kid`, `fc.signer`).
2. Compute `Sig_structure` per FC-0006 §Canonical signed payload with
   `external_aad = h'0066636301'`.
3. Compute `challenge = SHA-256(Sig_structure)`.
4. Start a WebAuthn assertion ceremony using that digest as the
   challenge, obtain `authenticatorData`, `clientDataJSON`, and the
   authenticator's signature.
5. Populate two evidence entries in the signature entry:
   `webauthn-ceremony` (see §4.3) and, if desired, a
   `webauthn-registration` entry with the original attestation object
   so verifiers can bind the credential public key to the
   authenticator without an out-of-band lookup.
6. Set the FC signature bytes to the WebAuthn signature.
7. Serialise the COSE_Sign structure and continue with normal FC-0002
   envelope assembly.

The signature payload in the FC entry is the WebAuthn signature bytes
themselves. The verifier does not treat them as an ECDSA signature over
`Sig_structure`; it treats them as an ECDSA signature over
`authenticatorData || SHA-256(clientDataJSON)` (the WebAuthn signed
message shape), where `clientDataJSON.challenge` is required to equal
`SHA-256(Sig_structure)`. That indirection is what makes the FC
signature reconstructible offline.

### 4.3 Wire form

Reserve a new evidence-entry kind:

- `kind = "webauthn-ceremony"` (private COSE label `-65539` in the
  reference runtime, following the numbering pattern of `-65537` for
  `rekor-inclusion` and `-65538` for `tpm-attestation`).
- Payload: CBOR map.

```cbor
webauthn-ceremony := {
    1: authenticator_data,   ; bstr, WebAuthn authenticatorData bytes
    2: client_data_json,     ; bstr, raw clientDataJSON UTF-8 bytes
    3: signature,            ; bstr, WebAuthn signature (COSE alg-typed)
    ? 4: credential_id,      ; bstr, WebAuthn credential ID (optional,
                             ; convenient for verifier lookups)
    ? 5: rp_id_hash,         ; bstr, SHA-256(rp_id) (optional, redundant
                             ; with authenticatorData but explicit)
}
```

Integer keys mirror the FC-0006 preference for compact CBOR (see
FC-0014). The payload is opaque per FC-0006's rules — the schema
above is a reference-runtime shape, not a normative surface.

Optionally reserve `kind = "webauthn-registration"` (private label
`-65540`) carrying the CBOR-encoded WebAuthn attestation object from
the original registration. Verifiers use this to check the
authenticator's own attestation chain (e.g. TPM attestation, Apple
Anonymous Attestation) as a second Stage 2 signal — "not just any
passkey, one that came from an attested-model authenticator". This
is a follow-on refinement, not required for MVP Shape A.

### 4.4 Principal shape

WebAuthn credential keys are always P-256, Ed25519, or RSA — all
spellable in the `did:key` method. The FC signature carries
`fc.signer = "did:key:z<multibase>"` where `<multibase>` is the
credential public key. **No new FC-0021 scheme required.** Stage 1
admission is "is this `did:key` in my trust list, and does the
WebAuthn signature verify under it?".

A richer principal shape (e.g.
`webauthn:<rp_id>#<credential_id_b64u>`) could be registered as an
FC-0021 follow-on if a deployment surfaces the need. Not this note.

### 4.5 Stage 2 verifier component

A single WASM component under `components/verifier-webauthn/` that
imports `fortunecookie:evidence@0.1.0` and does:

1. Decode the `webauthn-ceremony` evidence entry.
2. Reconstruct `msg = authenticator_data || SHA-256(client_data_json)`,
   verify the FC signature bytes against `msg` under the `did:key`
   pubkey Stage 1 already resolved from `fc.signer`.
3. Parse `client_data_json`, check `type == "webauthn.get"`,
   `challenge (b64u) == SHA-256(reconstructed Sig_structure)`,
   `origin` in operator allowlist, `crossOrigin == false`.
4. Parse `authenticator_data`, check RP ID hash matches configured
   `rp_id` and the User Present bit is set (optionally require User
   Verified per operator policy).
5. If a `webauthn-registration` entry is present, walk the
   attestation object's chain against configured roots.

Fully data-in; no capability grants required.

### 4.6 What Shape A does not give you

Multi-signer thresholds and batch signing are painful — every signature
entry requires an additional ceremony. And WebAuthn's
`clientDataJSON.challenge` is a 32-byte digest, so the browser prompt
does not show the human the manifest they're signing; deployments that
need "the human deliberately approved this specific artifact" must
layer a display-and-confirm step in the producer UI before invoking the
ceremony. That is a UX concern, not a wire-format concern.

## 5. Shape B — Passkey-authed HTTP gate for FC issuance

Server-side passkey session gates access to signing endpoints on an
existing FC issuer HTTP service. The FC signature itself uses a normal
signer (Ed25519 seed in an HSM, PKCS#11 handle, sigstore keyless,
whatever). Passkey only authenticates the human who requested the
signing.

Concretely: the FC issuer service builds an axum app, mounts
`passkey_server::router()`, and gates its `/sign` endpoint on
`AuthedPrincipal`.

```rust
use axum::{extract::State, routing::post, Router};
use passkey_server::{
    router as passkey_router, AuthedPrincipal, PasskeyState, PasskeyConfig,
    InMemorySessionBackend, SessionBackend,
};
use std::sync::Arc;

async fn sign_handler(
    State(app): State<AppState>,
    AuthedPrincipal(caller): AuthedPrincipal,
    body: bytes::Bytes,
) -> Result<Vec<u8>, StatusCode> {
    let artifact = app.issuer.sign(body).await?;
    app.audit.record_signing(&caller.id, &artifact.digest());
    Ok(artifact.into_bytes())
}

#[derive(Clone, axum::extract::FromRef)]
struct AppState {
    passkey: PasskeyState,
    issuer: Arc<dyn fc_issuer::Signer>,
    audit: Arc<dyn AuditSink>,
}
```

TOML for a deployer:

```toml
[passkey]
rp_id            = "issuer.example.com"
rp_origin        = "https://issuer.example.com"
rp_name          = "FortuneCookie Issuer"
session_ttl_secs = 3600

[passkey.backend]
type = "sqlite"
path = "/var/lib/fc-issuer/sessions.sqlite"

[signer]
type    = "pkcs11"
key_ref = "pkcs11:token=issuer;object=issuer-signer"
```

### 5.1 When Shape B is enough, and when it isn't

Enough when: audit trail linking artifact digest to `Principal.id` is
sufficient, human-in-the-loop is enforced by short session TTLs, and
the FC signer key never leaves an HSM / KMS / sigstore ephemeral
scope. Not enough when: you need cryptographic binding between the
human and the artifact, or non-repudiation — a malicious server
operator can sign anything on any authenticated user's behalf and can
forge audit records. That is the case for Shape A, where the human's
authenticator is the signer.

Shape B is the sigstore-equivalent of "we protect our signing key
behind SSO instead of putting an HSM on the desk". Correct default
for most deployments.

## 6. Shape C — Passkey-authed webmachine bootstrap

`headscale-wasm`'s `POST /api/v1/spec-token`
([`crates/hs-server/src/router.rs:187`](../../../headscale-wasm/crates/hs-server/src/router.rs))
currently accepts a spec digest and mints a content-tokens allowlist
entry. Like every other `/api/v1/*` endpoint on hs-server, it is
gated by a long-lived bearer API key (see the module docstring).
Long-lived API keys are the exact class of secret operators keep
asking to eliminate; wrapping the endpoint with a passkey-gated
session gives webmachine a bootstrap flow with no shared secrets and
no long-lived tokens.

### 6.1 Route wiring

`hs-server` is a `wasmtime serve` WIT export today, not an axum app.
The most straightforward wiring keeps that shape and adds a
sidecar axum service (`hs-passkey-gateway`) that:

1. Terminates the passkey ceremony (mounts `passkey_server::router()`).
2. Exposes `POST /api/v1/spec-token` as an authenticated proxy:
   the caller authenticates with a passkey session token, the gateway
   validates it, then re-issues the request against the `hs-server`
   instance using a short-lived API key it holds internally.

An alternative — porting the relevant `hs-server` routes into an axum
front end — is more invasive and out of scope for this note.

```rust
// hs-passkey-gateway sketch
let app = Router::new()
    .nest("/v1/auth", passkey_server::router::<PasskeyState>())
    .route("/api/v1/spec-token", post(spec_token_proxy))
    .with_state(gateway_state);

async fn spec_token_proxy(
    State(gw): State<GatewayState>,
    AuthedPrincipal(operator): AuthedPrincipal,
    body: bytes::Bytes,
) -> Result<Response, StatusCode> {
    gw.audit.record_spec_token(&operator.id, &body);
    gw.hs_client
        .post("/api/v1/spec-token")
        .bearer_auth(&gw.internal_apikey)
        .body(body)
        .send()
        .await
        .map(Into::into)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}
```

### 6.2 Session TTL considerations

Spec-token minting is a rare, privileged operation. Short-lived
sessions (10-15 minutes) with per-request re-assertion are
appropriate. That is one WebAuthn touch per spec-token created,
which matches the operational cadence.

The passkey session store MUST be durable across gateway restarts
(SQLite backend, not `InMemorySessionBackend`) so an operator does
not have to re-register their passkey every time the gateway
reboots. `passkey-server`'s `SessionBackend` trait accommodates this
without any modification.

### 6.3 Bootstrap: the first passkey

Chicken-and-egg: how does the first operator register a passkey
against a gateway that requires passkey authentication? Preferred
answer is a one-shot registration token issued out-of-band
(`hs-passkey-gateway register-token --user alice`), spent on
`POST /v1/auth/register/begin`. All subsequent registrations require
an authenticated session. Trust-on-first-use is an alternative but
only safe on a trusted network segment during the bootstrap window.
The one-shot token becomes a Shape C work item in §7.

## 7. Concrete work items

Nothing here blocks any current RFC. Items are dependency-ordered
within each shape; shapes are independent.

### Shape B (recommended first)

1. **`fc-issuer-server`** — an axum-based reference HTTP service
   wrapping `fc_issuer::Signer` behind passkey-authed `/sign` and
   `/sign-batch` endpoints. Lives under
   `runtime/crates/fc-issuer-server/`. Uses `passkey-server` as-is.
   Ships with a SQLite `SessionBackend` for durability. ~400 LOC
   plus tests.
2. **`docs/guides/passkey-issuer.md`** — deployer guide. Covers
   `PasskeyConfig` for the RP, TLS termination requirements (origins
   must exact-match `clientDataJSON`), session-TTL trade-offs,
   registration bootstrap (Shape C §6.3 also applies here), audit
   log shape, and interactions with the existing signer backends
   (PKCS#11, sigstore keyless, seed file).
3. **`examples/passkey-signed-issuance/`** — end-to-end example: a
   local `fc-issuer-server` running against a mock PKCS#11 signer,
   with a tiny HTML page that runs the passkey ceremony and posts a
   manifest to `/sign`. Follows the shape of
   `examples/sigstore-cookie/`.

### Shape A

4. **Reserve `webauthn-ceremony` (private label `-65539`)** in
   FC-0006 §Registered evidence labels as an additive amendment.
   No wire bytes change; no existing verifier's behaviour changes.
   Follows the pattern of the existing `rekor-inclusion` /
   `tpm-attestation` entries.
5. **`fc-sign-webauthn`** — new crate under `runtime/crates/`.
   Implements `fc_issuer::Signer` for the passkey ceremony flow
   described in §4.2. Exposes a challenge-computing helper and a
   result-consuming helper because the ceremony itself must run in
   the browser; the crate cannot drive it. Ships with a small demo
   binary (`fc-sign-webauthn serve`) that stands up an HTML page for
   the ceremony and prints the resulting FC envelope. ~300 LOC plus
   tests.
6. **`components/verifier-webauthn/`** — reference Stage 2 WASM
   component per §4.5. Imports `fortunecookie:evidence@0.1.0`,
   exports `fortunecookie:core/verify@0.1.0`. `build.rs` reads
   `FC_WEBAUTHN_RP_ID`, `FC_WEBAUTHN_ORIGIN_ALLOWLIST_PATH`,
   `FC_WEBAUTHN_REQUIRE_UV` from the environment to bake operator
   policy into the component at build time.
7. **`docs/guides/webauthn.md`** — deployer guide. Trust-list
   population for `did:key` credential principals, RP setup, the
   in-browser ceremony UX, origin allowlist, when to combine with
   `webauthn-registration` for attestation checks.
8. **`examples/webauthn-cookie/`** — end-to-end example that produces
   a real passkey-signed FC envelope and verifies it under
   `fc-verify` + `verifier-webauthn`.

### Shape C

9. **`hs-passkey-gateway`** — new crate under
   `~/git/headscale-wasm/crates/`. Axum-based sidecar per §6.1.
   Consumes `passkey-server` and a small HTTP client for the
   internal `hs-server` proxy path. Ships with a SQLite
   `SessionBackend`.
10. **`hs-passkey-gateway register-token`** — CLI subcommand and
    corresponding endpoint for one-shot registration tokens per
    §6.3. Threads through the existing hs-config file format.
11. **`docs/guides/passkey-bootstrap.md`** in the headscale-wasm
    repo. Deployer runbook covering gateway deployment, first-
    passkey bootstrap, operator onboarding, session-TTL selection,
    revocation via `hs-passkey-gateway revoke --user alice`.

Order matters only within a shape. Shape B items 1–3 do not depend on
anything; Shape A items 4–8 depend on FC-0006 admitting the label
reservation (item 4) but nothing else; Shape C items 9–11 depend on
nothing in FC and can proceed in parallel with everything else.

## 8. Which shape to build first

**Shape B.** Rationale:

- Closes the "passkey-server has no consumer" gap without waiting
  for FC-0006 amendment discussion.
- No changes to any FC-side normative surface. Zero blast radius on
  existing FC deployments.
- Proves the `SessionBackend` trait against a durable store in
  production before Shape A or Shape C depend on the same shape.
- Delivers immediate operator value: eliminates one class of
  long-lived API key from FC issuer deployments.
- Is the correct baseline for most deployments regardless of whether
  Shape A ever ships. Even a Shape A deployment wants Shape B for
  its non-passkey signers (PKCS#11, sigstore, seed file).

Shape A is the most novel but also the highest risk: it introduces a
new evidence-kind reservation, a new verifier component, and a
ceremony flow whose ergonomics are unproven inside FC's producer
tooling. Ship it after Shape B has bedded in.

Shape C is well-scoped webmachine work with no FC-side dependency.
It can proceed in parallel with Shape B; sequencing is a
webmachine-team-availability question, not a technical one.

## 9. What this note does NOT propose

- **Amending FC-0006's normative surface.** The `evidence-entry.kind`
  vocabulary is explicitly open ("a runtime MAY surface any kind it
  can populate"). Reserving `webauthn-ceremony` in the interop table
  is additive per that section's own model — new row, no existing
  behaviour changes. Shape A ships the reservation as part of work
  item 4 without a broader FC-0006 revision.
- **Amending FC-0021.** Shape A uses `did:key`, already a first-class
  scheme resolvable by the shipped `DidKeyResolver`. A future
  `webauthn:<rp_id>#<credential_id>` scheme is a possible follow-on
  if a deployment surfaces a concrete need for richer principal
  semantics.
- **Extending `passkey-server` itself.** All three shapes consume
  v0.1 unmodified.
- **New COSE algorithms.** WebAuthn credentials sign under
  algorithms FC-0006 already registers (`EdDSA`, `ES256`, `PS256`).

## 10. Cross-references

- [FC-0006 §Registered evidence labels](../FC-0006-signature-and-evidence-model.md#registered-evidence-labels),
  [§Two-stage verification](../FC-0006-signature-and-evidence-model.md#two-stage-verification),
  [§Envelope binding via `external_aad`](../FC-0006-signature-and-evidence-model.md#envelope-binding-via-external_aad).
- [FC-0021 v0.6](../FC-0021-principal-scheme-registry.md) — precedent
  for adding a principal scheme without an FC-0006 amendment. Not
  extended by this note; Shape A uses `did:key`.
- [`spec/notes/sigstore-integration.md`](sigstore-integration.md) —
  direct structural peer for Shape A.
- [`spec/notes/webmachine-integration.md`](webmachine-integration.md)
  — context for Shape C's bootstrap-flow discussion.
- `passkey-server` README (`~/git/passkey-server/README.md`).
- `headscale-wasm` `crates/hs-server/src/router.rs` — the
  `POST /api/v1/spec-token` handler Shape C wraps.
