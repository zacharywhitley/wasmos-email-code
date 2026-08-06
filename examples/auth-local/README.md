# examples/auth-local

Vela auth showcase — end-to-end demo of
[`@vela/identity-local`](../../packages/identity-local) paired with the
[`@vela/authz-dev`](../../packages/authz-dev) authorization provider.

Sibling of `examples/auth-passkeys`, `examples/auth-oidc`,
`examples/auth-enterprise-sso`; the four apps make up the Phase-1
auth-showcase set described in PLAN.md §14.4.B.

## What this shows

- Registering a fresh user (`POST /identity/local/register` — dev-mode).
- Signing in with username / password (`POST /identity/local/login`).
- The `require!` macro guarding a protected route
  (`GET /demo/protected`).
- The `vela dev --as <name>` short-circuit
  (`POST /demo/dev-login-as/alice`) — an admin-only route this example
  server exposes at startup so the CLI's Phase-2 `vela dev` command has
  a working target to point at.
- Signing out (`POST /identity/local/logout`).

## Layout

```
examples/auth-local/
├── package.json          — @wasmos-examples/auth-local (Vite frontend)
├── vite.config.mjs       — proxies /identity/* and /demo/* to :8090
├── index.html            — sign-in / signed-in panels + protected demo
├── src/main.mjs          — installs local + authz-dev, wires buttons
└── README.md             — this file

crates/identity-local/examples/
└── auth_local_server.rs  — small axum backend (~200 LOC), invoked via
                            `cargo run --example auth-local-server -p identity-local`
```

The backend lives on the identity-local crate rather than its own
workspace member because it's small enough to hang on the provider — a
pattern PLAN.md §14.4.B leaves to the PR author's judgment.

## Run it

Two terminals:

```
# terminal 1 — start the axum backend on 127.0.0.1:8090
pnpm -F @wasmos-examples/auth-local server

# terminal 2 — start the Vite dev server on http://localhost:5301
pnpm -F @wasmos-examples/auth-local dev
```

Open <http://localhost:5301>. The seeded user is `alice` / `sekret`
(created at server startup); the "vela dev --as alice" button drives
the `dev_login` short-circuit without a password.

## Playwright smoke test

A placeholder Playwright spec ships at
`tests/browser/auth-local.spec.ts`. The full spec is PR 8's scope
(see PLAN.md §14.4.B → PR 8 checkpoint) and the placeholder is
`test.skip`-marked today.

## Producing the same shape from `vela init`

The `@vela/cli` scaffolder (see `packages/cli`) can generate this
layout non-interactively:

```
pnpm dlx @vela/cli init my-app --provider local --authz dev
```

The scaffolded project points its dependencies at published npm names
rather than `workspace:*` links — the same code, but standalone.
