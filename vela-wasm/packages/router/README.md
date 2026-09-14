# @vela/router

Framework-neutral routing primitive for Vela. Pattern parsing +
path matching + navigation history + guarded routes as tree-shakable
subpaths. **Enabler landing #2** for the Phase-3 analytics-dashboard
rewrite (see
[`docs/vela-phase-3-analytics-dashboard.md`](../../docs/vela-phase-3-analytics-dashboard.md)
§Landing sequence).

## Positioning

- **Framework-neutral.** No React / Vue / Svelte / Angular imports.
  Framework adapters wrap the primitives; the router itself surfaces
  a `@vela/reactive` cell + methods.
- **Zero coupling to `@wasmos/sdk`.** Tier-1 primitive per D-014's
  constraint pattern — the router loads on a page that has no
  capsule.
- **SSR-safe.** The browser-history binding is opt-in; the router's
  core works with the memory-history implementation on the server,
  driven by the incoming request URL.
- **Pure string matching.** No regex-of-regex, no dynamic pattern
  generation from user input — the pattern grammar is documented
  below and rejects malformed input at parse time.

## Worked example — three routes, one guarded

```js
import { Router, installBrowserHistory } from "@vela/router";
import { requireAuthenticated } from "@vela/router/guards";
import { derive, flushSync } from "@vela/reactive";
import { getPrincipal, subscribe } from "@wasmos/auth";

const runtime = { getPrincipal, subscribe };

const { history } = installBrowserHistory();

const router = new Router({
  history,
  routes: [
    { pattern: "/" },
    {
      pattern: "/dashboard/:id",
      guard: requireAuthenticated(runtime),
      async resolve(match) {
        return await fetch(`/api/dashboards/${match.params.id}`).then((r) =>
          r.json(),
        );
      },
    },
    { pattern: "/login" },
  ],
});

// Bind the current route into the DOM through @vela/reactive.
const cell = router.currentRoute();
derive("#page-title", [cell], (values) => {
  const match = Object.values(values)[0];
  return match?.pattern ?? "(loading)";
});
flushSync();

// Navigate on link clicks — hijack the click, hand off to the router.
document.addEventListener("click", (e) => {
  const a = e.target?.closest?.("a[data-router]");
  if (!a) return;
  e.preventDefault();
  router.navigate(a.getAttribute("href"));
});

// Kick off the first route from the current URL.
router.navigate(history.location(), { replace: true });
```

## The `Router` class

```ts
class Router {
  constructor(options?: {
    routes?: RouteDef[];
    history?: History;                 // default: memory-history at "/"
    maxRedirects?: number;             // default: 10
  });

  register(def: RouteDef): void;

  match(url: string): RouteMatch | null;

  navigate(url: string, options?: { replace?: boolean }): Promise<void>;
  back(): void;
  forward(): void;

  currentRoute(): CurrentRouteHandle;  // ReadonlyCell + dispose
  subscribe(handler: (event: RouterEvent) => void): () => void;

  dispose(): void;                     // tear down; test-only
}
```

## Route definitions

```ts
interface RouteDef<T = unknown> {
  pattern: string;
  resolve?: (match: RouteMatch) => T | Promise<T>;
  guard?: (match: RouteMatch) =>
    | GuardOutcome
    | boolean
    | Promise<GuardOutcome | boolean>;
}

type GuardOutcome =
  | { kind: "allow" }
  | { kind: "redirect"; to: string }
  | { kind: "deny"; reason: string };
```

Guard boolean shorthands:
- `true` ≡ `{ kind: "allow" }`
- `false` ≡ `{ kind: "deny", reason: "guard returned false" }`

A guard that throws is treated as `deny`.

## Pattern grammar

```
pattern    := "/" | "/" segment ("/" segment)*
segment    := ":" name        // param — captures one segment
           |  "*" name        // catch-all — captures zero-or-more segments
           |  "\:" static     // escape — literal ":<static>" segment
           |  static          // literal — must match exactly
name       := [A-Za-z_][A-Za-z0-9_]*
```

- Patterns MUST start with `/`.
- Trailing slashes are normalized (`/foo` ≡ `/foo/`).
- A catch-all MUST be the last segment; anything after it would be
  unreachable.
- Duplicate param names are rejected at parse.
- Escape: `\:foo` compiles to a literal `:foo` static segment.

Match rules:

- Params match exactly one non-empty URL segment.
- Catch-all matches zero or more segments joined by `/` (verbatim).
- All captures are `decodeURIComponent`d — the params map contains
  the raw human-readable value.

## History drivers

Two shipped implementations for the `History` interface:

- `createMemoryHistory({ initial?: string })` — in-memory, safe for
  SSR + tests + Node scripts. No `window` reads.
- `installBrowserHistory({ window?: Window })` — binds
  `window.history` + `popstate`. Returns `{ history, unbind() }`;
  the caller passes `history` into `new Router({ history })`.

Callers can implement the `History` shape themselves for cases the
shipped drivers don't cover (embedded iframes, chrome-extension
message-based nav, native-shell routing).

## SSR + hydration story

On the server:

```js
import { Router, createMemoryHistory } from "@vela/router";

function renderRequest(reqUrl) {
  const router = new Router({
    history: createMemoryHistory({ initial: reqUrl }),
    routes: [/* same list the browser uses */],
  });
  router.navigate(reqUrl, { replace: true });
  // Render your page with router.currentRoute().get() → RouteMatch
}
```

In the browser (hydration):

```js
import { Router, installBrowserHistory } from "@vela/router";
const { history } = installBrowserHistory();
const router = new Router({ history, routes: [...] });
router.navigate(history.location(), { replace: true });
```

The router's core is deterministic on the input URL — server-render
and client-hydrate produce the same match without extra plumbing.

## Guards (opt-in subpath)

Pre-baked guards over the `@vela/auth-reactive` bridge live at
`@vela/router/guards`. They are NOT re-exported from the package
barrel — a page that only wants routing does not pull
`@vela/auth-reactive` into its bundle graph.

```js
import { requireAuthenticated, requireRole } from "@vela/router/guards";

// Auth-only:
new Router({
  routes: [
    { pattern: "/dashboard", guard: requireAuthenticated(runtime) },
  ],
});

// Role-gated:
new Router({
  routes: [
    { pattern: "/admin", guard: requireRole(runtime, "admin") },
  ],
});
```

Redirect URLs from these guards carry the original URL as
`?next=<encoded>` so a login screen can bounce the user back after
a successful sign-in.

`@vela/auth-reactive` is an OPTIONAL peer dependency — installing
`@vela/router` alone does not pull it in. Only importing from
`@vela/router/guards` activates the dependency.

## Router events

```ts
type RouterEvent =
  | { type: "navigation-started"; url: string }
  | { type: "navigation-completed"; match: RouteMatch }
  | { type: "guard-denied"; url: string; reason: string }
  | { type: "guard-redirected"; from: string; to: string }
  | { type: "resolve-failed"; url: string; error: unknown }
  | { type: "no-match"; url: string };
```

Order on a successful navigation:

```
navigation-started  →  navigation-completed
```

Order when a guard denies:

```
navigation-started  →  guard-denied  (END — current route unchanged)
```

Order when a guard redirects:

```
navigation-started  →  guard-redirected  →  (restart from top with `to`)
```

## Ref-counted `currentRoute` handle

Every call to `router.currentRoute()` returns a fresh handle over
ONE underlying cell. Multiple concurrent handles share ONE history
listener; the last handle's `.dispose()` releases the listener.
Same design pattern as
[`principalCell`](../auth-reactive/src/principal-cell.ts) in
`@vela/auth-reactive`.

```js
const a = router.currentRoute();
const b = router.currentRoute();
// One history.listen() call under the hood; both handles read the
// same cell.

a.dispose(); // history listener still live
b.dispose(); // last dispose — history listener released
```

## Verification

```sh
pnpm -F @vela/router build
pnpm -F @vela/router test
```

92 vitest cases across five files:

- **`parse.test.ts`** (35) — pattern parsing (leading slashes, trailing
  slashes, escapes, catch-all, invalid names, duplicate names,
  malformed input), path matching (params, catch-all zero-match,
  URI decode, trailing-slash normalization, query rejection), query
  parsing (empty, single, multiple, decode, repeated keys, bare
  keys), buildUrl (round-trip, missing param throws, catch-all
  optionality), encodeQuery (sorted, encoded).
- **`memory-history.test.ts`** (9) — initial URL, push, replace,
  back/forward, no-op at endpoints, forward-stack truncation on
  push-after-back, unsubscribe.
- **`browser-history.test.ts`** (6) — window.history integration,
  popstate dispatch, unbind, SSR-safety guard.
- **`router.test.ts`** (32) — register + duplicate-pattern
  rejection, match ordering, navigate push/replace, resolve await +
  error propagation, `no-match`, guard allow/deny/redirect + boolean
  shorthands, guard-throws-as-deny, infinite-redirect cap, DOM
  propagation via `derive`, shared history listener + ref-counted
  disposal, idempotent dispose, `.node` graph handle,
  history-driven back/forward commit.
- **`guards.test.ts`** (10) — `requireAuthenticated` allow / redirect
  paths with default and custom `redirectTo`; `?next=` merging into
  an existing query string; `requireRole` allow / deny / redirect;
  no-claims-list deny; end-to-end Router integration for both.

## Cross-links

- [D-014 progressive reactivity](../../docs/decisions.md#d-014) — the
  reactive-cell surface this composes on top of.
- [D-015 auth](../../docs/decisions.md#d-015) — the identity source
  the opt-in guards consume.
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md)
  §Landing sequence row 2 — the enabler role.
