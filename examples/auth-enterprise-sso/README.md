# examples/auth-enterprise-sso

Vela auth showcase — [`@vela/identity-enterprise-sso`](../../packages/identity-enterprise-sso).

> **Status — PR-7 skeleton.** The Vite frontend + package layout are in
> place; the axum backend + in-process `saml_rs::Saml<Idp>` are a
> documented PR-7 follow-up. The `test.skip` Playwright placeholder at
> `tests/browser/auth-enterprise-sso.spec.ts` is a marker for PR 8.

## Sibling of

- `examples/auth-local` (shipped in this PR)
- `examples/auth-passkeys` (skeleton — PR-7 follow-up)
- `examples/auth-oidc` (skeleton — PR-7 follow-up)

## Follow-up — the shape the backend will take

Under `crates/identity-enterprise-sso/examples/auth_saml_server.rs`:

- Build an in-process `saml_rs::Saml<Idp>` using the same test
  keypair the crate's own `tests/saml_flow.rs` uses. The keys live at
  `crates/identity-enterprise-sso/tests/fixtures/key/` and are
  documented in `tests/fixtures/PROVENANCE`: MIT-licensed test keys
  originally published by the `samlify` npm project (v2.13.1) and
  re-used by `saml-rs`'s own test suite.
- Redistribute alongside the example (copy the two PEM files into
  `crates/identity-enterprise-sso/examples/fixtures/` and include a
  matching `PROVENANCE` note). The follow-up commits will land that
  copy so the example crate doesn't reach into the test-only tree.
- Configure the SP (`SamlConfig::new(...)`) with `entity_id =
  "http://localhost:8093/metadata"`, `sp_acs_url =
  "http://localhost:8093/identity/saml/in-process/acs"`, and an
  `idp_metadata_xml` string produced by the in-process IdP's
  `sp_metadata()` call.
- Call `install_saml(router, app_state)` and register the provider
  under the short name `in-process`.
- Listen on `127.0.0.1:8093` (matching this Vite proxy target).

## Test-key fixture redistribution

The SAML test keys carry an MIT license (via samlify → saml-rs). We
redistribute them under the same MIT terms in a new
`crates/identity-enterprise-sso/examples/fixtures/` directory (kept
distinct from `tests/fixtures/` so a cargo consumer isn't tempted to
depend on test-only material). The follow-up commit lands both the
PEM files and a `PROVENANCE` file naming the upstream + license.

**Never use these keys in production** — they have no cryptographic
value outside this fixture set.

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
    JwtBridgeKey::from_ed25519(...),
);
```

Register the SP metadata (published at
`GET /identity/saml/okta/metadata`) with the IdP's admin console.

## Layout

```
examples/auth-enterprise-sso/
├── package.json          — @wasmos-examples/auth-enterprise-sso
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8093
├── index.html            — sign-in via {in-process, Okta} panels
├── src/main.mjs          — installs SAML + authz-dev; buttons disabled
└── README.md             — this file
```

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider enterprise-sso --authz dev
```
