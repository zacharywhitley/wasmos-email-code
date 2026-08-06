# examples/auth-oidc

Vela auth showcase — [`@vela/identity-oidc`](../../packages/identity-oidc).

> **Status — PR-7 skeleton.** The Vite frontend + package layout are in
> place; the axum backend + in-process mock OP are a documented PR-7
> follow-up. The `test.skip` Playwright placeholder at
> `tests/browser/auth-oidc.spec.ts` is a marker for PR 8.

## Sibling of

- `examples/auth-local` (shipped in this PR)
- `examples/auth-passkeys` (skeleton — PR-7 follow-up)
- `examples/auth-enterprise-sso` (skeleton — PR-7 follow-up)

## Follow-up — the shape the backend will take

Under `crates/identity-oidc/examples/`:

- `mock_op.rs` — a small hand-rolled OpenID Provider: `.well-known/openid-configuration`,
  `/authorize` (echoes a signed id_token immediately for the `dev-user`
  subject — no user-consent screen), `/token`, and `/jwks`. Signs
  id_tokens with an in-process Ed25519 keypair generated at startup so
  the example is fully offline.
- `auth_oidc_server.rs` — axum backend on `127.0.0.1:8092`. Builds an
  `OidcConfig` pointing at the mock OP + registers it under the short
  name `mock-op`, calls `install_oidc(router, registry, session_layer)`,
  adds a `GET /demo/protected` route guarded by `require!`.

## Swapping in a real IdP (Google / Auth0)

Ship-side, replace the `mock_op.rs` `OidcConfig` with a real one and
set the OP-issued client secrets via env:

```rust
let google = OidcConfig::new(
    "https://accounts.google.com",
    std::env::var("GOOGLE_CLIENT_ID")?,
    "http://localhost:8092/identity/oidc/google/callback",
)
.with_client_secret(std::env::var("GOOGLE_CLIENT_SECRET")?);
registry.register(OidcProvider { name: "google".into(), config: google, ... });
```

Then register the redirect URI (`http://localhost:8092/identity/oidc/google/callback`)
with the OP's console. Auth0 wiring is the same shape; the crate's
`crates/identity-oidc/examples/reference-configs.rs` documents both.

## Layout

```
examples/auth-oidc/
├── package.json          — @wasmos-examples/auth-oidc (Vite frontend)
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8092
├── index.html            — sign-in-with-{mock,google,auth0} panels
├── src/main.mjs          — installs oidc + authz-dev; buttons disabled
└── README.md             — this file
```

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider oidc --authz dev
```
