# examples/auth-passkeys

Vela auth showcase — [`@vela/identity-passkeys`](../../packages/identity-passkeys).

End-to-end WebAuthn (passkey) sign-in against a small axum backend.
The frontend is Vite; the backend is
[`crates/identity-passkeys/examples/auth_passkeys_server.rs`](../../crates/identity-passkeys/examples/auth_passkeys_server.rs).

## Sibling of

- `examples/auth-local` (shipped as PR 7)
- `examples/auth-oidc` (skeleton — PR-7 follow-up)
- `examples/auth-enterprise-sso` (skeleton — PR-7 follow-up)

## Run it

Two processes — one axum backend on port 8091, one Vite frontend on
port 5302. Vite proxies `/identity/*` and `/demo/*` to the backend.

```sh
# terminal 1 — axum backend on 127.0.0.1:8091
cargo run --example auth-passkeys-server -p identity-passkeys

# terminal 2 — Vite dev server on http://localhost:5302
pnpm --dir examples/auth-passkeys start
```

Then open <http://localhost:5302>. Register a passkey (Touch ID /
Windows Hello / a hardware key), sign in, click "Do the protected
thing".

## Real-authenticator vs virtual-authenticator

- **Real authenticator (this example, when driven by a human).** The
  browser drives a platform authenticator via `navigator.credentials.
  {create,get}`. The RP identifier is hardcoded to `localhost` and
  the RP origin to `http://localhost:5302` — a plaintext-http origin
  the browsers special-case for WebAuthn dev.
- **Chrome DevTools virtual authenticator (Playwright spec).** The
  `tests/browser/auth-passkeys.spec.ts` spec installs a CDP-backed
  virtual authenticator so the ceremony runs headless in CI. Only
  covers Chromium — Firefox / WebKit don't expose the CDP
  `WebAuthn.addVirtualAuthenticator` surface.

## Wiring outline

Under `crates/identity-passkeys/examples/auth_passkeys_server.rs`:

- Build a [`PasskeyAdapter`] via `PasskeyAdapter::build(config)` with
  `rp_id = "localhost"` and `rp_origin = "http://localhost:5302"`.
- Share ONE `Arc<dyn SessionStore>` between the `SessionLayer` and
  the adapter — the `SessionBridgeStore` folds the passkey session
  table into the wasmos-auth session table.
- Mount the four ceremony routes via `install_passkeys(...)` at
  `/identity/passkeys/{register,assert}/{begin,finish}`.
- A small response-side middleware (`passkey_cookie_bridge_mw`)
  sniffs the `session_token` in the successful `assert/finish` JSON
  body and appends a signed `vela.sid` cookie so downstream requests
  get authenticated through the ordinary `session_mw` path. No
  changes to the `identity-passkeys` crate — the bridge is
  example-server-specific glue.
- `POST /demo/protected` gated by `require!(auth, principal, "demo.protected", "read")`.
- `GET /demo/current` returns the current `PrincipalRecord` as JSON
  (or 204 when unauthenticated) so the frontend can re-hydrate on
  page reload.
- `POST /identity/passkeys/logout` revokes the session in the shared
  store and expires the cookie.

## Real-IdP integration status

WebAuthn is device-local by construction — there is no external IdP
to wire against. This example runs the ceremony end-to-end against
whatever authenticator the browser exposes.

## Layout

```
examples/auth-passkeys/
├── package.json          — @wasmos-examples/auth-passkeys (Vite frontend)
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8091
├── index.html            — register / sign-in / signed-in panels
├── src/main.mjs          — installs passkeys + authz-dev; wires all buttons
└── README.md             — this file
```

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider passkeys --authz dev
```

Selects the passkeys template.
