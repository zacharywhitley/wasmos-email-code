# @vela-examples/router-demo

Static-HTML showcase for [`@vela/router`](../../packages/router/README.md).

Three routes, one guarded, wired into the DOM through
[`@vela/reactive`](../../packages/reactive/README.md)'s
`derive`. No framework, no component tree — the current-route badge
updates because `router.currentRoute()` is a reactive cell.

## What it demonstrates

- **Pattern parsing + matching** — `/repo/:owner/:name` captures
  `{owner, name}` from the URL and the badge displays them live.
- **`installBrowserHistory` binding** — real `window.history` +
  `popstate`; the browser's back / forward buttons drive the router
  the same way `router.back()` / `router.forward()` do.
- **Guards composing with `@vela/auth-reactive`** — `/admin` is
  gated by `requireRole(runtime, "admin")`; signing in as `bob`
  (viewer) leaves the route unreachable, signing in as `alice`
  (admin) unlocks it.
- **`RouterEvent` stream** — an in-page log shows each
  navigation-started / guard-denied / guard-redirected /
  navigation-completed / no-match event so you can watch the
  pipeline behave.

## Run

```sh
pnpm -F @vela-examples/router-demo dev
```

Vite serves on `http://localhost:5313`. Open the page, click
`/repo/vela/router`, click back, sign in as admin, retry `/admin`.

## Build

```sh
pnpm -F @vela-examples/router-demo build
```

Produces `dist/` with a static bundle.

## Fake auth runtime

Same shape as the `AuthRuntime` contract `@vela/auth-reactive`
consumes (`getPrincipal` + `subscribe`). In a production app the
runtime is the process-global `@wasmos/auth` module — the demo uses
an in-page fake so the example works without wiring an IdP.

## Cross-links

- [`@vela/router`](../../packages/router/README.md) — the routing
  primitive.
- [`@vela-examples/auth-reactive-badge`](../auth-reactive-badge/README.md)
  — the auth-reactive analog demo (bridge cells + `derive`).
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md)
  §Landing sequence row 2 — where this router lands in the plan.
