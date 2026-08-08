# `identity-enterprise-sso`

SAML 2.0 SP adapter for Vela — the Rust half of `@vela/identity-enterprise-sso`. Sibling of `identity-local` / `identity-passkeys` / `identity-oidc`; all four plug into `wasmos-auth` via the shared `SessionLayer` + `PrincipalRecord` shapes (D-015, D-016).

Primary rustdoc lives on the crate itself (`cargo doc -p identity-enterprise-sso --open`). This README is a wiring reference for the two most-asked shapes: **SP-initiated Web SSO** (login) and the **two SLO directions** (logout).

## Ships

- **`SamlConfig`** — SP entity id, ACS URL, IdP metadata XML, SP signing keypair, `NameIdFormat`, and the security knobs (`require_signed_response` / `require_signed_assertion` default `true`; overrides are `#[cfg(test)]`-only).
- **`SamlProvider`** — parsed provider handle. Owns the typed `saml_rs::Saml<Sp>` + parsed `IdpDescriptor`.
- **`install_saml(router, state)`** — mounts the SAML SP surface on an `axum::Router`.
- **`JwtBridge`** — mints an Ed25519 session token off the SSO session so downstream boundaries (microservice hops, WebSocket, gRPC) can trust the session without re-parsing SAML XML.
- **`SamlSessionIndex`** — reverse map from `(IdP entity id, NameID, SessionIndex)` → `wasmos_auth::SessionId`. Populated by the ACS route; consulted by the SLO route.

## Routes installed

| Method | Path                                            | Purpose |
|--------|--------------------------------------------------|---------|
| `GET`  | `/identity/saml/{provider}/metadata`             | SP metadata XML (IdP admin ingests this to register the SP machine-readably). |
| `GET`  | `/identity/saml/{provider}/login`                | Mints an `AuthnRequest` and redirects to the IdP (HTTP-Redirect binding). |
| `POST` | `/identity/saml/{provider}/acs`                  | Assertion Consumer Service — verifies the signed SAML Response and mints a wasmos-auth session. |
| `POST` | `/identity/saml/{provider}/slo`                  | IdP-initiated SLO (`SAMLRequest`) OR SP-initiated finish (`SAMLResponse`) — HTTP-POST binding. **Installed only when `SamlConfig::with_slo_url` is set.** Dispatch is by form-field name. |
| `GET`  | `/identity/saml/{provider}/slo`                  | Same as above — HTTP-Redirect binding. |
| `POST` | `/identity/saml/{provider}/slo/init`             | SP-initiated SLO kickoff (shipped 2026-08-08). Reads the session cookie, revokes it, mints a signed `<LogoutRequest>`, records the outstanding correlation, and returns a JSON envelope carrying the auto-submit HTML the browser navigates to. **Installed only when `SamlConfig::with_slo_url` is set.** |
| `POST` | `/identity/saml/logout`                          | Server-side session clear (no IdP interaction). Kept for the "log out of Vela only" flow. |

## The two SLO directions, side by side

SAML 2.0 Single Logout has two directions. Both start with a signed `<LogoutRequest>`; they differ only in who mints it.

| Direction | Who mints the `LogoutRequest` | Who receives it | Ships in this crate? |
|-----------|-------------------------------|-----------------|----------------------|
| **IdP-initiated** | The IdP (e.g. Okta, Azure AD, PingID). The user clicked "Sign out of all applications" in the IdP's dashboard. | The SP's `/slo` endpoint. | **Yes — full handler shipped 2026-08-08.** |
| **SP-initiated**  | The SP (this crate). The user clicked "Sign out everywhere" in the Vela app and the app wants the IdP to end the session at the IdP too. | The IdP's SLO endpoint. | **Yes — full handler shipped 2026-08-08.** The `/slo/init` axum route drives `saml-rs::Sp::start_slo`; the `/slo` route's `SAMLResponse` half drives `saml-rs::Sp::finish_slo`. |

The `POST /slo` route dispatches on the presence of `SAMLRequest` (IdP-initiated) vs `SAMLResponse` (SP-initiated finish). Both halves are live as of 2026-08-08.

### IdP-initiated SLO — wire

1. IdP's admin (or the user) triggers logout in the IdP dashboard.
2. IdP mints a signed `LogoutRequest` naming the user's `NameID` (and typically the `SessionIndex` from the SSO AuthnStatement).
3. IdP posts the request to `POST /identity/saml/{provider}/slo` (or GET-redirect).
4. This crate:
   - Verifies XML-DSIG on the LogoutRequest via `saml_rs::Sp::receive_slo` (fails closed with 401 on signature failure).
   - Looks up matching sessions via `SamlSessionIndex::take_matching(issuer, name_id, session_index)`.
   - Revokes each session via `wasmos_auth::SessionStore::revoke`.
   - Mints a signed `LogoutResponse` via `saml_rs::Sp::respond_slo` on the same binding.
   - Expires the local `vela.sid` cookie.
5. Returns:
   - **POST binding:** an HTML auto-submit form that carries the browser back to the IdP's SLO endpoint.
   - **Redirect binding:** a 302 with the LogoutResponse on the query string.
6. The browser lands back on the IdP; the IdP's post-SLO redirect target can carry the user back to your app with a `?slo-initiated=1` marker so the JS side ([`@vela/identity-enterprise-sso`](../../packages/identity-enterprise-sso/README.md)) can clear the client-side principal cache.

### Design constraints (security posture)

- **Signature verification is mandatory.** Unsigned or wrong-cert LogoutRequests / LogoutResponses are hard-rejected with 401.
- **Fail-open on session-not-found (IdP-initiated only).** If the SLO index has no matching sessions, the SP still returns a success LogoutResponse — the state the IdP requested is already true.
- **Fail-closed on cert mismatch.** LogoutRequests signed by a key the IdP metadata doesn't advertise are rejected regardless of NameID.
- **Idempotence.** Repeated LogoutRequests for the same NameID succeed identically; the second finds no sessions, returns success.

### SP-initiated SLO — wire

1. User clicks "Sign out everywhere" in the Vela app.
2. JS `logout({ global: true })` POSTs to `/identity/saml/{provider}/slo/init` (see `packages/identity-enterprise-sso`).
3. This crate:
   - Reads the session cookie; 401s if missing / expired.
   - Revokes the wasmos-auth session IMMEDIATELY — the user experiences "logged out" instantly. The IdP round-trip is confirmation, not gating.
   - Mints a signed `<LogoutRequest>` via `saml-rs::Sp::start_slo` addressed to the IdP's SLO endpoint (POST binding).
   - Records the outstanding correlation entry (`InResponseTo` → pending snapshot) in the `OutstandingSloIndex` store, with a 5-minute TTL so a slow / never-responding IdP does not leak state forever.
   - Expires the local `vela.sid` cookie.
   - Returns a JSON envelope with `{ binding, action_url, request_id, form_fields, auto_submit_html }`.
4. Browser writes the auto-submit HTML into the current document, which POSTs the `LogoutRequest` to the IdP.
5. IdP tears down its own session, mints a signed `<LogoutResponse>`, and posts it back to `POST /identity/saml/{provider}/slo` (or `GET` for the Redirect binding). This crate:
   - Peeks the SAMLResponse XML to extract `InResponseTo`.
   - Looks up the outstanding entry (401s if none matches — expired or fabricated).
   - Runs `saml-rs::Sp::finish_slo` with strict validation (XML-DSIG signature, status, `InResponseTo` correlation).
   - Returns 200 with a JSON status envelope on success.

### SP-initiated SLO security posture

- **Local session teardown is immediate.** Revocation fires at `/slo/init` receive, before the IdP is contacted. If the IdP is unreachable, the local session is still gone.
- **Signature verification is mandatory on the receive-`LogoutResponse`.** Same policy as the IdP-initiated flow.
- **InResponseTo correlation is mandatory.** A response whose `InResponseTo` doesn't match any outstanding entry is rejected with 401 — either the request expired or the IdP fabricated a response.
- **Outstanding-SLO map is bounded and self-expiring.** Entries time out after 5 minutes so a slow / never-responding IdP does not leak correlation state.

## Minimal wiring

```rust,ignore
use identity_enterprise_sso::{install_saml, SamlAppState, SamlConfig, SamlProvider,
    JwtBridgeKey, PrivateKey, Certificate};
use wasmos_auth::{SessionLayer, SigningKey};

let cfg = SamlConfig::new(
    "https://sp.example.com/metadata",   // SP entity id
    "https://sp.example.com/acs",        // ACS URL
    idp_metadata_xml,                    // IdP metadata XML
    PrivateKey::new(sp_privkey_pem),
    Certificate::new(sp_cert_pem),
    JwtBridgeKey::generate(),
)
.with_slo_url("https://sp.example.com/slo"); // ← opts into IdP-initiated SLO

let provider = SamlProvider::new("okta", cfg)?.shared();
let state = SamlAppState::new(SessionLayer::new(SigningKey::generate()));
state.register_provider("okta", provider).await;
let router = install_saml(axum::Router::<()>::new(), state);
```

## Tests

`cargo test -p identity-enterprise-sso` — 21 unit + 33 integration = 54 tests. The `slo_*` integration tests exercise both directions: IdP-initiated (happy path + rejection paths + idempotence + session-index matching + both bindings + metadata publication) and SP-initiated (init happy path + missing-cookie / unknown-provider / opt-out provider guards + outstanding-entry recording + finish without matching entry + finish without `InResponseTo` + finish with unsigned response + TTL expiration).

## References

- [D-015 — Authentication, authorization, and capability model as first-class Vela architecture](../../docs/decisions.md#d-015)
- [D-016 — Provider-neutral authorization interface; FortuneCookie as canonical implementation](../../docs/decisions.md#d-016)
- [PLAN.md §14.4.B — Enterprise SSO landing checkpoints](../../PLAN.md)
- SAML 2.0 core §3.7 — Single Logout Protocol
