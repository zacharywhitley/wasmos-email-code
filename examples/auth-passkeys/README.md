# examples/auth-passkeys

Vela auth showcase — [`@vela/identity-passkeys`](../../packages/identity-passkeys).

> **Status — PR-7 skeleton.** The Vite frontend + package layout are in
> place; the axum backend binary is a documented PR-7 follow-up. See
> the "Follow-up" section below for the wiring the next commits will
> implement. The `test.skip` Playwright placeholder at
> `tests/browser/auth-passkeys.spec.ts` is a marker for PR 8.

## Sibling of

- `examples/auth-local` (shipped in this PR)
- `examples/auth-oidc` (skeleton — PR-7 follow-up)
- `examples/auth-enterprise-sso` (skeleton — PR-7 follow-up)

## Follow-up — the shape the backend will take

Under `crates/identity-passkeys/examples/auth_passkeys_server.rs`:

- Build a `PasskeyAdapter` via `PasskeyAdapter::build(config)` with an
  `rp_id = "localhost"`, an `rp_origin` matching the Vite dev origin
  (`http://localhost:5302`), and a shared
  `Arc<MemorySessionStore>`.
- Install the four ceremony routes via `install_passkeys(router)` and
  layer on `wasmos_auth::session::session_mw` reading the same
  session store.
- Add a demo route `GET /demo/protected` guarded by `require!` — same
  shape as `examples/auth-local`.
- Listen on `127.0.0.1:8091` (matching this Vite proxy target).

## Real-IdP integration status

WebAuthn is device-local by construction — there is no external IdP to
wire against. The follow-up backend is what makes the ceremony end-to-end
runnable in a real browser (Touch ID / Windows Hello / a hardware
authenticator).

**Not** attempted here: faking the WebAuthn ceremony in a Playwright
environment. The example's job is to demonstrate the real flow; PR 8's
browser test story will use `SoftPasskey`-shaped mocks against
`navigator.credentials`.

## Layout

```
examples/auth-passkeys/
├── package.json          — @wasmos-examples/auth-passkeys (Vite frontend)
├── vite.config.mjs       — proxies /identity/* + /demo/* to :8091
├── index.html            — register / assert / signed-in panels
├── src/main.mjs          — installs passkeys + authz-dev; buttons disabled
└── README.md             — this file
```

## Producing the same shape from `vela init`

```
pnpm dlx @vela/cli init my-app --provider passkeys --authz dev
```

Selects the passkeys template; the same follow-up notes apply.
