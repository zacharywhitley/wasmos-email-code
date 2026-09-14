# Passkey-authenticated FC issuer — deployer guide

**Audience:** operators standing up an HTTP service that emits
signed FortuneCookie artifacts on request from a passkey-
authenticated human.

**Status:** Guide. Non-normative. Tracks the design in
[`spec/notes/passkey-integration.md`](../../spec/notes/passkey-integration.md)
§5 (Shape B) and the implementation in
[`runtime/crates/fc-issuer-server/`](../../runtime/crates/fc-issuer-server/).

**Related spec surface:**

- FC-0002 — envelope framing. The `/sign` endpoint returns
  well-framed `.fc` bytes.
- FC-0006 §Two-stage verification. Under Shape B the FC signature
  is a normal `did:web` / `did:key` signature; there is NO
  passkey evidence attached to the signature. See § When Shape B
  is enough below.

---

## 1. What this gets you

An axum HTTP service, `fc-issuer-server`, that accepts a canonical
CBOR manifest at `POST /sign` and returns the corresponding signed
`.fc` envelope. The endpoint is gated by a passkey-authenticated
bearer session: only a human who has completed a WebAuthn ceremony
against the server's Relying Party can request an issuance.

For a FortuneCookie deployment this means:

- No shared bearer tokens, no static API keys, no OpenPGP dance to
  authorise a signing.
- Every `/sign` call is attributable via the passkey session's
  subject id (recorded in the `signed_by` field of the response
  body and surfaced through the `AuthedPrincipal` extractor).
- Passkey registration + assertion happen entirely inside the
  service; no dependency on an external OIDC issuer.

The tradeoff: Shape B binds the passkey to the *request*, not the
*artifact*. The `fc.signer` on every emitted envelope is the
server's configured issuer identity, not the authenticated user.
See § 6 for when that matters and what to do about it.

## 2. Deployment overview

```
     browser (passkey)
         │
         ▼
     https://issuer.example.com     ← axum reverse proxy (TLS)
         │
         ▼
     fc-issuer-server               ← this crate; binds 127.0.0.1
         │
         ▼
     Ed25519 signing key            ← file on disk today, HSM/KMS later
```

The server is a single binary. TLS termination happens upstream
(nginx / Caddy / cloud LB); the process itself binds a loopback
address by default. Session storage is in-memory; process restarts
invalidate outstanding sessions.

## 3. Configuration

`fc-issuer-server` reads a TOML config file specified via
`--config <PATH>`. Full schema:

```toml
[server]
bind_addr = "127.0.0.1:8080"

[passkey]
rp_id            = "issuer.example.com"
rp_origin        = "https://issuer.example.com"
rp_name          = "FortuneCookie Issuer"
session_ttl_secs = 3600

[signer]
# exactly one of seed_hex / seed_path required
seed_hex     = "0707070707070707070707070707070707070707070707070707070707070707"
kid_hint_hex = "6973737565722d6b6964"     # optional; omit for no kid header

[signer.signer]
scheme = "did:web"
value  = "issuer.example.com"
```

### 3.1 Relying-Party settings (`[passkey]`)

Three fields feed straight into
[`webauthn-rs::WebauthnBuilder`](https://docs.rs/webauthn-rs/latest/webauthn_rs/):

- **`rp_id`** — a *domain*, not a URL. Typically your public
  hostname (`issuer.example.com`). The RP ID becomes part of the
  credential id and cannot change without invalidating every
  passkey.
- **`rp_origin`** — the exact origin (scheme + host + port) the
  browser sends in `clientDataJSON.origin`. Must include the
  scheme (`https://` in production, `http://localhost:PORT` in
  dev). A mismatch is the single most common integration failure;
  every `/passkey/*/finish` call will reject the ceremony with
  `origin mismatch`.
- **`rp_name`** — human-visible name the browser's passkey UI
  displays.

### 3.2 TLS termination requirements

`rp_origin` is the origin the browser SEES, not the origin the
server LISTENS on. Standard shape:

```
https://issuer.example.com     ← rp_origin
      │
      ▼
nginx (TLS termination, HTTP/2, request forwarding)
      │
      ▼
127.0.0.1:8080                  ← server.bind_addr
```

If nginx forwards over `http://127.0.0.1:8080`, `rp_origin` MUST
still be `https://issuer.example.com` because that's the origin
the browser used. Setting it to the internal loopback URL makes
every ceremony fail closed.

### 3.3 Session TTL

`session_ttl_secs` is how long a bearer token stays valid after
mint. Trade-off:

- Short (< 300 s) — closer to per-issuance re-auth. Adds a
  ceremony round-trip to almost every `/sign` call for anything
  but a fast batch script. Good for high-privilege signing.
- Medium (1 h, the default) — matches a typical
  browser-attention-span session. Fine for interactive dev
  workflows.
- Long (> 8 h) — approximates "log in for the day". Only
  appropriate when the signed artifacts have narrow authority
  themselves (e.g. audit cookies rather than production
  authorisation cookies).

Passkey-server currently ships only an in-memory
`SessionBackend`; sessions vanish on process restart. A SQLite
backend is a documented follow-on in the design note.

### 3.4 Signer backend (`[signer]`)

MVP supports only `ed25519-seed`: a 32-byte raw Ed25519 seed
loaded from either `seed_hex` (64 lower-case hex chars in the
TOML) or `seed_path` (a file containing either 32 raw bytes or 64
hex chars — auto-detected). One of the two MUST be set; setting
both is a config error.

The seed is the durable signing key. Rotate it by:

1. Generating a new seed with your KMS or `openssl rand -hex 32`.
2. Deploying the new seed to a second `fc-issuer-server` instance
   listening on a distinct hostname.
3. Extending the verifier's trust list with the new pubkey
   alongside the old (see FC-0006 §Signer rotation).
4. Cutting deploys / DNS / load-balancer to the new instance.
5. Removing the old pubkey from the trust list once outstanding
   artifacts referencing it have expired.

**Follow-on signer backends** (not shipped in MVP):

- **PKCS#11 / HSM** — the runtime already has
  `fc-signer-pkcs11`; wiring it through the same `Signer` trait
  is a follow-on `[signer].type = "pkcs11"` variant in the
  config.
- **Sigstore keyless** — `fc-sign-sigstore` can be wired the same
  way; note that the OIDC token requirement makes it awkward for
  a long-running service (Fulcio's ~10-min cert lifetime doesn't
  compose with a session-oriented issuer). One approach is
  fetching a fresh cert per `/sign` call; another is caching a
  cert for the length of its validity window. Deferred.
- **File-backed HSM (softhsm2)** — a stepping-stone for
  deployments that want the PKCS#11 interface without dedicated
  hardware.

### 3.5 The `[signer.signer]` block

Split from `[signer]` because TOML tables don't nest cleanly on
sibling keys. This is the `Principal` the server stamps as
`fc.signer` on every emitted envelope. It answers "who signed
this?" at the FC layer — verifiers pin this principal in their
trust list. See FC-0021 for the open-scheme registry.

Common shapes:

```toml
[signer.signer]
scheme = "did:web"
value  = "issuer.example.com"        # verifier fetches did:web doc

[signer.signer]
scheme = "did:key"
value  = "z6Mki..."                  # multibase-encoded raw pubkey
```

## 4. Running the service

```bash
fc-issuer-server --config /etc/fc-issuer-server/issuer.toml
```

The server logs a single startup line to stderr:

```
fc-issuer-server: listening on 127.0.0.1:8080
```

SIGINT / SIGTERM trigger a graceful shutdown that finishes
in-flight requests. In-memory sessions are lost.

## 5. HTTP API

Every path below is relative to the server's mount root
(`/` under `bind_addr`).

### 5.1 Passkey ceremonies

Passkey-server owns these four routes verbatim; they are mounted
under `/passkey/`:

| Method | Path                        | Purpose                          |
| ------ | --------------------------- | -------------------------------- |
| POST   | `/passkey/register/begin`   | Start a registration ceremony    |
| POST   | `/passkey/register/finish`  | Complete registration            |
| POST   | `/passkey/assert/begin`     | Start an assertion (login)       |
| POST   | `/passkey/assert/finish`    | Complete assertion; return token |

Body schemas match `passkey-server`'s own docs; the JSON shapes
are stable at v0.1.

### 5.2 `POST /sign`

Signs a canonical CBOR manifest. Request:

```
POST /sign
Authorization: Bearer <session_token>
Content-Type: application/cbor       (advisory; body is raw bytes)

<canonical CBOR manifest bytes>
```

Successful response:

```json
{
  "envelope_sha256": "3a1b...",
  "envelope_bytes":  604,
  "envelope_b64":    "<base64 standard-padded>",
  "signed_by":       "alice"
}
```

`envelope_b64` decodes to the well-framed `.fc` envelope.
`signed_by` is the passkey subject that authorised the request —
copied from `AuthedPrincipal.id`.

Error responses:

| Status | When                                        |
| ------ | ------------------------------------------- |
| 400    | Empty body                                  |
| 400    | Body is not canonical FC-0003 CBOR          |
| 401    | Missing / expired / revoked session         |
| 422    | fc-issuer refused (embedded-component mismatch, signer error) |
| 500    | Server misconfigured (seed unreadable, …)   |

### 5.3 `GET /health`

Returns `ok` (200) with no authentication. Suitable for liveness
probes.

## 6. When Shape B is enough, and when it isn't

Shape B binds the passkey to the *request*, not the *artifact*.
The `fc.signer` principal on every emitted envelope is the
server's configured identity; the passkey session is
authentication for who kicked off the signing, not attestation
that the human personally endorsed the artifact.

**Shape B is enough when:**

- The service operator is inside the same trust boundary as the
  signers. A team's release-signing pipeline where any authorised
  team member can trigger a release — the FC signature says "the
  release pipeline signed this"; the audit log says "alice
  triggered it at 14:22".
- The `signed_by` field on the response body flows into an audit
  sink strong enough to catch operator abuse post-facto. A
  compromised server can sign anything on any authenticated
  user's behalf; the audit log is the mitigation.
- The verifier's trust policy is "I trust this server's key" and
  not "I need cryptographic proof this specific human approved".

**Shape B is NOT enough when:**

- The signer identity in the FC envelope must be the human, not
  the server. Regulatory contexts requiring wet-signature
  equivalents. High-stakes single-issuance events (release
  candidates, key ceremonies).
- The server operator is untrusted or the server may be
  compromised. Shape B has no cryptographic binding between the
  passkey and the artifact; a compromised process can forge
  arbitrary `signed_by` claims in its own audit log.

For those cases, see Shape A in the
[design note](../../spec/notes/passkey-integration.md) — the
passkey signs a WebAuthn ceremony over the FC canonical
`Sig_structure`, and the transcript rides as evidence in the
FC signature's protected header. Shape A is more work (new
evidence-label reservation, a new signer crate, a Stage-2
verifier component) but delivers what Shape B cannot.

## 7. Audit-log shape

`/sign` responses carry `signed_by` (the passkey subject) and
`envelope_sha256` (a stable ID for the emitted artifact). A
minimum-viable audit sink joins the two:

```
timestamp, principal, envelope_sha256, envelope_bytes
2026-08-06T14:22:15Z, alice, 3a1b8c…, 604
```

The service does not itself persist an audit log — the deployer
wires an axum middleware (`tower_http::trace` or a bespoke
handler-wrapper) that records the response body. A subsequent
crate revision could ship a first-class audit hook; today it is
a middleware exercise.

## 8. Common pitfalls

- **`origin mismatch` on every ceremony.** `rp_origin` and the
  browser's actual origin (scheme + host + port) differ. In dev
  with `http://localhost:8080`, the port matters; in production
  with `https://issuer.example.com`, the scheme matters. Match
  bytewise.
- **Sessions vanish on restart.** In-memory backend. Deploy
  behind a supervisor that does not restart on config reloads,
  or accept the re-auth cost.
- **Fresh browser rejects the RP ID.** Passkey UX in modern
  browsers surfaces "passkey not usable on this device"; the
  usual cause is an `rp_id` that isn't a suffix of the origin
  hostname. `rp_id = "issuer.example.com"` MUST match the
  browser's URL bar exactly at ceremony time.
- **Signer seed leaks via config-file permissions.** The seed IS
  the signing authority. Config file should be `chmod 600
  root:fc-issuer` and never committed to VCS. Consider `sops` or
  a Kubernetes `Secret` mount rather than plaintext on disk.
- **Bearer token echoed in logs.** The `Authorization` header
  MUST NOT land in access logs. `tower_http::trace` respects
  standard header-redaction; verify against your log pipeline.

## References

- [`spec/notes/passkey-integration.md`](../../spec/notes/passkey-integration.md)
  — the design note; §5 covers Shape B in detail and §6.1 covers
  Shape C (webmachine bootstrap wrapper).
- [`runtime/crates/fc-issuer-server/`](../../runtime/crates/fc-issuer-server/)
  — the crate.
- [`~/git/passkey-server/README.md`](../../../passkey-server/README.md)
  — the upstream passkey-server crate.
- FC-0006 §Two-stage verification — the model Shape B does NOT
  add evidence into.
- FC-0021 v0.6 — the principal-scheme registry for choosing your
  `[signer.signer]` shape.
