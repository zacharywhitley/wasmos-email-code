# examples/auth-oidc

Vela auth showcase — [`@vela/identity-oidc`](../../packages/identity-oidc).

End-to-end demo of OpenID Connect Authorization Code + PKCE (OAuth 2.1
baseline). Ships with a small in-process mock OpenID Provider so the
showcase runs fully offline; swap-in notes for real Google / Auth0
below.

## Sibling of

- `examples/auth-local` — local username / password.
- `examples/auth-passkeys` — WebAuthn (skeleton — PR-7 follow-up).
- `examples/auth-enterprise-sso` — SAML 2.0 (skeleton — PR-7 follow-up).

## Run

Two processes: the axum backend on `127.0.0.1:8092` and the Vite dev
server on `http://localhost:5303`. The backend co-hosts the mock OP on
`127.0.0.1:8192`; the frontend proxies `/identity/*` + `/demo/*` to the
backend.

```sh
# terminal 1 — the backend + mock OP
pnpm --dir examples/auth-oidc server
# or: cargo run --example auth-oidc-server -p identity-oidc

# terminal 2 — the frontend
pnpm --dir examples/auth-oidc start
# then open http://localhost:5303
```

The mock OP publishes a JWKS with a boot-time Ed25519 (EdDSA) key and
serves a tiny HTML "IdP" page with a single button
("Sign in as `alice@example.com`"). Clicking through completes the
Authorization Code + PKCE round trip, verifies the signed id_token
against the JWKS, mints a session cookie, and redirects the browser
back to `/`.

## What the backend does

Under `crates/identity-oidc/examples/`:

- `auth_oidc_server.rs` — axum backend on `127.0.0.1:8092`. Two axum
  services run in one process:
  - **Mock OP** on `127.0.0.1:8192`. Publishes
    `.well-known/openid-configuration`, JWKS with the boot-time
    Ed25519 key, `GET /authorize` (fake login screen — one button),
    and `POST /token` (PKCE-verified code exchange, EdDSA-signed
    id_token).
  - **Vela SP**. Calls `install_oidc(...)` from `identity-oidc`
    pointed at the mock OP's discovery URL under the short name
    `mock`, mounts `POST /demo/protected` gated by
    `wasmos_auth::require!("demo.protected", "read")`, plus
    `GET /demo/current` returning the JSON principal.

The mock OP is deliberately self-contained in the example — it is
NOT part of `identity-oidc`'s public surface. A production deployment
never runs a mock OP; the SP-side code (`install_oidc(...)`) is what
production uses.

## Why EdDSA rather than RS256

RS256 is what the two reference OPs (Google, Auth0) publish. For a
mock that generates a fresh keypair at every boot, Ed25519 is cheaper
than RSA-2048 keygen and jwt-wasm's vendored subset supports EdDSA end
to end. See `crates/identity-oidc/src/jwt.rs` for the vendored
verification primitives.

## Swapping in a real IdP (Google / Auth0)

Ship-side, replace the `mock` provider registration in
`crates/identity-oidc/examples/auth_oidc_server.rs` with a real
`OidcConfig` and register the redirect URI with the OP's console:

```rust
let google = OidcConfig::new(
    "https://accounts.google.com",
    std::env::var("GOOGLE_CLIENT_ID")?,
    "http://localhost:5303/identity/oidc/google/callback",
)
.with_client_secret(std::env::var("GOOGLE_CLIENT_SECRET")?);
registry.register(OidcProvider {
    name: "google".into(),
    config: google,
    discovery,
    jwks,
    http,
});
```

Then register `http://localhost:5303/identity/oidc/google/callback`
with Google Cloud Console → APIs & Services → Credentials. Auth0
wiring is the same shape; the crate's
`crates/identity-oidc/examples/reference-configs.rs` documents both
issuers + the `hd=` Workspace-domain hint.

## Layout

```
examples/auth-oidc/
├── package.json          — @wasmos-examples/auth-oidc (scripts: server + start)
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8092
├── index.html            — sign-in-with-mock button + protected demo panel
├── src/main.mjs          — installs oidc + authz-dev; hydrates via /demo/current
└── README.md             — this file
```

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider oidc --authz dev
```
