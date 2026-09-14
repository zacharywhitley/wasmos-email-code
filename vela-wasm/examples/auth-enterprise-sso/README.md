# examples/auth-enterprise-sso

Vela auth showcase — [`@vela/identity-enterprise-sso`](../../packages/identity-enterprise-sso).

SAML 2.0 SP-initiated Web SSO end-to-end demo. A Vite frontend on
port 5304 pairs with an axum backend on 8093 that co-hosts a small
in-process SAML IdP on 8193 (`saml_rs::Saml<Idp>`), so the full
SP↔IdP round trip runs offline.

## Sibling of

- `examples/auth-local`
- `examples/auth-passkeys`
- `examples/auth-oidc`

## Run

```
just build-crates   # first-run: builds the backend example binary
pnpm --dir examples/auth-enterprise-sso start
# in another shell:
cargo run --example auth-enterprise-sso-server -p identity-enterprise-sso
```

Then open <http://localhost:5304>. Click "Sign in with corporate
SSO (mock IdP)" — the browser will:

1. Navigate to `/identity/saml/mock/login` (proxied to the axum
   backend on 8093). The SP mints a SAML AuthnRequest, redirects the
   browser to the mock IdP.
2. Land on `http://127.0.0.1:8193/idp/sso` — the mock IdP renders a
   tiny consent page with one button.
3. Click the "Sign in as `alice@example.com`" button — the mock
   IdP produces a signed SAMLResponse and auto-posts it to the SP's
   ACS URL (`/identity/saml/mock/acs`).
4. The SP validates the assertion (XML-DSIG, audience, recipient,
   `InResponseTo`, `NotOnOrAfter`, replay), mints a `vela.sid`
   session cookie, and redirects to `/`.
5. The frontend's `/demo/current` fetch reads the principal off the
   fresh session and renders the signed-in view.

The Playwright spec at
`tests/browser/auth-enterprise-sso.spec.ts` drives exactly this flow
plus a replay-rejection edge case (POST the captured SAMLResponse
directly at the ACS URL — the SP fails closed via the pending-cookie
consumption and the `saml_rs::ReplayCache`).

## Layout

```
examples/auth-enterprise-sso/
├── package.json          — @wasmos-examples/auth-enterprise-sso
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8093
├── index.html            — sign-in via {mock IdP, Okta (needs config)}
├── src/main.mjs          — installs SAML + authz-dev
└── README.md             — this file
```

## The mock IdP

Under `crates/identity-enterprise-sso/examples/auth_enterprise_sso_server.rs`
(the same tokio process as the SP), a small `saml_rs::Saml<Idp>` is
built with:

- Entity id: `http://127.0.0.1:8193/idp/metadata`.
- SSO endpoints: both `SsoEndpoint::redirect` and `SsoEndpoint::post`
  at `/idp/sso`. The SP uses the redirect binding for its
  AuthnRequest; the mock advertises POST too for future symmetry.
- Credentials: the shared fixture RSA keypair (see below).
- Validation: `IdpValidationPolicy::strict()`.
- TemplatePolicy with two `LoginResponseAttribute`s (`email`,
  `displayName`) so the returned assertion carries a real
  `AttributeStatement`. The SP's `principal_from_sso_session`
  translates them onto the Vela Phase-1 claim URIs.

Three routes on the IdP process:

- `GET /idp/metadata` — IdP metadata XML.
- `GET /idp/sso` — receives the SP's HTTP-Redirect AuthnRequest via
  `saml_rs::Saml<Idp>::receive_sso`, stashes the flow under a fresh
  server-side id, renders the consent page.
- `GET /idp/consent?flow_id=…` — mints a signed SAMLResponse via the
  raw `IdentityProvider::create_login_response` path (attribute
  statements need the raw layer in saml-rs 0.3.0 — the typed
  `respond_sso` drops `Subject::attributes`), wraps back into
  `Outbound<SsoResponse>::try_from`, and returns the auto-submitting
  HTML form the browser POSTs to the SP's ACS URL.

## Test-key fixture redistribution

The mock IdP and the SP share the same fixture RSA keypair, copied
into `crates/identity-enterprise-sso/examples/fixtures/key/` — the
example crate does NOT reach into the `tests/fixtures/` tree because
Cargo hides `tests/` from downstream consumers. The keys carry an
MIT license via `samlify → saml-rs → us` — see
`crates/identity-enterprise-sso/examples/fixtures/PROVENANCE` for
the origin chain.

**TEST-ONLY, NEVER PRODUCTION** — these keys have no cryptographic
value outside this fixture set. A production deployment stands up
its own SP signing keypair.

## Swapping in a real IdP (Okta / Entra ID / PingID / ADFS)

Ship-side, replace the in-process IdP with real IdP metadata:

```rust
let idp_metadata_xml = std::fs::read_to_string("okta-metadata.xml")?;
let config = SamlConfig::new(
    "https://sp.example.com/metadata",
    "https://sp.example.com/identity/saml/okta/acs",
    idp_metadata_xml,
    PrivateKey::new(sp_signing_key_pem),
    Certificate::new(sp_signing_cert_pem),
    JwtBridgeKey::from_ed25519(session_seed),
);
let provider = SamlProvider::new("okta", config)?.shared();
saml_state.register_provider("okta", provider).await;
```

Register the SP metadata (published at
`GET /identity/saml/okta/metadata`) with the IdP's admin console.
Entra ID and PingID use the same shape; ADFS wants the SP metadata
URL pasted into its "Add Relying Party Trust" wizard.

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider enterprise-sso --authz dev
```
