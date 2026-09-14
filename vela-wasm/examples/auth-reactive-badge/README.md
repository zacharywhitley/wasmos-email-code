# @vela-examples/auth-reactive-badge

Static HTML page demonstrating [`@vela/auth-reactive`](../../packages/auth-reactive/README.md)
composed with [`@vela/reactive`](../../packages/reactive/README.md).

A badge renders the current principal's id + primary role. Sign-in
/ sign-out buttons flip a **fake in-page auth runtime** (no real
IdP) — the badge updates reactively via two `derive` bindings
without a component tree.

## Run

```sh
pnpm install
pnpm -F @vela/reactive build
pnpm -F @vela/auth-reactive build
pnpm -F @vela-examples/auth-reactive-badge start
# open http://localhost:5311
```

Click "Sign in as alice" → the badge switches to `alice · role: admin`.
Click "Sign in as bob" → `bob · role: viewer`. "Sign out" reverts to
`(anonymous) · (no role)`.

## What it shows

- `principalCell(runtime)` returns a `ReadonlyCell<Principal | null>`
  a `derive("#badge-who", [p], ...)` can bind against directly.
- `roleCell(runtime)` returns a `ReadonlyCell<string | null>` for
  the canonical `https://schemas.vela.dev/role` claim URI.
- Both cells share the SAME `runtime.subscribe(...)` listener under
  the hood (ref-counted). A page with N components reading the
  principal pays for one auth-runtime subscription, not N.

## What it does NOT show

Real authentication. The `AuthRuntime` here is an inline fake — in
a real app, the facade wraps `@wasmos/auth`'s process-global
exports (`getPrincipal`, `subscribe`). See
`packages/auth-reactive/README.md` for the two-line snippet.
