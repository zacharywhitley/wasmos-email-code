# `@vela/identity-enterprise-sso`

Browser-side identity provider for SAML 2.0 enterprise SSO. Peer of `@vela/identity-local` / `@vela/identity-passkeys` / `@vela/identity-oidc`; plugs into `@wasmos/auth`'s `IdentityProvider` contract.

Server side lives in [`crates/identity-enterprise-sso`](../../crates/identity-enterprise-sso/README.md) — this package is the thin browser adapter.

## What it does

- **`authenticate({method: "saml", payload: {provider: "okta"}})`** — full-page navigation to `/identity/saml/okta/login`. SAML SSO is a browser-navigation flow (not a fetch); the redirect goes to the IdP, the IdP posts a signed assertion back to the SP's ACS route, the Rust router mints the wasmos-auth session cookie, and the browser lands on `/` (or wherever the app configured).
- **`currentPrincipal()`** — reads the current principal from a `<script type="application/json" id="__vela_principal__">` tag the SP-side template injects on each page render.
- **`refresh()`** — SAML has no OIDC-style refresh token; returns the seeded principal (or `not-authenticated`).
- **`logout()`** / **`logout({ global: false })`** — POSTs `/identity/saml/logout` for the plain local-only server-side session clear. Existing callers keep this shape unchanged.
- **`logout({ global: true })`** — SP-initiated Single Logout (shipped 2026-08-08). POSTs `/identity/saml/{samlProvider}/slo/init`; the Rust router revokes the local session immediately, returns an auto-submit form + action URL envelope, and the JS side navigates the browser to the IdP's SLO endpoint. See the three logout modes table below.

## Three logout modes, side by side

| Mode | Who initiates | What this package does |
|------|--------------|------------------------|
| **Local-only logout** (`logout()` / `logout({ global: false })`) | The app (user clicks "Sign out of Vela only") | POSTs `/identity/saml/logout`; server clears the wasmos-auth session and expires the cookie. **The IdP session survives** — the user is still signed into the IdP dashboard and would be silently re-authenticated by the next click of "Sign in with SSO". |
| **SP-initiated SLO** (`logout({ global: true })`) | The app (user clicks "Sign out everywhere") | POSTs `/identity/saml/{samlProvider}/slo/init` — the Rust router tears down the local session IMMEDIATELY, mints a signed `<LogoutRequest>` via `saml-rs::Sp::start_slo`, records the outstanding correlation, expires `vela.sid`, and returns a JSON envelope with an auto-submit HTML form + action URL. The JS side writes the form into the current document so the browser POSTs it to the IdP's SLO endpoint; the IdP tears down its own session and posts a signed `<LogoutResponse>` back to the SP's `/slo` route (which correlates via `InResponseTo`, verifies XML-DSIG, and returns 200). On ANY failure (missing wiring, non-2xx, network hop, malformed envelope) FALLS BACK to the local-only path so the local session ends regardless — the caller gets `{ tag: "err", val: { tag: "internal", val: "SLO fallback: ..." } }` but the user's Vela session is still gone. Concurrent `logout({ global: true })` calls collapse to one in-flight round-trip. Requires `enableSlo: true` + `samlProvider` set at provider construction. |
| **IdP-initiated SLO** | The IdP (user clicks "Sign out of all applications" in the IdP dashboard) | The IdP posts a signed `LogoutRequest` to this SP's `/slo` endpoint; the Rust router tears down the local session, expires the cookie, and returns a signed `LogoutResponse` on the same binding. When the IdP redirects the browser back to your app, set `enableSlo: true` on the provider and the JS side reacts to the `?slo-initiated=1` marker by clearing any cached principal so the very next `currentPrincipal()` returns `undefined`. |

## Wire

```ts
import { installAuth } from "@wasmos/auth";
import { createSamlProvider } from "@vela/identity-enterprise-sso";
import { createDevProvider } from "@vela/authz-dev";

installAuth({
  provider: {
    identity: createSamlProvider({
      enableSlo: true,       // reacts to `?slo-initiated=1` on the URL
      samlProvider: "okta",  // required for logout({ global: true })
    }),
    authorization: createDevProvider(),
  },
});

// Login — a top-level navigation to /identity/saml/okta/login
document.querySelector("#sign-in").addEventListener("click", () => {
  useAuth().authenticate({
    method: "saml",
    payload: Array.from(
      new TextEncoder().encode(JSON.stringify({ provider: "okta" })),
    ),
  });
});

// Local-only logout — leaves the IdP session alone.
document.querySelector("#sign-out-vela").addEventListener("click", () => {
  useAuth().logout(); // or logout({ global: false })
});

// SP-initiated global logout — ends the IdP session too.
document.querySelector("#sign-out-everywhere").addEventListener("click", () => {
  useAuth().logout({ global: true });
});
```

## Options

| Option | Default | Purpose |
|--------|---------|---------|
| `baseUrl` | `"/identity/saml"` | URL prefix the Rust `install_saml` router mounted under. |
| `principalTagId` | `"__vela_principal__"` | `id` of the `<script type="application/json">` tag the SP-side template seeds. |
| `enableSlo` | `false` | Reacts to the IdP-initiated SLO marker on the current URL AND unlocks `logout({ global: true })` — see the three-logout-modes table above. |
| `sloInitiatedQueryParam` | `"slo-initiated"` | Query-string flag the SP stamps on the post-logout redirect to signal an IdP-initiated logout completed. |
| `samlProvider` | `undefined` | Short provider tag `logout({ global: true })` targets on the Rust `/slo/init` route (`/identity/saml/{samlProvider}/slo/init`). Required for global logout to succeed; when unset, `logout({ global: true })` falls back to local-only with a warning. |

## Tests

`pnpm -F @vela/identity-enterprise-sso test` — 30 tests (happy path + payload validation + principal seeding + IdP-initiated SLO-marker handling + local-only logout + SP-initiated `logout({ global: true })` happy path + fallback paths + concurrent-call collapse).

## References

- [D-015 — Authentication, authorization, and capability model as first-class Vela architecture](../../docs/decisions.md#d-015)
- [`crates/identity-enterprise-sso` README](../../crates/identity-enterprise-sso/README.md) — the server side of the same flow.
